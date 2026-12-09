use crate::config::{HostBridgeConfig, PortMode, TunnelEndpoints, TunnelStats};
use crate::socket::bind_udp_socket;
use crate::transport::{IncomingEvent, PeerSessionHandle, PeerSessionRunner};
use anyhow::Result;
use bytes::Bytes;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use sunlight_net_proto::{ServiceKind, UdpChannel};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::sync::{mpsc, Mutex};
use tracing::debug;

fn resolve_target_tcp_port(cfg: &HostBridgeConfig, service: ServiceKind) -> u16 {
    match service {
        ServiceKind::Http => cfg.target_base_port,
        ServiceKind::Https => cfg.target_base_port.saturating_sub(5),
        ServiceKind::Rtsp => cfg.target_base_port.saturating_add(21),
        ServiceKind::CustomPort(p) => p,
    }
}

async fn pump_tcp_bidirectional(
    stream: TcpStream,
    tx_to_peer: mpsc::Sender<Bytes>,
    mut rx_from_peer: mpsc::Receiver<Bytes>,
) {
    let _ = stream.set_nodelay(true);
    let (mut rd, mut wr) = stream.into_split();

    let read_task = tokio::spawn(async move {
        let mut buf = vec![0u8; 8 * 1024];
        loop {
            match rd.read(&mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if tx_to_peer
                        .send(Bytes::copy_from_slice(&buf[..n]))
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
            }
        }
    });

    let write_task = tokio::spawn(async move {
        while let Some(chunk) = rx_from_peer.recv().await {
            if chunk.is_empty() {
                let _ = wr.shutdown().await;
                break;
            }
            if wr.write_all(&chunk).await.is_err() {
                break;
            }
        }
        let _ = wr.shutdown().await;
    });

    let _ = tokio::join!(read_task, write_task);
}

pub fn spawn_host_bridge(runner: PeerSessionRunner, cfg: HostBridgeConfig) -> PeerSessionHandle {
    let handle = runner.handle.clone();
    let mut incoming_rx = runner.incoming_rx;
    let mut udp_rx = runner.udp_rx;

    let ctrl_port = cfg.target_base_port.saturating_add(10);
    let vid_port = cfg.target_base_port.saturating_add(9);
    let aud_port = cfg.target_base_port.saturating_add(11);

    let handle_c = handle.clone();
    tokio::spawn(async move {
        let target_ip: IpAddr = cfg
            .target_host
            .parse()
            .unwrap_or(IpAddr::V4(Ipv4Addr::LOCALHOST));
        let bind_any = SocketAddr::new(target_ip, 0);

        let Ok(ctrl_sock) = bind_udp_socket(bind_any) else {
            return;
        };
        let Ok(vid_sock) = bind_udp_socket(bind_any) else {
            return;
        };
        let Ok(aud_sock) = bind_udp_socket(bind_any) else {
            return;
        };

        let ctrl_target = SocketAddr::new(target_ip, ctrl_port);
        let vid_target = SocketAddr::new(target_ip, vid_port);
        let aud_target = SocketAddr::new(target_ip, aud_port);

        // Local Sunshine UDP -> Peer tunnel
        let mut udp_recv_tasks = Vec::with_capacity(3);
        for (sock, chan) in [
            (ctrl_sock.clone(), UdpChannel::Control),
            (vid_sock.clone(), UdpChannel::Video),
            (aud_sock.clone(), UdpChannel::Audio),
        ] {
            let h = handle_c.clone();
            udp_recv_tasks.push(tokio::spawn(async move {
                let mut buf = vec![0u8; 64 * 1024];
                loop {
                    if h.is_closed() {
                        break;
                    }
                    match sock.recv_from(&mut buf).await {
                        Ok((n, _src)) => {
                            h.try_send_udp(chan, Bytes::copy_from_slice(&buf[..n]));
                        }
                        Err(e) => {
                            debug!("HostBridge UDP recv error on {chan:?}: {e}");
                            if h.is_closed() {
                                break;
                            }
                            tokio::time::sleep(std::time::Duration::from_millis(2)).await;
                        }
                    }
                }
            }));
        }

        // Peer tunnel UDP -> Local Sunshine
        let udp_forward = tokio::spawn(async move {
            while let Some((chan, payload)) = udp_rx.recv().await {
                let (sock, dst) = match chan {
                    UdpChannel::Control => (&ctrl_sock, ctrl_target),
                    UdpChannel::Video => (&vid_sock, vid_target),
                    UdpChannel::Audio => (&aud_sock, aud_target),
                };
                let _ = sock.send_to(&payload, dst).await;
            }
        });

        // Peer tunnel TCP -> Local Sunshine
        let tcp_forward = tokio::spawn(async move {
            while let Some(ev) = incoming_rx.recv().await {
                match ev {
                    IncomingEvent::TcpOpen {
                        service,
                        tx_to_peer,
                        rx_from_peer,
                        ..
                    } => {
                        let port = resolve_target_tcp_port(&cfg, service);
                        let host = cfg.target_host.clone();
                        tokio::spawn(async move {
                            match TcpStream::connect((host.as_str(), port)).await {
                                Ok(stream) => {
                                    pump_tcp_bidirectional(stream, tx_to_peer, rx_from_peer).await;
                                }
                                Err(e) => {
                                    debug!("HostBridge failed to connect to {host}:{port}: {e}");
                                }
                            }
                        });
                    }
                }
            }
        });

        tokio::select! {
            _ = udp_forward => {}
            _ = tcp_forward => {}
        }
        for t in udp_recv_tasks {
            t.abort();
        }
        handle_c.close().await;
    });

    handle
}

