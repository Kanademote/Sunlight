use anyhow::{anyhow, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_int};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use sunlight_net_core::{
    decode_rustdesk_server_config, dial_peer_bridge, encode_rustdesk_server_config,
    normalize_peer_id, query_online_states, start_rendezvous_agent, test_nat_type, ClientBridge,
    DialOptions, HostBridgeConfig, NatType, NetworkConfig, PeerIdentity, PortMode,
    RendezvousAgentHandle, RustDeskServerConfig,
};
use tokio::runtime::{Builder as RuntimeBuilder, Runtime};

#[derive(Debug, Clone, Deserialize, Default)]
struct FfiCreateConfig {
    #[serde(default)]
    identity_path: Option<String>,
    #[serde(default)]
    rendezvous_server: Option<String>,
    #[serde(default)]
    nat_test_port: Option<u16>,
    #[serde(default)]
    relay_server: Option<String>,
    #[serde(default)]
    server_public_key: Option<String>,
    #[serde(default)]
    enable_tcp_p2p: Option<bool>,
    #[serde(default)]
    force_relay: Option<bool>,
    #[serde(default)]
    connect_timeout_ms: Option<u64>,
}

#[derive(Debug, Clone, Deserialize)]
struct FfiDialRequest {
    peer_id: String,
    #[serde(default)]
    token: Option<String>,
    #[serde(default)]
    force_relay: Option<bool>,
    #[serde(default = "default_true")]
    ephemeral: bool,
    #[serde(default)]
    base_port: Option<u16>,
}

fn default_true() -> bool {
    true
}

#[derive(Serialize)]
struct IdentityJson {
    id: String,
    formatted_id: String,
    uuid_b64: String,
    public_key: String,
}

#[derive(Serialize)]
struct OnlineStatesJson {
    online: Vec<String>,
    offline: Vec<String>,
}

#[derive(Serialize)]
struct NatJson {
    nat_type: NatType,
}

#[derive(Serialize)]
struct HostStatusJson {
    running: bool,
    rendezvous_connected: bool,
    nat_type: NatType,
    active_peers: usize,
}

pub struct SunlightNetContext {
    rt: Runtime,
    net_cfg: NetworkConfig,
    identity: PeerIdentity,
    agent: Mutex<Option<RendezvousAgentHandle>>,
    tunnels: Mutex<HashMap<u64, ClientBridge>>,
    next_tunnel_id: AtomicU64,
    last_error: Mutex<CString>,
}

impl SunlightNetContext {
    fn set_error(&self, msg: impl ToString) {
        let s = msg.to_string().replace('\0', " ");
        if let Ok(cs) = CString::new(s) {
            *self.last_error.lock().unwrap() = cs;
        }
    }
}

unsafe fn read_opt_cstr(ptr: *const c_char) -> Result<Option<String>> {
    if ptr.is_null() {
        return Ok(None);
    }
    let s = CStr::from_ptr(ptr)
        .to_str()
        .map_err(|e| anyhow!("invalid UTF-8 string: {e}"))?;
    Ok(Some(s.to_owned()))
}

unsafe fn write_str_out(text: &str, out_buf: *mut c_char, out_cap: usize) -> Result<()> {
    if out_buf.is_null() || out_cap == 0 {
        anyhow::bail!("output buffer is null or empty");
    }
    let bytes = text.as_bytes();
    if bytes.len() + 1 > out_cap {
        anyhow::bail!(
            "output buffer too small: needed {}, got {}",
            bytes.len() + 1,
            out_cap
        );
    }
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), out_buf as *mut u8, bytes.len());
    *out_buf.add(bytes.len()) = 0;
    Ok(())
}

unsafe fn write_json_out<T: Serialize>(
    val: &T,
    out_buf: *mut c_char,
    out_cap: usize,
) -> Result<()> {
    let json = serde_json::to_string(val)?;
    write_str_out(&json, out_buf, out_cap)
}

