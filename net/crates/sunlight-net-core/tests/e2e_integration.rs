use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;
use sunlight_net_core::{
    dial_peer_bridge, start_rendezvous_agent, DialOptions, HostBridgeConfig, NetworkConfig,
    PeerIdentity, PortMode, TransportMode,
};
use sunlight_net_proto::IdentityKeyPair;
use sunlight_server::{start_server, ServerConfig};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, UdpSocket};

struct MockSunshine {
    base_port: u16,
    _tasks: Vec<tokio::task::JoinHandle<()>>,
}

/// Allocates a contiguous Sunshine-like port range `[base-5 .. base+21]` on 127.0.0.1
/// and spawns mock TCP (HTTP/HTTPS/RTSP) and UDP (Video/Control/Audio) responders.
async fn spawn_mock_sunshine() -> MockSunshine {
    let mut base_port = 52000u16;
    loop {
        let try_bind = || -> Option<(TcpListener, TcpListener, TcpListener, UdpSocket, UdpSocket, UdpSocket)> {
            let http = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, base_port)).ok()?;
            let https = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, base_port - 5)).ok()?;
            let rtsp = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, base_port + 21)).ok()?;
            let vid = std::net::UdpSocket::bind((Ipv4Addr::LOCALHOST, base_port + 9)).ok()?;
            let ctrl = std::net::UdpSocket::bind((Ipv4Addr::LOCALHOST, base_port + 10)).ok()?;
            let aud = std::net::UdpSocket::bind((Ipv4Addr::LOCALHOST, base_port + 11)).ok()?;
            http.set_nonblocking(true).ok()?;
            https.set_nonblocking(true).ok()?;
            rtsp.set_nonblocking(true).ok()?;
            vid.set_nonblocking(true).ok()?;
            ctrl.set_nonblocking(true).ok()?;
            aud.set_nonblocking(true).ok()?;
            Some((
                TcpListener::from_std(http).ok()?,
                TcpListener::from_std(https).ok()?,
                TcpListener::from_std(rtsp).ok()?,
                UdpSocket::from_std(vid).ok()?,
                UdpSocket::from_std(ctrl).ok()?,
                UdpSocket::from_std(aud).ok()?,
            ))
        };
        if let Some((http_l, https_l, rtsp_l, vid_u, ctrl_u, aud_u)) = try_bind() {
            let mut tasks = Vec::new();
            for (listener, tag) in [
                (http_l, b"HTTP-OK:".as_slice()),
                (https_l, b"HTTPS-OK:".as_slice()),
                (rtsp_l, b"RTSP-OK:".as_slice()),
            ] {
                tasks.push(tokio::spawn(async move {
                    loop {
                        let Ok((mut s, _)) = listener.accept().await else {
                            break;
                        };
                        tokio::spawn(async move {
                            let mut buf = [0u8; 4096];
                            if let Ok(n) = s.read(&mut buf).await {
                                if n > 0 {
                                    let mut resp = tag.to_vec();
                                    resp.extend_from_slice(&buf[..n]);
                                    let _ = s.write_all(&resp).await;
                                }
                            }
                        });
                    }
                }));
            }

            for (sock, prefix) in [
                (Arc::new(vid_u), b"VID-STREAM:".as_slice()),
                (Arc::new(ctrl_u), b"CTRL-ACK:".as_slice()),
                (Arc::new(aud_u), b"AUD-STREAM:".as_slice()),
            ] {
                tasks.push(tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    loop {
                        let Ok((n, src)) = sock.recv_from(&mut buf).await else {
                            break;
                        };
                        let mut reply = prefix.to_vec();
                        reply.extend_from_slice(&buf[..n]);
                        let _ = sock.send_to(&reply, src).await;
                    }
                }));
            }

            return MockSunshine {
                base_port,
                _tasks: tasks,
            };
        }
        base_port += 40;
        assert!(base_port < 64000, "exhausted port range searching for mock Sunshine");
    }
}

