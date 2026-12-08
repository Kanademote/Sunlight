use crate::bridge::spawn_host_bridge;
use crate::config::{HostBridgeConfig, NatType, NetworkConfig, PeerIdentity};
use crate::nat::{open_rendezvous_tcp, send_rz_tcp, test_nat_type};
use crate::punch::punch_tcp_until_connected;
use crate::socket::{
    bind_reusable_tcp_listener, bind_udp_for_target, connect_tcp_from_local, ensure_port,
    parse_port, replace_port, resolve_first,
};
use crate::transport::{start_stream_host, PeerSessionHandle};
use anyhow::Result;
use bytes::Bytes;
use futures::SinkExt;
use protobuf::Message;
use std::collections::VecDeque;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use sunlight_net_proto::rendezvous::{
    register_pk_response, rendezvous_message, FetchLocalAddr, LocalAddr, NatType as ProtoNatType,
    PunchHole, PunchHoleSent, RegisterPeer, RegisterPk, RelayResponse, RendezvousMessage,
    RequestRelay,
};
use sunlight_net_proto::{check_relay_uuid, AddrMangle};
use tokio::sync::{watch, Mutex};
use tracing::{debug, info, warn};

const REG_INTERVAL: Duration = Duration::from_secs(20);
const REPORTED_RELAY_TTL: Duration = Duration::from_secs(600);
const MAX_REPORTED_RELAYS: usize = 32;

struct PunchPool {
    places: AtomicUsize,
    max: usize,
}

impl PunchPool {
    const fn new(max: usize) -> Self {
        Self {
            places: AtomicUsize::new(0),
            max,
        }
    }

    fn take(&'static self) -> Option<PunchSlot> {
        self.places
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| {
                (n < self.max).then(|| n + 1)
            })
            .ok()
            .map(|_| PunchSlot(self))
    }
}

