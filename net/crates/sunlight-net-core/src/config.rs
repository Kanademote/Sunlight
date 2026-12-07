use anyhow::Result;
use rand::Rng;
use serde::{Deserialize, Serialize};
use std::path::Path;
use sunlight_net_proto::IdentityKeyPair;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NatType {
    Unknown,
    Asymmetric,
    Symmetric,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransportMode {
    LanDirect,
    P2pUdp,
    P2pIpv6Udp,
    P2pTcp,
    Relay,
}

impl TransportMode {
    pub fn is_p2p(self) -> bool {
        !matches!(self, Self::Relay)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::LanDirect => "lan_direct",
            Self::P2pUdp => "p2p_udp",
            Self::P2pIpv6Udp => "p2p_ipv6_udp",
            Self::P2pTcp => "p2p_tcp",
            Self::Relay => "relay",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PortMode {
    /// Bind OS-assigned ephemeral ports (`127.0.0.1:0`) so multiple remote tunnels
    /// and a local Sunshine host never collide.
    Ephemeral,
    /// Bind standard Sunshine/Moonlight ports (`base`, `base-5`, `base+21`, `base+9`, `base+10`, `base+11`).
    StandardOrOffset(u16),
}

impl Default for PortMode {
    fn default() -> Self {
        Self::Ephemeral
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PeerIdentity {
    pub id: String,
    pub uuid: String,
    pub keypair: IdentityKeyPair,
}

impl PeerIdentity {
    pub fn generate() -> Self {
        let mut rng = rand::thread_rng();
        let num: u32 = rng.gen_range(100_000_000..999_999_999);
        Self {
            id: num.to_string(),
            uuid: uuid::Uuid::new_v4().to_string(),
            keypair: IdentityKeyPair::generate(),
        }
    }

    pub fn load_or_create(path: &Path) -> Result<Self> {
        if path.exists() {
            let text = std::fs::read_to_string(path)?;
            let id: Self = serde_json::from_str(&text)?;
            return Ok(id);
        }
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let id = Self::generate();
        let text = serde_json::to_string_pretty(&id)?;
        std::fs::write(path, text)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
        }
        Ok(id)
    }

    pub fn formatted_id(&self) -> String {
        let clean: String = self.id.chars().filter(|c| !c.is_whitespace()).collect();
        if clean.len() == 9 {
            format!("{} {} {}", &clean[0..3], &clean[3..6], &clean[6..9])
        } else {
            clean
        }
    }
}

pub fn normalize_peer_id(raw: &str) -> String {
    raw.chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .collect()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NetworkConfig {
    pub rendezvous_server: String,
    #[serde(default = "default_nat_port")]
    pub nat_test_port: u16,
    #[serde(default)]
    pub relay_server: Option<String>,
    #[serde(default)]
    pub server_public_key: Option<String>,
    #[serde(default)]
    pub access_token: Option<String>,
    #[serde(default = "default_true")]
    pub enable_udp_p2p: bool,
    #[serde(default = "default_true")]
    pub enable_tcp_p2p: bool,
    #[serde(default)]
    pub enable_ipv6_p2p: bool,
    #[serde(default)]
    pub force_relay: bool,
    #[serde(default = "default_relay_delay")]
    pub relay_fallback_delay_ms: u64,
    #[serde(default = "default_connect_timeout")]
    pub connect_timeout_ms: u64,
}

fn default_nat_port() -> u16 {
    21115
}
fn default_true() -> bool {
    true
}
fn default_relay_delay() -> u64 {
    2500
}
fn default_connect_timeout() -> u64 {
    12000
}

impl Default for NetworkConfig {
    fn default() -> Self {
        Self {
            rendezvous_server: "127.0.0.1:21116".to_owned(),
            nat_test_port: 21115,
            relay_server: None,
            server_public_key: None,
            access_token: None,
            enable_udp_p2p: true,
            enable_tcp_p2p: true,
            enable_ipv6_p2p: false,
            force_relay: false,
            relay_fallback_delay_ms: 2500,
            connect_timeout_ms: 12000,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HostBridgeConfig {
    /// Local Sunshine base port (default 47989 -> HTTPS 47984, RTSP 48010, Video 47998, Control 47999, Audio 48000).
    #[serde(default = "default_base_port")]
    pub target_base_port: u16,
    #[serde(default = "default_bind_host")]
    pub target_host: String,
}

fn default_base_port() -> u16 {
    47989
}
fn default_bind_host() -> String {
    "127.0.0.1".to_owned()
}

impl Default for HostBridgeConfig {
    fn default() -> Self {
        Self {
            target_base_port: 47989,
            target_host: "127.0.0.1".to_owned(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DialOptions {
    pub peer_id: String,
    #[serde(default)]
    pub force_relay: Option<bool>,
    #[serde(default)]
    pub port_mode: PortMode,
    #[serde(default)]
    pub token: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TunnelEndpoints {
    pub tunnel_id: u64,
    pub peer_id: String,
    pub bind_ip: String,
    pub http_port: u16,
    pub https_port: u16,
    pub rtsp_port: u16,
    pub video_port: u16,
    pub control_port: u16,
    pub audio_port: u16,
    pub transport_mode: TransportMode,
    pub rtt_ms: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TunnelStats {
    pub tunnel_id: u64,
    pub transport_mode: TransportMode,
    pub rtt_ms: u32,
    pub tx_bytes: u64,
    pub rx_bytes: u64,
    pub udp_video_packets: u64,
    pub udp_audio_packets: u64,
    pub udp_control_packets: u64,
    pub dropped_video_packets: u64,
    pub closed: bool,
}
