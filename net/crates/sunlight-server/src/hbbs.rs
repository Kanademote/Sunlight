use crate::hbbr::{build_server_key_exchange, finish_server_key_exchange};
use crate::{authorize_relay_uuid, AuthorizedRelays, ServerMetrics};
use anyhow::Result;
use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine;
use bytes::Bytes;
use futures::{SinkExt, StreamExt};
use protobuf::Message;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};
use sunlight_net_proto::rendezvous::{
    punch_hole_response, register_pk_response, rendezvous_message, FetchLocalAddr, IdPk,
    OnlineResponse, PunchHole, PunchHoleResponse, RegisterPeerResponse, RegisterPkResponse,
    RelayResponse, RendezvousMessage, RequestRelay, TestNatResponse,
};
use sunlight_net_proto::{AddrMangle, BytesCodec, IdentityKeyPair, StreamCipher};
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::sync::{oneshot, watch, Mutex};
use tokio_util::codec::Framed;
use tracing::{debug, info, warn};

const PEER_TTL: Duration = Duration::from_secs(90);

pub struct HbbsOptions {
    pub disable_lan_shortcut: bool,
    pub access_token: Option<String>,
    pub max_req_per_min: u32,
    pub max_peers: usize,
    pub persist_path: Option<PathBuf>,
    pub authorized_relays: Option<AuthorizedRelays>,
    pub metrics: Arc<ServerMetrics>,
}

#[derive(Serialize, Deserialize)]
struct PersistedPeer {
    uuid_b64: String,
    pk_b64: String,
}

#[derive(Clone)]
struct PeerRecord {
    uuid: Vec<u8>,
    pk: Vec<u8>,
    udp_addr: Option<SocketAddr>,
    tcp_tx: Option<tokio::sync::mpsc::UnboundedSender<RendezvousMessage>>,
    last_seen: Instant,
}

#[derive(Clone)]
struct PendingPunch {
    #[allow(dead_code)]
    target_id: String,
    signed_id_pk: Vec<u8>,
    tx: Arc<Mutex<Option<oneshot::Sender<RendezvousMessage>>>>,
    created_at: Instant,
}

#[derive(Clone)]
struct HbbsState {
    peers: Arc<Mutex<HashMap<String, PeerRecord>>>,
    pending_punches: Arc<Mutex<HashMap<SocketAddr, PendingPunch>>>,
    rate_limits: Arc<Mutex<HashMap<IpAddr, (Instant, u32)>>>,
    udp_sock: Arc<UdpSocket>,
    keypair: IdentityKeyPair,
    advertised_relay: String,
    disable_lan_shortcut: bool,
    access_token: Option<String>,
    max_req_per_min: u32,
    max_peers: usize,
    persist_path: Option<PathBuf>,
    authorized_relays: Option<AuthorizedRelays>,
    metrics: Arc<ServerMetrics>,
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

impl HbbsState {
    fn check_token(&self, provided: &str) -> bool {
        match &self.access_token {
            Some(expected) => constant_time_eq(expected.as_bytes(), provided.trim().as_bytes()),
            None => true,
        }
    }

    async fn check_rate_limit(&self, ip: IpAddr) -> bool {
        if self.max_req_per_min == 0 {
            return true;
        }
        let now = Instant::now();
        let mut guard = self.rate_limits.lock().await;
        if guard.len() > 8192 {
            guard.retain(|_, (start, _)| now.duration_since(*start) < Duration::from_secs(60));
        }
        let entry = guard.entry(ip).or_insert((now, 0));
        if now.duration_since(entry.0) >= Duration::from_secs(60) {
            *entry = (now, 1);
            true
        } else if entry.1 >= self.max_req_per_min {
            self.metrics
                .rejected_rate_limit
                .fetch_add(1, Ordering::Relaxed);
            false
        } else {
            entry.1 += 1;
            true
        }
    }

    async fn authorize_relay(&self, uuid: &str) {
        if let Some(map) = &self.authorized_relays {
            if !uuid.trim().is_empty() {
                authorize_relay_uuid(map, uuid).await;
            }
        }
    }

