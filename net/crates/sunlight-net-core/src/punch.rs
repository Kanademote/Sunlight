use crate::socket::{bind_reusable_tcp_listener, connect_tcp_from_local};
use anyhow::{bail, Result};
use rand::RngCore;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::{TcpStream, UdpSocket};
use tracing::debug;

const PUNCH_REQ_PREFIX: &[u8; 4] = b"RDP?";
const PUNCH_ACK_PREFIX: &[u8; 4] = b"RDP!";
const PUNCH_PKT_LEN: usize = 12;

fn make_pkt(prefix: &[u8; 4], tid: u64) -> [u8; PUNCH_PKT_LEN] {
    let mut buf = [0u8; PUNCH_PKT_LEN];
    buf[..4].copy_from_slice(prefix);
    buf[4..12].copy_from_slice(&tid.to_le_bytes());
    buf
}

fn parse_pkt(buf: &[u8]) -> Option<(&[u8; 4], u64)> {
    if buf.len() != PUNCH_PKT_LEN {
        return None;
    }
    let p: &[u8; 4] = buf[..4].try_into().ok()?;
    if p != PUNCH_REQ_PREFIX && p != PUNCH_ACK_PREFIX {
        return None;
    }
    let tid = u64::from_le_bytes(buf[4..12].try_into().ok()?);
    Some((p, tid))
}

/// RustDesk-compatible active UDP hole punch confirmation (`RDP?` / `RDP!`).
/// - Connector (`listen == false`): sends `RDP?` probes until `RDP!` with matching `tid` returns.
/// - Listener (`listen == true`): sends `RDP?` probes to open local NAT mapping and replies `RDP!`
///   to peer's `RDP?` probes until the peer's first real application packet arrives, returning
///   that first packet (`Some(Vec<u8>)`) so zero handshake bytes are lost!
pub async fn punch_udp(
    sock: &Arc<UdpSocket>,
    peer_addr: SocketAddr,
    listen: bool,
    timeout_dur: Duration,
) -> Result<Option<Vec<u8>>> {
    let tid = rand::thread_rng().next_u64();
    let req_pkt = make_pkt(PUNCH_REQ_PREFIX, tid);
    let mut acked = false;
    let mut got_peer_probe = false;
    let mut interval = Duration::from_millis(20);
    let deadline = tokio::time::Instant::now() + timeout_dur;
    let mut buf = [0u8; 2048];

    loop {
        let now = tokio::time::Instant::now();
        if now >= deadline {
            if listen && (acked || got_peer_probe) {
                return Ok(None);
            }
            bail!("UDP hole punch to {peer_addr} timed out");
        }

        if !acked {
            let _ = sock.send_to(&req_pkt, peer_addr).await;
        }

        let wait = interval.min(deadline - now);
        match tokio::time::timeout(wait, sock.recv_from(&mut buf)).await {
            Ok(Ok((n, src))) => {
                if src != peer_addr {
                    continue;
                }
                let data = &buf[..n];
                match parse_pkt(data) {
                    Some((prefix, recv_tid)) if prefix == PUNCH_REQ_PREFIX => {
                        got_peer_probe = true;
                        let ack = make_pkt(PUNCH_ACK_PREFIX, recv_tid);
                        let _ = sock.send_to(&ack, peer_addr).await;
                        if !listen {
                            // Peer already poked us; wait briefly or keep probing for our ack
                        }
                    }
                    Some((prefix, recv_tid)) if prefix == PUNCH_ACK_PREFIX => {
                        if recv_tid == tid {
                            acked = true;
                            if !listen {
                                debug!("UDP punch connector confirmed with {peer_addr}");
                                return Ok(None);
                            }
                        }
                    }
                    _ => {
                        // Ignore lingering TestNatResponse protobufs? Protobufs are larger or don't start with 'S'
                        // Return first real Sunlight UDP packet to caller
                        if !data.is_empty() && data[0] == sunlight_net_proto::UDP_PACKET_MAGIC {
                            debug!("UDP punch listener received first Sunlight packet from {peer_addr}");
                            return Ok(Some(data.to_vec()));
                        }
                    }
                }
            }
            Ok(Err(_)) | Err(_) => {}
        }

        interval = (interval * 3 / 2).min(Duration::from_millis(200));
    }
}

/// RustDesk-compatible TCP simultaneous open (`accept` raced against backoff outbound `connect` on `local_addr`).
pub async fn punch_tcp_until_connected(
    peer_addr: SocketAddr,
    local_addr: SocketAddr,
    timeout_dur: Duration,
) -> Result<TcpStream> {
    let listener = bind_reusable_tcp_listener(local_addr)?;
    let deadline = tokio::time::Instant::now() + timeout_dur;

    let accept_fut = async {
        loop {
            let now = tokio::time::Instant::now();
            if now >= deadline {
                return None;
            }
            match tokio::time::timeout(deadline - now, listener.accept()).await {
                Ok(Ok((stream, _addr))) => {
                    let _ = stream.set_nodelay(true);
                    return Some(stream);
                }
                Ok(Err(_)) => tokio::time::sleep(Duration::from_millis(50)).await,
                Err(_) => return None,
            }
        }
    };

    let punch_fut = async {
        let mut interval_ms = 150u64;
        loop {
            let now = tokio::time::Instant::now();
            if now >= deadline {
                return None;
            }
            let left = deadline - now;
            tokio::time::sleep(Duration::from_millis(interval_ms).min(left)).await;
            interval_ms = ((interval_ms * 3) / 2).min(2000);
            let attempt_timeout = deadline.saturating_duration_since(tokio::time::Instant::now())
                + Duration::from_millis(1500);
            if let Ok(stream) = connect_tcp_from_local(peer_addr, Some(local_addr), attempt_timeout).await {
                return Some(stream);
            }
        }
    };

    tokio::select! {
        biased;
        Some(s) = punch_fut => Ok(s),
        Some(s) = accept_fut => Ok(s),
        else => bail!("TCP hole punch to {peer_addr} timed out"),
    }
}
