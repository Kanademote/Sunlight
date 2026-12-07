use crate::bridge::ClientBridge;
use crate::config::{normalize_peer_id, DialOptions, NatType, NetworkConfig, TransportMode};
use crate::nat::{
    prepare_rendezvous_tcp, probe_ipv6_global, probe_udp_nat_port, recv_rz_tcp, send_rz_tcp,
    test_nat_type,
};
use crate::punch::{punch_tcp_until_connected, punch_udp};
use crate::socket::{
    bind_udp_socket, connect_tcp_from_local, ensure_port, replace_port, resolve_first,
};
use crate::transport::{
    start_dual_plane_udp_client, start_stream_client, PeerSessionRunner,
};
use anyhow::{anyhow, bail, Result};
use bytes::Bytes;
use futures::FutureExt;
use protobuf::Message;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};
use sunlight_net_proto::rendezvous::{
    punch_hole_response, rendezvous_message, IdPk, NatType as ProtoNatType, PunchHoleRequest,
    PunchHoleResponse, RelayResponse, RendezvousMessage, RequestRelay,
};
use sunlight_net_proto::{AddrMangle, IdentityKeyPair};
use tokio::net::UdpSocket;
use tokio_util::codec::Framed;

fn decode_signed_id_pk(
    signed_bytes: &[u8],
    expected_peer_id: &str,
    server_pk_b64: Option<&str>,
) -> Result<Option<Vec<u8>>> {
    if signed_bytes.is_empty() {
        return Ok(None);
    }
    let raw_id_pk = match server_pk_b64.map(str::trim).filter(|s| !s.is_empty()) {
        Some(pk_b64) => {
            let rs_pk = IdentityKeyPair::decode_server_pk_b64(pk_b64)?;
            IdentityKeyPair::verify_attached(signed_bytes, &rs_pk)?
        }
        None => {
            if signed_bytes.len() <= 64 {
                return Ok(None);
            }
            signed_bytes[64..].to_vec()
        }
    };
    let id_pk = IdPk::parse_from_bytes(&raw_id_pk)?;
    if id_pk.id != expected_peer_id {
        bail!(
            "server signed IdPk mismatch: expected {expected_peer_id}, got {}",
            id_pk.id
        );
    }
    Ok(Some(id_pk.pk.to_vec()))
}

enum DialLegKind {
    Preferred,
    TcpFallback,
}

enum RacedResult {
    P2p(PeerSessionRunner),
    Relay(PeerSessionRunner),
}

pub async fn dial_peer_bridge(
    tunnel_id: u64,
    net_cfg: &NetworkConfig,
    opts: &DialOptions,
) -> Result<ClientBridge> {
    let peer_id = normalize_peer_id(&opts.peer_id);
    if peer_id.is_empty() {
        bail!("empty peer_id");
    }

    let runner = dial_peer_session(net_cfg, opts, &peer_id).await?;
    ClientBridge::spawn(tunnel_id, peer_id, runner, opts.port_mode).await
}

