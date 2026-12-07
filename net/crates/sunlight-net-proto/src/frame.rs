use anyhow::{bail, Result};
use bytes::{Buf, BufMut, Bytes, BytesMut};

pub const UDP_PACKET_MAGIC: u8 = b'S'; // 0x53
pub const UDP_HEADER_LEN: usize = 10; // magic(1) + type(1) + seq_le(8)

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum UdpPacketType {
    HandshakeInit = 0x01,
    HandshakeAck = 0x02,
    ReliableMux = 0x10,
    UdpControl = 0x21,
    UdpVideo = 0x22,
    UdpAudio = 0x23,
    KeepalivePing = 0x30,
    KeepalivePong = 0x31,
}

impl UdpPacketType {
    pub fn from_u8(v: u8) -> Result<Self> {
        match v {
            0x01 => Ok(Self::HandshakeInit),
            0x02 => Ok(Self::HandshakeAck),
            0x10 => Ok(Self::ReliableMux),
            0x21 => Ok(Self::UdpControl),
            0x22 => Ok(Self::UdpVideo),
            0x23 => Ok(Self::UdpAudio),
            0x30 => Ok(Self::KeepalivePing),
            0x31 => Ok(Self::KeepalivePong),
            other => bail!("unknown UDP packet type: 0x{other:02x}"),
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct UdpPacketHeader {
    pub pkt_type: UdpPacketType,
    pub seq: u64,
}

impl UdpPacketHeader {
    pub fn encode_into(&self, dst: &mut Vec<u8>, payload: &[u8]) {
        dst.reserve(UDP_HEADER_LEN + payload.len());
        dst.push(UDP_PACKET_MAGIC);
        dst.push(self.pkt_type as u8);
        dst.extend_from_slice(&self.seq.to_le_bytes());
        dst.extend_from_slice(payload);
    }

    pub fn parse(pkt: &[u8]) -> Result<(Self, &[u8])> {
        if pkt.len() < UDP_HEADER_LEN {
            bail!("UDP packet too short: {}", pkt.len());
        }
        if pkt[0] != UDP_PACKET_MAGIC {
            bail!("invalid UDP packet magic: 0x{:02x}", pkt[0]);
        }
        let pkt_type = UdpPacketType::from_u8(pkt[1])?;
        let seq = u64::from_le_bytes(pkt[2..10].try_into()?);
        Ok((Self { pkt_type, seq }, &pkt[10..]))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceKind {
    Http,
    Https,
    Rtsp,
    CustomPort(u16),
}

impl ServiceKind {
    pub fn encode(&self, out: &mut BytesMut) {
        match *self {
            ServiceKind::Http => out.put_u8(0),
            ServiceKind::Https => out.put_u8(1),
            ServiceKind::Rtsp => out.put_u8(2),
            ServiceKind::CustomPort(p) => {
                out.put_u8(3);
                out.put_u16_le(p);
            }
        }
    }

    pub fn decode(buf: &mut Bytes) -> Result<Self> {
        if buf.is_empty() {
            bail!("missing ServiceKind tag");
        }
        match buf.get_u8() {
            0 => Ok(ServiceKind::Http),
            1 => Ok(ServiceKind::Https),
            2 => Ok(ServiceKind::Rtsp),
            3 => {
                if buf.remaining() < 2 {
                    bail!("truncated CustomPort");
                }
                Ok(ServiceKind::CustomPort(buf.get_u16_le()))
            }
            tag => bail!("unknown ServiceKind tag: {tag}"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum UdpChannel {
    Control = 0,
    Video = 1,
    Audio = 2,
}

impl UdpChannel {
    pub fn from_u8(v: u8) -> Result<Self> {
        match v {
            0 => Ok(Self::Control),
            1 => Ok(Self::Video),
            2 => Ok(Self::Audio),
            _ => bail!("unknown UdpChannel: {v}"),
        }
    }
}

/// Multiplexed frames carried inside either KCP ReliableMux (over P2P UDP)
/// or FramedStream (over P2P TCP / LAN / Relay).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TunnelFrame {
    TcpOpen { stream_id: u32, service: ServiceKind },
    TcpData { stream_id: u32, payload: Bytes },
    TcpClose { stream_id: u32 },
    UdpDatagram { channel: UdpChannel, payload: Bytes },
    Ping { ts_us: u64 },
    Pong { ts_us: u64 },
}

impl TunnelFrame {
    pub fn encode(&self) -> Bytes {
        let mut out = BytesMut::with_capacity(64);
        match self {
            TunnelFrame::TcpOpen { stream_id, service } => {
                out.put_u8(1);
                out.put_u32_le(*stream_id);
                service.encode(&mut out);
            }
            TunnelFrame::TcpData { stream_id, payload } => {
                out.put_u8(2);
                out.put_u32_le(*stream_id);
                out.put_slice(payload);
            }
            TunnelFrame::TcpClose { stream_id } => {
                out.put_u8(3);
                out.put_u32_le(*stream_id);
            }
            TunnelFrame::UdpDatagram { channel, payload } => {
                out.put_u8(4);
                out.put_u8(*channel as u8);
                out.put_slice(payload);
            }
            TunnelFrame::Ping { ts_us } => {
                out.put_u8(5);
                out.put_u64_le(*ts_us);
            }
            TunnelFrame::Pong { ts_us } => {
                out.put_u8(6);
                out.put_u64_le(*ts_us);
            }
        }
        out.freeze()
    }

    pub fn decode(mut buf: Bytes) -> Result<Self> {
        if buf.is_empty() {
            bail!("empty TunnelFrame");
        }
        let kind = buf.get_u8();
        match kind {
            1 => {
                if buf.remaining() < 4 {
                    bail!("truncated TcpOpen");
                }
                let stream_id = buf.get_u32_le();
                let service = ServiceKind::decode(&mut buf)?;
                Ok(TunnelFrame::TcpOpen { stream_id, service })
            }
            2 => {
                if buf.remaining() < 4 {
                    bail!("truncated TcpData");
                }
                let stream_id = buf.get_u32_le();
                Ok(TunnelFrame::TcpData {
                    stream_id,
                    payload: buf,
                })
            }
            3 => {
                if buf.remaining() < 4 {
                    bail!("truncated TcpClose");
                }
                Ok(TunnelFrame::TcpClose {
                    stream_id: buf.get_u32_le(),
                })
            }
            4 => {
                if buf.is_empty() {
                    bail!("truncated UdpDatagram");
                }
                let channel = UdpChannel::from_u8(buf.get_u8())?;
                Ok(TunnelFrame::UdpDatagram {
                    channel,
                    payload: buf,
                })
            }
            5 => {
                if buf.remaining() < 8 {
                    bail!("truncated Ping");
                }
                Ok(TunnelFrame::Ping {
                    ts_us: buf.get_u64_le(),
                })
            }
            6 => {
                if buf.remaining() < 8 {
                    bail!("truncated Pong");
                }
                Ok(TunnelFrame::Pong {
                    ts_us: buf.get_u64_le(),
                })
            }
            other => bail!("unknown TunnelFrame kind: {other}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tunnel_frame_roundtrip() {
        let samples = vec![
            TunnelFrame::TcpOpen {
                stream_id: 42,
                service: ServiceKind::Rtsp,
            },
            TunnelFrame::TcpOpen {
                stream_id: 7,
                service: ServiceKind::CustomPort(47996),
            },
            TunnelFrame::TcpData {
                stream_id: 42,
                payload: Bytes::from_static(b"GET /serverinfo HTTP/1.1\r\n\r\n"),
            },
            TunnelFrame::TcpClose { stream_id: 42 },
            TunnelFrame::UdpDatagram {
                channel: UdpChannel::Video,
                payload: Bytes::from_static(&[1, 2, 3, 4]),
            },
            TunnelFrame::Ping { ts_us: 123456789 },
            TunnelFrame::Pong { ts_us: 123456789 },
        ];
        for frame in samples {
            let encoded = frame.encode();
            let decoded = TunnelFrame::decode(encoded).unwrap();
            assert_eq!(decoded, frame);
        }
    }
}
