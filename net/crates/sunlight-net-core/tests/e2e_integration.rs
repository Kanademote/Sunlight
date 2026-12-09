use std::time::Duration;
use sunlight_net_core::mock_rustdesk_server::{MockRustDeskServer, MockServerOptions};
use sunlight_net_core::{
    dial_peer_bridge, query_online_states, start_rendezvous_agent, test_nat_type, DialOptions,
    HostBridgeConfig, NatType, NetworkConfig, PeerIdentity, PortMode, TransportMode,
};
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
            let http = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, base_port)).ok()?;
            let https = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, base_port - 5)).ok()?;
            let rtsp = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, base_port + 21)).ok()?;
            let vid = std::net::UdpSocket::bind((std::net::Ipv4Addr::LOCALHOST, base_port + 9)).ok()?;
            let ctrl = std::net::UdpSocket::bind((std::net::Ipv4Addr::LOCALHOST, base_port + 10)).ok()?;
            let aud = std::net::UdpSocket::bind((std::net::Ipv4Addr::LOCALHOST, base_port + 11)).ok()?;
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
                (std::sync::Arc::new(vid_u), b"VID-STREAM:".as_slice()),
                (std::sync::Arc::new(ctrl_u), b"CTRL-ACK:".as_slice()),
                (std::sync::Arc::new(aud_u), b"AUD-STREAM:".as_slice()),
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

    for (port, expected_prefix, ping) in [
        (ep.video_port, "VID-STREAM:", "SS_PING_VIDEO"),
        (ep.control_port, "CTRL-ACK:", "ENET_SYN_CTRL"),
        (ep.audio_port, "AUD-STREAM:", "SS_PING_AUDIO"),
    ] {
        let cli_udp = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let dst: std::net::SocketAddr = format!("127.0.0.1:{port}").parse().unwrap();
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
async fn e2e_oss_rustdesk_nat_and_p2p_tcp_with_key() {
    let srv = MockRustDeskServer::start(MockServerOptions {
        require_key: true,
        same_intranet: false,
        always_relay: false,
        ..Default::default()
    })
    .await
    .unwrap();

    let nt = test_nat_type(&srv.rz_addr.to_string(), srv.nat_addr.port())
        .await
        .unwrap();
    assert_eq!(nt, NatType::Asymmetric);

    let mock = spawn_mock_sunshine().await;
    let net_cfg = NetworkConfig {
        rendezvous_server: srv.rz_addr.to_string(),
        nat_test_port: srv.nat_addr.port(),
        relay_server: Some(srv.relay_addr.to_string()),
        server_public_key: Some(srv.server_pk_b64.clone()),
        enable_tcp_p2p: true,
        force_relay: false,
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
            token: None,
            force_relay: Some(false),
            port_mode: PortMode::Ephemeral,
        },
    )
    .await
    .unwrap();

    assert_eq!(bridge.endpoints.transport_mode, TransportMode::P2pTcp);
    verify_tunnel_traffic(&bridge.endpoints).await;

    bridge.close().await;
    agent.stop().await;
    srv.shutdown().await;
}

