use crate::bridge::ClientBridge;
use crate::config::{normalize_peer_id, DialOptions, NatType, NetworkConfig, TransportMode};
use crate::nat::{test_nat_type, RendezvousTcp};
use crate::punch::punch_tcp_until_connected;
use crate::socket::{connect_tcp_from_local, ensure_port, parse_port, replace_port, resolve_first};
use crate::transport::{start_stream_client, PeerSessionRunner};
use anyhow::{bail, Result};
use bytes::Bytes;
use futures::SinkExt;
use protobuf::Message;
use std::net::SocketAddr;
use std::time::Duration;
use sunlight_net_proto::rendezvous::{
    punch_hole_response, rendezvous_message, IdPk, NatType as ProtoNatType, PunchHoleRequest,
    PunchHoleResponse, RendezvousMessage, RequestRelay,
};
use sunlight_net_proto::{AddrMangle, IdentityKeyPair};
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

fn default_relay_addr(net_cfg: &NetworkConfig, rz_host_port: &str) -> String {
    let default_relay_port = parse_port(rz_host_port, 21116).saturating_add(1);
    net_cfg
        .relay_server
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| ensure_port(s, default_relay_port))
        .unwrap_or_else(|| replace_port(rz_host_port, default_relay_port))
}

pub async fn dial_peer_session(
    net_cfg: &NetworkConfig,
    opts: &DialOptions,
    peer_id: &str,
) -> Result<PeerSessionRunner> {
    let rz_host_port = ensure_port(&net_cfg.rendezvous_server, 21116);
    let licence_key = net_cfg
        .server_public_key
        .as_deref()
        .unwrap_or("")
        .trim()
        .to_owned();
    let token = opts.token.as_deref().unwrap_or("").trim().to_owned();
    let force_relay = opts.force_relay.unwrap_or(net_cfg.force_relay);

    if force_relay || !net_cfg.enable_tcp_p2p {
        return request_and_connect_relay(
            net_cfg,
            &rz_host_port,
            peer_id,
            &licence_key,
            &token,
            None,
        )
        .await;
    }

    let local_nat = test_nat_type(&rz_host_port, net_cfg.nat_test_port)
        .await
        .unwrap_or(NatType::Unknown);

    let rz_addr = resolve_first(&rz_host_port, 21116).await?;
    let tcp_stream =
        connect_tcp_from_local(rz_addr, None, Duration::from_millis(net_cfg.connect_timeout_ms))
            .await?;
    let my_local_addr = tcp_stream.local_addr()?;
    let mut rz = RendezvousTcp::new(tcp_stream);
    if !licence_key.is_empty() && !token.is_empty() {
        let _ = rz
            .try_secure_tcp(&licence_key, Duration::from_millis(700))
            .await?;
    }

    let proto_nat = match local_nat {
        NatType::Unknown => ProtoNatType::UNKNOWN_NAT,
        NatType::Asymmetric => ProtoNatType::ASYMMETRIC,
        NatType::Symmetric => ProtoNatType::SYMMETRIC,
    };

    let mut req = RendezvousMessage::new();
    req.set_punch_hole_request(PunchHoleRequest {
        id: peer_id.to_owned(),
        nat_type: proto_nat.into(),
        licence_key: licence_key.clone(),
        token: token.clone(),
        version: env!("CARGO_PKG_VERSION").to_owned(),
        ..Default::default()
    });
    rz.send(&req).await?;

    let resp = tokio::time::timeout(
        Duration::from_millis(net_cfg.connect_timeout_ms),
        rz.recv_non_kx(),
    )
    .await??;

    // Release TCP socket immediately so TCP simultaneous open can reuse `my_local_addr`
    drop(rz);

    match resp.union {
        Some(rendezvous_message::Union::PunchHoleResponse(phr)) => {
            if phr.socket_addr.is_empty() {
                if !phr.other_failure.is_empty() {
                    bail!("{}", phr.other_failure);
                }
                match phr.failure.enum_value() {
                    Ok(punch_hole_response::Failure::LICENSE_MISMATCH) => {
                        bail!("Server Key mismatch (LICENSE_MISMATCH)")
                    }
                    Ok(punch_hole_response::Failure::ID_NOT_EXIST) => {
                        bail!("Peer ID '{peer_id}' does not exist on rendezvous server")
                    }
                    Ok(punch_hole_response::Failure::OFFLINE) => {
                        bail!("Peer '{peer_id}' is currently offline")
                    }
                    Ok(punch_hole_response::Failure::LICENSE_OVERUSE) => {
                        bail!("License overuse (LICENSE_OVERUSE)")
                    }
                    other => bail!("rendezvous punch failed: {other:?}"),
                }
            }

            let peer_pk = decode_signed_id_pk(
                &phr.pk,
                peer_id,
                net_cfg.server_public_key.as_deref(),
            )?;
            let fallback_relay = (!phr.relay_server.trim().is_empty())
                .then(|| phr.relay_server.clone());

            match finish_punch_hole_response(
                net_cfg,
                peer_id,
                peer_pk,
                phr,
                my_local_addr,
            )
            .await
            {
                Ok(runner) => Ok(runner),
                Err(_) => {
                    request_and_connect_relay(
                        net_cfg,
                        &rz_host_port,
                        peer_id,
                        &licence_key,
                        &token,
                        fallback_relay,
                    )
                    .await
                }
            }
        }
        Some(rendezvous_message::Union::RelayResponse(rr)) => {
            if !rr.refuse_reason.is_empty() {
                bail!("{}", rr.refuse_reason);
            }
            let peer_pk = match rr.union {
                Some(sunlight_net_proto::rendezvous::relay_response::Union::Pk(ref pk)) => {
                    decode_signed_id_pk(pk, peer_id, net_cfg.server_public_key.as_deref())?
                }
                _ => None,
            };
            let relay_srv = if rr.relay_server.trim().is_empty() {
                default_relay_addr(net_cfg, &rz_host_port)
            } else {
                rr.relay_server
            };
            let default_relay_port = parse_port(&rz_host_port, 21116).saturating_add(1);
            connect_hbbr_relay(
                &relay_srv,
                default_relay_port,
                rr.uuid,
                &licence_key,
                peer_id,
                peer_pk.as_deref(),
            )
            .await
        }
        other => bail!("unexpected response from hbbs: {:?}", other),
    }
}

