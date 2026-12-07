use crate::config::{TransportMode, TunnelStats};
use anyhow::{anyhow, bail, Result};
use bytes::Bytes;
use futures::{SinkExt, StreamExt};
use kcp::Kcp;
use protobuf::Message;
use std::collections::{HashMap, VecDeque};
use std::io;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use sunlight_net_proto::peer_handshake::{peer_handshake_message, PeerHandshakeMessage, PublicKey, SignedId};
use sunlight_net_proto::rendezvous::IdPk;
use sunlight_net_proto::{
    kx_version_for, random_symmetric_key, BytesCodec, DatagramCipher, EphemeralKeyPair,
    IdentityKeyPair, KxTranscript, ServiceKind, StreamCipher, TunnelFrame, UdpChannel,
    UdpPacketHeader, UdpPacketType, KX_VERSION_LATEST,
};
use tokio::net::{TcpStream, UdpSocket};
use tokio::sync::{mpsc, Mutex};
use tokio_util::codec::Framed;
use tracing::debug;

const KCP_CONV: u32 = 0x5355_4E4C; // "SUNL"
const RELAY_VIDEO_QUEUE_CAP: usize = 64;
const UDP_DATA_QUEUE_CAP: usize = 2048;
const TCP_CHANNEL_CAP: usize = 256;

#[inline]
fn now_ms_u32(start: Instant) -> u32 {
    start.elapsed().as_millis() as u32
}

#[inline]
fn now_unix_us() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_micros() as u64
}

pub enum IncomingEvent {
    TcpOpen {
        stream_id: u32,
        service: ServiceKind,
        tx_to_peer: mpsc::Sender<Bytes>,
        rx_from_peer: mpsc::Receiver<Bytes>,
    },
}

struct SharedStats {
    mode: TransportMode,
    rtt_ms: AtomicU32,
    tx_bytes: AtomicU64,
    rx_bytes: AtomicU64,
    udp_video_packets: AtomicU64,
    udp_audio_packets: AtomicU64,
    udp_control_packets: AtomicU64,
    dropped_video_packets: AtomicU64,
    closed: AtomicBool,
}

impl SharedStats {
    fn new(mode: TransportMode) -> Arc<Self> {
        Arc::new(Self {
            mode,
            rtt_ms: AtomicU32::new(0),
            tx_bytes: AtomicU64::new(0),
            rx_bytes: AtomicU64::new(0),
            udp_video_packets: AtomicU64::new(0),
            udp_audio_packets: AtomicU64::new(0),
            udp_control_packets: AtomicU64::new(0),
            dropped_video_packets: AtomicU64::new(0),
            closed: AtomicBool::new(false),
        })
    }

    fn snapshot(&self, tunnel_id: u64) -> TunnelStats {
        TunnelStats {
            tunnel_id,
            transport_mode: self.mode,
            rtt_ms: self.rtt_ms.load(Ordering::Relaxed),
            tx_bytes: self.tx_bytes.load(Ordering::Relaxed),
            rx_bytes: self.rx_bytes.load(Ordering::Relaxed),
            udp_video_packets: self.udp_video_packets.load(Ordering::Relaxed),
            udp_audio_packets: self.udp_audio_packets.load(Ordering::Relaxed),
            udp_control_packets: self.udp_control_packets.load(Ordering::Relaxed),
            dropped_video_packets: self.dropped_video_packets.load(Ordering::Relaxed),
            closed: self.closed.load(Ordering::Relaxed),
        }
    }
}

enum OutboundCmd {
    OpenTcp {
        stream_id: u32,
        service: ServiceKind,
        rx_from_local: mpsc::Receiver<Bytes>,
        tx_to_local: mpsc::Sender<Bytes>,
    },
    UdpCtrlOrAudio {
        channel: UdpChannel,
        payload: Bytes,
    },
    Close,
}

#[derive(Clone)]
pub struct PeerSessionHandle {
    ctrl_tx: mpsc::Sender<OutboundCmd>,
    video_tx: mpsc::Sender<Bytes>,
    next_stream_id: Arc<AtomicU32>,
    stats: Arc<SharedStats>,
}

impl PeerSessionHandle {
    pub fn mode(&self) -> TransportMode {
        self.stats.mode
    }

    pub fn stats(&self, tunnel_id: u64) -> TunnelStats {
        self.stats.snapshot(tunnel_id)
    }

    pub fn is_closed(&self) -> bool {
        self.stats.closed.load(Ordering::Relaxed)
    }