#[tokio::test]
async fn e2e_oss_rustdesk_lan_direct_and_relay_with_key() {
    let srv = MockRustDeskServer::start(MockServerOptions {
        require_key: true,
        same_intranet: true,
        always_relay: false,
        ..Default::default()
    })
    .await
    .unwrap();

    let mock = spawn_mock_sunshine().await;
    let net_cfg = NetworkConfig {
        rendezvous_server: srv.rz_addr.to_string(),
        nat_test_port: srv.nat_addr.port(),
        relay_server: Some(srv.relay_addr.to_string()),
        server_public_key: Some(srv.server_pk_b64.clone()),
        enable_tcp_p2p: true,
        force_relay: false,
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

    let lan_bridge = dial_peer_bridge(
        2,
        &net_cfg,
        &DialOptions {
            peer_id: host_id.id.clone(),
            token: None,
            force_relay: Some(false),
            port_mode: PortMode::Ephemeral,
        },
    )
    .await
    .unwrap();
    assert_eq!(lan_bridge.endpoints.transport_mode, TransportMode::LanDirect);
    verify_tunnel_traffic(&lan_bridge.endpoints).await;
    lan_bridge.close().await;

    let relay_bridge = dial_peer_bridge(
        3,
        &net_cfg,
        &DialOptions {
            peer_id: host_id.id.clone(),
            token: None,
            force_relay: Some(true),
            port_mode: PortMode::Ephemeral,
        },
    )
    .await
    .unwrap();
    assert_eq!(relay_bridge.endpoints.transport_mode, TransportMode::Relay);
    verify_tunnel_traffic(&relay_bridge.endpoints).await;
    relay_bridge.close().await;

    agent.stop().await;
    srv.shutdown().await;
}

#[tokio::test]
async fn e2e_oss_rustdesk_wrong_key_rejected() {
    let srv = MockRustDeskServer::start(MockServerOptions {
        require_key: true,
        same_intranet: false,
        always_relay: false,
        ..Default::default()
    })
    .await
    .unwrap();

    let host_cfg = NetworkConfig {
        rendezvous_server: srv.rz_addr.to_string(),
        nat_test_port: srv.nat_addr.port(),
        relay_server: Some(srv.relay_addr.to_string()),
        server_public_key: Some(srv.server_pk_b64.clone()),
        enable_tcp_p2p: true,
        force_relay: false,
        connect_timeout_ms: 5000,
    };

    let host_id = PeerIdentity::generate();
    let agent = start_rendezvous_agent(host_cfg, HostBridgeConfig::default(), host_id.clone())
        .await
        .unwrap();
    wait_for_agent_ready(&agent).await;

    let wrong_cfg = NetworkConfig {
        rendezvous_server: srv.rz_addr.to_string(),
        nat_test_port: srv.nat_addr.port(),
        relay_server: Some(srv.relay_addr.to_string()),
        server_public_key: None,
        enable_tcp_p2p: true,
        force_relay: false,
        connect_timeout_ms: 4000,
    };

    let err = dial_peer_bridge(
        99,
        &wrong_cfg,
        &DialOptions {
            peer_id: host_id.id.clone(),
            token: None,
            force_relay: Some(false),
            port_mode: PortMode::Ephemeral,
        },
    )
    .await
    .err()
    .expect("dial with missing server key should fail");
    assert!(
        err.to_string().contains("LICENSE_MISMATCH"),
        "unexpected error: {err}"
    );

    agent.stop().await;
    srv.shutdown().await;
}

#[tokio::test]
async fn e2e_pro_rustdesk_key_exchange_required_token_and_online() {
    let srv = MockRustDeskServer::start(MockServerOptions {
        require_key: true,
        same_intranet: false,
        always_relay: false,
        send_tcp_key_exchange: true,
        required_token: Some("valid-user-token".to_owned()),
    })
    .await
    .unwrap();

    // NAT test must still succeed when hbbs pushes KeyExchange immediately
    let nt = test_nat_type(&srv.rz_addr.to_string(), srv.nat_addr.port())
        .await
        .unwrap();
    assert_eq!(nt, NatType::Asymmetric);

    let mock = spawn_mock_sunshine().await;
    let net_cfg = NetworkConfig {
        rendezvous_server: srv.rz_addr.to_string(),
        nat_test_port: srv.nat_addr.port(),
        relay_server: Some(srv.relay_addr.to_string()),
        server_public_key: Some(srv.server_pk_b64.clone()),
        enable_tcp_p2p: true,
        force_relay: false,
        connect_timeout_ms: 8000,
    };

    // Host registers without needing login or token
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

    // Online status check on port 21115 (custom mock port)
    let online = query_online_states(
        &srv.rz_addr.to_string(),
        srv.nat_addr.port(),
        "999888777",
        &[host_id.id.clone(), "000000000".to_owned()],
    )
    .await
    .unwrap();
    assert_eq!(online, vec![true, false]);

    // Dial without login token -> exact server error "Not login"
    let err = dial_peer_bridge(
        10,
        &net_cfg,
        &DialOptions {
            peer_id: host_id.id.clone(),
            token: None,
            force_relay: Some(false),
            port_mode: PortMode::Ephemeral,
        },
    )
    .await
    .err()
    .expect("dial without login token should fail");
    assert!(
        err.to_string().contains("Not login"),
        "unexpected error: {err}"
    );

    // Dial with valid token -> KeyExchange + P2P/Relay tunnel succeeds
    let bridge = dial_peer_bridge(
        11,
        &net_cfg,
        &DialOptions {
            peer_id: host_id.id.clone(),
            token: Some("valid-user-token".to_owned()),
            force_relay: Some(false),
            port_mode: PortMode::Ephemeral,
        },
    )
    .await
    .unwrap();
    verify_tunnel_traffic(&bridge.endpoints).await;
    bridge.close().await;

    agent.stop().await;
    srv.shutdown().await;
}

#[tokio::test]
async fn e2e_relay_full_duplex_under_video_burst() {
    let srv = MockRustDeskServer::start(MockServerOptions {
        require_key: true,
        same_intranet: false,
        always_relay: true,
        ..Default::default()
    })
    .await
    .unwrap();

    // Custom mock Sunshine that blasts 250 1024-byte Video packets on first video ping
    // while concurrently echoing Audio and Control packets.
    let mut base_port = 55000u16;
    let (vid_u, ctrl_u, aud_u) = loop {
        let try_bind = || {
            let v = std::net::UdpSocket::bind((std::net::Ipv4Addr::LOCALHOST, base_port + 9)).ok()?;
            let c = std::net::UdpSocket::bind((std::net::Ipv4Addr::LOCALHOST, base_port + 10)).ok()?;
            let a = std::net::UdpSocket::bind((std::net::Ipv4Addr::LOCALHOST, base_port + 11)).ok()?;
            v.set_nonblocking(true).ok()?;
            c.set_nonblocking(true).ok()?;
            a.set_nonblocking(true).ok()?;
            Some((
                UdpSocket::from_std(v).ok()?,
                UdpSocket::from_std(c).ok()?,
                UdpSocket::from_std(a).ok()?,
            ))
        };
        if let Some(socks) = try_bind() {
            break socks;
        }
        base_port += 40;
    };

    let vid_u = std::sync::Arc::new(vid_u);
    let ctrl_u = std::sync::Arc::new(ctrl_u);
    let aud_u = std::sync::Arc::new(aud_u);

    let vid_task = tokio::spawn({
        let vid_u = vid_u.clone();
        async move {
            let mut buf = [0u8; 2048];
            if let Ok((_n, src)) = vid_u.recv_from(&mut buf).await {
                for seq in 0u32..250 {
                    let mut pkt = vec![0x56u8; 1024];
                    pkt[..4].copy_from_slice(&seq.to_le_bytes());
                    let _ = vid_u.send_to(&pkt, src).await;
                }
            }
        }
    });
    let mut echo_tasks = Vec::new();
    for (sock, tag) in [(ctrl_u, b"C:"), (aud_u, b"A:")] {
        echo_tasks.push(tokio::spawn(async move {
            let mut buf = [0u8; 2048];
            while let Ok((n, src)) = sock.recv_from(&mut buf).await {
                let mut reply = tag.to_vec();
                reply.extend_from_slice(&buf[..n]);
                let _ = sock.send_to(&reply, src).await;
            }
        }));
    }

    let net_cfg = NetworkConfig {
        rendezvous_server: srv.rz_addr.to_string(),
        nat_test_port: srv.nat_addr.port(),
        relay_server: Some(srv.relay_addr.to_string()),
        server_public_key: Some(srv.server_pk_b64.clone()),
        enable_tcp_p2p: false,
        force_relay: true,
        connect_timeout_ms: 8000,
    };

    let host_id = PeerIdentity::generate();
    let agent = start_rendezvous_agent(
        net_cfg.clone(),
        HostBridgeConfig {
            target_base_port: base_port,
            target_host: "127.0.0.1".to_owned(),
        },
        host_id.clone(),
    )
    .await
    .unwrap();
    wait_for_agent_ready(&agent).await;

    let bridge = dial_peer_bridge(
        12,
        &net_cfg,
        &DialOptions {
            peer_id: host_id.id.clone(),
            token: None,
            force_relay: Some(true),
            port_mode: PortMode::Ephemeral,
        },
    )
    .await
    .unwrap();
    assert_eq!(bridge.endpoints.transport_mode, TransportMode::Relay);

    let ep = bridge.endpoints.clone();
    let cli_vid = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let cli_ctrl = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let cli_aud = UdpSocket::bind("127.0.0.1:0").await.unwrap();

    // Trigger host 250-packet video burst while simultaneously exchanging Audio & Control round-trips
    cli_vid
        .send_to(b"START_BURST", ("127.0.0.1", ep.video_port))
        .await
        .unwrap();

    let (vid_res, ctrl_res, aud_res) = tokio::join!(
        async {
            let mut seen = std::collections::HashSet::new();
            let mut buf = [0u8; 2048];
            let deadline = tokio::time::Instant::now() + Duration::from_secs(6);
            while seen.len() < 250 && tokio::time::Instant::now() < deadline {
                if let Ok(Ok((n, _))) =
                    tokio::time::timeout(Duration::from_millis(500), cli_vid.recv_from(&mut buf))
                        .await
                {
                    if n == 1024 {
                        let seq = u32::from_le_bytes(buf[..4].try_into().unwrap());
                        seen.insert(seq);
                    }
                }
            }
            seen.len()
        },
        async {
            let mut buf = [0u8; 2048];
            let mut ok_count = 0usize;
            for i in 0..20usize {
                let msg = format!("ctrl-{i}");
                cli_ctrl
                    .send_to(msg.as_bytes(), ("127.0.0.1", ep.control_port))
                    .await
                    .unwrap();
                if let Ok(Ok((n, _))) =
                    tokio::time::timeout(Duration::from_secs(2), cli_ctrl.recv_from(&mut buf)).await
                {
                    if &buf[..n] == format!("C:{msg}").as_bytes() {
                        ok_count += 1;
                    }
                }
            }
            ok_count
        },
        async {
            let mut buf = [0u8; 2048];
            let mut ok_count = 0usize;
            for i in 0..20usize {
                let msg = format!("aud-{i}");
                cli_aud
                    .send_to(msg.as_bytes(), ("127.0.0.1", ep.audio_port))
                    .await
                    .unwrap();
                if let Ok(Ok((n, _))) =
                    tokio::time::timeout(Duration::from_secs(2), cli_aud.recv_from(&mut buf)).await
                {
                    if &buf[..n] == format!("A:{msg}").as_bytes() {
                        ok_count += 1;
                    }
                }
            }
            ok_count
        }
    );

    assert_eq!(vid_res, 250, "expected all 250 burst video packets");
    assert_eq!(ctrl_res, 20, "expected all 20 concurrent control round-trips");
    assert_eq!(aud_res, 20, "expected all 20 concurrent audio round-trips");

    vid_task.abort();
    for t in echo_tasks {
        t.abort();
    }
    bridge.close().await;
    agent.stop().await;
    srv.shutdown().await;
}
