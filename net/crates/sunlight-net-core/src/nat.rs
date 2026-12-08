use crate::config::NatType;
use crate::socket::{connect_tcp_from_local, parse_port, replace_port, resolve_first};
use anyhow::{anyhow, bail, Result};
use bytes::{Bytes, BytesMut};
use futures::{SinkExt, StreamExt};
use protobuf::Message;
use std::time::Duration;
use sunlight_net_proto::crypto::{
    kx_version_for, random_symmetric_key, EphemeralKeyPair, IdentityKeyPair, KxTranscript,
    StreamCipher, KX_PARAMS_DOMAIN,
};
use sunlight_net_proto::rendezvous::{
    rendezvous_message, KeyExchange, KxParams, OnlineRequest, RendezvousMessage, TestNatRequest,
};
use sunlight_net_proto::BytesCodec;
use tokio::net::TcpStream;
use tokio_util::codec::Framed;

/// Framed TCP connection to RustDesk `hbbs` supporting both plaintext OSS protobuf
/// and adaptive Pro `KeyExchange` + `XSalsa20-Poly1305` channel encryption.
pub struct RendezvousTcp {
    framed: Framed<TcpStream, BytesCodec>,
    cipher: Option<StreamCipher>,
}

impl RendezvousTcp {
    pub fn new(stream: TcpStream) -> Self {
        let mut framed = Framed::new(stream, BytesCodec::new());
        framed.codec_mut().set_max_packet_length(1024 * 1024);
        Self {
            framed,
            cipher: None,
        }
    }

    pub async fn send(&mut self, msg: &RendezvousMessage) -> Result<()> {
        let raw = msg.write_to_bytes()?;
        let out = if let Some(cipher) = self.cipher.as_mut() {
            cipher.encrypt(&raw)?
        } else {
            raw
        };
        self.framed.send(Bytes::from(out)).await?;
        Ok(())
    }

    pub async fn recv(&mut self) -> Result<RendezvousMessage> {
        loop {
            let mut bytes: BytesMut = self
                .framed
                .next()
                .await
                .ok_or_else(|| anyhow!("rendezvous TCP EOF"))??;
            if bytes.is_empty() {
                continue;
            }
            if let Some(cipher) = self.cipher.as_mut() {
                cipher.decrypt(&mut bytes)?;
            }
            return Ok(RendezvousMessage::parse_from_bytes(&bytes)?);
        }
    }

    /// Receive the next non-`KeyExchange` message, tolerating unsolicited leading `KeyExchange` frames.
    pub async fn recv_non_kx(&mut self) -> Result<RendezvousMessage> {
        for _ in 0..3 {
            let msg = self.recv().await?;
            if matches!(msg.union, Some(rendezvous_message::Union::KeyExchange(_))) {
                continue;
            }
            return Ok(msg);
        }
        bail!("unexpected repeated KeyExchange from rendezvous server")
    }

    /// Attempt RustDesk `KeyExchange` if the server proactively sends one within `wait_timeout`.
    /// Returns `Ok(true)` if stream encryption was negotiated, or `Ok(false)` if the server speaks plaintext.
    pub async fn try_secure_tcp(
        &mut self,
        server_pk_b64: &str,
        wait_timeout: Duration,
    ) -> Result<bool> {
        let rs_pk = IdentityKeyPair::decode_server_pk_b64(server_pk_b64)?;
        let frame = match tokio::time::timeout(wait_timeout, self.framed.next()).await {
            Ok(Some(Ok(bytes))) if !bytes.is_empty() => bytes,
            _ => return Ok(false),
        };
        let Ok(msg_in) = RendezvousMessage::parse_from_bytes(&frame) else {
            return Ok(false);
        };
        let Some(rendezvous_message::Union::KeyExchange(ex)) = msg_in.union else {
            return Ok(false);
        };
        if ex.keys.len() != 1 {
            bail!("Handshake failed: invalid key exchange message from server");
        }
        let their_signed_pk = IdentityKeyPair::verify_attached(&ex.keys[0], &rs_pk)
            .map_err(|_| anyhow!("Signature mismatch in rendezvous key exchange"))?;
        if their_signed_pk.len() != 32 {
            bail!("Invalid server ephemeral public key length in key exchange");
        }

        if (their_signed_pk[31] & 0x80) != 0 || !ex.signed_params.is_empty() {
            let signed = IdentityKeyPair::verify_attached(&ex.signed_params, &rs_pk)
                .map_err(|_| anyhow!("Missing or invalid signed key exchange parameters"))?;
            let Some(params_bytes) = signed.strip_prefix(KX_PARAMS_DOMAIN) else {
                bail!("Invalid signed key exchange parameter domain");
            };
            let params = KxParams::parse_from_bytes(params_bytes)?;
            if params.pk[..] != their_signed_pk[..] || params.version != ex.version {
                bail!("Key exchange version or public key does not match signature");
            }
        }

        let eph = EphemeralKeyPair::generate();
        let sym = random_symmetric_key();
        let sealed = eph.seal_zero_nonce(&their_signed_pk, &sym)?;
        let picked = kx_version_for(ex.version);

        let mut msg_out = RendezvousMessage::new();
        msg_out.set_key_exchange(KeyExchange {
            keys: vec![eph.public.to_vec().into(), sealed.into()],
            version: picked,
            ..Default::default()
        });
        self.framed
            .send(Bytes::from(msg_out.write_to_bytes()?))
            .await?;

        let transcript = KxTranscript {
            initiator_pk: &eph.public,
            responder_pk: &their_signed_pk,
            advertised: ex.version,
            picked,
        };
        self.cipher = Some(StreamCipher::from_negotiated(sym, true, &transcript)?);
        Ok(true)
    }
}