    pub async fn open_tcp_stream(
        &self,
        service: ServiceKind,
    ) -> Result<(mpsc::Sender<Bytes>, mpsc::Receiver<Bytes>)> {
        let stream_id = self.next_stream_id.fetch_add(1, Ordering::Relaxed);
        let (tx_from_local, rx_from_local) = mpsc::channel(TCP_CHANNEL_CAP);
        let (tx_to_local, rx_to_local) = mpsc::channel(TCP_CHANNEL_CAP);
        self.ctrl_tx
            .send(OutboundCmd::OpenTcp {
                stream_id,
                service,
                rx_from_local,
                tx_to_local,
            })
            .await
            .map_err(|_| anyhow!("peer session closed"))?;
        Ok((tx_from_local, rx_to_local))
    }

    pub fn try_send_udp(&self, channel: UdpChannel, payload: Bytes) {
        if matches!(channel, UdpChannel::Video) {
            if self.video_tx.try_send(payload).is_err() {
                self.stats
                    .dropped_video_packets
                    .fetch_add(1, Ordering::Relaxed);
            }
        } else {
            let _ = self
                .ctrl_tx
                .try_send(OutboundCmd::UdpCtrlOrAudio { channel, payload });
        }
    }

    pub async fn close(&self) {
        self.stats.closed.store(true, Ordering::Relaxed);
        let _ = self.ctrl_tx.send(OutboundCmd::Close).await;
    }
}

pub struct PeerSessionRunner {
    pub handle: PeerSessionHandle,
    pub incoming_rx: mpsc::Receiver<IncomingEvent>,
    pub udp_rx: mpsc::Receiver<(UdpChannel, Bytes)>,
}

fn verify_signed_id(
    signed_id: &SignedId,
    expected_peer_id: Option<&str>,
    expected_peer_pk: Option<&[u8]>,
) -> Result<([u8; 32], u32)> {
    let raw_id_pk = if let Some(pk) = expected_peer_pk {
        IdentityKeyPair::verify_attached(&signed_id.id, pk)?
    } else if signed_id.id.len() > 64 {
        // Without a trusted PK (e.g. direct IP), strip 64-byte signature prefix as RustDesk does
        signed_id.id[64..].to_vec()
    } else {
        bail!("SignedId shorter than 64 bytes");
    };
    let id_pk = IdPk::parse_from_bytes(&raw_id_pk)?;
    if let Some(expected_id) = expected_peer_id {
        if !expected_id.is_empty() && id_pk.id != expected_id {
            bail!(
                "SignedId peer ID mismatch: expected {expected_id}, got {}",
                id_pk.id
            );
        }
    }
    if id_pk.pk.len() != 32 {
        bail!("invalid ephemeral pk length in SignedId: {}", id_pk.pk.len());
    }
    let mut eph_pk = [0u8; 32];
    eph_pk.copy_from_slice(&id_pk.pk);
    Ok((eph_pk, id_pk.kx_version))
}

fn build_signed_id_msg(identity: &IdentityKeyPair, peer_id: &str, eph_pk: &[u8; 32]) -> Result<Vec<u8>> {
    let id_pk = IdPk {
        id: peer_id.to_owned(),
        pk: eph_pk.to_vec().into(),
        kx_version: KX_VERSION_LATEST,
        ..Default::default()
    };
    let signed = identity.sign_attached(&id_pk.write_to_bytes()?)?;
    let mut msg = PeerHandshakeMessage::new();
    msg.set_signed_id(SignedId {
        id: signed.into(),
        ..Default::default()
    });
    Ok(msg.write_to_bytes()?)
}

fn build_public_key_msg(
    host_eph_pk: &[u8; 32],
    advertised_kx: u32,
) -> Result<(Vec<u8>, [u8; 32], [u8; 32], u32)> {
    let client_eph = EphemeralKeyPair::generate();
    let sym = random_symmetric_key();
    let sealed = client_eph.seal_zero_nonce(host_eph_pk, &sym)?;
    let picked = kx_version_for(advertised_kx);
    let mut msg = PeerHandshakeMessage::new();
    msg.set_public_key(PublicKey {
        asymmetric_value: client_eph.public.to_vec().into(),
        symmetric_value: sealed.into(),
        kx_version: picked,
        ..Default::default()
    });
    Ok((msg.write_to_bytes()?, client_eph.public, sym, picked))
}

// ============================================================================
// 1. Dual-Plane UDP Session (Raw AEAD UDP for Video/Audio/ENet + KCP for TCP)
// ============================================================================

#[derive(Clone, Default)]
struct KcpOutputBuffer(Arc<std::sync::Mutex<VecDeque<Vec<u8>>>>);