    async fn persist_peers(&self) {
        let Some(path) = &self.persist_path else {
            return;
        };
        let snapshot: HashMap<String, PersistedPeer> = {
            let guard = self.peers.lock().await;
            self.metrics
                .registered_peers
                .store(guard.len(), Ordering::Relaxed);
            guard
                .iter()
                .map(|(id, rec)| {
                    (
                        id.clone(),
                        PersistedPeer {
                            uuid_b64: B64.encode(&rec.uuid),
                            pk_b64: B64.encode(&rec.pk),
                        },
                    )
                })
                .collect()
        };
        let path_c = path.clone();
        let _ = tokio::task::spawn_blocking(move || {
            if let Ok(json) = serde_json::to_vec(&snapshot) {
                let tmp = path_c.with_extension("json.tmp");
                if std::fs::write(&tmp, json).is_ok() {
                    let _ = std::fs::rename(&tmp, &path_c);
                }
            }
        })
        .await;
    }

impl HbbsState {
    fn sign_id_pk(&self, id: &str, pk: &[u8]) -> Result<Vec<u8>> {
        let id_pk = IdPk {
            id: id.to_owned(),
            pk: pk.to_vec().into(),
            ..Default::default()
        };
        self.keypair.sign_attached(&id_pk.write_to_bytes()?)
    }

    async fn forward_to_peer(&self, target_id: &str, msg: &RendezvousMessage) -> bool {
        let rec = {
            let guard = self.peers.lock().await;
            guard.get(target_id).cloned()
        };
        let Some(rec) = rec else {
            return false;
        };
        if Instant::now().duration_since(rec.last_seen) > PEER_TTL {
            return false;
        }
        if let Some(udp_addr) = rec.udp_addr {
            if let Ok(raw) = msg.write_to_bytes() {
                if self.udp_sock.send_to(&raw, udp_addr).await.is_ok() {
                    return true;
                }
            }
        }
        if let Some(tx) = rec.tcp_tx {
            if tx.send(msg.clone()).is_ok() {
                return true;
            }
        }
        false
    }