#[no_mangle]
pub unsafe extern "C" fn sunlight_net_create(config_json: *const c_char) -> *mut SunlightNetContext {
    let res = std::panic::catch_unwind(|| -> Result<SunlightNetContext> {
        let parsed: FfiCreateConfig = match read_opt_cstr(config_json)? {
            Some(s) if !s.trim().is_empty() => serde_json::from_str(&s)?,
            _ => FfiCreateConfig::default(),
        };

        let mut net_cfg = NetworkConfig::default();
        if let Some(v) = parsed.rendezvous_server {
            if !v.trim().is_empty() {
                net_cfg.rendezvous_server = v;
            }
        }
        if let Some(v) = parsed.nat_test_port {
            net_cfg.nat_test_port = v;
        }
        net_cfg.relay_server = parsed.relay_server.filter(|s| !s.trim().is_empty());
        net_cfg.server_public_key = parsed.server_public_key.filter(|s| !s.trim().is_empty());
        if let Some(v) = parsed.enable_tcp_p2p {
            net_cfg.enable_tcp_p2p = v;
        }
        if let Some(v) = parsed.force_relay {
            net_cfg.force_relay = v;
        }
        if let Some(v) = parsed.connect_timeout_ms {
            net_cfg.connect_timeout_ms = v;
        }

        let identity = match parsed.identity_path.filter(|s| !s.trim().is_empty()) {
            Some(p) => PeerIdentity::load_or_create(&PathBuf::from(p))?,
            None => PeerIdentity::generate(),
        };

        let rt = RuntimeBuilder::new_multi_thread()
            .worker_threads(4)
            .thread_name("sunlight-net")
            .enable_all()
            .build()?;

        Ok(SunlightNetContext {
            rt,
            net_cfg,
            identity,
            agent: Mutex::new(None),
            tunnels: Mutex::new(HashMap::new()),
            next_tunnel_id: AtomicU64::new(1),
            last_error: Mutex::new(CString::new("").unwrap()),
        })
    });

    match res {
        Ok(Ok(ctx)) => Box::into_raw(Box::new(ctx)),
        _ => std::ptr::null_mut(),
    }
}

#[no_mangle]
pub unsafe extern "C" fn sunlight_net_destroy(ctx: *mut SunlightNetContext) {
    if ctx.is_null() {
        return;
    }
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let boxed = Box::from_raw(ctx);
        let agent = boxed.agent.lock().unwrap().take();
        let tunnels: Vec<ClientBridge> = boxed
            .tunnels
            .lock()
            .unwrap()
            .drain()
            .map(|(_, v)| v)
            .collect();
        boxed.rt.block_on(async move {
            if let Some(a) = agent {
                a.stop().await;
            }
            for t in tunnels {
                t.close().await;
            }
        });
    }));
}