struct PunchSlot(&'static PunchPool);

impl Drop for PunchSlot {
    fn drop(&mut self) {
        self.0.places.fetch_sub(1, Ordering::AcqRel);
    }
}

static TCP_PUNCHES: PunchPool = PunchPool::new(32);

#[derive(Debug, Clone)]
pub struct AgentStatus {
    pub running: bool,
    pub rendezvous_connected: bool,
    pub nat_type: NatType,
    pub active_peers: usize,
}

pub struct RendezvousAgentHandle {
    shutdown_tx: watch::Sender<bool>,
    rendezvous_ok: Arc<AtomicBool>,
    nat_type: Arc<std::sync::RwLock<NatType>>,
    sessions: Arc<Mutex<Vec<PeerSessionHandle>>>,
    task: tokio::task::JoinHandle<()>,
}

impl RendezvousAgentHandle {
    pub async fn status(&self) -> AgentStatus {
        let mut guard = self.sessions.lock().await;
        guard.retain(|h| !h.is_closed());
        AgentStatus {
            running: !self.task.is_finished(),
            rendezvous_connected: self.rendezvous_ok.load(Ordering::Relaxed),
            nat_type: *self.nat_type.read().unwrap(),
            active_peers: guard.len(),
        }
    }

    pub async fn stop(self) {
        let _ = self.shutdown_tx.send(true);
        let sessions = self.sessions.lock().await.clone();
        for s in sessions {
            s.close().await;
        }
        let _ = self.task.await;
    }
}

#[derive(Clone)]
struct AgentInner {
    net_cfg: NetworkConfig,
    host_cfg: HostBridgeConfig,
    identity: PeerIdentity,
    rz_host_port: String,
    default_relay_port: u16,
    licence_key: String,
    rendezvous_ok: Arc<AtomicBool>,
    nat_type: Arc<std::sync::RwLock<NatType>>,
    sessions: Arc<Mutex<Vec<PeerSessionHandle>>>,
    reported_relays: Arc<Mutex<VecDeque<(String, Instant)>>>,
}

impl AgentInner {
    async fn remember_relay(&self, relay: &str) {
        if relay.trim().is_empty() {
            return;
        }
        let normalized = ensure_port(relay, self.default_relay_port);
        let now = Instant::now();
        let mut guard = self.reported_relays.lock().await;
        guard.retain(|(r, at)| *r != normalized && now.duration_since(*at) < REPORTED_RELAY_TTL);
        if guard.len() >= MAX_REPORTED_RELAYS {
            guard.pop_front();
        }
        guard.push_back((normalized, now));
    }

    async fn is_allowed_relay(&self, relay: &str) -> bool {
        let normalized = ensure_port(relay, self.default_relay_port);
        if normalized == ensure_port(&replace_port(&self.rz_host_port, self.default_relay_port), self.default_relay_port) {
            return true;
        }
        if let Some(cfg_relay) = &self.net_cfg.relay_server {
            if !cfg_relay.trim().is_empty()
                && ensure_port(cfg_relay, self.default_relay_port) == normalized
            {
                return true;
            }
        }
        let now = Instant::now();
        self.reported_relays
            .lock()
            .await
            .iter()
            .any(|(r, at)| *r == normalized && now.duration_since(*at) < REPORTED_RELAY_TTL)
    }

    fn effective_relay(&self, advertised: String) -> String {
        if !advertised.trim().is_empty() {
            ensure_port(&advertised, self.default_relay_port)
        } else if let Some(cfg_relay) = self
            .net_cfg
            .relay_server
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            ensure_port(cfg_relay, self.default_relay_port)
        } else {
            replace_port(&self.rz_host_port, self.default_relay_port)
        }
    }

    fn current_proto_nat(&self) -> ProtoNatType {
        match *self.nat_type.read().unwrap() {
            NatType::Unknown => ProtoNatType::UNKNOWN_NAT,
            NatType::Asymmetric => ProtoNatType::ASYMMETRIC,
            NatType::Symmetric => ProtoNatType::SYMMETRIC,
        }
    }

    async fn add_session(&self, handle: PeerSessionHandle) {
        let mut guard = self.sessions.lock().await;
        guard.retain(|s| !s.is_closed());
        guard.push(handle);
    }

    async fn handle_punch_hole(&self, ph: PunchHole) -> Result<()> {
        let peer_addr = AddrMangle::decode(&ph.socket_addr);
        let relay_server = self.effective_relay(ph.relay_server);
        self.remember_relay(&relay_server).await;

        let local_nat = *self.nat_type.read().unwrap();
        let peer_sym = ph.nat_type.enum_value() == Ok(ProtoNatType::SYMMETRIC);
        let relay_v4 = ph.force_relay
            || self.net_cfg.force_relay
            || peer_sym
            || local_nat == NatType::Symmetric
            || !self.net_cfg.enable_tcp_p2p;

        if relay_v4 {
            let uuid = uuid::Uuid::new_v4().to_string();
            return self
                .create_relay(ph.socket_addr.into(), relay_server, uuid, true)
                .await;
        }

        let msg_punch = PunchHoleSent {
            socket_addr: ph.socket_addr.clone(),
            id: self.identity.id.clone(),
            relay_server: relay_server.clone(),
            nat_type: self.current_proto_nat().into(),
            version: env!("CARGO_PKG_VERSION").to_owned(),
            ..Default::default()
        };

        self.punch_tcp_hole(peer_addr, msg_punch).await
    }

    async fn punch_tcp_hole(&self, peer_addr: SocketAddr, msg_punch: PunchHoleSent) -> Result<()> {
        let rz_addr = resolve_first(&self.rz_host_port, 21116).await?;
        let stream = connect_tcp_from_local(rz_addr, None, Duration::from_secs(5)).await?;
        let local_addr = stream.local_addr()?;

        // Pin-hole pre-punch on the exact same local_addr BEFORE sending PunchHoleSent
        let _ = connect_tcp_from_local(peer_addr, Some(local_addr), Duration::from_millis(30)).await;

        let mut framed = open_rendezvous_tcp(stream);
        let mut out = RendezvousMessage::new();
        out.set_punch_hole_sent(msg_punch);
        send_rz_tcp(&mut framed, &out).await?;
        let mut raw_stream = framed.into_inner();
        let _ = tokio::io::AsyncWriteExt::shutdown(&mut raw_stream).await;
        let mut drain = [0u8; 256];
        let _ = tokio::time::timeout(
            Duration::from_millis(50),
            tokio::io::AsyncReadExt::read(&mut raw_stream, &mut drain),
        )
        .await;
        drop(raw_stream);

        let Some(slot) = TCP_PUNCHES.take() else {
            return Ok(());
        };
        let timeout_ms = self.net_cfg.connect_timeout_ms;
        let inner = self.clone();
        tokio::spawn(async move {
            let _slot = slot;
            if let Ok(conn) =
                punch_tcp_until_connected(peer_addr, local_addr, Duration::from_millis(timeout_ms))
                    .await
            {
                if let Ok(runner) = start_stream_host(
                    conn,
                    inner.identity.keypair.clone(),
                    inner.identity.id.clone(),
                    crate::config::TransportMode::P2pTcp,
                    true,
                )
                .await
                {
                    let handle = spawn_host_bridge(runner, inner.host_cfg.clone());
                    inner.add_session(handle).await;
                }
            }
        });
        Ok(())
    }

    async fn handle_fetch_local_addr(&self, fla: FetchLocalAddr) -> Result<()> {
        let Some(slot) = TCP_PUNCHES.take() else {
            return Ok(());
        };
        let rz_addr = resolve_first(&self.rz_host_port, 21116).await?;
        let stream = connect_tcp_from_local(rz_addr, None, Duration::from_secs(5)).await?;
        let local_addr = stream.local_addr()?;
        // Bind listening socket BEFORE sending LocalAddr so incoming LAN connect never hits ECONNREFUSED
        let listener = bind_reusable_tcp_listener(local_addr)?;
        let relay_server = self.effective_relay(fla.relay_server);
        self.remember_relay(&relay_server).await;

        let mut framed = open_rendezvous_tcp(stream);
        let mut out = RendezvousMessage::new();
        out.set_local_addr(LocalAddr {
            id: self.identity.id.clone(),
            socket_addr: fla.socket_addr,
            local_addr: AddrMangle::encode(local_addr).into(),
            relay_server,
            version: env!("CARGO_PKG_VERSION").to_owned(),
            ..Default::default()
        });
        send_rz_tcp(&mut framed, &out).await?;
        let inner = self.clone();
        let timeout_ms = self.net_cfg.connect_timeout_ms;
        tokio::spawn(async move {
            let _slot = slot;
            let mut raw_stream = framed.into_inner();
            let _ = tokio::io::AsyncWriteExt::shutdown(&mut raw_stream).await;
            let mut drain = [0u8; 256];
            let _ = tokio::time::timeout(
                Duration::from_millis(50),
                tokio::io::AsyncReadExt::read(&mut raw_stream, &mut drain),
            )
            .await;
            drop(raw_stream);
            if let Ok(Ok((conn, _))) =
                tokio::time::timeout(Duration::from_millis(timeout_ms), listener.accept()).await
            {
                if let Ok(runner) = start_stream_host(
                    conn,
                    inner.identity.keypair.clone(),
                    inner.identity.id.clone(),
                    crate::config::TransportMode::LanDirect,
                    true,
                )
                .await
                {
                    let handle = spawn_host_bridge(runner, inner.host_cfg.clone());
                    inner.add_session(handle).await;
                }
            }
        });
        Ok(())
    }

    async fn handle_request_relay(&self, rr: RequestRelay) -> Result<()> {
        if !check_relay_uuid(&rr.uuid) {
            warn!("ignored invalid relay uuid");
            return Ok(());
        }
        let relay = self.effective_relay(rr.relay_server);
        if !self.is_allowed_relay(&relay).await {
            warn!("ignored unadvertised relay server: {relay}");
            return Ok(());
        }
        self.create_relay(rr.socket_addr.into(), relay, rr.uuid, false)
            .await
    }

    async fn create_relay(
        &self,
        socket_addr: Vec<u8>,
        relay_server: String,
        uuid: String,
        initiate: bool,
    ) -> Result<()> {
        let rz_addr = resolve_first(&self.rz_host_port, 21116).await?;
        let rz_stream = connect_tcp_from_local(rz_addr, None, Duration::from_secs(5)).await?;
        let mut framed = open_rendezvous_tcp(rz_stream);

        let mut rr_msg = RelayResponse {
            socket_addr: socket_addr.into(),
            version: env!("CARGO_PKG_VERSION").to_owned(),
            ..Default::default()
        };
        // Always include id so upstream OSS hbbs can attach Ed25519-signed IdPk for both proactive and reactive relay
        rr_msg.set_id(self.identity.id.clone());
        if initiate {
            rr_msg.uuid = uuid.clone();
            rr_msg.relay_server = relay_server.clone();
        }
        let mut out = RendezvousMessage::new();
        out.set_relay_response(rr_msg);
        send_rz_tcp(&mut framed, &out).await?;
        drop(framed);

        let inner = self.clone();
        tokio::spawn(async move {
            let Ok(relay_addr) = resolve_first(&relay_server, inner.default_relay_port).await else {
                return;
            };
            let Ok(stream) = connect_tcp_from_local(relay_addr, None, Duration::from_secs(6)).await else {
                return;
            };
            let mut framed = tokio_util::codec::Framed::new(
                stream,
                sunlight_net_proto::BytesCodec::new(),
            );
            let mut req = RendezvousMessage::new();
            req.set_request_relay(RequestRelay {
                uuid,
                licence_key: inner.licence_key.clone(),
                ..Default::default()
            });
            if let Ok(raw) = req.write_to_bytes() {
                if framed.send(Bytes::from(raw)).await.is_err() {
                    return;
                }
                let raw_stream = framed.into_inner();
                if let Ok(runner) = start_stream_host(
                    raw_stream,
                    inner.identity.keypair.clone(),
                    inner.identity.id.clone(),
                    crate::config::TransportMode::Relay,
                    true,
                )
                .await
                {
                    let handle = spawn_host_bridge(runner, inner.host_cfg.clone());
                    inner.add_session(handle).await;
                }
            }
        });
        Ok(())
    }
}