    async fn resolve_pending(&self, requester_addr: SocketAddr, msg: RendezvousMessage) {
        let pending = {
            let mut guard = self.pending_punches.lock().await;
            guard.remove(&requester_addr)
        };
        if let Some(p) = pending {
            if let Some(tx) = p.tx.lock().await.take() {
                let _ = tx.send(msg);
            }
        }
    }
}

pub async fn spawn_hbbs(
    rz_addr: SocketAddr,
    nat_addr: SocketAddr,
    advertised_relay: String,
    keypair: IdentityKeyPair,
    opts: HbbsOptions,
    shutdown: watch::Receiver<bool>,
) -> Result<(SocketAddr, SocketAddr, Vec<tokio::task::JoinHandle<()>>)> {
    let udp_sock = Arc::new(UdpSocket::bind(rz_addr).await?);
    let bound_rz_udp = udp_sock.local_addr()?;

    // Bind TCP on the exact same port if rz_addr.port() == 0 was resolved above
    let tcp_rz_addr = SocketAddr::new(rz_addr.ip(), bound_rz_udp.port());
    let tcp_rz_listener = TcpListener::bind(tcp_rz_addr).await?;
    let bound_rz = tcp_rz_listener.local_addr()?;

    let nat_listener = TcpListener::bind(nat_addr).await?;
    let bound_nat = nat_listener.local_addr()?;

    info!(
        "sunlight-server hbbs listening on UDP/TCP {bound_rz}, NAT-test TCP {bound_nat}, pk={}",
        keypair.public_b64
    );

    let mut initial_peers = HashMap::new();
    if let Some(path) = &opts.persist_path {
        if let Ok(raw) = std::fs::read(path) {
            if let Ok(loaded) = serde_json::from_slice::<HashMap<String, PersistedPeer>>(&raw) {
                let stale = Instant::now() - PEER_TTL * 2;
                for (id, pp) in loaded {
                    if let (Ok(uuid), Ok(pk)) = (B64.decode(&pp.uuid_b64), B64.decode(&pp.pk_b64)) {
                        initial_peers.insert(
                            id,
                            PeerRecord {
                                uuid,
                                pk,
                                udp_addr: None,
                                tcp_tx: None,
                                last_seen: stale,
                            },
                        );
                    }
                }
            }
        }
    }
    opts.metrics
        .registered_peers
        .store(initial_peers.len(), Ordering::Relaxed);

    let state = HbbsState {
        peers: Arc::new(Mutex::new(initial_peers)),
        pending_punches: Arc::new(Mutex::new(HashMap::new())),
        rate_limits: Arc::new(Mutex::new(HashMap::new())),
        udp_sock: udp_sock.clone(),
        keypair,
        advertised_relay,
        disable_lan_shortcut: opts.disable_lan_shortcut,
        access_token: opts.access_token,
        max_req_per_min: opts.max_req_per_min,
        max_peers: opts.max_peers,
        persist_path: opts.persist_path,
        authorized_relays: opts.authorized_relays,
        metrics: opts.metrics,
    };

    let mut handles = Vec::new();

    // 1. UDP Rendezvous Loop
    {
        let state = state.clone();
        let mut shutdown = shutdown.clone();
        handles.push(tokio::spawn(async move {
            let mut buf = vec![0u8; 64 * 1024];
            let mut gc = tokio::time::interval(Duration::from_secs(15));
            loop {
                tokio::select! {
                    _ = shutdown.changed() => {
                        if *shutdown.borrow() { break; }
                    }
                    _ = gc.tick() => {
                        let now = Instant::now();
                        state.pending_punches.lock().await.retain(|_, p| now.duration_since(p.created_at) < Duration::from_secs(30));
                        state.rate_limits.lock().await.retain(|_, (start, _)| now.duration_since(*start) < Duration::from_secs(60));
                        let mut peers_guard = state.peers.lock().await;
                        if peers_guard.len() > state.max_peers {
                            peers_guard.retain(|_, p| now.duration_since(p.last_seen) < PEER_TTL * 2);
                        }
                        state.metrics.registered_peers.store(peers_guard.len(), Ordering::Relaxed);
                    }
                    res = state.udp_sock.recv_from(&mut buf) => {
                        match res {
                            Ok((n, src)) => {
                                if !state.check_rate_limit(src.ip()).await {
                                    continue;
                                }
                                if let Ok(msg) = RendezvousMessage::parse_from_bytes(&buf[..n]) {
                                    let st = state.clone();
                                    tokio::spawn(async move {
                                        if let Err(e) = handle_udp_message(&st, msg, src).await {
                                            debug!("hbbs udp handler error from {src}: {e}");
                                        }
                                    });
                                }
                            }
                            Err(e) => {
                                // Ignore transient ICMP errors on Windows if any
                                debug!("hbbs udp recv error: {e}");
                            }
                        }
                    }
                }
            }
        }));
    }

    // 2. TCP Rendezvous Loop
    {
        let state = state.clone();
        let mut shutdown = shutdown.clone();
        handles.push(tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = shutdown.changed() => {
                        if *shutdown.borrow() { break; }
                    }
                    res = tcp_rz_listener.accept() => {
                        match res {
                            Ok((stream, src)) => {
                                if !state.check_rate_limit(src.ip()).await {
                                    continue;
                                }
                                let st = state.clone();
                                tokio::spawn(async move {
                                    if let Err(e) = handle_tcp_conn(&st, stream, src).await {
                                        debug!("hbbs tcp connection {src} ended: {e}");
                                    }
                                });
                            }
                            Err(e) => warn!("hbbs tcp accept error: {e}"),
                        }
                    }
                }
            }
        }));
    }

    // 3. Secondary NAT-Test TCP Loop (port 21115)
    {
        let mut shutdown = shutdown.clone();
        handles.push(tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = shutdown.changed() => {
                        if *shutdown.borrow() { break; }
                    }
                    res = nat_listener.accept() => {
                        if let Ok((stream, src)) = res {
                            tokio::spawn(async move {
                                let _ = handle_nat_test_conn(stream, src).await;
                            });
                        }
                    }
                }
            }
        }));
    }

    Ok((bound_rz, bound_nat, handles))
}

async fn handle_nat_test_conn(stream: TcpStream, src: SocketAddr) -> Result<()> {
    let mut framed = Framed::new(stream, BytesCodec::new());
    framed.codec_mut().set_max_packet_length(16 * 1024);
    while let Some(Ok(bytes)) = framed.next().await {
        let msg = RendezvousMessage::parse_from_bytes(&bytes)?;
        if let Some(rendezvous_message::Union::TestNatRequest(_)) = msg.union {
            let mut out = RendezvousMessage::new();
            out.set_test_nat_response(TestNatResponse {
                port: src.port() as i32,
                ..Default::default()
            });
            framed.send(Bytes::from(out.write_to_bytes()?)).await?;
            break;
        }
    }
    Ok(())
}

