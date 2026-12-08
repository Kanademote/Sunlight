use crate::socket::{bind_reusable_tcp_listener, connect_tcp_from_local};
use anyhow::{bail, Result};
use std::net::SocketAddr;
use std::time::Duration;
use tokio::net::TcpStream;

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
