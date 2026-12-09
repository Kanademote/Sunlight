use crate::config::{TransportMode, TunnelStats};
use anyhow::{anyhow, bail, Result};
use bytes::Bytes;
use futures::{SinkExt, StreamExt};
use protobuf::Message;
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use sunlight_net_proto::peer_handshake::{peer_handshake_message, PeerHandshakeMessage, PublicKey, SignedId};
use sunlight_net_proto::rendezvous::IdPk;
use sunlight_net_proto::{
    kx_version_for, random_symmetric_key, BytesCodec, EphemeralKeyPair, IdentityKeyPair,
    KxTranscript, ServiceKind, StreamCipher, StreamEncrypter, TunnelFrame, UdpChannel,
    KX_VERSION_LATEST,
};
use tokio::io::AsyncWriteExt;
use tokio::net::tcp::OwnedWriteHalf;
use tokio::net::TcpStream;
use tokio::sync::{mpsc, Mutex};
use tokio_util::codec::{Framed, FramedRead, FramedWrite};

const RELAY_VIDEO_QUEUE_CAP: usize = 256;
const VIDEO_PACKET_MAX_AGE: Duration = Duration::from_millis(120);
const MAX_VIDEO_BATCH: usize = 16;
const UDP_DATA_QUEUE_CAP: usize = 4096;
const TCP_CHANNEL_CAP: usize = 256;