async fn verify_tunnel_traffic(ep: &sunlight_net_core::TunnelEndpoints) {
    // 1. Verify TCP forwarding for HTTP, HTTPS, and RTSP
    for (port, expected_prefix, req) in [
        (ep.http_port, "HTTP-OK:", "GET /serverinfo"),
        (ep.https_port, "HTTPS-OK:", "GET /applist"),
        (ep.rtsp_port, "RTSP-OK:", "OPTIONS rtsp://host RTSP/1.0"),
    ] {
        let mut s = tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .expect("connect to local client bridge TCP port");
        s.write_all(req.as_bytes()).await.unwrap();
        let mut buf = vec![0u8; 1024];
        let n = tokio::time::timeout(Duration::from_secs(5), s.read(&mut buf))
            .await
            .expect("timeout waiting for TCP response")
            .unwrap();
        let got = String::from_utf8_lossy(&buf[..n]);
        assert_eq!(got, format!("{expected_prefix}{req}"));
    }

    // 2. Verify UDP forwarding for Video, Control, and Audio (ping -> response)
    for (port, expected_prefix, ping) in [
        (ep.video_port, "VID-STREAM:", "SS_PING_VIDEO"),
        (ep.control_port, "CTRL-ACK:", "ENET_SYN_CTRL"),
        (ep.audio_port, "AUD-STREAM:", "SS_PING_AUDIO"),
    ] {
        let cli_udp = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let dst: SocketAddr = format!("127.0.0.1:{port}").parse().unwrap();
        let mut buf = [0u8; 2048];
        let mut received = None;
        for _ in 0..15 {
            cli_udp.send_to(ping.as_bytes(), dst).await.unwrap();
            if let Ok(Ok((n, _))) =
                tokio::time::timeout(Duration::from_millis(200), cli_udp.recv_from(&mut buf)).await
            {
                received = Some(String::from_utf8_lossy(&buf[..n]).to_string());
                break;
            }
        }
        assert_eq!(
            received.as_deref(),
            Some(format!("{expected_prefix}{ping}").as_str()),
            "UDP forwarding failed on port {port}"
        );
    }
}

