use anyhow::{anyhow, Result};
use socket2::{Domain, Protocol, Socket, Type};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::{TcpListener, TcpStream, UdpSocket};

pub fn ensure_port(host: &str, default_port: u16) -> String {
    let trimmed = host.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return format!("127.0.0.1:{default_port}");
    }
    if trimmed.starts_with('[') {
        if trimmed.contains("]:") {
            trimmed.to_owned()
        } else {
            format!("{trimmed}:{default_port}")
        }
    } else if trimmed.matches(':').count() == 1 {
        trimmed.to_owned()
    } else if trimmed.parse::<Ipv6Addr>().is_ok() {
        format!("[{trimmed}]:{default_port}")
    } else {
        format!("{trimmed}:{default_port}")
    }
}

pub fn parse_port(host_port: &str, default_port: u16) -> u16 {
    let normalized = ensure_port(host_port, default_port);
    if let Some(idx) = normalized.rfind(':') {
        normalized[idx + 1..].parse::<u16>().unwrap_or(default_port)
    } else {
        default_port
    }
}

pub fn replace_port(host: &str, new_port: u16) -> String {
    let with_port = ensure_port(host, new_port);
    if let Some(idx) = with_port.rfind(':') {
        format!("{}:{new_port}", &with_port[..idx])
    } else {
        format!("{with_port}:{new_port}")
    }
}

pub async fn resolve_first(host_port: &str, default_port: u16) -> Result<SocketAddr> {
    let normalized = ensure_port(host_port, default_port);
    let mut addrs = tokio::net::lookup_host(&normalized).await?;
    addrs
        .next()
        .ok_or_else(|| anyhow!("failed to resolve host: {normalized}"))
}

/// On Windows, UDP sockets receive WSAECONNRESET (10054) after sending to a closed/unpunched port
/// if ICMP Port Unreachable arrives, which causes subsequent `recv_from` calls to fail.
/// Disabling `SIO_UDP_CONNRESET` matches RustDesk/production UDP NAT hole-punching behavior.
#[cfg(windows)]
pub fn disable_udp_connreset(sock: &std::net::UdpSocket) {
    use std::os::windows::io::AsRawSocket;
    const SIO_UDP_CONNRESET: u32 = 0x9800_000C;
    #[link(name = "ws2_32")]
    extern "system" {
        fn WSAIoctl(
            s: usize,
            dw_io_control_code: u32,
            lpv_in_buffer: *const core::ffi::c_void,
            cb_in_buffer: u32,
            lpv_out_buffer: *mut core::ffi::c_void,
            cb_out_buffer: u32,
            lpcb_bytes_returned: *mut u32,
            lp_overlapped: *mut core::ffi::c_void,
            lp_completion_routine: *const core::ffi::c_void,
        ) -> i32;
    }

    let raw = sock.as_raw_socket() as usize;
    let flag: u32 = 0;
    let mut bytes_returned: u32 = 0;
    unsafe {
        let _ = WSAIoctl(
            raw,
            SIO_UDP_CONNRESET,
            &flag as *const u32 as *const core::ffi::c_void,
            std::mem::size_of::<u32>() as u32,
            std::ptr::null_mut(),
            0,
            &mut bytes_returned,
            std::ptr::null_mut(),
            std::ptr::null(),
        );
    }
}

#[cfg(not(windows))]
pub fn disable_udp_connreset(_sock: &std::net::UdpSocket) {}

pub fn bind_udp_socket(bind_addr: SocketAddr) -> Result<Arc<UdpSocket>> {
    let domain = if bind_addr.is_ipv6() {
        Domain::IPV6
    } else {
        Domain::IPV4
    };
    let sock = Socket::new(domain, Type::DGRAM, Some(Protocol::UDP))?;
    let _ = sock.set_reuse_address(true);
    #[cfg(all(unix, not(target_os = "solaris"), not(target_os = "illumos")))]
    let _ = sock.set_reuse_port(true);
    sock.set_nonblocking(true)?;
    let _ = sock.set_send_buffer_size(4 * 1024 * 1024);
    let _ = sock.set_recv_buffer_size(4 * 1024 * 1024);
    sock.bind(&bind_addr.into())?;
    let std_sock: std::net::UdpSocket = sock.into();
    disable_udp_connreset(&std_sock);
    Ok(Arc::new(UdpSocket::from_std(std_sock)?))
}

pub fn bind_udp_for_target(target: SocketAddr) -> Result<Arc<UdpSocket>> {
    let any = if target.is_ipv6() {
        SocketAddr::new(IpAddr::V6(Ipv6Addr::UNSPECIFIED), 0)
    } else {
        SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0)
    };
    bind_udp_socket(any)
}

fn new_reusable_tcp_socket(domain: Domain, local_addr: Option<SocketAddr>) -> Result<Socket> {
    let sock = Socket::new(domain, Type::STREAM, Some(Protocol::TCP))?;
    sock.set_reuse_address(true)?;
    #[cfg(all(unix, not(target_os = "solaris"), not(target_os = "illumos")))]
    let _ = sock.set_reuse_port(true);
    sock.set_nonblocking(true)?;
    // Cap per-socket TCP buffers so congested relay/P2P_TCP links shed stale video quickly instead of multi-second bufferbloat.
    let _ = sock.set_send_buffer_size(256 * 1024);
    let _ = sock.set_recv_buffer_size(512 * 1024);
    if let Some(local) = local_addr {
        sock.bind(&local.into())?;
    }
    Ok(sock)
}

pub fn bind_reusable_tcp_listener(addr: SocketAddr) -> Result<TcpListener> {
    let domain = if addr.is_ipv6() {
        Domain::IPV6
    } else {
        Domain::IPV4
    };
    let sock = new_reusable_tcp_socket(domain, Some(addr))?;
    sock.listen(128)?;
    let std_listener: std::net::TcpListener = sock.into();
    Ok(TcpListener::from_std(std_listener)?)
}

pub async fn connect_tcp_from_local(
    target: SocketAddr,
    local_addr: Option<SocketAddr>,
    timeout_dur: Duration,
) -> Result<TcpStream> {
    let domain = if target.is_ipv6() {
        Domain::IPV6
    } else {
        Domain::IPV4
    };
    let sock = new_reusable_tcp_socket(domain, local_addr)?;
    let tokio_sock = tokio::net::TcpSocket::from_std_stream(sock.into());
    let stream = tokio::time::timeout(timeout_dur, tokio_sock.connect(target)).await??;
    let _ = stream.set_nodelay(true);
    Ok(stream)
}