pub async fn dial_peer_session(
    net_cfg: &NetworkConfig,
    opts: &DialOptions,
    peer_id: &str,
) -> Result<PeerSessionRunner> {
    let rz_host_port = ensure_port(&net_cfg.rendezvous_server, 21116);
    let force_relay = opts.force_relay.unwrap_or(net_cfg.force_relay);

    let local_nat = if force_relay {
        NatType::Symmetric
    } else {
        test_nat_type(
            &rz_host_port,
            net_cfg.nat_test_port,
            net_cfg.server_public_key.as_deref(),
        )
        .await
        .unwrap_or(NatType::Unknown)
    };

    let want_preferred = !force_relay && (net_cfg.enable_udp_p2p || net_cfg.enable_ipv6_p2p);
    let want_tcp_fallback = !force_relay && net_cfg.enable_tcp_p2p && want_preferred;

    let effective_token = if opts.token.trim().is_empty() {
        net_cfg.access_token.as_deref().unwrap_or("").trim().to_owned()
    } else {
        opts.token.trim().to_owned()
    };

    let mut legs = Vec::new();
    if want_preferred || force_relay || !net_cfg.enable_tcp_p2p {
        legs.push(
            dial_leg(
                net_cfg.clone(),
                rz_host_port.clone(),
                peer_id.to_owned(),
                effective_token.clone(),
                force_relay,
                local_nat,
                DialLegKind::Preferred,
            )
            .boxed(),
        );
    }
    if want_tcp_fallback || (!want_preferred && !force_relay && net_cfg.enable_tcp_p2p) {
        legs.push(
            dial_leg(
                net_cfg.clone(),
                rz_host_port.clone(),
                peer_id.to_owned(),
                effective_token.clone(),
                false,
                local_nat,
                DialLegKind::TcpFallback,
            )
            .boxed(),
        );
    }

    if legs.is_empty() {
        bail!("no transport methods enabled");
    }

    // P2P preference arbiter: commit P2P immediately, hold Relay for relay_fallback_delay_ms
    let relay_delay = Duration::from_millis(if force_relay {
        0
    } else {
        net_cfg.relay_fallback_delay_ms
    });

    let mut pending_futs = legs;
    let mut held_relay: Option<PeerSessionRunner> = None;
    let mut relay_deadline: Option<tokio::time::Instant> = None;
    let mut last_err: Option<anyhow::Error> = None;

    while !pending_futs.is_empty() {
        let select_fut = futures::future::select_all(pending_futs);
        if let Some(deadline) = relay_deadline {
            tokio::select! {
                _ = tokio::time::sleep_until(deadline) => {
                    if let Some(r) = held_relay.take() {
                        return Ok(r);
                    }
                    return Err(last_err.unwrap_or_else(|| anyhow!("dial failed")));
                }
                (res, _idx, remaining) = select_fut => {
                    pending_futs = remaining;
                    match res {
                        Ok(RacedResult::P2p(runner)) => return Ok(runner),
                        Ok(RacedResult::Relay(runner)) => {
                            if held_relay.is_none() {
                                held_relay = Some(runner);
                            }
                        }
                        Err(e) => last_err = Some(e),
                    }
                }
            }
        } else {
            let (res, _idx, remaining) = select_fut.await;
            pending_futs = remaining;
            match res {
                Ok(RacedResult::P2p(runner)) => return Ok(runner),
                Ok(RacedResult::Relay(runner)) => {
                    if relay_delay.is_zero() || pending_futs.is_empty() {
                        return Ok(runner);
                    }
                    held_relay = Some(runner);
                    relay_deadline = Some(tokio::time::Instant::now() + relay_delay);
                }
                Err(e) => last_err = Some(e),
            }
        }
    }

    if let Some(r) = held_relay {
        return Ok(r);
    }

    // Reactive relay fallback if direct legs failed without a proactive RelayResponse
    if !force_relay {
        return request_and_connect_relay(net_cfg, &rz_host_port, peer_id, &effective_token).await;
    }

    Err(last_err.unwrap_or_else(|| anyhow!("failed to connect to peer {peer_id}")))
}

