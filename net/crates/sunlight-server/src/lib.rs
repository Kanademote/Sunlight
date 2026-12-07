pub mod hbbr;
pub mod hbbs;

use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use sunlight_net_proto::IdentityKeyPair;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::{watch, Mutex};

pub type AuthorizedRelays = Arc<Mutex<HashMap<String, Instant>>>;

#[derive(Default)]
pub struct ServerMetrics {
    pub registered_peers: AtomicUsize,
    pub active_relays: AtomicUsize,
    pub total_relays: AtomicU64,
    pub rejected_auth: AtomicU64,
    pub rejected_rate_limit: AtomicU64,
    pub relay_bytes: AtomicU64,
}

pub async fn authorize_relay_uuid(map: &AuthorizedRelays, uuid: &str) {
    let now = Instant::now();
    let mut guard = map.lock().await;
    guard.retain(|_, at| now.duration_since(*at) < Duration::from_secs(120));
    guard.insert(uuid.to_owned(), now);
}

pub async fn is_relay_uuid_authorized(map: &AuthorizedRelays, uuid: &str) -> bool {
    let now = Instant::now();
    let mut guard = map.lock().await;
    guard.retain(|_, at| now.duration_since(*at) < Duration::from_secs(120));
    guard.contains_key(uuid)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServerConfig {
    pub bind_ip: IpAddr,
    pub rendezvous_port: u16,
    pub nat_test_port: u16,
    pub relay_port: u16,
    /// Publicly reachable `host:port` advertised to peers for relay fallback (e.g. `1.2.3.4:21117`).
    /// If `None`, derived from `bind_ip:relay_port` (or `127.0.0.1:relay_port` when bound to `0.0.0.0`).
    pub relay_addr: Option<String>,
    /// Directory where `id_ed25519` / `id_ed25519.pub` and `peers.json` are persisted; if `None`, ephemeral in-memory keys are used.
    pub key_dir: Option<PathBuf>,
    pub run_hbbs: bool,
    pub run_hbbr: bool,
    /// When `true`, skips same-IP `FetchLocalAddr` shortcut so tests/operators can force WAN punch/relay paths.
    pub disable_lan_shortcut: bool,
    /// Optional shared access token required for PunchHoleRequest and RequestRelay.
    #[serde(default)]
    pub access_token: Option<String>,
    /// Reject hbbr Relay connections whose UUID was not brokered through hbbs (auto-disabled if `run_hbbs == false`).
    #[serde(default = "default_true")]
    pub require_authorized_relay: bool,
    /// Sliding 60s request cap per source IP on hbbs.
    #[serde(default = "default_max_req_per_min")]
    pub max_req_per_min: u32,
    /// Maximum registered peers retained in hbbs.
    #[serde(default = "default_max_peers")]
    pub max_peers: usize,
    /// Maximum concurrent active relay tunnels on hbbr.
    #[serde(default = "default_max_relays")]
    pub max_relays: usize,
    /// Close idle relay streams after this many seconds without traffic.
    #[serde(default = "default_relay_idle_secs")]
    pub relay_idle_secs: u64,
    /// Optional HTTP bind address serving `/healthz` and `/metrics` (JSON).
    #[serde(default)]
    pub metrics_bind: Option<SocketAddr>,
}

fn default_true() -> bool {
    true
}
fn default_max_req_per_min() -> u32 {
    240
}
fn default_max_peers() -> usize {
    10_000
}
fn default_max_relays() -> usize {
    256
}
fn default_relay_idle_secs() -> u64 {
    120
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            bind_ip: IpAddr::V4(Ipv4Addr::UNSPECIFIED),
            rendezvous_port: 21116,
            nat_test_port: 21115,
            relay_port: 21117,
            relay_addr: None,
            key_dir: None,
            run_hbbs: true,
            run_hbbr: true,
            disable_lan_shortcut: false,
            access_token: None,
            require_authorized_relay: true,
            max_req_per_min: 240,
            max_peers: 10_000,
            max_relays: 256,
            relay_idle_secs: 120,
            metrics_bind: None,
        }
    }
}

pub struct RunningServer {
    pub rendezvous_addr: Option<SocketAddr>,
    pub nat_test_addr: Option<SocketAddr>,
    pub relay_addr: Option<SocketAddr>,
    pub metrics_addr: Option<SocketAddr>,
    pub advertised_relay: String,
    pub server_pk_b64: String,
    pub metrics: Arc<ServerMetrics>,
    shutdown_tx: watch::Sender<bool>,
    handles: Vec<tokio::task::JoinHandle<()>>,
}

impl RunningServer {
    pub async fn shutdown(self) {
        let _ = self.shutdown_tx.send(true);
        for h in self.handles {
            let _ = h.await;
        }
    }
}

pub fn load_or_generate_keypair(key_dir: Option<&PathBuf>) -> Result<IdentityKeyPair> {
    if let Some(dir) = key_dir {
        std::fs::create_dir_all(dir)?;
        let sk_path = dir.join("id_ed25519");
        let pk_path = dir.join("id_ed25519.pub");
        if sk_path.exists() {
            let sk_b64 = std::fs::read_to_string(&sk_path)?;
            let kp = IdentityKeyPair::from_secret_b64(&sk_b64)?;
            if !pk_path.exists() {
                std::fs::write(&pk_path, &kp.public_b64)?;
            }
            return Ok(kp);
        }
        let kp = IdentityKeyPair::generate();
        std::fs::write(&sk_path, &kp.secret_b64)?;
        std::fs::write(&pk_path, &kp.public_b64)?;
        return Ok(kp);
    }
    Ok(IdentityKeyPair::generate())
}