async fn handle_udp_message(
    state: &HbbsState,
    msg: RendezvousMessage,
    src: SocketAddr,
) -> Result<()> {
    match msg.union {
        Some(rendezvous_message::Union::RegisterPeer(rp)) => {
            let need_pk = {
                let mut peers = state.peers.lock().await;
                if let Some(rec) = peers.get_mut(&rp.id) {
                    rec.udp_addr = Some(src);
                    rec.last_seen = Instant::now();
                    rec.pk.is_empty()
                } else {
                    true
                }
            };
            let mut out = RendezvousMessage::new();
            out.set_register_peer_response(RegisterPeerResponse {
                request_pk: need_pk,
                ..Default::default()
            });
            state.udp_sock.send_to(&out.write_to_bytes()?, src).await?;
        }
        Some(rendezvous_message::Union::RegisterPk(rpk)) => {
            let res = {
                let mut peers = state.peers.lock().await;
                if !peers.contains_key(&rpk.id) && peers.len() >= state.max_peers {
                    register_pk_response::Result::TOO_FREQUENT
                } else {
                    match peers.get_mut(&rpk.id) {
                        Some(existing) if !existing.uuid.is_empty() && existing.uuid != rpk.uuid => {
                            register_pk_response::Result::UUID_MISMATCH
                        }
                        _ => {
                            peers.insert(
                                rpk.id.clone(),
                                PeerRecord {
                                    uuid: rpk.uuid.to_vec(),
                                    pk: rpk.pk.to_vec(),
                                    udp_addr: Some(src),
                                    tcp_tx: None,
                                    last_seen: Instant::now(),
                                },
                            );
                            state
                                .metrics
                                .registered_peers
                                .store(peers.len(), Ordering::Relaxed);
                            register_pk_response::Result::OK
                        }
                    }
                }
            };
            if res == register_pk_response::Result::OK {
                state.persist_peers().await;
            }
            let mut out = RendezvousMessage::new();
            out.set_register_pk_response(RegisterPkResponse {
                result: res.into(),
                keep_alive: 30,
                ..Default::default()
            });
            state.udp_sock.send_to(&out.write_to_bytes()?, src).await?;
        }
        Some(rendezvous_message::Union::TestNatRequest(_)) => {
            let mut out = RendezvousMessage::new();
            out.set_test_nat_response(TestNatResponse {
                port: src.port() as i32,
                ..Default::default()
            });
            state.udp_sock.send_to(&out.write_to_bytes()?, src).await?;
        }
        Some(rendezvous_message::Union::PunchHoleSent(phs)) => {
            let req_addr = AddrMangle::decode(&phs.socket_addr);
            let signed_pk = state
                .pending_punches
                .lock()
                .await
                .get(&req_addr)
                .map(|p| p.signed_id_pk.clone())
                .unwrap_or_default();

            let mut resp = RendezvousMessage::new();
            let mut phr = PunchHoleResponse {
                socket_addr: AddrMangle::encode(src).into(),
                pk: signed_pk.into(),
                relay_server: phs.relay_server,
                is_udp: true,
                upnp_port: phs.upnp_port,
                socket_addr_v6: phs.socket_addr_v6,
                webrtc_sdp_answer: phs.webrtc_sdp_answer,
                ..Default::default()
            };
            phr.set_nat_type(phs.nat_type.enum_value_or_default());
            resp.set_punch_hole_response(phr);
            state.resolve_pending(req_addr, resp).await;
        }
        Some(rendezvous_message::Union::OnlineRequest(req)) => {
            let peers = state.peers.lock().await;
            let now = Instant::now();
            let mut states = vec![0u8; (req.peers.len() + 7) / 8];
            for (idx, id) in req.peers.iter().enumerate() {
                if let Some(rec) = peers.get(id) {
                    if now.duration_since(rec.last_seen) <= PEER_TTL {
                        states[idx / 8] |= 1 << (idx % 8);
                    }
                }
            }
            let mut out = RendezvousMessage::new();
            out.set_online_response(OnlineResponse {
                states: states.into(),
                ..Default::default()
            });
            state.udp_sock.send_to(&out.write_to_bytes()?, src).await?;
        }
        _ => {}
    }
    Ok(())
}

