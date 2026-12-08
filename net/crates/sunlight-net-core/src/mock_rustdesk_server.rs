use anyhow::Result;
use bytes::Bytes;
use futures::{SinkExt, StreamExt};
use protobuf::Message;
use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;
use sunlight_net_proto::crypto::{
    kx_version_for, EphemeralKeyPair, IdentityKeyPair, KxTranscript, StreamCipher,
    KX_PARAMS_DOMAIN, KX_VERSION_LATEST,
};
use sunlight_net_proto::rendezvous::{
    punch_hole_response, register_pk_response, rendezvous_message, FetchLocalAddr, IdPk,
    KeyExchange, KxParams, NatType as ProtoNatType, OnlineResponse, PunchHole, PunchHoleResponse,
    RegisterPeerResponse, RegisterPkResponse, RelayResponse, RendezvousMessage, TestNatResponse,
};
use sunlight_net_proto::{check_relay_uuid, AddrMangle, BytesCodec};
use tokio::io::AsyncWriteExt;
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::sync::{mpsc, watch, Mutex};
use tokio_util::codec::Framed;

#[derive(Clone)]
pub struct MockServerOptions {
    pub require_key: bool,
    pub same_intranet: bool,
    pub always_relay: bool,
    pub send_tcp_key_exchange: bool,
    pub required_token: Option<String>,
}

impl Default for MockServerOptions {
    fn default() -> Self {
        Self {
            require_key: true,
            same_intranet: false,
            always_relay: false,
            send_tcp_key_exchange: false,
            required_token: None,
        }
    }
}

#[derive(Clone)]
struct PeerEntry {
    uuid: Vec<u8>,
    pk: Vec<u8>,
    udp_addr: SocketAddr,
}

#[derive(Clone)]
struct MockState {
    keypair: IdentityKeyPair,
    require_key: bool,
    same_intranet: bool,
    always_relay: bool,
    send_tcp_key_exchange: bool,
    required_token: Option<String>,
    relay_addr_str: String,
    udp_sock: Arc<UdpSocket>,
    peers: Arc<Mutex<HashMap<String, PeerEntry>>>,
    tcp_punches: Arc<Mutex<HashMap<SocketAddr, mpsc::UnboundedSender<RendezvousMessage>>>>,
    relay_waiters: Arc<Mutex<HashMap<String, (TcpStream, Vec<u8>)>>>,
}

impl MockState {
    fn key_ok(&self, provided: &str) -> bool {
        !self.require_key || provided.trim() == self.keypair.public_b64
    }

    async fn sign_peer_pk(&self, id: &str) -> Vec<u8> {
        let pk = {
            let guard = self.peers.lock().await;
            guard.get(id).map(|p| p.pk.clone()).unwrap_or_default()
        };
        let id_pk = IdPk {
            id: id.to_owned(),
            pk: pk.into(),
            ..Default::default()
        };
        self.keypair
            .sign_attached(&id_pk.write_to_bytes().unwrap_or_default())
            .unwrap_or_default()
    }

    async fn send_to_requester(&self, req_addr: SocketAddr, msg: RendezvousMessage) {
        if let Some(tx) = self.tcp_punches.lock().await.get(&req_addr).cloned() {
            let _ = tx.send(msg);
        }
    }
}

pub struct MockRustDeskServer {
    pub rz_addr: SocketAddr,
    pub nat_addr: SocketAddr,
    pub relay_addr: SocketAddr,
    pub server_pk_b64: String,
    shutdown_tx: watch::Sender<bool>,
    tasks: Vec<tokio::task::JoinHandle<()>>,
}