pub fn open_rendezvous_tcp(stream: TcpStream) -> Framed<TcpStream, BytesCodec> {
    let mut framed = Framed::new(stream, BytesCodec::new());
    framed.codec_mut().set_max_packet_length(1024 * 1024);
    framed
}

pub async fn send_rz_tcp(
    framed: &mut Framed<TcpStream, BytesCodec>,
    msg: &RendezvousMessage,
) -> Result<()> {
    framed.send(Bytes::from(msg.write_to_bytes()?)).await?;
    Ok(())
}

pub async fn recv_rz_tcp(framed: &mut Framed<TcpStream, BytesCodec>) -> Result<RendezvousMessage> {
    loop {
        let bytes: BytesMut = framed
            .next()
            .await
            .ok_or_else(|| anyhow!("rendezvous TCP EOF"))??;
        if bytes.is_empty() {
            continue;
        }
        return Ok(RendezvousMessage::parse_from_bytes(&bytes)?);
    }
}

pub fn effective_nat_test_port(rendezvous_server: &str, nat_test_port: u16) -> u16 {
    if nat_test_port > 0 {
        nat_test_port
    } else {
        let rz_port = parse_port(rendezvous_server, 21116);
        rz_port.saturating_sub(1).max(1)
    }
}

/// RustDesk dual-port TCP NAT classification (`rz_port` vs `rz_port - 1` with `SO_REUSEADDR`).
pub async fn test_nat_type(rendezvous_server: &str, nat_test_port: u16) -> Result<NatType> {
    let addr1 = resolve_first(rendezvous_server, 21116).await?;
    let eff_nat_port = effective_nat_test_port(rendezvous_server, nat_test_port);
    let host2 = replace_port(rendezvous_server, eff_nat_port);
    let addr2 = resolve_first(&host2, eff_nat_port).await?;

    let s1 = connect_tcp_from_local(addr1, None, Duration::from_secs(4)).await?;
    let local_addr = s1.local_addr()?;
    let mut f1 = RendezvousTcp::new(s1);

    let mut req = RendezvousMessage::new();
    req.set_test_nat_request(TestNatRequest {
        serial: 1,
        ..Default::default()
    });
    f1.send(&req).await?;
    let r1 = tokio::time::timeout(Duration::from_secs(4), f1.recv_non_kx()).await??;
    let port1 = match r1.union {
        Some(rendezvous_message::Union::TestNatResponse(t)) => t.port,
        _ => bail!("expected TestNatResponse from primary rendezvous port"),
    };
    drop(f1);

    // Connect to secondary NAT-test port from the exact same local_addr
    let s2 = connect_tcp_from_local(addr2, Some(local_addr), Duration::from_secs(4)).await?;
    let mut f2 = RendezvousTcp::new(s2);
    f2.send(&req).await?;
    let r2 = tokio::time::timeout(Duration::from_secs(4), f2.recv_non_kx()).await??;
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

/// Query peer online states from RustDesk `hbbs` on `rz_port - 1` (default 21115).
/// Returns booleans aligned 1:1 with `peer_ids`.
pub async fn query_online_states(
    rendezvous_server: &str,
    nat_test_port: u16,
    my_id: &str,
    peer_ids: &[String],
) -> Result<Vec<bool>> {
    if peer_ids.is_empty() {
        return Ok(Vec::new());
    }
    let eff_port = effective_nat_test_port(rendezvous_server, nat_test_port);
    let host_port = replace_port(rendezvous_server, eff_port);
    let addr = resolve_first(&host_port, eff_port).await?;
    let stream = connect_tcp_from_local(addr, None, Duration::from_secs(4)).await?;
    let mut rz = RendezvousTcp::new(stream);

    let mut req = RendezvousMessage::new();
    req.set_online_request(OnlineRequest {
        id: my_id.to_owned(),
        peers: peer_ids.to_vec(),
        ..Default::default()
    });
    rz.send(&req).await?;

    let resp = tokio::time::timeout(Duration::from_secs(4), rz.recv_non_kx()).await??;
    let Some(rendezvous_message::Union::OnlineResponse(online_resp)) = resp.union else {
        bail!("expected OnlineResponse from rendezvous server");
    };
    let expected_bytes = (peer_ids.len() + 7) / 8;
    if online_resp.states.len() < expected_bytes {
        bail!(
            "invalid OnlineResponse states length: expected {}, got {}",
            expected_bytes,
            online_resp.states.len()
        );
    }

    let mut out = Vec::with_capacity(peer_ids.len());
    for i in 0..peer_ids.len() {
        let bit = (online_resp.states[i / 8] & (0x80 >> (i % 8))) != 0;
        out.push(bit);
    }
    Ok(out)
}