async fn handle_tcp_conn(state: &HbbsState, stream: TcpStream, src: SocketAddr) -> Result<()> {
    let _ = stream.set_nodelay(true);
    let mut framed = Framed::new(stream, BytesCodec::new());
    framed.codec_mut().set_max_packet_length(1024 * 1024);

    // Proactively offer KeyExchange (matches RustDesk hbbs behavior);
    // if the client speaks plaintext without replying KeyExchange, process its message directly.
    let (kx_msg, eph, advertised_pk) = build_server_key_exchange(&state.keypair)?;
    framed.send(Bytes::from(kx_msg.write_to_bytes()?)).await?;

    let mut cipher: Option<StreamCipher> = None;

    let first_msg = match tokio::time::timeout(Duration::from_secs(15), framed.next()).await? {
        Some(Ok(bytes)) => {
            let msg = RendezvousMessage::parse_from_bytes(&bytes)?;
            if let Some(rendezvous_message::Union::KeyExchange(ex)) = msg.union {
                cipher = Some(finish_server_key_exchange(&eph, &advertised_pk, &ex)?);
                None
            } else {
                Some(msg)
            }
        }
        _ => return Ok(()),
    };

    if let Some(msg) = first_msg {
        process_tcp_msg(state, &mut framed, &mut cipher, msg, src).await?;
    }

    while let Some(res) = framed.next().await {
        let mut bytes = res?;
        if bytes.is_empty() {
            let _ = framed.send(Bytes::new()).await;
            continue;
        }
        if let Some(c) = cipher.as_mut() {
            c.decrypt(&mut bytes)?;
        }
        let msg = RendezvousMessage::parse_from_bytes(&bytes)?;
        process_tcp_msg(state, &mut framed, &mut cipher, msg, src).await?;
    }
    Ok(())
}