pub async fn start_rendezvous_agent(
    net_cfg: NetworkConfig,
    host_cfg: HostBridgeConfig,
    identity: PeerIdentity,
) -> Result<RendezvousAgentHandle> {
    let rz_host_port = ensure_port(&net_cfg.rendezvous_server, 21116);
    let default_relay_port = parse_port(&rz_host_port, 21116).saturating_add(1);
    let licence_key = net_cfg
        .server_public_key
        .as_deref()
        .unwrap_or("")
        .trim()
        .to_owned();
    let rendezvous_ok = Arc::new(AtomicBool::new(false));
    let nat_type = Arc::new(std::sync::RwLock::new(NatType::Unknown));
    let sessions = Arc::new(Mutex::new(Vec::new()));
    let (shutdown_tx, mut shutdown_rx) = watch::channel(false);

    let inner = AgentInner {
        net_cfg: net_cfg.clone(),
        host_cfg,
        identity: identity.clone(),
        rz_host_port: rz_host_port.clone(),
        default_relay_port,
        licence_key,
        rendezvous_ok: rendezvous_ok.clone(),
        nat_type: nat_type.clone(),
        sessions: sessions.clone(),
        reported_relays: Arc::new(Mutex::new(VecDeque::new())),
    };

    // Probe NAT type in background so startup isn't delayed
    {
        let inner_nat = inner.clone();
        tokio::spawn(async move {
            if let Ok(nt) = test_nat_type(&inner_nat.rz_host_port, inner_nat.net_cfg.nat_test_port).await
            {
                *inner_nat.nat_type.write().unwrap() = nt;
                info!("Sunlight Host NAT type classified as {:?}", nt);
            }
        });
    }

    let task = tokio::spawn(async move {
        let mut rz_addr = match resolve_first(&rz_host_port, 21116).await {
            Ok(a) => a,
            Err(e) => {
                warn!("failed to resolve rendezvous server {rz_host_port}: {e}");
                return;
            }
        };
        let mut sock = match bind_udp_for_target(rz_addr) {
            Ok(s) => s,
            Err(e) => {
                warn!("failed to bind agent UDP socket: {e}");
                return;
            }
        };

        let mut pk_confirmed = false;
        let mut last_sent = Instant::now() - REG_INTERVAL;
        let mut last_resp = Instant::now();
        let mut fails = 0u32;
        let mut reg_timeout = Duration::from_secs(3);
        let mut tick = tokio::time::interval(Duration::from_millis(500));
        let mut buf = vec![0u8; 64 * 1024];

        let pk_bytes = identity.keypair.public_bytes().unwrap_or([0u8; 32]).to_vec();
        let uuid_bytes = identity.uuid.as_bytes().to_vec();

        loop {
            tokio::select! {
                _ = shutdown_rx.changed() => {
                    if *shutdown_rx.borrow() { break; }
                }
                _ = tick.tick() => {
                    let need_send = !pk_confirmed && last_sent.elapsed() >= reg_timeout
                        || last_resp.elapsed() >= REG_INTERVAL && last_sent.elapsed() >= reg_timeout;
                    if need_send {
                        if last_sent > last_resp && last_sent.elapsed() >= reg_timeout {
                            fails += 1;
                            reg_timeout = (reg_timeout + Duration::from_secs(2)).min(Duration::from_secs(20));
                            if fails >= 4 {
                                inner.rendezvous_ok.store(false, Ordering::Relaxed);
                                if let Ok(new_addr) = resolve_first(&rz_host_port, 21116).await {
                                    rz_addr = new_addr;
                                }
                                if let Ok(new_sock) = bind_udp_for_target(rz_addr) {
                                    sock = new_sock;
                                }
                                fails = 0;
                            }
                        }
                        let mut msg = RendezvousMessage::new();
                        if !pk_confirmed {
                            msg.set_register_pk(RegisterPk {
                                id: identity.id.clone(),
                                uuid: uuid_bytes.clone().into(),
                                pk: pk_bytes.clone().into(),
                                ..Default::default()
                            });
                        } else {
                            msg.set_register_peer(RegisterPeer {
                                id: identity.id.clone(),
                                serial: 0,
                                ..Default::default()
                            });
                        }
                        if let Ok(raw) = msg.write_to_bytes() {
                            let _ = sock.send_to(&raw, rz_addr).await;
                            last_sent = Instant::now();
                        }
                    }
                }
                res = sock.recv_from(&mut buf) => {
                    let Ok((n, _src)) = res else {
                        continue;
                    };
                    let Ok(msg) = RendezvousMessage::parse_from_bytes(&buf[..n]) else {
                        continue;
                    };
                    match msg.union {
                        Some(rendezvous_message::Union::RegisterPeerResponse(rpr)) => {
                            last_resp = Instant::now();
                            fails = 0;
                            reg_timeout = Duration::from_secs(3);
                            inner.rendezvous_ok.store(true, Ordering::Relaxed);
                            if rpr.request_pk {
                                pk_confirmed = false;
                                let mut out = RendezvousMessage::new();
                                out.set_register_pk(RegisterPk {
                                    id: identity.id.clone(),
                                    uuid: uuid_bytes.clone().into(),
                                    pk: pk_bytes.clone().into(),
                                    ..Default::default()
                                });
                                if let Ok(raw) = out.write_to_bytes() {
                                    let _ = sock.send_to(&raw, rz_addr).await;
                                    last_sent = Instant::now();
                                }
                            }
                        }
                        Some(rendezvous_message::Union::RegisterPkResponse(rpr)) => {
                            last_resp = Instant::now();
                            fails = 0;
                            reg_timeout = Duration::from_secs(3);
                            if rpr.result.enum_value() == Ok(register_pk_response::Result::OK) {
                                pk_confirmed = true;
                                inner.rendezvous_ok.store(true, Ordering::Relaxed);
                                info!("Sunlight Peer ID {} registered with {}", identity.formatted_id(), rz_host_port);
                                // Immediately follow up with RegisterPeer so upstream hbbs populates socket_addr without delay
                                let mut rp_msg = RendezvousMessage::new();
                                rp_msg.set_register_peer(RegisterPeer {
                                    id: identity.id.clone(),
                                    serial: 0,
                                    ..Default::default()
                                });
                                if let Ok(raw) = rp_msg.write_to_bytes() {
                                    let _ = sock.send_to(&raw, rz_addr).await;
                                    last_sent = Instant::now();
                                }
                            }
                        }
                        Some(rendezvous_message::Union::PunchHole(ph)) => {
                            let inner_c = inner.clone();
                            tokio::spawn(async move {
                                if let Err(e) = inner_c.handle_punch_hole(ph).await {
                                    debug!("handle_punch_hole error: {e}");
                                }
                            });
                        }
                        Some(rendezvous_message::Union::FetchLocalAddr(fla)) => {
                            let inner_c = inner.clone();
                            tokio::spawn(async move {
                                if let Err(e) = inner_c.handle_fetch_local_addr(fla).await {
                                    debug!("handle_fetch_local_addr error: {e}");
                                }
                            });
                        }
                        Some(rendezvous_message::Union::RequestRelay(rr)) => {
                            let inner_c = inner.clone();
                            tokio::spawn(async move {
                                if let Err(e) = inner_c.handle_request_relay(rr).await {
                                    debug!("handle_request_relay error: {e}");
                                }
                            });
                        }
                        _ => {}
                    }
                }
            }
        }
    });

    Ok(RendezvousAgentHandle {
        shutdown_tx,
        rendezvous_ok,
        nat_type,
        sessions,
        task,
    })
}