/// Enqueue a video packet into the bounded anti-bufferbloat queue, purging expired packets
/// and shedding the oldest half on saturation so interactive frames catch up cleanly.
fn enqueue_video_packet(
    video_queue: &mut VecDeque<(Instant, Bytes)>,
    payload: Bytes,
    stats: &SharedStats,
) {
    let now = Instant::now();
    while let Some((ts, _)) = video_queue.front() {
        if now.saturating_duration_since(*ts) > VIDEO_PACKET_MAX_AGE {
            video_queue.pop_front();
            stats.dropped_video_packets.fetch_add(1, Ordering::Relaxed);
        } else {
            break;
        }
    }
    if video_queue.len() >= RELAY_VIDEO_QUEUE_CAP {
        let drop_count = (video_queue.len() / 2).max(1);
        for _ in 0..drop_count {
            if video_queue.pop_front().is_some() {
                stats.dropped_video_packets.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
    video_queue.push_back((now, payload));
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
    framed: Framed<TcpStream, BytesCodec>,
    cipher: Option<StreamCipher>,
    mode: TransportMode,
    is_client: bool,
) -> PeerSessionRunner {
    let stats = SharedStats::new(mode);
    let (ctrl_tx, mut ctrl_rx) = mpsc::channel::<OutboundCmd>(512);
    let (video_tx, mut video_rx) = mpsc::channel::<Bytes>(RELAY_VIDEO_QUEUE_CAP);
    let (incoming_tx, incoming_rx) = mpsc::channel::<IncomingEvent>(64);
    let (udp_tx, udp_rx) = mpsc::channel::<(UdpChannel, Bytes)>(UDP_DATA_QUEUE_CAP);

    let next_id_init = if is_client { 1 } else { 2 };
    let handle = PeerSessionHandle {
        ctrl_tx,
        video_tx,
        next_stream_id: Arc::new(AtomicU32::new(next_id_init)),
        stats: stats.clone(),
    };

    let parts = framed.into_parts();
    let (read_half, write_half) = parts.io.into_split();
    let mut read_codec = BytesCodec::new();
    read_codec.set_max_packet_length(16 * 1024 * 1024);
    let mut framed_read = FramedRead::new(read_half, read_codec);
    if !parts.read_buf.is_empty() {
        framed_read.read_buffer_mut().extend_from_slice(&parts.read_buf);
    }

    let mut write_codec = BytesCodec::new();
    write_codec.set_max_packet_length(16 * 1024 * 1024);
    let mut framed_write = FramedWrite::new(write_half, write_codec);

    let (mut encrypter, mut decrypter) = match cipher {
        Some(c) => {
            let (e, d) = c.into_split();
            (Some(e), Some(d))
        }
        None => (None, None),
    };

    let (prio_tx, mut prio_rx) = mpsc::channel::<TunnelFrame>(512);
    let tcp_streams: Arc<Mutex<HashMap<u32, mpsc::Sender<Bytes>>>> =
        Arc::new(Mutex::new(HashMap::new()));
    let (shutdown_tx, mut shutdown_rx_w) = tokio::sync::watch::channel(false);
    let mut shutdown_rx_r = shutdown_tx.subscribe();

    // Full-duplex Reader task: never blocked by outbound video TCP backpressure
    {
        let stats_r = stats.clone();
        let tcp_streams_r = tcp_streams.clone();
        let prio_tx_r = prio_tx.clone();
        let shutdown_tx_r = shutdown_tx.clone();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    biased;
                    _ = shutdown_rx_r.changed() => {
                        if *shutdown_rx_r.borrow() {
                            break;
                        }
                    }
                    recv = framed_read.next() => {
                        match recv {
                            Some(Ok(mut bytes)) => {
                                stats_r.rx_bytes.fetch_add(bytes.len() as u64, Ordering::Relaxed);
                                if bytes.is_empty() {
                                    continue;
                                }
                                if let Some(dec) = decrypter.as_mut() {
                                    if dec.decrypt(&mut bytes).is_err() {
                                        break;
                                    }
                                }
                                if let Ok(frame) = TunnelFrame::decode(bytes.freeze()) {
                                    match frame {
                                        TunnelFrame::UdpDatagram { channel, payload } => {
                                            match channel {
                                                UdpChannel::Video => {
                                                    stats_r.udp_video_packets.fetch_add(1, Ordering::Relaxed);
                                                    if udp_tx.try_send((channel, payload)).is_err() {
                                                        stats_r.dropped_video_packets.fetch_add(1, Ordering::Relaxed);
                                                    }
                                                }
                                                UdpChannel::Audio => {
                                                    stats_r.udp_audio_packets.fetch_add(1, Ordering::Relaxed);
                                                    if udp_tx.send((channel, payload)).await.is_err() {
                                                        break;
                                                    }
                                                }
                                                UdpChannel::Control => {
                                                    stats_r.udp_control_packets.fetch_add(1, Ordering::Relaxed);
                                                    if udp_tx.send((channel, payload)).await.is_err() {
                                                        break;
                                                    }
                                                }
                                            }
                                        }
                                        TunnelFrame::Ping { ts_us } => {
                                            let _ = prio_tx_r.try_send(TunnelFrame::Pong { ts_us });
                                        }
                                        TunnelFrame::Pong { ts_us } => {
                                            let rtt = (now_unix_us().saturating_sub(ts_us) / 1000) as u32;
                                            stats_r.rtt_ms.store(rtt, Ordering::Relaxed);
                                        }
                                        other => {
                                            dispatch_tcp_frame(other, &tcp_streams_r, &incoming_tx, &prio_tx_r).await;
                                        }
                                    }
                                }
                            }
                            _ => break,
                        }
                    }
                }
            }
            stats_r.closed.store(true, Ordering::Relaxed);
            let _ = shutdown_tx_r.send(true);
        });
    }

    // Full-duplex Writer task: priority/control/audio strictly preempt video bursts
    tokio::spawn(async move {
        let mut video_queue: VecDeque<(Instant, Bytes)> = VecDeque::with_capacity(RELAY_VIDEO_QUEUE_CAP);
        let mut keepalive_tick = tokio::time::interval(Duration::from_secs(5));

        loop {
            if *shutdown_rx_w.borrow() {
                break;
            }

            let mut fed = false;
            let mut should_close = false;

            loop {
                let mut progressed = false;
                while let Ok(frame) = prio_rx.try_recv() {
                    if feed_stream_frame(&mut framed_write, &mut encrypter, &frame, &stats)
                        .await
                        .is_err()
                    {
                        should_close = true;
                        break;
                    }
                    fed = true;
                    progressed = true;
                }
                if should_close {
                    break;
                }
                while let Ok(cmd) = ctrl_rx.try_recv() {
                    match handle_outbound_cmd(
                        cmd,
                        &tcp_streams,
                        &prio_tx,
                        &mut framed_write,
                        &mut encrypter,
                        &stats,
                    )
                    .await
                    {
                        Ok(true) => {
                            should_close = true;
                            break;
                        }
                        Ok(false) => {
                            fed = true;
                            progressed = true;
                        }
                        Err(_) => {
                            should_close = true;
                            break;
                        }
                    }
                }
                if should_close || !progressed {
                    break;
                }
            }
            if should_close {
                break;
            }

            while let Ok(payload) = video_rx.try_recv() {
                stats.udp_video_packets.fetch_add(1, Ordering::Relaxed);
                enqueue_video_packet(&mut video_queue, payload, &stats);
            }

            let mut fed_video = 0usize;
            while fed_video < MAX_VIDEO_BATCH {
                if !prio_rx.is_empty() || !ctrl_rx.is_empty() {
                    break;
                }
                let Some((enqueued_at, vid)) = video_queue.pop_front() else {
                    break;
                };
                if Instant::now().saturating_duration_since(enqueued_at) > VIDEO_PACKET_MAX_AGE {
                    stats.dropped_video_packets.fetch_add(1, Ordering::Relaxed);
                    continue;
                }
                let frame = TunnelFrame::UdpDatagram {
                    channel: UdpChannel::Video,
                    payload: vid,
                };
                if feed_stream_frame(&mut framed_write, &mut encrypter, &frame, &stats)
                    .await
                    .is_err()
                {
                    should_close = true;
                    break;
                }
                fed = true;
                fed_video += 1;
            }
            if should_close {
                break;
            }

            if fed {
                if framed_write.flush().await.is_err() {
                    break;
                }
                if !video_queue.is_empty()
                    || !prio_rx.is_empty()
                    || !ctrl_rx.is_empty()
                    || !video_rx.is_empty()
                {
                    continue;
                }
            }

            tokio::select! {
                biased;
                _ = shutdown_rx_w.changed() => {
                    if *shutdown_rx_w.borrow() {
                        break;
                    }
                }
                res = prio_rx.recv() => {
                    match res {
                        Some(frame) => {
                            if feed_stream_frame(&mut framed_write, &mut encrypter, &frame, &stats)
                                .await
                                .is_err()
                            {
                                break;
                            }
                            if framed_write.flush().await.is_err() {
                                break;
                            }
                        }
                        None => break,
                    }
                }
                res = ctrl_rx.recv() => {
                    match res {
                        Some(cmd) => {
                            match handle_outbound_cmd(
                                cmd,
                                &tcp_streams,
                                &prio_tx,
                                &mut framed_write,
                                &mut encrypter,
                                &stats,
                            )
                            .await
                            {
                                Ok(true) | Err(_) => break,
                                Ok(false) => {
                                    if framed_write.flush().await.is_err() {
                                        break;
                                    }
                                }
                            }
                        }
                        None => break,
                    }
                }
                res = video_rx.recv() => {
                    match res {
                        Some(payload) => {
                            stats.udp_video_packets.fetch_add(1, Ordering::Relaxed);
                            enqueue_video_packet(&mut video_queue, payload, &stats);
                        }
                        None => break,
                    }
                }
                _ = keepalive_tick.tick() => {
                    let frame = TunnelFrame::Ping { ts_us: now_unix_us() };
                    if feed_stream_frame(&mut framed_write, &mut encrypter, &frame, &stats)
                        .await
                        .is_err()
                        || framed_write.flush().await.is_err()
                    {
                        break;
                    }
                }
            }
        }
        stats.closed.store(true, Ordering::Relaxed);
        let _ = shutdown_tx.send(true);
        let _ = framed_write.get_mut().shutdown().await;
    });

    PeerSessionRunner {
        handle,
        incoming_rx,
        udp_rx,
    }
}

