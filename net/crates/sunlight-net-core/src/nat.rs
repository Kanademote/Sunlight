use crate::config::NatType;
use crate::socket::{connect_tcp_from_local, parse_port, replace_port, resolve_first};
use anyhow::{anyhow, bail, Result};
use bytes::{Bytes, BytesMut};
use futures::{SinkExt, StreamExt};
use protobuf::Message;
use std::time::Duration;
use sunlight_net_proto::rendezvous::{rendezvous_message, RendezvousMessage, TestNatRequest};
use sunlight_net_proto::BytesCodec;
use tokio::net::TcpStream;
use tokio_util::codec::Framed;

/// Frame a TCP connection to open-source RustDesk `hbbs` using `BytesCodec` (plaintext protobuf).
pub fn open_rendezvous_tcp(stream: TcpStream) -> Framed<TcpStream, BytesCodec> {
    let mut framed = Framed::new(stream, BytesCodec::new());
    framed.codec_mut().set_max_packet_length(1024 * 1024);
    framed
}

pub async fn send_rz_tcp(
    framed: &mut Framed<TcpStream, BytesCodec>,
    msg: &RendezvousMessage,
) -> Result<()> {
    framed.send(Bytes::from(msg.write_to_bytes()?)).await?;
    Ok(())
}

pub async fn recv_rz_tcp(framed: &mut Framed<TcpStream, BytesCodec>) -> Result<RendezvousMessage> {
    loop {
        let bytes: BytesMut = framed
            .next()
            .await
            .ok_or_else(|| anyhow!("rendezvous TCP EOF"))??;
        if bytes.is_empty() {
            continue;
        }
        return Ok(RendezvousMessage::parse_from_bytes(&bytes)?);
    }
}

pub fn effective_nat_test_port(rendezvous_server: &str, nat_test_port: u16) -> u16 {
    if nat_test_port > 0 {
        nat_test_port
    } else {
        let rz_port = parse_port(rendezvous_server, 21116);
        rz_port.saturating_sub(1).max(1)
    }
}

/// RustDesk dual-port TCP NAT classification (`rz_port` vs `rz_port - 1` with `SO_REUSEADDR`).
pub async fn test_nat_type(rendezvous_server: &str, nat_test_port: u16) -> Result<NatType> {
    let addr1 = resolve_first(rendezvous_server, 21116).await?;
    let eff_nat_port = effective_nat_test_port(rendezvous_server, nat_test_port);
    let host2 = replace_port(rendezvous_server, eff_nat_port);
    let addr2 = resolve_first(&host2, eff_nat_port).await?;

    let s1 = connect_tcp_from_local(addr1, None, Duration::from_secs(4)).await?;
    let local_addr = s1.local_addr()?;
    let mut f1 = open_rendezvous_tcp(s1);

    let mut req = RendezvousMessage::new();
    req.set_test_nat_request(TestNatRequest {
        serial: 1,
        ..Default::default()
    });
    send_rz_tcp(&mut f1, &req).await?;
    let r1 = tokio::time::timeout(Duration::from_secs(4), recv_rz_tcp(&mut f1)).await??;
    let port1 = match r1.union {
        Some(rendezvous_message::Union::TestNatResponse(t)) => t.port,
        _ => bail!("expected TestNatResponse from primary rendezvous port"),
    };
    drop(f1);

    // Connect to secondary NAT-test port from the exact same local_addr
    let s2 = connect_tcp_from_local(addr2, Some(local_addr), Duration::from_secs(4)).await?;
    let mut f2 = open_rendezvous_tcp(s2);
    send_rz_tcp(&mut f2, &req).await?;
    let r2 = tokio::time::timeout(Duration::from_secs(4), recv_rz_tcp(&mut f2)).await??;
    let port2 = match r2.union {
        Some(rendezvous_message::Union::TestNatResponse(t)) => t.port,
        _ => bail!("expected TestNatResponse from secondary NAT port"),
    };

    if port1 > 0 && port1 == port2 {
        Ok(NatType::Asymmetric)
    } else {
        Ok(NatType::Symmetric)
    }
}