impl MockRustDeskServer {
    pub async fn start(opts: MockServerOptions) -> Result<Self> {
        let mut matched = None;
        for _ in 0..32 {
            let Ok(tcp) = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await else {
                continue;
            };
            let addr = tcp.local_addr()?;
            if let Ok(udp) = UdpSocket::bind(addr).await {
                matched = Some((Arc::new(udp), tcp, addr));
                break;
            }
        }
        let (udp_sock, tcp_rz, rz_addr) = matched.ok_or_else(|| {
            anyhow::anyhow!("failed to bind matching UDP+TCP port for MockRustDeskServer")
        })?;
        let nat_listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let nat_addr = nat_listener.local_addr()?;
        let relay_listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let relay_addr = relay_listener.local_addr()?;

        let keypair = IdentityKeyPair::generate();
        let server_pk_b64 = keypair.public_b64.clone();
        let (shutdown_tx, mut shutdown_rx) = watch::channel(false);

        let state = MockState {
            keypair,
            require_key: opts.require_key,
            same_intranet: opts.same_intranet,
            always_relay: opts.always_relay,
            send_tcp_key_exchange: opts.send_tcp_key_exchange,
            required_token: opts.required_token,
            relay_addr_str: relay_addr.to_string(),
            udp_sock: udp_sock.clone(),
            peers: Arc::new(Mutex::new(HashMap::new())),
            tcp_punches: Arc::new(Mutex::new(HashMap::new())),
            relay_waiters: Arc::new(Mutex::new(HashMap::new())),
        };

        let mut tasks = Vec::new();

        // 1. UDP hbbs (RegisterPk / RegisterPeer only; drops UDP PunchHoleSent/LocalAddr like OSS hbbs)
        {
            let st = state.clone();
            let mut rx = shutdown_rx.clone();
            tasks.push(tokio::spawn(async move {
                let mut buf = [0u8; 64 * 1024];
                loop {
                    tokio::select! {
                        _ = rx.changed() => { if *rx.borrow() { break; } }
                        res = st.udp_sock.recv_from(&mut buf) => {
                            let Ok((n, src)) = res else { continue; };
                            let Ok(msg) = RendezvousMessage::parse_from_bytes(&buf[..n]) else { continue; };
                            match msg.union {
                                Some(rendezvous_message::Union::RegisterPeer(rp)) => {
                                    let need_pk = {
                                        let mut g = st.peers.lock().await;
                                        if let Some(e) = g.get_mut(&rp.id) {
                                            e.udp_addr = src;
                                            e.pk.is_empty()
                                        } else {
                                            true
                                        }
                                    };
                                    let mut out = RendezvousMessage::new();
                                    out.set_register_peer_response(RegisterPeerResponse { request_pk: need_pk, ..Default::default() });
                                    if let Ok(raw) = out.write_to_bytes() {
                                        let _ = st.udp_sock.send_to(&raw, src).await;
                                    }
                                }
                                Some(rendezvous_message::Union::RegisterPk(rpk)) => {
                                    let res = {
                                        let mut g = st.peers.lock().await;
                                        match g.get_mut(&rpk.id) {
                                            Some(existing) if existing.uuid != rpk.uuid => register_pk_response::Result::UUID_MISMATCH,
                                            _ => {
                                                g.insert(rpk.id.clone(), PeerEntry {
                                                    uuid: rpk.uuid.to_vec(),
                                                    pk: rpk.pk.to_vec(),
                                                    udp_addr: src,
                                                });
                                                register_pk_response::Result::OK
                                            }
                                        }
                                    };
                                    let mut out = RendezvousMessage::new();
                                    out.set_register_pk_response(RegisterPkResponse { result: res.into(), ..Default::default() });
                                    if let Ok(raw) = out.write_to_bytes() {
                                        let _ = st.udp_sock.send_to(&raw, src).await;
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                }
            }));
        }

        // 2. TCP hbbs (plaintext protobuf without KeyExchange)
        {
            let st = state.clone();
            let mut rx = shutdown_rx.clone();
            tasks.push(tokio::spawn(async move {
                loop {
                    tokio::select! {
                        _ = rx.changed() => { if *rx.borrow() { break; } }
                        res = tcp_rz.accept() => {
                            let Ok((stream, src)) = res else { continue; };
                            let st_c = st.clone();
                            tokio::spawn(async move {
                                if let Err(e) = handle_hbbs_tcp(st_c, stream, src).await {
                                    eprintln!("[mock hbbs tcp err from {src}]: {e:#}");
                                }
                            });
                        }
                    }
                }
            }));
        }

        // 3. TCP NAT test port
        {
            let st = state.clone();
            let mut rx = shutdown_rx.clone();
            tasks.push(tokio::spawn(async move {
                loop {
                    tokio::select! {
                        _ = rx.changed() => { if *rx.borrow() { break; } }
                        res = nat_listener.accept() => {
                            let Ok((stream, src)) = res else { continue; };
                            let st_nat = st.clone();
                            tokio::spawn(async move {
                                let mut framed = Framed::new(stream, BytesCodec::new());
                                if let Some(Ok(bytes)) = framed.next().await {
                                    if let Ok(msg) = RendezvousMessage::parse_from_bytes(&bytes) {
                                        match msg.union {
                                            Some(rendezvous_message::Union::TestNatRequest(_)) => {
                                                let mut out = RendezvousMessage::new();
                                                out.set_test_nat_response(TestNatResponse { port: src.port() as i32, ..Default::default() });
                                                if let Ok(raw) = out.write_to_bytes() {
                                                    let _ = framed.send(Bytes::from(raw)).await;
                                                }
                                            }
                                            Some(rendezvous_message::Union::OnlineRequest(req)) => {
                                                let g = st_nat.peers.lock().await;
                                                let mut states = vec![0u8; (req.peers.len() + 7) / 8];
                                                for (i, pid) in req.peers.iter().enumerate() {
                                                    if g.contains_key(pid) {
                                                        states[i / 8] |= 0x80 >> (i % 8);
                                                    }
                                                }
                                                let mut out = RendezvousMessage::new();
                                                out.set_online_response(OnlineResponse {
                                                    states: states.into(),
                                                    ..Default::default()
                                                });
                                                if let Ok(raw) = out.write_to_bytes() {
                                                    let _ = framed.send(Bytes::from(raw)).await;
                                                }
                                            }
                                            _ => {}
                                        }
                                    }
                                }
                            });
                        }
                    }
                }
            }));
        }

        // 4. TCP hbbr relay
        {
            let st = state.clone();
            tasks.push(tokio::spawn(async move {
                loop {
                    tokio::select! {
                        _ = shutdown_rx.changed() => { if *shutdown_rx.borrow() { break; } }
                        res = relay_listener.accept() => {
                            let Ok((stream, _src)) = res else { continue; };
                            let st_c = st.clone();
                            tokio::spawn(async move {
                                let _ = handle_hbbr_conn(st_c, stream).await;
                            });
                        }
                    }
                }
            }));
        }

        Ok(Self {
            rz_addr,
            nat_addr,
            relay_addr,
            server_pk_b64,
            shutdown_tx,
            tasks,
        })
    }

    pub async fn shutdown(self) {
        let _ = self.shutdown_tx.send(true);
        for t in self.tasks {
            t.abort();
        }
    }
}

async fn send_hbbs_msg(
    framed: &mut Framed<TcpStream, BytesCodec>,
    cipher: &mut Option<StreamCipher>,
    msg: &RendezvousMessage,
) -> Result<()> {
    let raw = msg.write_to_bytes()?;
    let out = if let Some(c) = cipher.as_mut() {
        c.encrypt(&raw)?
    } else {
        raw
    };
    framed.send(Bytes::from(out)).await?;
    Ok(())
}

async fn handle_hbbs_tcp(state: MockState, stream: TcpStream, src: SocketAddr) -> Result<()> {
    let mut framed = Framed::new(stream, BytesCodec::new());
    let mut cipher: Option<StreamCipher> = None;

    let mut advertised = 0u32;
    let mut eph_opt = None;
    if state.send_tcp_key_exchange {
        let eph = EphemeralKeyPair::generate();
        let signed_pk = state.keypair.sign_attached(&eph.public)?;
        advertised = KX_VERSION_LATEST;
        let params = KxParams {
            pk: eph.public.to_vec().into(),
            version: advertised,
            ..Default::default()
        };
        let mut params_payload = Vec::from(KX_PARAMS_DOMAIN);
        params_payload.extend_from_slice(&params.write_to_bytes()?);
        let signed_params = state.keypair.sign_attached(&params_payload)?;
        let mut kx = RendezvousMessage::new();
        kx.set_key_exchange(KeyExchange {
            keys: vec![signed_pk.into()],
            version: advertised,
            signed_params: signed_params.into(),
            ..Default::default()
        });
        framed.send(Bytes::from(kx.write_to_bytes()?)).await?;
        eph_opt = Some(eph);
    }

    let first_frame = framed
        .next()
        .await
        .ok_or_else(|| anyhow::anyhow!("EOF"))??;
    let first_msg = RendezvousMessage::parse_from_bytes(&first_frame)?;
    let msg = if let (Some(eph), Some(rendezvous_message::Union::KeyExchange(client_kx))) =
        (eph_opt.as_ref(), first_msg.union.clone())
    {
        if client_kx.keys.len() != 2 {
            anyhow::bail!("invalid client KeyExchange");
        }
        let sym_vec = eph.open_zero_nonce(&client_kx.keys[0], &client_kx.keys[1])?;
        let sym: [u8; 32] = sym_vec.try_into().map_err(|_| anyhow::anyhow!("bad sym len"))?;
        let picked = kx_version_for(advertised);
        let transcript = KxTranscript {
            initiator_pk: &client_kx.keys[0],
            responder_pk: &eph.public,
            advertised,
            picked,
        };
        cipher = Some(StreamCipher::from_negotiated(sym, false, &transcript)?);
        let mut enc_frame = framed
            .next()
            .await
            .ok_or_else(|| anyhow::anyhow!("EOF after KX"))??;
        if let Some(c) = cipher.as_mut() {
            c.decrypt(&mut enc_frame)?;
        }
        RendezvousMessage::parse_from_bytes(&enc_frame)?
    } else {
        first_msg
    };

    match msg.union {
        Some(rendezvous_message::Union::TestNatRequest(_)) => {
            let mut out = RendezvousMessage::new();
            out.set_test_nat_response(TestNatResponse {
                port: src.port() as i32,
                ..Default::default()
            });
            send_hbbs_msg(&mut framed, &mut cipher, &out).await?;
        }
        Some(rendezvous_message::Union::PunchHoleRequest(ph)) => {
            if !state.key_ok(&ph.licence_key) {
                let mut out = RendezvousMessage::new();
                out.set_punch_hole_response(PunchHoleResponse {
                    failure: punch_hole_response::Failure::LICENSE_MISMATCH.into(),
                    ..Default::default()
                });
                send_hbbs_msg(&mut framed, &mut cipher, &out).await?;
                return Ok(());
            }
            if let Some(expected_tok) = state.required_token.as_deref() {
                if ph.token.trim() != expected_tok {
                    let mut out = RendezvousMessage::new();
                    out.set_punch_hole_response(PunchHoleResponse {
                        other_failure: "Not login".to_owned(),
                        ..Default::default()
                    });
                    send_hbbs_msg(&mut framed, &mut cipher, &out).await?;
                    return Ok(());
                }
            }
            let Some(peer) = state.peers.lock().await.get(&ph.id).cloned() else {
                let mut out = RendezvousMessage::new();
                out.set_punch_hole_response(PunchHoleResponse {
                    failure: punch_hole_response::Failure::ID_NOT_EXIST.into(),
                    ..Default::default()
                });
                send_hbbs_msg(&mut framed, &mut cipher, &out).await?;
                return Ok(());
            };
            let (tx, mut rx) = mpsc::unbounded_channel();
            state.tcp_punches.lock().await.insert(src, tx);

            let mut fwd = RendezvousMessage::new();
            let mangled_src = AddrMangle::encode(src);
            if state.same_intranet {
                fwd.set_fetch_local_addr(FetchLocalAddr {
                    socket_addr: mangled_src.into(),
                    relay_server: state.relay_addr_str.clone(),
                    ..Default::default()
                });
            } else {
                fwd.set_punch_hole(PunchHole {
                    socket_addr: mangled_src.into(),
                    relay_server: state.relay_addr_str.clone(),
                    nat_type: if state.always_relay {
                        ProtoNatType::SYMMETRIC.into()
                    } else {
                        ph.nat_type
                    },
                    force_relay: state.always_relay || ph.force_relay,
                    ..Default::default()
                });
            }
            let _ = state
                .udp_sock
                .send_to(&fwd.write_to_bytes()?, peer.udp_addr)
                .await;

            if let Ok(Some(reply)) = tokio::time::timeout(Duration::from_secs(10), rx.recv()).await {
                send_hbbs_msg(&mut framed, &mut cipher, &reply).await?;
            }
            state.tcp_punches.lock().await.remove(&src);
        }
        Some(rendezvous_message::Union::PunchHoleSent(phs)) => {
            let req_addr = AddrMangle::decode(&phs.socket_addr);
            let pk = state.sign_peer_pk(&phs.id).await;
            let mut out = RendezvousMessage::new();
            let mut phr = PunchHoleResponse {
                socket_addr: AddrMangle::encode(src).into(),
                pk: pk.into(),
                relay_server: phs.relay_server,
                ..Default::default()
            };
            phr.set_nat_type(phs.nat_type.enum_value_or_default());
            out.set_punch_hole_response(phr);
            state.send_to_requester(req_addr, out).await;
        }
        Some(rendezvous_message::Union::LocalAddr(la)) => {
            let req_addr = AddrMangle::decode(&la.socket_addr);
            let pk = state.sign_peer_pk(&la.id).await;
            let mut out = RendezvousMessage::new();
            let mut phr = PunchHoleResponse {
                socket_addr: la.local_addr,
                pk: pk.into(),
                relay_server: la.relay_server,
                ..Default::default()
            };
            phr.set_is_local(true);
            out.set_punch_hole_response(phr);
            state.send_to_requester(req_addr, out).await;
        }
        Some(rendezvous_message::Union::RequestRelay(mut rr)) => {
            if !state.key_ok(&rr.licence_key) || !check_relay_uuid(&rr.uuid) {
                return Ok(());
            }
            if let Some(expected_tok) = state.required_token.as_deref() {
                if rr.token.trim() != expected_tok {
                    let mut out = RendezvousMessage::new();
                    out.set_relay_response(RelayResponse {
                        refuse_reason: "Not login".to_owned(),
                        ..Default::default()
                    });
                    send_hbbs_msg(&mut framed, &mut cipher, &out).await?;
                    return Ok(());
                }
            }
            let Some(peer) = state.peers.lock().await.get(&rr.id).cloned() else {
                return Ok(());
            };
            let (tx, mut rx) = mpsc::unbounded_channel();
            state.tcp_punches.lock().await.insert(src, tx);
            rr.socket_addr = AddrMangle::encode(src).into();
            rr.licence_key.clear();
            let mut fwd = RendezvousMessage::new();
            fwd.set_request_relay(rr);
            let _ = state
                .udp_sock
                .send_to(&fwd.write_to_bytes()?, peer.udp_addr)
                .await;
            if let Ok(Some(reply)) = tokio::time::timeout(Duration::from_secs(10), rx.recv()).await {
                send_hbbs_msg(&mut framed, &mut cipher, &reply).await?;
            }
            state.tcp_punches.lock().await.remove(&src);
        }
        Some(rendezvous_message::Union::RelayResponse(mut rr)) => {
            let req_addr = AddrMangle::decode(&rr.socket_addr);
            rr.socket_addr.clear();
            let id = match &rr.union {
                Some(sunlight_net_proto::rendezvous::relay_response::Union::Id(id)) => id.clone(),
                _ => String::new(),
            };
            if !id.is_empty() {
                let pk = state.sign_peer_pk(&id).await;
                rr.set_pk(pk.into());
            }
            let mut out = RendezvousMessage::new();
            out.set_relay_response(rr);
            state.send_to_requester(req_addr, out).await;
        }
        _ => {}
    }
    let _ = IpAddr::V4(Ipv4Addr::LOCALHOST);
    Ok(())
}

async fn handle_hbbr_conn(state: MockState, stream: TcpStream) -> Result<()> {
    let mut framed = Framed::new(stream, BytesCodec::new());
    let first = framed
        .next()
        .await
        .ok_or_else(|| anyhow::anyhow!("hbbr EOF"))??;
    let msg = RendezvousMessage::parse_from_bytes(&first)?;
    let Some(rendezvous_message::Union::RequestRelay(rr)) = msg.union else {
        anyhow::bail!("expected RequestRelay");
    };
    if !state.key_ok(&rr.licence_key) || !check_relay_uuid(&rr.uuid) {
        anyhow::bail!("unauthorized or invalid relay request");
    }
    let parts = framed.into_parts();
    let mut stream = parts.io;
    let leftover = parts.read_buf.to_vec();

    let partner = state.relay_waiters.lock().await.remove(&rr.uuid);
    if let Some((mut other, other_leftover)) = partner {
        if !other_leftover.is_empty() {
            stream.write_all(&other_leftover).await?;
        }
        if !leftover.is_empty() {
            other.write_all(&leftover).await?;
        }
        let _ = tokio::io::copy_bidirectional(&mut stream, &mut other).await;
    } else {
        state
            .relay_waiters
            .lock()
            .await
            .insert(rr.uuid, (stream, leftover));
    }
    Ok(())
}