async fn finish_punch_hole_response(
    net_cfg: &NetworkConfig,
    peer_id: &str,
    peer_pk: Option<Vec<u8>>,
    phr: PunchHoleResponse,
    my_local_addr: SocketAddr,
) -> Result<PeerSessionRunner> {
    let peer_addr = AddrMangle::decode(&phr.socket_addr);
    let is_local = matches!(phr.union, Some(punch_hole_response::Union::IsLocal(true)));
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

    if peer_addr.port() == 0 {
        bail!("invalid peer address from hbbs");
    }

    let direct_timeout = timeout_dur.min(Duration::from_millis(4500));
    let stream = punch_tcp_until_connected(peer_addr, my_local_addr, direct_timeout).await?;
    start_stream_client(
        stream,
        peer_id,
        peer_pk.as_deref(),
        TransportMode::P2pTcp,
        true,
    )
    .await
}

async fn request_and_connect_relay(
    net_cfg: &NetworkConfig,
    rz_host_port: &str,
    peer_id: &str,
    licence_key: &str,
    token: &str,
    advertised_relay: Option<String>,
) -> Result<PeerSessionRunner> {
    let rz_addr = resolve_first(rz_host_port, 21116).await?;
    let stream = connect_tcp_from_local(rz_addr, None, Duration::from_secs(6)).await?;
    let mut rz = RendezvousTcp::new(stream);
    if !licence_key.is_empty() && !token.is_empty() {
        let _ = rz
            .try_secure_tcp(licence_key, Duration::from_millis(700))
            .await?;
    }

    let default_relay_port = parse_port(rz_host_port, 21116).saturating_add(1);
    let uuid = uuid::Uuid::new_v4().to_string();
    let relay_srv = advertised_relay
        .filter(|s| !s.trim().is_empty())
        .map(|s| ensure_port(&s, default_relay_port))
        .unwrap_or_else(|| default_relay_addr(net_cfg, rz_host_port));

    let mut req = RendezvousMessage::new();
    req.set_request_relay(RequestRelay {
        id: peer_id.to_owned(),
        uuid: uuid.clone(),
        relay_server: relay_srv.clone(),
        secure: true,
        licence_key: licence_key.to_owned(),
        token: token.to_owned(),
        ..Default::default()
    });
    rz.send(&req).await?;

    let resp = tokio::time::timeout(
        Duration::from_millis(net_cfg.connect_timeout_ms),
        rz.recv_non_kx(),
    )
    .await??;

    let Some(rendezvous_message::Union::RelayResponse(rr)) = resp.union else {
        bail!("expected RelayResponse from hbbs");
    };
    if !rr.refuse_reason.is_empty() {
        bail!("{}", rr.refuse_reason);
    }
    let peer_pk = match rr.union {
        Some(sunlight_net_proto::rendezvous::relay_response::Union::Pk(ref pk)) => {
            decode_signed_id_pk(pk, peer_id, net_cfg.server_public_key.as_deref())?
        }
        _ => None,
    };
    let final_relay = if rr.relay_server.trim().is_empty() {
        relay_srv
    } else {
        rr.relay_server
    };
    connect_hbbr_relay(
        &final_relay,
        default_relay_port,
        uuid,
        licence_key,
        peer_id,
        peer_pk.as_deref(),
    )
    .await
}

async fn connect_hbbr_relay(
    relay_server: &str,
    default_relay_port: u16,
    uuid: String,
    licence_key: &str,
    peer_id: &str,
    peer_pk: Option<&[u8]>,
) -> Result<PeerSessionRunner> {
    let relay_addr = resolve_first(relay_server, default_relay_port).await?;
    let stream = connect_tcp_from_local(relay_addr, None, Duration::from_secs(6)).await?;
    let mut framed = Framed::new(stream, sunlight_net_proto::BytesCodec::new());
    let mut req = RendezvousMessage::new();
    req.set_request_relay(RequestRelay {
        id: peer_id.to_owned(),
        uuid,
        licence_key: licence_key.to_owned(),
        ..Default::default()
    });
    framed.send(Bytes::from(req.write_to_bytes()?)).await?;
    let raw_stream = framed.into_inner();
    start_stream_client(raw_stream, peer_id, peer_pk, TransportMode::Relay, true).await
}
