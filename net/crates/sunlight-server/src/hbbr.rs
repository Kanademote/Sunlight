use crate::{is_relay_uuid_authorized, AuthorizedRelays, ServerMetrics};
use anyhow::Result;
use bytes::{Bytes, BytesMut};
use futures::{SinkExt, StreamExt};
use protobuf::Message;
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};
use sunlight_net_proto::rendezvous::{
    register_pk_response, rendezvous_message, KeyExchange, KxParams, RegisterPkResponse,
    RendezvousMessage,
};
use sunlight_net_proto::{
    kx_version_for, AddrMangle, BytesCodec, EphemeralKeyPair, IdentityKeyPair, KxTranscript,
    StreamCipher, KX_PARAMS_DOMAIN, KX_VERSION_LATEST,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, watch, Mutex};
use tokio_util::codec::Framed;
use tracing::{debug, info, warn};

pub use sunlight_net_proto::check_relay_uuid;

pub struct HbbrOptions {
    pub authorized_relays: Option<AuthorizedRelays>,
    pub max_relays: usize,
    pub idle_timeout: Duration,
    pub metrics: Arc<ServerMetrics>,
}

struct RelayGuard(Arc<ServerMetrics>);
impl Drop for RelayGuard {
    fn drop(&mut self) {
        self.0.active_relays.fetch_sub(1, Ordering::AcqRel);
    }
}

struct WaitingLeg {
    stream: TcpStream,
    leftover: BytesMut,
    peer_addr: SocketAddr,
    created_at: Instant,
}

type RelayMap = Arc<Mutex<HashMap<String, WaitingLeg>>>;

pub async fn spawn_hbbr(
    bind_addr: SocketAddr,
    opts: HbbrOptions,
    mut shutdown: watch::Receiver<bool>,
) -> Result<(SocketAddr, tokio::task::JoinHandle<()>)> {
    let listener = TcpListener::bind(bind_addr).await?;
    let local_addr = listener.local_addr()?;
    info!("sunlight-server hbbr relay listening on {local_addr}");

    let map: RelayMap = Arc::new(Mutex::new(HashMap::new()));
    let opts = Arc::new(opts);

    let handle = tokio::spawn(async move {
        let mut cleanup_interval = tokio::time::interval(Duration::from_secs(15));
        loop {
            tokio::select! {
                _ = shutdown.changed() => {
                    if *shutdown.borrow() {
                        break;
                    }
                }
                _ = cleanup_interval.tick() => {
                    let mut guard = map.lock().await;
                    let now = Instant::now();
                    guard.retain(|_, v| now.duration_since(v.created_at) < Duration::from_secs(30));
                }
                res = listener.accept() => {
                    match res {
                        Ok((stream, peer_addr)) => {
                            let map = map.clone();
                            let opts = opts.clone();
                            tokio::spawn(async move {
                                if let Err(e) = handle_relay_conn(stream, peer_addr, map, opts).await {
                                    debug!("hbbr connection {peer_addr} ended: {e}");
                                }
                            });
                        }
                        Err(e) => {
                            warn!("hbbr accept error: {e}");
                        }
                    }
                }
            }
        }
    });

    Ok((local_addr, handle))
}

async fn handle_relay_conn(
    stream: TcpStream,
    peer_addr: SocketAddr,
    map: RelayMap,
    opts: Arc<HbbrOptions>,
) -> Result<()> {
    let _ = stream.set_nodelay(true);
    let mut framed = Framed::new(stream, BytesCodec::new());
    framed.codec_mut().set_max_packet_length(16 * 1024);

    let first_bytes = tokio::time::timeout(Duration::from_secs(10), framed.next())
        .await?
        .ok_or_else(|| anyhow::anyhow!("hbbr EOF before RequestRelay"))??;
    let msg = RendezvousMessage::parse_from_bytes(&first_bytes)?;
    let uuid = match msg.union {
        Some(rendezvous_message::Union::RequestRelay(rr)) => rr.uuid,
        _ => anyhow::bail!("expected RequestRelay from {peer_addr}"),
    };
    if !check_relay_uuid(&uuid) {
        anyhow::bail!("invalid relay uuid from {peer_addr}");
    }
    if let Some(auth_map) = &opts.authorized_relays {
        if !is_relay_uuid_authorized(auth_map, &uuid).await {
            opts.metrics.rejected_auth.fetch_add(1, Ordering::Relaxed);
            anyhow::bail!("unauthorized unbrokered relay uuid from {peer_addr}");
        }
    }

    // Reclaim the raw TcpStream; preserve any pipelined bytes buffered by Framed
    let parts = framed.into_parts();
    let mut stream = parts.io;
    let leftover = parts.read_buf;

    let partner = {
        let mut guard = map.lock().await;
        guard.remove(&uuid)
    };

    if let Some(mut other) = partner {
        let prev = opts.metrics.active_relays.fetch_add(1, Ordering::AcqRel);
        if prev >= opts.max_relays {
            opts.metrics.active_relays.fetch_sub(1, Ordering::AcqRel);
            anyhow::bail!("hbbr max concurrent relays reached ({})", opts.max_relays);
        }
        let _guard = RelayGuard(opts.metrics.clone());
        opts.metrics.total_relays.fetch_add(1, Ordering::Relaxed);

        debug!("hbbr pairing uuid={uuid} ({} <-> {peer_addr})", other.peer_addr);
        if !other.leftover.is_empty() {
            stream.write_all(&other.leftover).await?;
            opts.metrics
                .relay_bytes
                .fetch_add(other.leftover.len() as u64, Ordering::Relaxed);
        }
        if !leftover.is_empty() {
            other.stream.write_all(&leftover).await?;
            opts.metrics
                .relay_bytes
                .fetch_add(leftover.len() as u64, Ordering::Relaxed);
        }
        let _ = relay_bidirectional_idle(
            &mut stream,
            &mut other.stream,
            opts.idle_timeout,
            &opts.metrics,
        )
        .await;
    } else {
        debug!("hbbr waiting for partner uuid={uuid} from {peer_addr}");
        let mut guard = map.lock().await;
        if guard.len() >= opts.max_relays * 2 {
            anyhow::bail!("hbbr waiting map full");
        }
        guard.insert(
            uuid.clone(),
            WaitingLeg {
                stream,
                leftover,
                peer_addr,
                created_at: Instant::now(),
            },
        );
    }

    Ok(())
}