pub async fn start_server(cfg: ServerConfig) -> Result<RunningServer> {
    let keypair = load_or_generate_keypair(cfg.key_dir.as_ref())?;
    let server_pk_b64 = keypair.public_b64.clone();
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let mut handles = Vec::new();
    let metrics = Arc::new(ServerMetrics::default());
    let authorized_relays: AuthorizedRelays = Arc::new(Mutex::new(HashMap::new()));
    let enforce_brokered_relay = cfg.require_authorized_relay && cfg.run_hbbs;

    let (relay_addr, advertised_relay) = if cfg.run_hbbr {
        let addr = SocketAddr::new(cfg.bind_ip, cfg.relay_port);
        let (bound, h) = hbbr::spawn_hbbr(
            addr,
            hbbr::HbbrOptions {
                authorized_relays: enforce_brokered_relay.then(|| authorized_relays.clone()),
                max_relays: cfg.max_relays,
                idle_timeout: Duration::from_secs(cfg.relay_idle_secs.max(10)),
                metrics: metrics.clone(),
            },
            shutdown_rx.clone(),
        )
        .await?;
        handles.push(h);
        let adv = cfg.relay_addr.clone().unwrap_or_else(|| {
            let host = if bound.ip().is_unspecified() {
                IpAddr::V4(Ipv4Addr::LOCALHOST)
            } else {
                bound.ip()
            };
            format!("{host}:{}", bound.port())
        });
        (Some(bound), adv)
    } else {
        let adv = cfg
            .relay_addr
            .clone()
            .unwrap_or_else(|| format!("127.0.0.1:{}", cfg.relay_port));
        (None, adv)
    };

    let (rendezvous_addr, nat_test_addr) = if cfg.run_hbbs {
        let rz_addr = SocketAddr::new(cfg.bind_ip, cfg.rendezvous_port);
        let nat_addr = SocketAddr::new(cfg.bind_ip, cfg.nat_test_port);
        let persist_path = cfg.key_dir.as_ref().map(|d| d.join("peers.json"));
        let (bound_rz, bound_nat, hbbs_handles) = hbbs::spawn_hbbs(
            rz_addr,
            nat_addr,
            advertised_relay.clone(),
            keypair,
            hbbs::HbbsOptions {
                disable_lan_shortcut: cfg.disable_lan_shortcut,
                access_token: cfg.access_token.clone().filter(|s| !s.trim().is_empty()),
                max_req_per_min: cfg.max_req_per_min,
                max_peers: cfg.max_peers,
                persist_path,
                authorized_relays: Some(authorized_relays.clone()),
                metrics: metrics.clone(),
            },
            shutdown_rx.clone(),
        )
        .await?;
        handles.extend(hbbs_handles);
        (Some(bound_rz), Some(bound_nat))
    } else {
        (None, None)
    };

    let metrics_addr = if let Some(m_bind) = cfg.metrics_bind {
        let listener = TcpListener::bind(m_bind).await?;
        let bound_m = listener.local_addr()?;
        handles.push(spawn_metrics_server(listener, metrics.clone(), shutdown_rx));
        Some(bound_m)
    } else {
        None
    };

    Ok(RunningServer {
        rendezvous_addr,
        nat_test_addr,
        relay_addr,
        metrics_addr,
        advertised_relay,
        server_pk_b64,
        metrics,
        shutdown_tx,
        handles,
    })
}

fn spawn_metrics_server(
    listener: TcpListener,
    metrics: Arc<ServerMetrics>,
    mut shutdown: watch::Receiver<bool>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = shutdown.changed() => {
                    if *shutdown.borrow() {
                        break;
                    }
                }
                res = listener.accept() => {
                    let Ok((mut stream, _)) = res else { break; };
                    let m = metrics.clone();
                    tokio::spawn(async move {
                        let mut buf = [0u8; 1024];
                        let n = tokio::time::timeout(Duration::from_secs(2), stream.read(&mut buf))
                            .await
                            .ok()
                            .and_then(|r| r.ok())
                            .unwrap_or(0);
                        let req = String::from_utf8_lossy(&buf[..n]);
                        let body = if req.starts_with("GET /healthz") {
                            r#"{"status":"ok"}"#.to_owned()
                        } else {
                            serde_json::json!({
                                "status": "ok",
                                "registered_peers": m.registered_peers.load(Ordering::Relaxed),
                                "active_relays": m.active_relays.load(Ordering::Relaxed),
                                "total_relays": m.total_relays.load(Ordering::Relaxed),
                                "rejected_auth": m.rejected_auth.load(Ordering::Relaxed),
                                "rejected_rate_limit": m.rejected_rate_limit.load(Ordering::Relaxed),
                                "relay_bytes": m.relay_bytes.load(Ordering::Relaxed),
                            })
                            .to_string()
                        };
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            body.len(),
                            body
                        );
                        let _ = stream.write_all(resp.as_bytes()).await;
                    });
                }
            }
        }
    })
}
