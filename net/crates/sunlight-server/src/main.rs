use anyhow::Result;
use clap::{Parser, ValueEnum};
use std::net::IpAddr;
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
    println!("  Server Public Key   : {}", running.server_pk_b64);
    println!("====================================================");

    tokio::signal::ctrl_c().await?;
    running.shutdown().await;
    Ok(())
}
