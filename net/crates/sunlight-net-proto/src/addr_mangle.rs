use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV4};
use std::time::{SystemTime, UNIX_EPOCH};

/// RustDesk-wire-compatible address obfuscation / compact serialization.
pub struct AddrMangle;

#[inline]
pub fn try_into_v4(addr: SocketAddr) -> SocketAddr {
    match addr {
        SocketAddr::V6(v6) if !addr.ip().is_loopback() => {
            if let Some(v4) = v6.ip().to_ipv4_mapped() {
                SocketAddr::new(IpAddr::V4(v4), addr.port())
            } else if let Some(v4) = v6.ip().to_ipv4() {
                SocketAddr::new(IpAddr::V4(v4), addr.port())
            } else {
                addr
            }
        }
        _ => addr,
    }
}

impl AddrMangle {
    pub fn encode(addr: SocketAddr) -> Vec<u8> {
        let addr = try_into_v4(addr);
        match addr {
            SocketAddr::V4(addr_v4) => {
                let tm = (SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or(std::time::Duration::ZERO)
                    .as_micros() as u32) as u128;
                let ip = u32::from_le_bytes(addr_v4.ip().octets()) as u128;
                let port = addr.port() as u128;
                let v = ((ip + tm) << 49) | (tm << 17) | (port + (tm & 0xFFFF));
                let bytes = v.to_le_bytes();
                let mut n_padding = 0;
                for i in bytes.iter().rev() {
                    if *i == 0u8 {
                        n_padding += 1;
                    } else {
                        break;
                    }
                }
                bytes[..(16 - n_padding)].to_vec()
            }
            SocketAddr::V6(addr_v6) => {
                let mut x = addr_v6.ip().octets().to_vec();
                let port: [u8; 2] = addr_v6.port().to_le_bytes();
                x.push(port[0]);
                x.push(port[1]);
                x
            }
        }
    }

    pub fn decode(bytes: &[u8]) -> SocketAddr {
        if bytes.is_empty() {
            return SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0));
        }
        if bytes.len() > 16 {
            if bytes.len() != 18 {
                return SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0));
            }
            let port = u16::from_le_bytes([bytes[16], bytes[17]]);
            let mut octets = [0u8; 16];
            octets.copy_from_slice(&bytes[..16]);
            let ip = Ipv6Addr::from(octets);
            return SocketAddr::new(IpAddr::V6(ip), port);
        }
        let mut padded = [0u8; 16];
        padded[..bytes.len()].copy_from_slice(bytes);
        let number = u128::from_le_bytes(padded);
        let tm = (number >> 17) & (u32::MAX as u128);
        let ip = (((number >> 49).wrapping_sub(tm)) as u32).to_le_bytes();
        let port = (number & 0xFFFFFF).wrapping_sub(tm & 0xFFFF);
        SocketAddr::V4(SocketAddrV4::new(
            Ipv4Addr::new(ip[0], ip[1], ip[2], ip[3]),
            port as u16,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_ipv4_and_ipv6() {
        let v4: SocketAddr = "192.168.16.32:21116".parse().unwrap();
        assert_eq!(AddrMangle::decode(&AddrMangle::encode(v4)), v4);

        let mapped: SocketAddr = "[::ffff:127.0.0.1]:47989".parse().unwrap();
        let plain_v4: SocketAddr = "127.0.0.1:47989".parse().unwrap();
        assert_eq!(AddrMangle::decode(&AddrMangle::encode(mapped)), plain_v4);

        let v6: SocketAddr = "[2001:db8::1]:48010".parse().unwrap();
        assert_eq!(AddrMangle::decode(&AddrMangle::encode(v6)), v6);

        let loopback_v6: SocketAddr = "[::1]:8080".parse().unwrap();
        assert_eq!(
            AddrMangle::decode(&AddrMangle::encode(loopback_v6)),
            loopback_v6
        );
    }
}