async fn send_tcp_msg(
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

fn same_public_ip(a: SocketAddr, b: SocketAddr) -> bool {
    match (a.ip(), b.ip()) {
        (IpAddr::V4(x), IpAddr::V4(y)) => x == y,
        (IpAddr::V6(x), IpAddr::V6(y)) => x == y,
        _ => false,
    }
}

async fn process_tcp_msg(
    state: &HbbsState,
    framed: &mut Framed<TcpStream, BytesCodec>,
    cipher: &mut Option<StreamCipher>,
    msg: RendezvousMessage,
    src: SocketAddr,
) -> Result<()> {
    match msg.union {
        Some(rendezvous_message::Union::TestNatRequest(_)) => {
            let mut out = RendezvousMessage::new();
            out.set_test_nat_response(TestNatResponse {
                port: src.port() as i32,
                ..Default::default()
            });
            send_tcp_msg(framed, cipher, &out).await?;
        }
        Some(rendezvous_message::Union::RegisterPk(rpk)) => {
            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
            {
                let mut peers = state.peers.lock().await;
                peers.insert(
                    rpk.id.clone(),
                    PeerRecord {
                        uuid: rpk.uuid.to_vec(),
                        pk: rpk.pk.to_vec(),
                        udp_addr: None,
                        tcp_tx: Some(tx),
                        last_seen: Instant::now(),
                    },
                );
            }
            let mut out = RendezvousMessage::new();
            out.set_register_pk_response(RegisterPkResponse {
                result: register_pk_response::Result::OK.into(),
                keep_alive: 30,
                ..Default::default()
            });
            send_tcp_msg(framed, cipher, &out).await?;

            // Stay in TCP mediator loop if peer registered via TCP
            loop {
                tokio::select! {
                    Some(push) = rx.recv() => {
                        send_tcp_msg(framed, cipher, &push).await?;
                    }
                    incoming = framed.next() => {
                        match incoming {
                            Some(Ok(mut bytes)) => {
                                if bytes.is_empty() {
                                    send_tcp_msg(framed, cipher, &RendezvousMessage::new()).await?;
                                    continue;
                                }
                                if let Some(c) = cipher.as_mut() {
                                    c.decrypt(&mut bytes)?;
                                }
                                let sub = RendezvousMessage::parse_from_bytes(&bytes)?;
                                if let Some(rendezvous_message::Union::RegisterPk(_)) = sub.union {
                                    if let Some(rec) = state.peers.lock().await.get_mut(&rpk.id) {
                                        rec.last_seen = Instant::now();
                                    }
                                    send_tcp_msg(framed, cipher, &out).await?;
                                }
                            }
                            _ => break,
                        }
                    }
                }
            }
        }
        Some(rendezvous_message::Union::PunchHoleRequest(phr)) => {
            if !state.check_token(&phr.token) {
                state.metrics.rejected_auth.fetch_add(1, Ordering::Relaxed);
                let mut out = RendezvousMessage::new();
                out.set_punch_hole_response(PunchHoleResponse {
                    other_failure: "unauthorized: invalid access token".to_owned(),
                    ..Default::default()
                });
                send_tcp_msg(framed, cipher, &out).await?;
                return Ok(());
            }
            let target_rec = {
                let peers = state.peers.lock().await;
                peers.get(&phr.id).cloned()
            };
            let Some(rec) = target_rec else {
                let mut out = RendezvousMessage::new();
                out.set_punch_hole_response(PunchHoleResponse {
                    failure: punch_hole_response::Failure::ID_NOT_EXIST.into(),
                    ..Default::default()
                });
                send_tcp_msg(framed, cipher, &out).await?;
                return Ok(());
            };
            if Instant::now().duration_since(rec.last_seen) > PEER_TTL {
                let mut out = RendezvousMessage::new();
                out.set_punch_hole_response(PunchHoleResponse {
                    failure: punch_hole_response::Failure::OFFLINE.into(),
                    ..Default::default()
                });
                send_tcp_msg(framed, cipher, &out).await?;
                return Ok(());
            }

            let signed_pk = state.sign_id_pk(&phr.id, &rec.pk)?;
            let (tx, rx) = oneshot::channel();
            {
                let mut guard = state.pending_punches.lock().await;
                guard.insert(
                    src,
                    PendingPunch {
                        target_id: phr.id.clone(),
                        signed_id_pk: signed_pk,
                        tx: Arc::new(Mutex::new(Some(tx))),
                        created_at: Instant::now(),
                    },
                );
            }

            let encoded_src: Bytes = AddrMangle::encode(src).into();
            let is_lan_candidate = !state.disable_lan_shortcut
                && !phr.force_relay
                && rec
                    .udp_addr
                    .map(|u| same_public_ip(u, src))
                    .unwrap_or(false);

            let mut forward = RendezvousMessage::new();
            if is_lan_candidate {
                forward.set_fetch_local_addr(FetchLocalAddr {
                    socket_addr: encoded_src,
                    relay_server: state.advertised_relay.clone(),
                    socket_addr_v6: phr.socket_addr_v6,
                    ..Default::default()
                });
            } else {
                let ph = PunchHole {
                    socket_addr: encoded_src,
                    relay_server: state.advertised_relay.clone(),
                    nat_type: phr.nat_type,
                    udp_port: phr.udp_port,
                    force_relay: phr.force_relay,
                    upnp_port: phr.upnp_port,
                    socket_addr_v6: phr.socket_addr_v6,
                    webrtc_sdp_offer: phr.webrtc_sdp_offer,
                    ..Default::default()
                };
                forward.set_punch_hole(ph);
            }

            if !state.forward_to_peer(&phr.id, &forward).await {
                state.pending_punches.lock().await.remove(&src);
                let mut out = RendezvousMessage::new();
                out.set_punch_hole_response(PunchHoleResponse {
                    failure: punch_hole_response::Failure::OFFLINE.into(),
                    ..Default::default()
                });
                send_tcp_msg(framed, cipher, &out).await?;
                return Ok(());
            }

            match tokio::time::timeout(Duration::from_secs(10), rx).await {
                Ok(Ok(reply)) => {
                    send_tcp_msg(framed, cipher, &reply).await?;
                }
                _ => {
                    state.pending_punches.lock().await.remove(&src);
                    let mut out = RendezvousMessage::new();
                    out.set_punch_hole_response(PunchHoleResponse {
                        failure: punch_hole_response::Failure::OFFLINE.into(),
                        ..Default::default()
                    });
                    send_tcp_msg(framed, cipher, &out).await?;
                }
            }
        }
        Some(rendezvous_message::Union::PunchHoleSent(phs)) => {
            let req_addr = AddrMangle::decode(&phs.socket_addr);
            let signed_pk = state
                .pending_punches
                .lock()
                .await
                .get(&req_addr)
                .map(|p| p.signed_id_pk.clone())
                .unwrap_or_default();
            let mut resp = RendezvousMessage::new();
            let mut phr = PunchHoleResponse {
                socket_addr: AddrMangle::encode(src).into(),
                pk: signed_pk.into(),
                relay_server: phs.relay_server,
                is_udp: false,
                upnp_port: phs.upnp_port,
                socket_addr_v6: phs.socket_addr_v6,
                webrtc_sdp_answer: phs.webrtc_sdp_answer,
                ..Default::default()
            };
            phr.set_nat_type(phs.nat_type.enum_value_or_default());
            resp.set_punch_hole_response(phr);
            state.resolve_pending(req_addr, resp).await;
        }
        Some(rendezvous_message::Union::LocalAddr(la)) => {
            let req_addr = AddrMangle::decode(&la.socket_addr);
            let signed_pk = state
                .pending_punches
                .lock()
                .await
                .get(&req_addr)
                .map(|p| p.signed_id_pk.clone())
                .unwrap_or_default();
            let mut resp = RendezvousMessage::new();
            let mut phr = PunchHoleResponse {
                socket_addr: la.local_addr,
                pk: signed_pk.into(),
                relay_server: la.relay_server,
                socket_addr_v6: la.socket_addr_v6,
                ..Default::default()
            };
            phr.set_is_local(true);
            resp.set_punch_hole_response(phr);
            state.resolve_pending(req_addr, resp).await;
        }
        Some(rendezvous_message::Union::RequestRelay(rr)) => {
            if !state.check_token(&rr.token) {
                state.metrics.rejected_auth.fetch_add(1, Ordering::Relaxed);
                let mut out = RendezvousMessage::new();
                out.set_relay_response(RelayResponse {
                    refuse_reason: "unauthorized: invalid access token".to_owned(),
                    ..Default::default()
                });
                send_tcp_msg(framed, cipher, &out).await?;
                return Ok(());
            }
            let target_rec = state.peers.lock().await.get(&rr.id).cloned();
            let Some(rec) = target_rec else {
                let mut out = RendezvousMessage::new();
                out.set_relay_response(RelayResponse {
                    refuse_reason: "Peer offline or missing".to_owned(),
                    ..Default::default()
                });
                send_tcp_msg(framed, cipher, &out).await?;
                return Ok(());
            };
            state.authorize_relay(&rr.uuid).await;
            let signed_pk = state.sign_id_pk(&rr.id, &rec.pk)?;
            let (tx, rx) = oneshot::channel();
            {
                state.pending_punches.lock().await.insert(
                    src,
                    PendingPunch {
                        target_id: rr.id.clone(),
                        signed_id_pk: signed_pk,
                        tx: Arc::new(Mutex::new(Some(tx))),
                        created_at: Instant::now(),
                    },
                );
            }
            let relay_srv = if rr.relay_server.is_empty() {
                state.advertised_relay.clone()
            } else {
                rr.relay_server.clone()
            };
            let mut forward = RendezvousMessage::new();
            forward.set_request_relay(RequestRelay {
                id: rr.id.clone(),
                uuid: rr.uuid.clone(),
                socket_addr: AddrMangle::encode(src).into(),
                relay_server: relay_srv,
                secure: rr.secure,
                ..Default::default()
            });
            if !state.forward_to_peer(&rr.id, &forward).await {
                state.pending_punches.lock().await.remove(&src);
                let mut out = RendezvousMessage::new();
                out.set_relay_response(RelayResponse {
                    refuse_reason: "Peer unreachable".to_owned(),
                    ..Default::default()
                });
                send_tcp_msg(framed, cipher, &out).await?;
                return Ok(());
            }
            if let Ok(Ok(reply)) = tokio::time::timeout(Duration::from_secs(10), rx).await {
                send_tcp_msg(framed, cipher, &reply).await?;
            }
        }
        Some(rendezvous_message::Union::RelayResponse(mut rr)) => {
            state.authorize_relay(&rr.uuid).await;
            let req_addr = AddrMangle::decode(&rr.socket_addr);
            let signed_pk = state
                .pending_punches
                .lock()
                .await
                .get(&req_addr)
                .map(|p| p.signed_id_pk.clone())
                .unwrap_or_default();
            if !signed_pk.is_empty() {
                rr.set_pk(signed_pk.into());
            }
            rr.socket_addr = AddrMangle::encode(src).into();
            let mut out = RendezvousMessage::new();
            out.set_relay_response(rr);
            state.resolve_pending(req_addr, out).await;
        }
        _ => {}
    }
    Ok(())
}
