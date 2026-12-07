use anyhow::Result;
use clap::{Parser, ValueEnum};
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use sunlight_server::{start_server, ServerConfig};
use tracing_subscriber::EnvFilter;

#[derive(Debug, Clone, Copy, ValueEnum)]
enum Mode {
    All,
    Hbbs,
    Hbbr,
}

#[derive(Debug, Parser)]
#[command(
    name = "sunlight-server",
    version,
    about = "Lightweight RustDesk-compatible Rendezvous (hbbs) & Relay (hbbr) server for Sunlight"
)]
struct Args {
    #[arg(long, value_enum, default_value_t = Mode::All)]
    mode: Mode,
    #[arg(long, default_value = "0.0.0.0")]
    bind: IpAddr,
    #[arg(long, default_value_t = 21116)]
    port: u16,
    #[arg(long, default_value_t = 21115)]
    nat_port: u16,
    #[arg(long, default_value_t = 21117)]
    relay_port: u16,
    #[arg(long)]
    relay_addr: Option<String>,
    #[arg(long, default_value = "./keys")]
    key_dir: PathBuf,
    #[arg(long, default_value_t = false)]
    disable_lan_shortcut: bool,
    /// Shared access token required for dialing/relay requests (recommended for public deployments).
    #[arg(long, env = "SUNLIGHT_ACCESS_TOKEN")]
    access_token: Option<String>,
    /// Allow unbrokered hbbr relay connections without prior hbbs coordination.
    #[arg(long, default_value_t = false)]
    allow_open_relay: bool,
    #[arg(long, default_value_t = 240)]
    max_req_per_min: u32,
    #[arg(long, default_value_t = 10000)]
    max_peers: usize,
    #[arg(long, default_value_t = 256)]
    max_relays: usize,
    #[arg(long, default_value_t = 120)]
    relay_idle_secs: u64,
    /// Optional HTTP bind address for /healthz and /metrics (e.g. 127.0.0.1:21118).
    #[arg(long)]
    metrics_bind: Option<SocketAddr>,
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    let args = Args::parse();
    let cfg = ServerConfig {
        bind_ip: args.bind,
        rendezvous_port: args.port,
        nat_test_port: args.nat_port,
        relay_port: args.relay_port,
        relay_addr: args.relay_addr,
        key_dir: Some(args.key_dir),
        run_hbbs: matches!(args.mode, Mode::All | Mode::Hbbs),
        run_hbbr: matches!(args.mode, Mode::All | Mode::Hbbr),
        disable_lan_shortcut: args.disable_lan_shortcut,
        access_token: args.access_token.clone(),
        require_authorized_relay: !args.allow_open_relay,
        max_req_per_min: args.max_req_per_min,
        max_peers: args.max_peers,
        max_relays: args.max_relays,
        relay_idle_secs: args.relay_idle_secs,
        metrics_bind: args.metrics_bind,
    };

    let running = start_server(cfg).await?;
    println!("====================================================");
    println!("  Sunlight Server (hbbs + hbbr compatible)");
    if let Some(rz) = running.rendezvous_addr {
        println!("  Rendezvous (UDP/TCP): {rz}");
    }
    if let Some(nat) = running.nat_test_addr {
        println!("  NAT Test (TCP)      : {nat}");
    }
    if let Some(rl) = running.relay_addr {
        println!("  Relay (TCP)         : {rl} (advertised: {})", running.advertised_relay);
    }
    if let Some(ma) = running.metrics_addr {
        println!("  Metrics / Health HTTP: http://{ma}/metrics");
    }
    println!(
        "  Access Token Auth   : {}",
        if args.access_token.as_deref().map(|s| !s.trim().is_empty()).unwrap_or(false) {
            "ENABLED"
        } else {
            "disabled (dev mode)"
        }
    );
    println!("  Server Public Key   : {}", running.server_pk_b64);
    println!("====================================================");

    tokio::signal::ctrl_c().await?;
    running.shutdown().await;
    Ok(())
}
