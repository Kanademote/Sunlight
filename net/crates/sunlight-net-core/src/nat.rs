use crate::config::NatType;
use crate::socket::{bind_udp_for_target, connect_tcp_from_local, replace_port, resolve_first};
use anyhow::{anyhow, bail, Result};
use bytes::{Bytes, BytesMut};
use futures::{SinkExt, StreamExt};
use protobuf::Message;
use std::net::{IpAddr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;
use sunlight_net_proto::rendezvous::{
    rendezvous_message, KxParams, KeyExchange, RendezvousMessage, TestNatRequest,
};
use sunlight_net_proto::{
    kx_version_for, random_symmetric_key, BytesCodec, EphemeralKeyPair, IdentityKeyPair,
    KxTranscript, StreamCipher, KX_PARAMS_DOMAIN, KX_VERSION_LATEST,
};
use tokio::net::{TcpStream, UdpSocket};
use tokio_util::codec::Framed;

/// Perform RustDesk-compatible TCP `KeyExchange` with `hbbs` when `server_pk_b64` is provided.
/// If `server_pk_b64` is `None`/empty, still consumes any initial `KeyExchange` frame sent by `hbbs`
/// so subsequent plaintext frames remain synchronized.
pub async fn prepare_rendezvous_tcp(
    stream: TcpStream,
    server_pk_b64: Option<&str>,
    require_encryption: bool,
) -> Result<(Framed<TcpStream, BytesCodec>, Option<StreamCipher>)> {
    let mut framed = Framed::new(stream, BytesCodec::new());
    framed.codec_mut().set_max_packet_length(1024 * 1024);

    let pk_bytes = match server_pk_b64.map(str::trim).filter(|s| !s.is_empty()) {
        Some(b64) => Some(IdentityKeyPair::decode_server_pk_b64(b64)?),
        None => {
            if require_encryption {
                bail!("server public key is required for encrypted rendezvous channel");
            }
            None
        }
    };

    // Wait briefly to see if hbbs sends KeyExchange upfront (modern hbbs & sunlight-server always do)
    let first = tokio::time::timeout(Duration::from_millis(2500), framed.next()).await;
    let Ok(Some(Ok(bytes))) = first else {
        if require_encryption {
            bail!("rendezvous server did not send KeyExchange");
        }
        return Ok((framed, None));
    };

    let msg = RendezvousMessage::parse_from_bytes(&bytes)?;
    let Some(rendezvous_message::Union::KeyExchange(ex)) = msg.union else {
        if require_encryption {
            bail!("expected KeyExchange from rendezvous server");
        }
        return Ok((framed, None));
    };

    let Some(rs_pk) = pk_bytes else {
        // No server PK configured: do not reply KeyExchange so server keeps connection unencrypted
        return Ok((framed, None));
    };

    if ex.keys.len() != 1 {
        bail!("invalid server KeyExchange message");
    }
    let their_pk_b = IdentityKeyPair::verify_attached(&ex.keys[0], &rs_pk)?;
    if their_pk_b.len() != 32 {
        bail!("invalid server ephemeral public key length");
    }
    if their_pk_b[31] & 0x80 != 0 || !ex.signed_params.is_empty() {
        let verified = IdentityKeyPair::verify_attached(&ex.signed_params, &rs_pk)?;
        let raw_params = verified
            .strip_prefix(KX_PARAMS_DOMAIN)
            .ok_or_else(|| anyhow!("missing KX_PARAMS_DOMAIN prefix in signed_params"))?;
        let params = KxParams::parse_from_bytes(raw_params)?;
        if params.pk.as_ref() != their_pk_b.as_slice() || params.version != ex.version {
            bail!("KeyExchange signed_params mismatch (possible downgrade)");
        }
    }

    let client_eph = EphemeralKeyPair::generate();
    let sym = random_symmetric_key();
    let sealed = client_eph.seal_zero_nonce(&their_pk_b, &sym)?;
    let picked = kx_version_for(ex.version);

    let mut out = RendezvousMessage::new();
    out.set_key_exchange(KeyExchange {
        keys: vec![client_eph.public.to_vec().into(), sealed.into()],
        version: picked,
        ..Default::default()
    });
    framed.send(Bytes::from(out.write_to_bytes()?)).await?;

    let transcript = KxTranscript {
        initiator_pk: &client_eph.public,
        responder_pk: &their_pk_b,
        advertised: ex.version,
        picked,
    };
    let cipher = StreamCipher::from_negotiated(sym, true, &transcript)?;
    Ok((framed, Some(cipher)))
}

pub async fn send_rz_tcp(
    framed: &mut Framed<TcpStream, BytesCodec>,
    cipher: &mut Option<StreamCipher>,
    msg: &RendezvousMessage,
) -> Result<()> {
    let raw = msg.write_to_bytes()?;
    let payload = if let Some(c) = cipher.as_mut() {
        Bytes::from(c.encrypt(&raw)?)
    } else {
        Bytes::from(raw)
    };
    framed.send(payload).await?;
    Ok(())
}

pub async fn recv_rz_tcp(
    framed: &mut Framed<TcpStream, BytesCodec>,
    cipher: &mut Option<StreamCipher>,
) -> Result<RendezvousMessage> {
    loop {
        let mut bytes: BytesMut = framed
            .next()
            .await
            .ok_or_else(|| anyhow!("rendezvous TCP EOF"))??;
        if bytes.is_empty() {
            continue;
        }
        if let Some(c) = cipher.as_mut() {
            c.decrypt(&mut bytes)?;
        }
        return Ok(RendezvousMessage::parse_from_bytes(&bytes)?);
    }
}

/// RustDesk dual-port TCP NAT classification (`21116` vs `21115` with `SO_REUSEADDR`).
pub async fn test_nat_type(
    rendezvous_server: &str,
    nat_test_port: u16,
    server_pk_b64: Option<&str>,
) -> Result<NatType> {
    let addr1 = resolve_first(rendezvous_server, 21116).await?;
    let host2 = replace_port(rendezvous_server, nat_test_port);
    let addr2 = resolve_first(&host2, nat_test_port).await?;

    let s1 = connect_tcp_from_local(addr1, None, Duration::from_secs(4)).await?;
    let local_addr = s1.local_addr()?;
    let (mut f1, mut c1) = prepare_rendezvous_tcp(s1, server_pk_b64, false).await?;

    let mut req = RendezvousMessage::new();
    req.set_test_nat_request(TestNatRequest {
        serial: 1,
        ..Default::default()
    });
    send_rz_tcp(&mut f1, &mut c1, &req).await?;
    let r1 = tokio::time::timeout(Duration::from_secs(4), recv_rz_tcp(&mut f1, &mut c1)).await??;
    let port1 = match r1.union {
        Some(rendezvous_message::Union::TestNatResponse(t)) => t.port,
        _ => bail!("expected TestNatResponse from primary rendezvous port"),
    };
    drop(f1);

    // Connect to secondary NAT-test port from the exact same local_addr
    let s2 = connect_tcp_from_local(addr2, Some(local_addr), Duration::from_secs(4)).await?;
    let mut f2 = Framed::new(s2, BytesCodec::new());
    f2.send(Bytes::from(req.write_to_bytes()?)).await?;
    let bytes2 = tokio::time::timeout(Duration::from_secs(4), f2.next())
        .await?
        .ok_or_else(|| anyhow!("EOF on NAT test port"))??;
    let r2 = RendezvousMessage::parse_from_bytes(&bytes2)?;
    let port2 = match r2.union {
        Some(rendezvous_message::Union::TestNatResponse(t)) => t.port,
        _ => bail!("expected TestNatResponse from secondary NAT port"),
    };

    if port1 > 0 && port1 == port2 {
        Ok(NatType::Asymmetric)
    } else {
        Ok(NatType::Symmetric)
    }
}

/// Probes the public NAT-mapped port of a fresh local UDP socket via `TestNatRequest`.
/// Returns `(udp_socket, observed_public_port)`.
pub async fn probe_udp_nat_port(
    rendezvous_addr: SocketAddr,
    timeout_dur: Duration,
) -> Result<(Arc<UdpSocket>, u16)> {
    let sock = bind_udp_for_target(rendezvous_addr)?;
    let mut req = RendezvousMessage::new();
    req.set_test_nat_request(TestNatRequest {
        serial: 2,
        ..Default::default()
    });
    let raw = req.write_to_bytes()?;

    let deadline = tokio::time::Instant::now() + timeout_dur;
    let mut interval = Duration::from_millis(30);
    let mut buf = [0u8; 2048];

    loop {
        let _ = sock.send_to(&raw, rendezvous_addr).await;
        let now = tokio::time::Instant::now();
        if now >= deadline {
            bail!("UDP NAT port probe timed out");
        }
        let step = interval.min(deadline - now);
        match tokio::time::timeout(step, sock.recv_from(&mut buf)).await {
            Ok(Ok((n, _))) => {
                if let Ok(msg) = RendezvousMessage::parse_from_bytes(&buf[..n]) {
                    if let Some(rendezvous_message::Union::TestNatResponse(tnr)) = msg.union {
                        if tnr.port > 0 {
                            return Ok((sock, tnr.port as u16));
                        }
                    }
                }
            }
            Ok(Err(_)) | Err(_) => {}
        }
        interval = (interval * 2).min(Duration::from_millis(200));
    }
}

/// Quick kernel-route check for a global unicast IPv6 address (sends zero packets).
pub fn probe_ipv6_global() -> Option<IpAddr> {
    let sock = std::net::UdpSocket::bind("[::]:0").ok()?;
    sock.connect("[2001:4860:4860::8888]:53").ok()?;
    let local = sock.local_addr().ok()?;
    if let IpAddr::V6(v6) = local.ip() {
        if is_global_unicast_v6(&v6) {
            return Some(IpAddr::V6(v6));
        }
    }
    None
}

#[inline]
fn is_global_unicast_v6(ip: &Ipv6Addr) -> bool {
    (ip.segments()[0] & 0xE000) == 0x2000
}