pub struct ClientBridge {
    pub endpoints: TunnelEndpoints,
    pub handle: PeerSessionHandle,
    tasks: Vec<tokio::task::JoinHandle<()>>,
}

impl ClientBridge {
    pub fn stats(&self) -> TunnelStats {
        self.handle.stats(self.endpoints.tunnel_id)
    }

    pub fn is_closed(&self) -> bool {
        self.handle.is_closed()
    }

    pub async fn close(self) {
        self.handle.close().await;
        for t in self.tasks {
            t.abort();
        }
    }

    pub async fn spawn(
        tunnel_id: u64,
        peer_id: String,
        runner: PeerSessionRunner,
        port_mode: PortMode,
    ) -> Result<Self> {
        let loopback = IpAddr::V4(Ipv4Addr::LOCALHOST);
        let (http_req, https_req, rtsp_req, vid_req, ctrl_req, aud_req) = match port_mode {
            PortMode::Ephemeral => (0, 0, 0, 0, 0, 0),
            PortMode::StandardOrOffset(base) => (
                base,
                base.saturating_sub(5),
                base.saturating_add(21),
                base.saturating_add(9),
                base.saturating_add(10),
                base.saturating_add(11),
            ),
        };

        let http_listener = TcpListener::bind(SocketAddr::new(loopback, http_req)).await?;
        let https_listener = TcpListener::bind(SocketAddr::new(loopback, https_req)).await?;
        let rtsp_listener = TcpListener::bind(SocketAddr::new(loopback, rtsp_req)).await?;

        let vid_sock = bind_udp_socket(SocketAddr::new(loopback, vid_req))?;
        let ctrl_sock = bind_udp_socket(SocketAddr::new(loopback, ctrl_req))?;
        let aud_sock = bind_udp_socket(SocketAddr::new(loopback, aud_req))?;

        let endpoints = TunnelEndpoints {
            tunnel_id,
            peer_id,
            bind_ip: "127.0.0.1".to_owned(),
            http_port: http_listener.local_addr()?.port(),
            https_port: https_listener.local_addr()?.port(),
            rtsp_port: rtsp_listener.local_addr()?.port(),
            video_port: vid_sock.local_addr()?.port(),
            control_port: ctrl_sock.local_addr()?.port(),
            audio_port: aud_sock.local_addr()?.port(),
            transport_mode: runner.handle.mode(),
            rtt_ms: 0,
        };

        let handle = runner.handle;
        let mut udp_rx = runner.udp_rx;
        let mut tasks = Vec::new();

        // TCP local listeners -> Peer tunnel
        for (listener, service) in [
            (http_listener, ServiceKind::Http),
            (https_listener, ServiceKind::Https),
            (rtsp_listener, ServiceKind::Rtsp),
        ] {
            let h = handle.clone();
            tasks.push(tokio::spawn(async move {
                loop {
                    match listener.accept().await {
                        Ok((stream, _)) => {
                            let h2 = h.clone();
                            tokio::spawn(async move {
                                if let Ok((tx_to_peer, rx_from_peer)) =
                                    h2.open_tcp_stream(service).await
                                {
                                    pump_tcp_bidirectional(stream, tx_to_peer, rx_from_peer).await;
                                }
                            });
                        }
                        Err(_) => break,
                    }
                }
            }));
        }

        // UDP local listeners (learn Moonlight source port on first outbound packet) -> Peer tunnel
        let vid_client: Arc<Mutex<Option<SocketAddr>>> = Arc::new(Mutex::new(None));
        let ctrl_client: Arc<Mutex<Option<SocketAddr>>> = Arc::new(Mutex::new(None));
        let aud_client: Arc<Mutex<Option<SocketAddr>>> = Arc::new(Mutex::new(None));

        for (sock, chan, slot) in [
            (vid_sock.clone(), UdpChannel::Video, vid_client.clone()),
            (ctrl_sock.clone(), UdpChannel::Control, ctrl_client.clone()),
            (aud_sock.clone(), UdpChannel::Audio, aud_client.clone()),
        ] {
            let h = handle.clone();
            tasks.push(tokio::spawn(async move {
                let mut buf = vec![0u8; 64 * 1024];
                loop {
                    if h.is_closed() {
                        break;
                    }
                    match sock.recv_from(&mut buf).await {
                        Ok((n, src)) => {
                            {
                                let mut guard = slot.lock().await;
                                *guard = Some(src);
                            }
                            h.try_send_udp(chan, Bytes::copy_from_slice(&buf[..n]));
                        }
                        Err(e) => {
                            debug!("ClientBridge UDP recv error on {chan:?}: {e}");
                            if h.is_closed() {
                                break;
                            }
                            tokio::time::sleep(std::time::Duration::from_millis(2)).await;
                        }
                    }
                }
            }));
        }

        // Peer tunnel UDP -> Moonlight local UDP client
        tasks.push(tokio::spawn(async move {
            while let Some((chan, payload)) = udp_rx.recv().await {
                let (sock, slot): (&Arc<UdpSocket>, &Arc<Mutex<Option<SocketAddr>>>) = match chan {
                    UdpChannel::Video => (&vid_sock, &vid_client),
                    UdpChannel::Control => (&ctrl_sock, &ctrl_client),
                    UdpChannel::Audio => (&aud_sock, &aud_client),
                };
                let target = *slot.lock().await;
                if let Some(dst) = target {
                    let _ = sock.send_to(&payload, dst).await;
                }
            }
        }));

        Ok(Self {
            endpoints,
            handle,
            tasks,
        })
    }
}
