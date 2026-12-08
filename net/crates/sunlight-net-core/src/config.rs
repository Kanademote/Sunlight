use anyhow::{bail, Result};
use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD, URL_SAFE, URL_SAFE_NO_PAD};
use base64::Engine as _;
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

    /// Standard Base64 encoding of the device UUID bytes, matching RustDesk API `/api/login` & `/api/sysinfo`.
    pub fn uuid_b64(&self) -> String {
        STANDARD.encode(self.uuid.as_bytes())
    }
}

pub fn normalize_peer_id(raw: &str) -> String {
    raw.chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .collect()
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RustDeskServerConfig {
    #[serde(default)]
    pub host: String,
    #[serde(default)]
    pub relay: String,
    #[serde(default)]
    pub api: String,
    #[serde(default)]
    pub key: String,
}

fn clean_server_field(val: &str, strip_trailing_slash: bool) -> String {
    let trimmed = val.trim();
    if strip_trailing_slash {
        trimmed.strip_suffix('/').unwrap_or(trimmed).trim().to_owned()
    } else {
        trimmed.to_owned()
    }
}

/// Encode to the official RustDesk clipboard string:
/// `base64UrlEncode(json({"host":...,"relay":...,"api":...,"key":...}))` reversed.
pub fn encode_rustdesk_server_config(cfg: &RustDeskServerConfig) -> String {
    let clean = RustDeskServerConfig {
        host: clean_server_field(&cfg.host, true),
        relay: clean_server_field(&cfg.relay, true),
        api: clean_server_field(&cfg.api, true),
        key: clean_server_field(&cfg.key, false),
    };
    let json = serde_json::to_string(&clean).unwrap_or_else(|_| "{}".to_owned());
    URL_SAFE.encode(json.as_bytes()).chars().rev().collect()
}

/// Decode either an official RustDesk reversed Base64 config string or plain JSON.
pub fn decode_rustdesk_server_config(input: &str) -> Result<RustDeskServerConfig> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        bail!("server configuration string is empty");
    }

    let mut cfg: RustDeskServerConfig = if let Ok(plain) = serde_json::from_str(trimmed) {
        plain
    } else {
        let reversed: String = trimmed.chars().rev().collect();
        let mut padded = reversed.clone();
        while padded.len() % 4 != 0 {
            padded.push('=');
        }
        let bytes = URL_SAFE
            .decode(&padded)
            .or_else(|_| URL_SAFE_NO_PAD.decode(&reversed))
            .or_else(|_| STANDARD.decode(&padded))
            .or_else(|_| STANDARD_NO_PAD.decode(&reversed))
            .map_err(|e| anyhow::anyhow!("invalid RustDesk server config encoding: {e}"))?;
        let text = String::from_utf8(bytes)
            .map_err(|e| anyhow::anyhow!("invalid UTF-8 in RustDesk server config: {e}"))?;
        serde_json::from_str(&text)
            .map_err(|e| anyhow::anyhow!("invalid JSON in RustDesk server config: {e}"))?
    };

    cfg.host = clean_server_field(&cfg.host, true);
    cfg.relay = clean_server_field(&cfg.relay, true);
    cfg.api = clean_server_field(&cfg.api, true);
    cfg.key = clean_server_field(&cfg.key, false);

    if cfg.host.is_empty() {
        bail!("server configuration does not specify an ID server (host)");
    }

    Ok(cfg)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NetworkConfig {
    pub rendezvous_server: String,
    /// Optional explicit NAT test port; `0` derives `rz_port - 1` (e.g. 21115 for 21116).
    #[serde(default)]
    pub nat_test_port: u16,
    #[serde(default)]
    pub relay_server: Option<String>,
    #[serde(default)]
    pub server_public_key: Option<String>,
    #[serde(default = "default_true")]
    pub enable_tcp_p2p: bool,
    #[serde(default)]
    pub force_relay: bool,
    #[serde(default = "default_connect_timeout")]
    pub connect_timeout_ms: u64,
}

fn default_true() -> bool {
    true
}
fn default_connect_timeout() -> u64 {
    12000
}

impl Default for NetworkConfig {
    fn default() -> Self {
        Self {
            rendezvous_server: "127.0.0.1:21116".to_owned(),
            nat_test_port: 0,
            relay_server: None,
            server_public_key: None,
            enable_tcp_p2p: true,
            force_relay: false,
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
    pub token: Option<String>,
    #[serde(default)]
    pub force_relay: Option<bool>,
    #[serde(default)]
    pub port_mode: PortMode,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rustdesk_server_config_roundtrip_and_trailing_slash() {
        let cfg = RustDeskServerConfig {
            host: "id.example.com/".to_owned(),
            relay: "relay.example.com/".to_owned(),
            api: "https://api.example.com/".to_owned(),
            key: "AbCdEfGhIjKlMnOpQrStUvWxYz0123456789+/== ".to_owned(),
        };
        let encoded = encode_rustdesk_server_config(&cfg);
        assert!(encoded.starts_with('=')); // padded json ends with '}' -> base64 ends with '==' -> reversed starts with '='
        let decoded = decode_rustdesk_server_config(&encoded).unwrap();
        assert_eq!(decoded.host, "id.example.com");
        assert_eq!(decoded.relay, "relay.example.com");
        assert_eq!(decoded.api, "https://api.example.com");
        assert_eq!(decoded.key, "AbCdEfGhIjKlMnOpQrStUvWxYz0123456789+/==");

        // Official RustDesk Dart test vector (unpadded reversed URL-safe base64 also accepted)
        let raw_json = r#"{"host":"rs.rustdesk.com","relay":"relay.rustdesk.com","api":"","key":"mykey="}"#;
        let dart_unpadded: String = URL_SAFE_NO_PAD.encode(raw_json.as_bytes()).chars().rev().collect();
        let dec2 = decode_rustdesk_server_config(&dart_unpadded).unwrap();
        assert_eq!(dec2.host, "rs.rustdesk.com");
        assert_eq!(dec2.relay, "relay.rustdesk.com");
        assert_eq!(dec2.key, "mykey=");

        // Plain JSON backwards compatibility
        let dec3 = decode_rustdesk_server_config(raw_json).unwrap();
        assert_eq!(dec3, dec2);

        // Empty host rejected
        assert!(decode_rustdesk_server_config(r#"{"host":""}"#).is_err());
        assert!(decode_rustdesk_server_config("not-valid-base64").is_err());
    }
}