async fn wait_for_agent_ready(handle: &sunlight_net_core::RendezvousAgentHandle) {
    for _ in 0..60 {
        if handle.status().await.rendezvous_connected {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("RendezvousAgent failed to register in time");
}

#[tokio::test]
async fn e2e_p2p_udp_dual_plane_tunnel() {
    let server = start_server(ServerConfig {
        bind_ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
        rendezvous_port: 0,
        nat_test_port: 0,
        relay_port: 0,
        disable_lan_shortcut: true,
        ..Default::default()
    })
    .await
    .unwrap();

    let mock = spawn_mock_sunshine().await;
    let rz_addr = server.rendezvous_addr.unwrap();
    let nat_port = server.nat_test_addr.unwrap().port();

    let net_cfg = NetworkConfig {
        rendezvous_server: rz_addr.to_string(),
        nat_test_port: nat_port,
        relay_server: Some(server.advertised_relay.clone()),
        server_public_key: Some(server.server_pk_b64.clone()),
        enable_udp_p2p: true,
        enable_tcp_p2p: false,
        enable_ipv6_p2p: false,
        force_relay: false,
        relay_fallback_delay_ms: 2500,
        connect_timeout_ms: 8000,
    };

    let host_id = PeerIdentity::generate();
    let agent = start_rendezvous_agent(
        net_cfg.clone(),
        HostBridgeConfig {
            target_base_port: mock.base_port,
            target_host: "127.0.0.1".to_owned(),
        },
        host_id.clone(),
    )
    .await
    .unwrap();
    wait_for_agent_ready(&agent).await;

    let bridge = dial_peer_bridge(
        1,
        &net_cfg,
        &DialOptions {
            peer_id: host_id.id.clone(),
            force_relay: Some(false),
            port_mode: PortMode::Ephemeral,
            token: String::new(),
        },
    )
    .await
    .unwrap();

    assert_eq!(bridge.endpoints.transport_mode, TransportMode::P2pUdp);
    verify_tunnel_traffic(&bridge.endpoints).await;

    let stats = bridge.stats();
    assert!(stats.udp_video_packets >= 1);
    assert!(stats.udp_audio_packets >= 1);
    assert!(stats.udp_control_packets >= 1);

    bridge.close().await;
    agent.stop().await;
    server.shutdown().await;
}

#[tokio::test]
async fn e2e_relay_fallback_tunnel() {
    let server = start_server(ServerConfig {
        bind_ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
        rendezvous_port: 0,
        nat_test_port: 0,
        relay_port: 0,
        disable_lan_shortcut: true,
        ..Default::default()
    })
    .await
    .unwrap();

    let mock = spawn_mock_sunshine().await;
    let rz_addr = server.rendezvous_addr.unwrap();
    let nat_port = server.nat_test_addr.unwrap().port();

    let net_cfg = NetworkConfig {
        rendezvous_server: rz_addr.to_string(),
        nat_test_port: nat_port,
        relay_server: Some(server.advertised_relay.clone()),
        server_public_key: Some(server.server_pk_b64.clone()),
        enable_udp_p2p: true,
        enable_tcp_p2p: true,
        enable_ipv6_p2p: false,
        force_relay: true,
        relay_fallback_delay_ms: 0,
        connect_timeout_ms: 8000,
    };

    let host_id = PeerIdentity::generate();
    let agent = start_rendezvous_agent(
        net_cfg.clone(),
        HostBridgeConfig {
            target_base_port: mock.base_port,
            target_host: "127.0.0.1".to_owned(),
        },
        host_id.clone(),
    )
    .await
    .unwrap();
    wait_for_agent_ready(&agent).await;

    let bridge = dial_peer_bridge(
        2,
        &net_cfg,
        &DialOptions {
            peer_id: host_id.id.clone(),
            force_relay: Some(true),
            port_mode: PortMode::Ephemeral,
            token: String::new(),
        },
    )
    .await
    .unwrap();

    assert_eq!(bridge.endpoints.transport_mode, TransportMode::Relay);
    verify_tunnel_traffic(&bridge.endpoints).await;

    bridge.close().await;
    agent.stop().await;
    server.shutdown().await;
}

#[tokio::test]
async fn e2e_lan_direct_tunnel() {
    let server = start_server(ServerConfig {
        bind_ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
        rendezvous_port: 0,
        nat_test_port: 0,
        relay_port: 0,
        disable_lan_shortcut: false,
        ..Default::default()
    })
    .await
    .unwrap();

    let mock = spawn_mock_sunshine().await;
    let rz_addr = server.rendezvous_addr.unwrap();
    let nat_port = server.nat_test_addr.unwrap().port();

    let net_cfg = NetworkConfig {
        rendezvous_server: rz_addr.to_string(),
        nat_test_port: nat_port,
        relay_server: Some(server.advertised_relay.clone()),
        server_public_key: Some(server.server_pk_b64.clone()),
        enable_udp_p2p: true,
        enable_tcp_p2p: true,
        enable_ipv6_p2p: false,
        force_relay: false,
        relay_fallback_delay_ms: 2500,
        connect_timeout_ms: 8000,
    };

    let host_id = PeerIdentity::generate();
    let agent = start_rendezvous_agent(
        net_cfg.clone(),
        HostBridgeConfig {
            target_base_port: mock.base_port,
            target_host: "127.0.0.1".to_owned(),
        },
        host_id.clone(),
    )
    .await
    .unwrap();
    wait_for_agent_ready(&agent).await;

    let bridge = dial_peer_bridge(
        3,
        &net_cfg,
        &DialOptions {
            peer_id: host_id.id.clone(),
            force_relay: Some(false),
            port_mode: PortMode::Ephemeral,
            token: String::new(),
        },
    )
    .await
    .unwrap();

    assert_eq!(bridge.endpoints.transport_mode, TransportMode::LanDirect);
    verify_tunnel_traffic(&bridge.endpoints).await;

    // Ensure IdentityKeyPair test helper link compiles cleanly
    let _ = IdentityKeyPair::decode_server_pk_b64(&server.server_pk_b64).unwrap();

    bridge.close().await;
    agent.stop().await;
    server.shutdown().await;
}