#[no_mangle]
pub unsafe extern "C" fn sunlight_net_get_identity(
    ctx: *mut SunlightNetContext,
    out_json: *mut c_char,
    out_cap: usize,
) -> c_int {
    if ctx.is_null() {
        return -1;
    }
    let ctx = &*ctx;
    let payload = IdentityJson {
        id: ctx.identity.id.clone(),
        formatted_id: ctx.identity.formatted_id(),
        uuid_b64: ctx.identity.uuid_b64(),
        public_key: ctx.identity.keypair.public_b64.clone(),
    };
    match write_json_out(&payload, out_json, out_cap) {
        Ok(()) => 0,
        Err(e) => {
            ctx.set_error(e);
            -1
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn sunlight_net_encode_server_config(
    config_json: *const c_char,
    out_str: *mut c_char,
    out_cap: usize,
) -> c_int {
    let res = (|| -> Result<()> {
        let raw = read_opt_cstr(config_json)?
            .ok_or_else(|| anyhow!("config_json must not be null"))?;
        let cfg: RustDeskServerConfig = serde_json::from_str(&raw)?;
        let encoded = encode_rustdesk_server_config(&cfg);
        write_str_out(&encoded, out_str, out_cap)
    })();
    if res.is_ok() { 0 } else { -1 }
}

#[no_mangle]
pub unsafe extern "C" fn sunlight_net_decode_server_config(
    encoded_str: *const c_char,
    out_json: *mut c_char,
    out_cap: usize,
) -> c_int {
    let res = (|| -> Result<()> {
        let raw = read_opt_cstr(encoded_str)?
            .ok_or_else(|| anyhow!("encoded_str must not be null"))?;
        let cfg = decode_rustdesk_server_config(&raw)?;
        write_json_out(&cfg, out_json, out_cap)
    })();
    if res.is_ok() { 0 } else { -1 }
}

#[no_mangle]
pub unsafe extern "C" fn sunlight_net_probe_nat(
    ctx: *mut SunlightNetContext,
    out_json: *mut c_char,
    out_cap: usize,
) -> c_int {
    if ctx.is_null() {
        return -1;
    }
    let ctx = &*ctx;
    let res = ctx.rt.block_on(test_nat_type(
        &ctx.net_cfg.rendezvous_server,
        ctx.net_cfg.nat_test_port,
    ));
    let nat = res.unwrap_or(NatType::Unknown);
    match write_json_out(&NatJson { nat_type: nat }, out_json, out_cap) {
        Ok(()) => 0,
        Err(e) => {
            ctx.set_error(e);
            -1
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn sunlight_net_query_online_states(
    ctx: *mut SunlightNetContext,
    peers_json: *const c_char,
    out_json: *mut c_char,
    out_cap: usize,
) -> c_int {
    if ctx.is_null() {
        return -1;
    }
    let ctx = &*ctx;
    let res = (|| -> Result<()> {
        let raw = read_opt_cstr(peers_json)?
            .ok_or_else(|| anyhow!("peers_json must not be null"))?;
        let parsed: Vec<String> = serde_json::from_str(&raw)?;
        let normalized: Vec<String> = parsed
            .into_iter()
            .map(|p| normalize_peer_id(&p))
            .filter(|p| !p.is_empty())
            .collect();
        let states = ctx.rt.block_on(query_online_states(
            &ctx.net_cfg.rendezvous_server,
            ctx.net_cfg.nat_test_port,
            &ctx.identity.id,
            &normalized,
        ))?;
        let mut online = Vec::new();
        let mut offline = Vec::new();
        for (pid, is_on) in normalized.into_iter().zip(states.into_iter()) {
            if is_on {
                online.push(pid);
            } else {
                offline.push(pid);
            }
        }
        write_json_out(&OnlineStatesJson { online, offline }, out_json, out_cap)
    })();
    match res {
        Ok(()) => 0,
        Err(e) => {
            ctx.set_error(e);
            -1
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn sunlight_net_host_start(
    ctx: *mut SunlightNetContext,
    host_cfg_json: *const c_char,
) -> c_int {
    if ctx.is_null() {
        return -1;
    }
    let ctx = &*ctx;
    let res = (|| -> Result<()> {
        let host_cfg: HostBridgeConfig = match read_opt_cstr(host_cfg_json)? {
            Some(s) if !s.trim().is_empty() => serde_json::from_str(&s)?,
            _ => HostBridgeConfig::default(),
        };
        let old = ctx.agent.lock().unwrap().take();
        if let Some(a) = old {
            ctx.rt.block_on(a.stop());
        }
        let handle = ctx.rt.block_on(start_rendezvous_agent(
            ctx.net_cfg.clone(),
            host_cfg,
            ctx.identity.clone(),
        ))?;
        *ctx.agent.lock().unwrap() = Some(handle);
        Ok(())
    })();

    match res {
        Ok(()) => 0,
        Err(e) => {
            ctx.set_error(e);
            -1
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn sunlight_net_host_stop(ctx: *mut SunlightNetContext) -> c_int {
    if ctx.is_null() {
        return -1;
    }
    let ctx = &*ctx;
    let old = ctx.agent.lock().unwrap().take();
    if let Some(a) = old {
        ctx.rt.block_on(a.stop());
    }
    0
}

#[no_mangle]
pub unsafe extern "C" fn sunlight_net_host_status(
    ctx: *mut SunlightNetContext,
    out_json: *mut c_char,
    out_cap: usize,
) -> c_int {
    if ctx.is_null() {
        return -1;
    }
    let ctx = &*ctx;
    let status = {
        let guard = ctx.agent.lock().unwrap();
        if let Some(agent) = guard.as_ref() {
            let st = ctx.rt.block_on(agent.status());
            HostStatusJson {
                running: st.running,
                rendezvous_connected: st.rendezvous_connected,
                nat_type: st.nat_type,
                active_peers: st.active_peers,
            }
        } else {
            HostStatusJson {
                running: false,
                rendezvous_connected: false,
                nat_type: NatType::Unknown,
                active_peers: 0,
            }
        }
    };
    match write_json_out(&status, out_json, out_cap) {
        Ok(()) => 0,
        Err(e) => {
            ctx.set_error(e);
            -1
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn sunlight_net_client_connect(
    ctx: *mut SunlightNetContext,
    dial_cfg_json: *const c_char,
    out_tunnel_json: *mut c_char,
    out_cap: usize,
) -> c_int {
    if ctx.is_null() {
        return -1;
    }
    let ctx = &*ctx;
    let res = (|| -> Result<()> {
        let req_str = read_opt_cstr(dial_cfg_json)?
            .ok_or_else(|| anyhow!("dial_cfg_json must not be null"))?;
        let req: FfiDialRequest = serde_json::from_str(&req_str)?;
        let tunnel_id = ctx.next_tunnel_id.fetch_add(1, Ordering::Relaxed);
        let port_mode = if req.ephemeral {
            PortMode::Ephemeral
        } else {
            PortMode::StandardOrOffset(req.base_port.unwrap_or(47989))
        };
        let opts = DialOptions {
            peer_id: req.peer_id,
            token: req.token,
            force_relay: req.force_relay,
            port_mode,
        };
        let bridge = ctx
            .rt
            .block_on(dial_peer_bridge(tunnel_id, &ctx.net_cfg, &opts))?;
        let endpoints = bridge.endpoints.clone();
        ctx.tunnels.lock().unwrap().insert(tunnel_id, bridge);
        write_json_out(&endpoints, out_tunnel_json, out_cap)?;
        Ok(())
    })();

    match res {
        Ok(()) => 0,
        Err(e) => {
            ctx.set_error(e);
            -1
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn sunlight_net_client_disconnect(
    ctx: *mut SunlightNetContext,
    tunnel_id: u64,
) -> c_int {
    if ctx.is_null() {
        return -1;
    }
    let ctx = &*ctx;
    let bridge = ctx.tunnels.lock().unwrap().remove(&tunnel_id);
    if let Some(b) = bridge {
        ctx.rt.block_on(b.close());
        0
    } else {
        ctx.set_error(format!("unknown tunnel_id {tunnel_id}"));
        -1
    }
}

#[no_mangle]
pub unsafe extern "C" fn sunlight_net_client_stats(
    ctx: *mut SunlightNetContext,
    tunnel_id: u64,
    out_json: *mut c_char,
    out_cap: usize,
) -> c_int {
    if ctx.is_null() {
        return -1;
    }
    let ctx = &*ctx;
    let stats_opt = {
        let guard = ctx.tunnels.lock().unwrap();
        guard.get(&tunnel_id).map(|b| b.stats())
    };
    let Some(stats) = stats_opt else {
        ctx.set_error(format!("unknown tunnel_id {tunnel_id}"));
        return -1;
    };
    match write_json_out(&stats, out_json, out_cap) {
        Ok(()) => 0,
        Err(e) => {
            ctx.set_error(e);
            -1
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn sunlight_net_last_error(ctx: *const SunlightNetContext) -> *const c_char {
    if ctx.is_null() {
        return b"null context\0".as_ptr() as *const c_char;
    }
    let ctx = &*ctx;
    let guard = ctx.last_error.lock().unwrap();
    guard.as_ptr()
}
