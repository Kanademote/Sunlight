pub mod hbbr;
pub mod hbbs;

use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use sunlight_net_proto::IdentityKeyPair;
use tokio::sync::watch;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServerConfig {
    pub bind_ip: IpAddr,
    pub rendezvous_port: u16,
    pub nat_test_port: u16,
    pub relay_port: u16,
    /// Publicly reachable `host:port` advertised to peers for relay fallback (e.g. `1.2.3.4:21117`).
    /// If `None`, derived from `bind_ip:relay_port` (or `127.0.0.1:relay_port` when bound to `0.0.0.0`).
    pub relay_addr: Option<String>,
    /// Directory where `id_ed25519` / `id_ed25519.pub` are persisted; if `None`, ephemeral in-memory keys are used.
    pub key_dir: Option<PathBuf>,
    pub run_hbbs: bool,
    pub run_hbbr: bool,
    /// When `true`, skips same-IP `FetchLocalAddr` shortcut so tests/operators can force WAN punch/relay paths.
    pub disable_lan_shortcut: bool,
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
        }
    }
}

pub struct RunningServer {
    pub rendezvous_addr: Option<SocketAddr>,
    pub nat_test_addr: Option<SocketAddr>,
    pub relay_addr: Option<SocketAddr>,
    pub advertised_relay: String,
    pub server_pk_b64: String,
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

    let (relay_addr, advertised_relay) = if cfg.run_hbbr {
        let addr = SocketAddr::new(cfg.bind_ip, cfg.relay_port);
        let (bound, h) = hbbr::spawn_hbbr(addr, shutdown_rx.clone()).await?;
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
        let (bound_rz, bound_nat, hbbs_handles) = hbbs::spawn_hbbs(
            rz_addr,
            nat_addr,
            advertised_relay.clone(),
            keypair,
            cfg.disable_lan_shortcut,
            shutdown_rx,
        )
        .await?;
        handles.extend(hbbs_handles);
        (Some(bound_rz), Some(bound_nat))
    } else {
        (None, None)
    };

    Ok(RunningServer {
        rendezvous_addr,
        nat_test_addr,
        relay_addr,
        advertised_relay,
        server_pk_b64,
        shutdown_tx,
        handles,
    })
}