async fn dial_leg(
    net_cfg: NetworkConfig,
    rz_host_port: String,
    peer_id: String,
    token: String,
    force_relay: bool,
    local_nat: NatType,
    kind: DialLegKind,
) -> Result<RacedResult> {
    let rz_addr = resolve_first(&rz_host_port, 21116).await?;
    let tcp_stream =
        connect_tcp_from_local(rz_addr, None, Duration::from_millis(net_cfg.connect_timeout_ms))
            .await?;
    let my_local_addr = tcp_stream.local_addr()?;

    let (udp_sock, udp_port) = match (&kind, force_relay, net_cfg.enable_udp_p2p) {
        (DialLegKind::Preferred, false, true) => {
            match probe_udp_nat_port(rz_addr, Duration::from_millis(1200)).await {
                Ok((s, p)) => (Some(s), p as i32),
                Err(_) => (None, 0),
            }
        }
        _ => (None, 0),
    };

    let (v6_sock, v6_mangled) = match (&kind, force_relay, net_cfg.enable_ipv6_p2p) {
        (DialLegKind::Preferred, false, true) => {
            if let Some(v6_ip) = probe_ipv6_global() {
                if let Ok(s) = bind_udp_socket(SocketAddr::new(v6_ip, 0)) {
                    let m = s
                        .local_addr()
                        .map(|a| AddrMangle::encode(a).into())
                        .unwrap_or_default();
                    (Some(s), m)
                } else {
                    (None, Bytes::new())
                }
            } else {
                (None, Bytes::new())
            }
        }
        _ => (None, Bytes::new()),
    };

    let (mut framed, mut cipher) = prepare_rendezvous_tcp(
        tcp_stream,
        net_cfg.server_public_key.as_deref(),
        false,
    )
    .await?;

    let proto_nat = match local_nat {
        NatType::Unknown => ProtoNatType::UNKNOWN_NAT,
        NatType::Asymmetric => ProtoNatType::ASYMMETRIC,
        NatType::Symmetric => ProtoNatType::SYMMETRIC,
    };

    let mut req = RendezvousMessage::new();
    let phr_req = PunchHoleRequest {
        id: peer_id.clone(),
        nat_type: proto_nat.into(),
        token: token.clone(),
        udp_port,
        force_relay,
        socket_addr_v6: v6_mangled,
        version: env!("CARGO_PKG_VERSION").to_owned(),
        ..Default::default()
    };
    req.set_punch_hole_request(phr_req);
    send_rz_tcp(&mut framed, &mut cipher, &req).await?;

    let resp = tokio::time::timeout(
        Duration::from_millis(net_cfg.connect_timeout_ms),
        recv_rz_tcp(&mut framed, &mut cipher),
    )
    .await??;

    // Release TCP socket immediately so TCP simultaneous open can reuse `my_local_addr`
    drop(framed);

    match resp.union {
        Some(rendezvous_message::Union::PunchHoleResponse(phr)) => {
            if phr.socket_addr.is_empty() {
                if !phr.other_failure.is_empty() {
                    bail!("rendezvous error: {}", phr.other_failure);
                }
                bail!("rendezvous punch failed: {:?}", phr.failure.enum_value());
            }
            let peer_pk = decode_signed_id_pk(
                &phr.pk,
                &peer_id,
                net_cfg.server_public_key.as_deref(),
            )?;
            let runner = finish_punch_hole_response(
                &net_cfg,
                &rz_host_port,
                &peer_id,
                peer_pk,
                phr,
                my_local_addr,
                udp_sock,
                v6_sock,
            )
            .await?;
            Ok(RacedResult::P2p(runner))
        }
        Some(rendezvous_message::Union::RelayResponse(rr)) => {
            if !rr.refuse_reason.is_empty() {
                bail!("relay refused: {}", rr.refuse_reason);
            }
            let peer_pk = match rr.union {
                Some(sunlight_net_proto::rendezvous::relay_response::Union::Pk(ref pk)) => {
                    decode_signed_id_pk(pk, &peer_id, net_cfg.server_public_key.as_deref())?
                }
                _ => None,
            };
            let relay_srv = if rr.relay_server.is_empty() {
                net_cfg
                    .relay_server
                    .clone()
                    .unwrap_or_else(|| replace_port(&rz_host_port, 21117))
            } else {
                rr.relay_server
            };
            let runner =
                connect_hbbr_relay(&relay_srv, rr.uuid, &peer_id, peer_pk.as_deref()).await?;
            Ok(RacedResult::Relay(runner))
        }
        other => bail!("unexpected response from hbbs: {:?}", other),
    }
}

#[allow(clippy::too_many_arguments)]
async fn finish_punch_hole_response(
    net_cfg: &NetworkConfig,
    rz_host_port: &str,
    peer_id: &str,
    peer_pk: Option<Vec<u8>>,
    phr: PunchHoleResponse,
    my_local_addr: SocketAddr,
    udp_sock: Option<Arc<UdpSocket>>,
    v6_sock: Option<Arc<UdpSocket>>,
) -> Result<PeerSessionRunner> {
    let peer_addr = AddrMangle::decode(&phr.socket_addr);
    let peer_addr_v6 = AddrMangle::decode(&phr.socket_addr_v6);
    let is_local = matches!(
        phr.union,
        Some(punch_hole_response::Union::IsLocal(true))
    );
    let timeout_dur = Duration::from_millis(net_cfg.connect_timeout_ms);

    if is_local {
        let stream = connect_tcp_from_local(peer_addr, None, timeout_dur).await?;
        return start_stream_client(
            stream,
            peer_id,
            peer_pk.as_deref(),
            TransportMode::LanDirect,
            true,
        )
        .await;
    }

    let mut attempts: Vec<futures::future::BoxFuture<'_, Result<PeerSessionRunner>>> = Vec::new();

    if phr.is_udp {
        if let Some(sock) = udp_sock {
            let pk_c = peer_pk.clone();
            attempts.push(
                async move {
                    let _ = punch_udp(&sock, peer_addr, false, timeout_dur).await?;
                    start_dual_plane_udp_client(
                        sock,
                        peer_addr,
                        peer_id,
                        pk_c.as_deref(),
                        TransportMode::P2pUdp,
                    )
                    .await
                }
                .boxed(),
            );
        }
    } else if net_cfg.enable_tcp_p2p && peer_addr.port() > 0 {
        let pk_c = peer_pk.clone();
        attempts.push(
            async move {
                let stream = punch_tcp_until_connected(peer_addr, my_local_addr, timeout_dur).await?;
                start_stream_client(
                    stream,
                    peer_id,
                    pk_c.as_deref(),
                    TransportMode::P2pTcp,
                    true,
                )
                .await
            }
            .boxed(),
        );
    }

    if let Some(sock_v6) = v6_sock {
        if peer_addr_v6.port() > 0 {
            let pk_c = peer_pk.clone();
            attempts.push(
                async move {
                    let _ = punch_udp(&sock_v6, peer_addr_v6, false, timeout_dur).await?;
                    start_dual_plane_udp_client(
                        sock_v6,
                        peer_addr_v6,
                        peer_id,
                        pk_c.as_deref(),
                        TransportMode::P2pIpv6Udp,
                    )
                    .await
                }
                .boxed(),
            );
        }
    }

    if !attempts.is_empty() {
        if let Ok((runner, _)) = futures::future::select_ok(attempts).await {
            return Ok(runner);
        }
    }

    // Fallback to reactive relay if phr included a relay_server
    let _ = rz_host_port;
    bail!("direct P2P attempts failed for {peer_id}")
}