async fn handle_outbound_cmd(
    cmd: OutboundCmd,
    tcp_streams: &Arc<Mutex<HashMap<u32, mpsc::Sender<Bytes>>>>,
    prio_tx: &mpsc::Sender<TunnelFrame>,
    framed_write: &mut FramedWrite<OwnedWriteHalf, BytesCodec>,
    encrypter: &mut Option<StreamEncrypter>,
    stats: &SharedStats,
) -> Result<bool> {
    match cmd {
        OutboundCmd::OpenTcp {
            stream_id,
            service,
            mut rx_from_local,
            tx_to_local,
        } => {
            tcp_streams.lock().await.insert(stream_id, tx_to_local);
            let frame = TunnelFrame::TcpOpen { stream_id, service };
            feed_stream_frame(framed_write, encrypter, &frame, stats).await?;
            let prio_tx_c = prio_tx.clone();
            let streams_c = tcp_streams.clone();
            tokio::spawn(async move {
                while let Some(chunk) = rx_from_local.recv().await {
                    if !chunk.is_empty()
                        && prio_tx_c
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
                let _ = prio_tx_c
                    .send(TunnelFrame::TcpData {
                        stream_id,
                        payload: Bytes::new(),
                    })
                    .await;
            });
            Ok(false)
        }
        OutboundCmd::UdpCtrlOrAudio { channel, payload } => {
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
            feed_stream_frame(framed_write, encrypter, &frame, stats).await?;
            Ok(false)
        }
        OutboundCmd::Close => Ok(true),
    }
}

async fn feed_stream_frame(
    framed_write: &mut FramedWrite<OwnedWriteHalf, BytesCodec>,
    encrypter: &mut Option<StreamEncrypter>,
    frame: &TunnelFrame,
    stats: &SharedStats,
) -> Result<()> {
    let raw = frame.encode();
    let payload = if let Some(enc) = encrypter.as_mut() {
        Bytes::from(enc.encrypt(&raw)?)
    } else {
        raw
    };
    stats.tx_bytes.fetch_add(payload.len() as u64, Ordering::Relaxed);
    framed_write.feed(payload).await?;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn video_queue_drops_oldest_half_and_stale_packets() {
        let stats = SharedStats::new(TransportMode::Relay);
        let mut queue: VecDeque<(Instant, Bytes)> = VecDeque::with_capacity(RELAY_VIDEO_QUEUE_CAP);

        for i in 0..300u32 {
            enqueue_video_packet(&mut queue, Bytes::from(i.to_le_bytes().to_vec()), &stats);
        }

        assert!(queue.len() < RELAY_VIDEO_QUEUE_CAP);
        assert!(stats.dropped_video_packets.load(Ordering::Relaxed) >= 128);
        let newest = u32::from_le_bytes(queue.back().unwrap().1.as_ref().try_into().unwrap());
        assert_eq!(newest, 299);

        let before_drops = stats.dropped_video_packets.load(Ordering::Relaxed);
        let expired = Instant::now() - Duration::from_millis(250);
        queue.push_front((expired, Bytes::from_static(b"old")));
        enqueue_video_packet(&mut queue, Bytes::from_static(b"fresh"), &stats);
        assert!(stats.dropped_video_packets.load(Ordering::Relaxed) > before_drops);
        assert_eq!(queue.back().unwrap().1.as_ref(), b"fresh");
    }
}