async fn relay_bidirectional_idle(
    a: &mut TcpStream,
    b: &mut TcpStream,
    idle_timeout: Duration,
    metrics: &ServerMetrics,
) -> Result<()> {
    let mut buf_a = vec![0u8; 32 * 1024];
    let mut buf_b = vec![0u8; 32 * 1024];
    let deadline = tokio::time::sleep(idle_timeout);
    tokio::pin!(deadline);

    loop {
        tokio::select! {
            _ = &mut deadline => {
                debug!("hbbr relay idle timeout");
                break;
            }
            res_a = a.read(&mut buf_a) => {
                match res_a {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        b.write_all(&buf_a[..n]).await?;
                        metrics.relay_bytes.fetch_add(n as u64, Ordering::Relaxed);
                        deadline.as_mut().reset(tokio::time::Instant::now() + idle_timeout);
                    }
                }
            }
            res_b = b.read(&mut buf_b) => {
                match res_b {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        a.write_all(&buf_b[..n]).await?;
                        metrics.relay_bytes.fetch_add(n as u64, Ordering::Relaxed);
                        deadline.as_mut().reset(tokio::time::Instant::now() + idle_timeout);
                    }
                }
            }
        }
    }
    Ok(())
}

/// Helper used by TCP-punch / relay tests or direct callers if needed.
#[allow(dead_code)]
async fn _send_proto(
    framed: &mut Framed<TcpStream, BytesCodec>,
    cipher: &mut Option<StreamCipher>,
    msg: &RendezvousMessage,
) -> Result<()> {
    let raw = msg.write_to_bytes()?;
    let payload = if let Some(c) = cipher {
        Bytes::from(c.encrypt(&raw)?)
    } else {
        Bytes::from(raw)
    };
    framed.send(payload).await?;
    Ok(())
}

#[allow(dead_code)]
async fn _recv_proto(
    framed: &mut Framed<TcpStream, BytesCodec>,
    cipher: &mut Option<StreamCipher>,
) -> Result<RendezvousMessage> {
    let mut bytes: BytesMut = framed
        .next()
        .await
        .ok_or_else(|| anyhow::anyhow!("EOF"))??;
    if let Some(c) = cipher {
        c.decrypt(&mut bytes)?;
    }
    Ok(RendezvousMessage::parse_from_bytes(&bytes)?)
}

/// Unused helper retained for reference on RustDesk KeyExchange framing.
#[allow(dead_code)]
pub fn build_server_key_exchange(
    server_kp: &IdentityKeyPair,
) -> Result<(RendezvousMessage, EphemeralKeyPair, [u8; 32])> {
    let mut eph = EphemeralKeyPair::generate();
    // Set bit 255 to advertise signed_params support (RustDesk KX v1 convention)
    eph.public[31] |= 0x80;
    let advertised_pk = eph.public;
    let signed_pk = server_kp.sign_attached(&advertised_pk)?;
    let params = KxParams {
        pk: advertised_pk.to_vec().into(),
        version: KX_VERSION_LATEST,
        ..Default::default()
    };
    let mut domain_msg = Vec::with_capacity(KX_PARAMS_DOMAIN.len() + 64);
    domain_msg.extend_from_slice(KX_PARAMS_DOMAIN);
    domain_msg.extend_from_slice(&params.write_to_bytes()?);
    let signed_params = server_kp.sign_attached(&domain_msg)?;

    let mut out = RendezvousMessage::new();
    out.set_key_exchange(KeyExchange {
        keys: vec![signed_pk.into()],
        version: KX_VERSION_LATEST,
        signed_params: signed_params.into(),
        ..Default::default()
    });
    Ok((out, eph, advertised_pk))
}

#[allow(dead_code)]
pub fn finish_server_key_exchange(
    eph: &EphemeralKeyPair,
    advertised_pk: &[u8; 32],
    ex: &KeyExchange,
) -> Result<StreamCipher> {
    if ex.keys.len() < 2 {
        anyhow::bail!("client KeyExchange requires 2 keys");
    }
    let client_eph_pk = &ex.keys[0];
    let sealed_sym = &ex.keys[1];
    let sym_bytes = eph.open_zero_nonce(client_eph_pk, sealed_sym)?;
    if sym_bytes.len() != 32 {
        anyhow::bail!("invalid symmetric key length");
    }
    let mut sym = [0u8; 32];
    sym.copy_from_slice(&sym_bytes);
    let picked = kx_version_for(ex.version);
    let transcript = KxTranscript {
        initiator_pk: client_eph_pk,
        responder_pk: advertised_pk,
        advertised: KX_VERSION_LATEST,
        picked,
    };
    StreamCipher::from_negotiated(sym, false, &transcript)
}

#[allow(dead_code)]
fn _unused_msg_stub(_: RegisterPkResponse, _: register_pk_response::Result, _: mpsc::Sender<()>, _: AddrMangle) {}