async fn request_and_connect_relay(
    net_cfg: &NetworkConfig,
    rz_host_port: &str,
    peer_id: &str,
    token: &str,
) -> Result<PeerSessionRunner> {
    let rz_addr = resolve_first(rz_host_port, 21116).await?;
    let stream = connect_tcp_from_local(rz_addr, None, Duration::from_secs(6)).await?;
    let (mut framed, mut cipher) =
        prepare_rendezvous_tcp(stream, net_cfg.server_public_key.as_deref(), false).await?;

    let uuid = uuid::Uuid::new_v4().to_string();
    let relay_srv = net_cfg
        .relay_server
        .clone()
        .unwrap_or_else(|| replace_port(rz_host_port, 21117));

    let mut req = RendezvousMessage::new();
    req.set_request_relay(RequestRelay {
        id: peer_id.to_owned(),
        uuid: uuid.clone(),
        relay_server: relay_srv.clone(),
        secure: true,
        token: token.to_owned(),
        ..Default::default()
    });
    send_rz_tcp(&mut framed, &mut cipher, &req).await?;

    let resp = tokio::time::timeout(
        Duration::from_millis(net_cfg.connect_timeout_ms),
        recv_rz_tcp(&mut framed, &mut cipher),
    )
    .await??;

    let Some(rendezvous_message::Union::RelayResponse(rr)) = resp.union else {
        bail!("expected RelayResponse from hbbs");
    };
    if !rr.refuse_reason.is_empty() {
        bail!("relay refused: {}", rr.refuse_reason);
    }
    let peer_pk = match rr.union {
        Some(sunlight_net_proto::rendezvous::relay_response::Union::Pk(ref pk)) => {
            decode_signed_id_pk(pk, peer_id, net_cfg.server_public_key.as_deref())?
        }
        _ => None,
    };
    let final_relay = if rr.relay_server.is_empty() {
        relay_srv
    } else {
        rr.relay_server
    };
    connect_hbbr_relay(&final_relay, uuid, peer_id, peer_pk.as_deref()).await
}

async fn connect_hbbr_relay(
    relay_server: &str,
    uuid: String,
    peer_id: &str,
    peer_pk: Option<&[u8]>,
) -> Result<PeerSessionRunner> {
    let relay_addr = resolve_first(relay_server, 21117).await?;
    let stream = connect_tcp_from_local(relay_addr, None, Duration::from_secs(6)).await?;
    let mut framed = Framed::new(stream, sunlight_net_proto::BytesCodec::new());
    let mut req = RendezvousMessage::new();
    req.set_request_relay(RequestRelay {
        uuid,
        ..Default::default()
    });
    use futures::SinkExt;
    framed.send(Bytes::from(req.write_to_bytes()?)).await?;
    let raw_stream = framed.into_inner();
    start_stream_client(raw_stream, peer_id, peer_pk, TransportMode::Relay, true).await
}