impl io::Write for KcpOutputBuffer {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().push_back(buf.to_vec());
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub async fn start_dual_plane_udp_host(
    udp_sock: Arc<UdpSocket>,
    peer_addr: SocketAddr,
    identity: IdentityKeyPair,
    host_id: String,
    mode: TransportMode,
    init_packet: Option<Vec<u8>>,
) -> Result<PeerSessionRunner> {
    let host_eph = EphemeralKeyPair::generate();
    let signed_id_bytes = build_signed_id_msg(&identity, &host_id, &host_eph.public)?;
    let mut init_wire = Vec::new();
    UdpPacketHeader {
        pkt_type: UdpPacketType::HandshakeInit,
        seq: 1,
    }
    .encode_into(&mut init_wire, &signed_id_bytes);

    let mut recv_buf = [0u8; 4096];
    let mut pending_init = init_packet;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(8);

    let cipher = loop {
        let _ = udp_sock.send_to(&init_wire, peer_addr).await;

        let pkt_bytes = if let Some(p) = pending_init.take() {
            p
        } else {
            let now = tokio::time::Instant::now();
            if now >= deadline {
                bail!("DualPlane UDP host handshake timed out");
            }
            match tokio::time::timeout(
                Duration::from_millis(120).min(deadline - now),
                udp_sock.recv_from(&mut recv_buf),
            )
            .await
            {
                Ok(Ok((n, src))) if src == peer_addr => recv_buf[..n].to_vec(),
                _ => continue,
            }
        };

        let Ok((hdr, payload)) = UdpPacketHeader::parse(&pkt_bytes) else {
            continue;
        };
        if hdr.pkt_type != UdpPacketType::HandshakeAck {
            continue;
        }
        let Ok(msg) = PeerHandshakeMessage::parse_from_bytes(payload) else {
            continue;
        };
        if let Some(peer_handshake_message::Union::PublicKey(pk)) = msg.union {
            let sym_bytes = host_eph.open_zero_nonce(&pk.asymmetric_value, &pk.symmetric_value)?;
            if sym_bytes.len() != 32 {
                bail!("invalid symmetric key length in UDP HandshakeAck");
            }
            let mut sym = [0u8; 32];
            sym.copy_from_slice(&sym_bytes);
            let transcript = KxTranscript {
                initiator_pk: &pk.asymmetric_value,
                responder_pk: &host_eph.public,
                advertised: KX_VERSION_LATEST,
                picked: pk.kx_version.min(KX_VERSION_LATEST),
            };
            break DatagramCipher::new(sym, false, &transcript)?;
        }
    };

    debug!("DualPlane UDP host handshake completed with {peer_addr}");
    Ok(spawn_dual_plane_loop(udp_sock, peer_addr, cipher, mode, false))
}

pub async fn start_dual_plane_udp_client(
    udp_sock: Arc<UdpSocket>,
    peer_addr: SocketAddr,
    expected_peer_id: &str,
    expected_peer_pk: Option<&[u8]>,
    mode: TransportMode,
) -> Result<PeerSessionRunner> {
    let mut recv_buf = [0u8; 4096];
    let deadline = tokio::time::Instant::now() + Duration::from_secs(8);

    // Send a small probe so host's UDP listener sees our first Sunlight packet if punch_udp exited early
    let mut probe = Vec::new();
    UdpPacketHeader {
        pkt_type: UdpPacketType::KeepalivePing,
        seq: 0,
    }
    .encode_into(&mut probe, &0u64.to_le_bytes());

    let (cipher, ack_wire) = loop {
        let _ = udp_sock.send_to(&probe, peer_addr).await;
        let now = tokio::time::Instant::now();
        if now >= deadline {
            bail!("DualPlane UDP client handshake timed out");
        }
        let Ok(Ok((n, src))) = tokio::time::timeout(
            Duration::from_millis(120).min(deadline - now),
            udp_sock.recv_from(&mut recv_buf),
        )
        .await
        else {
            continue;
        };
        if src != peer_addr {
            continue;
        }
        let Ok((hdr, payload)) = UdpPacketHeader::parse(&recv_buf[..n]) else {
            continue;
        };
        if hdr.pkt_type != UdpPacketType::HandshakeInit {
            continue;
        }
        let msg = PeerHandshakeMessage::parse_from_bytes(payload)?;
        let Some(peer_handshake_message::Union::SignedId(sid)) = msg.union else {
            continue;
        };
        let (host_eph_pk, advertised) =
            verify_signed_id(&sid, Some(expected_peer_id), expected_peer_pk)?;
        let (pk_bytes, client_eph_pk, sym, picked) =
            build_public_key_msg(&host_eph_pk, advertised)?;
        let transcript = KxTranscript {
            initiator_pk: &client_eph_pk,
            responder_pk: &host_eph_pk,
            advertised,
            picked,
        };
        let cipher = DatagramCipher::new(sym, true, &transcript)?;
        let mut ack_wire = Vec::new();
        UdpPacketHeader {
            pkt_type: UdpPacketType::HandshakeAck,
            seq: 1,
        }
        .encode_into(&mut ack_wire, &pk_bytes);
        break (cipher, ack_wire);
    };

    // Send HandshakeAck a couple times in case one UDP packet drops
    for _ in 0..3 {
        let _ = udp_sock.send_to(&ack_wire, peer_addr).await;
    }
    debug!("DualPlane UDP client handshake completed with {peer_addr}");
    Ok(spawn_dual_plane_loop(udp_sock, peer_addr, cipher, mode, true))
}

fn spawn_dual_plane_loop(
    udp_sock: Arc<UdpSocket>,
    peer_addr: SocketAddr,
    mut cipher: DatagramCipher,
    mode: TransportMode,
    is_client: bool,
) -> PeerSessionRunner {
    let stats = SharedStats::new(mode);
    let (ctrl_tx, mut ctrl_rx) = mpsc::channel::<OutboundCmd>(512);
    let (video_tx, mut video_rx) = mpsc::channel::<Bytes>(1024);
    let (incoming_tx, incoming_rx) = mpsc::channel::<IncomingEvent>(64);
    let (udp_tx, udp_rx) = mpsc::channel::<(UdpChannel, Bytes)>(UDP_DATA_QUEUE_CAP);

    let next_id_init = if is_client { 1 } else { 2 };
    let handle = PeerSessionHandle {
        ctrl_tx,
        video_tx,
        next_stream_id: Arc::new(AtomicU32::new(next_id_init)),
        stats: stats.clone(),
    };

    tokio::spawn(async move {
        let start = Instant::now();
        let kcp_out_queue = KcpOutputBuffer::default();
        let mut kcp = Kcp::new(KCP_CONV, kcp_out_queue.clone());
        kcp.set_nodelay(true, 10, 2, true);
        kcp.set_wndsize(512, 512);
        let _ = kcp.set_mtu(1280);

        let (mux_tx, mut mux_rx) = mpsc::channel::<TunnelFrame>(512);
        let tcp_streams: Arc<Mutex<HashMap<u32, mpsc::Sender<Bytes>>>> =
            Arc::new(Mutex::new(HashMap::new()));

        let mut kcp_tick = tokio::time::interval(Duration::from_millis(10));
        let mut keepalive_tick = tokio::time::interval(Duration::from_secs(5));
        let mut recv_buf = vec![0u8; 64 * 1024];
        let mut kcp_recv_buf = vec![0u8; 256 * 1024];
        let mut last_rx = Instant::now();

        loop {
            // Flush any queued KCP segments produced by kcp.send / kcp.update / kcp.input
            loop {
                let seg_opt = kcp_out_queue.0.lock().unwrap().pop_front();
                let Some(seg) = seg_opt else {
                    break;
                };
                if let Ok((seq, ct)) =
                    cipher.encrypt_datagram(UdpPacketType::ReliableMux as u8, &seg)
                {
                    let mut wire = Vec::new();
                    UdpPacketHeader {
                        pkt_type: UdpPacketType::ReliableMux,
                        seq,
                    }
                    .encode_into(&mut wire, &ct);
                    if let Ok(n) = udp_sock.send_to(&wire, peer_addr).await {
                        stats.tx_bytes.fetch_add(n as u64, Ordering::Relaxed);
                    }
                }
            }

            tokio::select! {
                biased;
                _ = kcp_tick.tick() => {
                    let _ = kcp.update(now_ms_u32(start));
                    if kcp.wait_snd() > 0 {
                        let _ = kcp.flush();
                    }
                    if last_rx.elapsed() > Duration::from_secs(30) {
                        debug!("DualPlane UDP idle timeout with {peer_addr}");
                        break;
                    }
                }
                cmd = ctrl_rx.recv() => {
                    match cmd {
                        Some(OutboundCmd::OpenTcp { stream_id, service, mut rx_from_local, tx_to_local }) => {
                            tcp_streams.lock().await.insert(stream_id, tx_to_local);
                            if let Err(e) = kcp.send(&TunnelFrame::TcpOpen { stream_id, service }.encode()) {
                                debug!("kcp send TcpOpen error: {e}");
                                break;
                            }
                            let _ = kcp.flush();
                            let mux_tx_c = mux_tx.clone();
                            let streams_c = tcp_streams.clone();
                            tokio::spawn(async move {
                                while let Some(chunk) = rx_from_local.recv().await {
                                    if !chunk.is_empty()
                                        && mux_tx_c
                                            .send(TunnelFrame::TcpData { stream_id, payload: chunk })
                                            .await
                                            .is_err()
                                    {
                                        streams_c.lock().await.remove(&stream_id);
                                        return;
                                    }
                                }
                                // Signal write half-close (EOF) while keeping receive half open for response data
                                let _ = mux_tx_c
                                    .send(TunnelFrame::TcpData {
                                        stream_id,
                                        payload: Bytes::new(),
                                    })
                                    .await;
                            });
                        }
                        Some(OutboundCmd::UdpCtrlOrAudio { channel, payload }) => {
                            let pkt_type = match channel {
                                UdpChannel::Control => {
                                    stats.udp_control_packets.fetch_add(1, Ordering::Relaxed);
                                    UdpPacketType::UdpControl
                                }
                                UdpChannel::Audio => {
                                    stats.udp_audio_packets.fetch_add(1, Ordering::Relaxed);
                                    UdpPacketType::UdpAudio
                                }
                                UdpChannel::Video => UdpPacketType::UdpVideo,
                            };
                            if let Ok((seq, ct)) = cipher.encrypt_datagram(pkt_type as u8, &payload) {
                                let mut wire = Vec::new();
                                UdpPacketHeader { pkt_type, seq }.encode_into(&mut wire, &ct);
                                if let Ok(n) = udp_sock.send_to(&wire, peer_addr).await {
                                    stats.tx_bytes.fetch_add(n as u64, Ordering::Relaxed);
                                }
                            }
                        }
                        Some(OutboundCmd::Close) | None => break,
                    }
                }
                Some(frame) = mux_rx.recv(), if kcp.wait_snd() < 384 => {
                    let encoded = frame.encode();
                    if let Err(e) = kcp.send(&encoded) {
                        debug!("kcp send frame error: {e}");
                        break;
                    }
                    let _ = kcp.flush();
                }
                Some(payload) = video_rx.recv() => {
                    stats.udp_video_packets.fetch_add(1, Ordering::Relaxed);
                    if let Ok((seq, ct)) = cipher.encrypt_datagram(UdpPacketType::UdpVideo as u8, &payload) {
                        let mut wire = Vec::new();
                        UdpPacketHeader { pkt_type: UdpPacketType::UdpVideo, seq }.encode_into(&mut wire, &ct);
                        if let Ok(n) = udp_sock.send_to(&wire, peer_addr).await {
                            stats.tx_bytes.fetch_add(n as u64, Ordering::Relaxed);
                        }
                    }
                }
                _ = keepalive_tick.tick() => {
                    let ts = now_unix_us().to_le_bytes();
                    if let Ok((seq, ct)) = cipher.encrypt_datagram(UdpPacketType::KeepalivePing as u8, &ts) {
                        let mut wire = Vec::new();
                        UdpPacketHeader { pkt_type: UdpPacketType::KeepalivePing, seq }.encode_into(&mut wire, &ct);
                        let _ = udp_sock.send_to(&wire, peer_addr).await;
                    }
                }
                recv_res = udp_sock.recv_from(&mut recv_buf) => {
                    let Ok((n, src)) = recv_res else {
                        continue;
                    };
                    if src != peer_addr {
                        continue;
                    }
                    last_rx = Instant::now();
                    stats.rx_bytes.fetch_add(n as u64, Ordering::Relaxed);
                    let Ok((hdr, ct)) = UdpPacketHeader::parse(&recv_buf[..n]) else {
                        continue;
                    };
                    if matches!(hdr.pkt_type, UdpPacketType::HandshakeInit | UdpPacketType::HandshakeAck) {
                        continue;
                    }
                    let Ok(plain) = cipher.decrypt_datagram(hdr.pkt_type as u8, hdr.seq, ct) else {
                        continue;
                    };
                    match hdr.pkt_type {
                        UdpPacketType::ReliableMux => {
                            let _ = kcp.input(&plain);
                            loop {
                                match kcp.peeksize() {
                                    Ok(sz) if sz > 0 => {
                                        if sz > kcp_recv_buf.len() {
                                            kcp_recv_buf.resize(sz, 0);
                                        }
                                        if let Ok(read_n) = kcp.recv(&mut kcp_recv_buf[..sz]) {
                                            if let Ok(frame) = TunnelFrame::decode(Bytes::copy_from_slice(&kcp_recv_buf[..read_n])) {
                                                dispatch_tcp_frame(frame, &tcp_streams, &incoming_tx, &mux_tx).await;
                                            }
                                        } else {
                                            break;
                                        }
                                    }
                                    _ => break,
                                }
                            }
                        }
                        UdpPacketType::UdpControl => {
                            stats.udp_control_packets.fetch_add(1, Ordering::Relaxed);
                            let _ = udp_tx.try_send((UdpChannel::Control, Bytes::from(plain)));
                        }
                        UdpPacketType::UdpVideo => {
                            stats.udp_video_packets.fetch_add(1, Ordering::Relaxed);
                            if udp_tx.try_send((UdpChannel::Video, Bytes::from(plain))).is_err() {
                                stats.dropped_video_packets.fetch_add(1, Ordering::Relaxed);
                            }
                        }
                        UdpPacketType::UdpAudio => {
                            stats.udp_audio_packets.fetch_add(1, Ordering::Relaxed);
                            let _ = udp_tx.try_send((UdpChannel::Audio, Bytes::from(plain)));
                        }
                        UdpPacketType::KeepalivePing => {
                            if let Ok((seq, pong_ct)) = cipher.encrypt_datagram(UdpPacketType::KeepalivePong as u8, &plain) {
                                let mut wire = Vec::new();
                                UdpPacketHeader { pkt_type: UdpPacketType::KeepalivePong, seq }.encode_into(&mut wire, &pong_ct);
                                let _ = udp_sock.send_to(&wire, peer_addr).await;
                            }
                        }
                        UdpPacketType::KeepalivePong => {
                            if plain.len() == 8 {
                                let sent_us = u64::from_le_bytes(plain.try_into().unwrap_or([0; 8]));
                                let rtt = (now_unix_us().saturating_sub(sent_us) / 1000) as u32;
                                stats.rtt_ms.store(rtt, Ordering::Relaxed);
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
        stats.closed.store(true, Ordering::Relaxed);
    });

    PeerSessionRunner {
        handle,
        incoming_rx,
        udp_rx,
    }
}

// ============================================================================
// 2. Framed Stream Session (P2P TCP / LAN Direct / hbbr Relay)
// ============================================================================

pub async fn start_stream_host(
    stream: TcpStream,
    identity: IdentityKeyPair,
    host_id: String,
    mode: TransportMode,
    secure: bool,
) -> Result<PeerSessionRunner> {
    let _ = stream.set_nodelay(true);
    let mut framed = Framed::new(stream, BytesCodec::new());
    framed.codec_mut().set_max_packet_length(16 * 1024 * 1024);

    let cipher = if secure {
        let host_eph = EphemeralKeyPair::generate();
        let sid_bytes = build_signed_id_msg(&identity, &host_id, &host_eph.public)?;
        framed.send(Bytes::from(sid_bytes)).await?;

        let pk_bytes = tokio::time::timeout(Duration::from_secs(8), framed.next())
            .await?
            .ok_or_else(|| anyhow!("EOF waiting for client PublicKey"))??;
        let msg = PeerHandshakeMessage::parse_from_bytes(&pk_bytes)?;
        let Some(peer_handshake_message::Union::PublicKey(pk)) = msg.union else {
            bail!("expected PublicKey from client");
        };
        let sym_bytes = host_eph.open_zero_nonce(&pk.asymmetric_value, &pk.symmetric_value)?;
        if sym_bytes.len() != 32 {
            bail!("invalid symmetric key length");
        }
        let mut sym = [0u8; 32];
        sym.copy_from_slice(&sym_bytes);
        let picked = kx_version_for(pk.kx_version);
        let transcript = KxTranscript {
            initiator_pk: &pk.asymmetric_value,
            responder_pk: &host_eph.public,
            advertised: KX_VERSION_LATEST,
            picked,
        };
        Some(StreamCipher::from_negotiated(sym, false, &transcript)?)
    } else {
        None
    };

    Ok(spawn_stream_loop(framed, cipher, mode, false))
}

pub async fn start_stream_client(
    stream: TcpStream,
    expected_peer_id: &str,
    expected_peer_pk: Option<&[u8]>,
    mode: TransportMode,
    secure: bool,
) -> Result<PeerSessionRunner> {
    let _ = stream.set_nodelay(true);
    let mut framed = Framed::new(stream, BytesCodec::new());
    framed.codec_mut().set_max_packet_length(16 * 1024 * 1024);

    let cipher = if secure {
        let sid_bytes = tokio::time::timeout(Duration::from_secs(8), framed.next())
            .await?
            .ok_or_else(|| anyhow!("EOF waiting for host SignedId"))??;
        let msg = PeerHandshakeMessage::parse_from_bytes(&sid_bytes)?;
        let Some(peer_handshake_message::Union::SignedId(sid)) = msg.union else {
            bail!("expected SignedId from host");
        };
        let (host_eph_pk, advertised) =
            verify_signed_id(&sid, Some(expected_peer_id), expected_peer_pk)?;
        let (pk_bytes, client_eph_pk, sym, picked) =
            build_public_key_msg(&host_eph_pk, advertised)?;
        framed.send(Bytes::from(pk_bytes)).await?;
        let transcript = KxTranscript {
            initiator_pk: &client_eph_pk,
            responder_pk: &host_eph_pk,
            advertised,
            picked,
        };
        Some(StreamCipher::from_negotiated(sym, true, &transcript)?)
    } else {
        None
    };

    Ok(spawn_stream_loop(framed, cipher, mode, true))
}

fn spawn_stream_loop(
    mut framed: Framed<TcpStream, BytesCodec>,
    mut cipher: Option<StreamCipher>,
    mode: TransportMode,
    is_client: bool,
) -> PeerSessionRunner {
    let stats = SharedStats::new(mode);
    let (ctrl_tx, mut ctrl_rx) = mpsc::channel::<OutboundCmd>(512);
    let (video_tx, mut video_rx) = mpsc::channel::<Bytes>(1024);
    let (incoming_tx, incoming_rx) = mpsc::channel::<IncomingEvent>(64);
    let (udp_tx, udp_rx) = mpsc::channel::<(UdpChannel, Bytes)>(UDP_DATA_QUEUE_CAP);

    let next_id_init = if is_client { 1 } else { 2 };
    let handle = PeerSessionHandle {
        ctrl_tx,
        video_tx,
        next_stream_id: Arc::new(AtomicU32::new(next_id_init)),
        stats: stats.clone(),
    };

    tokio::spawn(async move {
        let (prio_tx, mut prio_rx) = mpsc::channel::<TunnelFrame>(512);
        let mut video_queue: VecDeque<Bytes> = VecDeque::with_capacity(RELAY_VIDEO_QUEUE_CAP);
        let tcp_streams: Arc<Mutex<HashMap<u32, mpsc::Sender<Bytes>>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let mut keepalive_tick = tokio::time::interval(Duration::from_secs(5));

        loop {
            // Drain priority frames before video frames to prevent relay bufferbloat
            while let Ok(frame) = prio_rx.try_recv() {
                if send_stream_frame(&mut framed, &mut cipher, &frame, &stats).await.is_err() {
                    stats.closed.store(true, Ordering::Relaxed);
                    return;
                }
            }
            if let Some(vid) = video_queue.pop_front() {
                let frame = TunnelFrame::UdpDatagram {
                    channel: UdpChannel::Video,
                    payload: vid,
                };
                if send_stream_frame(&mut framed, &mut cipher, &frame, &stats).await.is_err() {
                    break;
                }
                continue;
            }

            tokio::select! {
                biased;
                Some(frame) = prio_rx.recv() => {
                    if send_stream_frame(&mut framed, &mut cipher, &frame, &stats).await.is_err() {
                        break;
                    }
                }
                cmd = ctrl_rx.recv() => {
                    match cmd {
                        Some(OutboundCmd::OpenTcp { stream_id, service, mut rx_from_local, tx_to_local }) => {
                            tcp_streams.lock().await.insert(stream_id, tx_to_local);
                            let frame = TunnelFrame::TcpOpen { stream_id, service };
                            if send_stream_frame(&mut framed, &mut cipher, &frame, &stats).await.is_err() {
                                break;
                            }
                            let prio_tx_c = prio_tx.clone();
                            let streams_c = tcp_streams.clone();
                            tokio::spawn(async move {
                                while let Some(chunk) = rx_from_local.recv().await {
                                    if !chunk.is_empty()
                                        && prio_tx_c
                                            .send(TunnelFrame::TcpData { stream_id, payload: chunk })
                                            .await
                                            .is_err()
                                    {
                                        streams_c.lock().await.remove(&stream_id);
                                        return;
                                    }
                                }
                                let _ = prio_tx_c
                                    .send(TunnelFrame::TcpData {
                                        stream_id,
                                        payload: Bytes::new(),
                                    })
                                    .await;
                            });
                        }
                        Some(OutboundCmd::UdpCtrlOrAudio { channel, payload }) => {
                            match channel {
                                UdpChannel::Audio => {
                                    stats.udp_audio_packets.fetch_add(1, Ordering::Relaxed);
                                }
                                UdpChannel::Control => {
                                    stats.udp_control_packets.fetch_add(1, Ordering::Relaxed);
                                }
                                UdpChannel::Video => {
                                    stats.udp_video_packets.fetch_add(1, Ordering::Relaxed);
                                }
                            }
                            let frame = TunnelFrame::UdpDatagram { channel, payload };
                            if send_stream_frame(&mut framed, &mut cipher, &frame, &stats).await.is_err() {
                                break;
                            }
                        }
                        Some(OutboundCmd::Close) | None => break,
                    }
                }
                Some(payload) = video_rx.recv() => {
                    stats.udp_video_packets.fetch_add(1, Ordering::Relaxed);
                    if video_queue.len() >= RELAY_VIDEO_QUEUE_CAP {
                        video_queue.pop_front();
                        stats.dropped_video_packets.fetch_add(1, Ordering::Relaxed);
                    }
                    video_queue.push_back(payload);
                }
                _ = keepalive_tick.tick() => {
                    let frame = TunnelFrame::Ping { ts_us: now_unix_us() };
                    if send_stream_frame(&mut framed, &mut cipher, &frame, &stats).await.is_err() {
                        break;
                    }
                }
                recv = framed.next() => {
                    match recv {
                        Some(Ok(mut bytes)) => {
                            stats.rx_bytes.fetch_add(bytes.len() as u64, Ordering::Relaxed);
                            if bytes.is_empty() {
                                continue;
                            }
                            if let Some(c) = cipher.as_mut() {
                                if c.decrypt(&mut bytes).is_err() {
                                    break;
                                }
                            }
                            if let Ok(frame) = TunnelFrame::decode(bytes.freeze()) {
                                match frame {
                                    TunnelFrame::UdpDatagram { channel, payload } => {
                                        match channel {
                                            UdpChannel::Video => {
                                                stats.udp_video_packets.fetch_add(1, Ordering::Relaxed);
                                                if udp_tx.try_send((channel, payload)).is_err() {
                                                    stats.dropped_video_packets.fetch_add(1, Ordering::Relaxed);
                                                }
                                            }
                                            UdpChannel::Audio => {
                                                stats.udp_audio_packets.fetch_add(1, Ordering::Relaxed);
                                                let _ = udp_tx.try_send((channel, payload));
                                            }
                                            UdpChannel::Control => {
                                                stats.udp_control_packets.fetch_add(1, Ordering::Relaxed);
                                                let _ = udp_tx.try_send((channel, payload));
                                            }
                                        }
                                    }
                                    TunnelFrame::Ping { ts_us } => {
                                        let _ = prio_tx.try_send(TunnelFrame::Pong { ts_us });
                                    }
                                    TunnelFrame::Pong { ts_us } => {
                                        let rtt = (now_unix_us().saturating_sub(ts_us) / 1000) as u32;
                                        stats.rtt_ms.store(rtt, Ordering::Relaxed);
                                    }
                                    other => {
                                        dispatch_tcp_frame(other, &tcp_streams, &incoming_tx, &prio_tx).await;
                                    }
                                }
                            }
                        }
                        _ => break,
                    }
                }
            }
        }
        stats.closed.store(true, Ordering::Relaxed);
    });

    PeerSessionRunner {
        handle,
        incoming_rx,
        udp_rx,
    }
}

async fn send_stream_frame(
    framed: &mut Framed<TcpStream, BytesCodec>,
    cipher: &mut Option<StreamCipher>,
    frame: &TunnelFrame,
    stats: &SharedStats,
) -> Result<()> {
    let raw = frame.encode();
    let payload = if let Some(c) = cipher.as_mut() {
        Bytes::from(c.encrypt(&raw)?)
    } else {
        raw
    };
    stats.tx_bytes.fetch_add(payload.len() as u64, Ordering::Relaxed);
    framed.send(payload).await?;
    Ok(())
}

async fn dispatch_tcp_frame(
    frame: TunnelFrame,
    tcp_streams: &Arc<Mutex<HashMap<u32, mpsc::Sender<Bytes>>>>,
    incoming_tx: &mpsc::Sender<IncomingEvent>,
    outbound_tx: &mpsc::Sender<TunnelFrame>,
) {
    match frame {
        TunnelFrame::TcpOpen { stream_id, service } => {
            let (tx_to_local, rx_from_peer) = mpsc::channel::<Bytes>(TCP_CHANNEL_CAP);
            let (tx_to_peer, mut rx_from_local) = mpsc::channel::<Bytes>(TCP_CHANNEL_CAP);
            tcp_streams.lock().await.insert(stream_id, tx_to_local);
            let out_c = outbound_tx.clone();
            let streams_c = tcp_streams.clone();
            tokio::spawn(async move {
                while let Some(chunk) = rx_from_local.recv().await {
                    if !chunk.is_empty()
                        && out_c
                            .send(TunnelFrame::TcpData {
                                stream_id,
                                payload: chunk,
                            })
                            .await
                            .is_err()
                    {
                        streams_c.lock().await.remove(&stream_id);
                        return;
                    }
                }
                let _ = out_c
                    .send(TunnelFrame::TcpData {
                        stream_id,
                        payload: Bytes::new(),
                    })
                    .await;
            });
            let _ = incoming_tx
                .send(IncomingEvent::TcpOpen {
                    stream_id,
                    service,
                    tx_to_peer,
                    rx_from_peer,
                })
                .await;
        }
        TunnelFrame::TcpData { stream_id, payload } => {
            let tx = tcp_streams.lock().await.get(&stream_id).cloned();
            if let Some(tx) = tx {
                if tx.send(payload).await.is_err() {
                    tcp_streams.lock().await.remove(&stream_id);
                }
            }
        }
        TunnelFrame::TcpClose { stream_id } => {
            tcp_streams.lock().await.remove(&stream_id);
        }
        _ => {}
    }
}
