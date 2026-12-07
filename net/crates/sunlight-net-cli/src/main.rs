use anyhow::Result;
use clap::{Parser, Subcommand};
use std::io::Write;
use std::path::PathBuf;
use std::time::Duration;
use sunlight_net_core::{
    dial_peer_bridge, start_rendezvous_agent, test_nat_type, DialOptions, HostBridgeConfig,
    NetworkConfig, PeerIdentity, PortMode,
};
use tracing_subscriber::EnvFilter;

#[derive(Debug, Parser)]
#[command(
    name = "sunlight-net-cli",
    version,
    about = "Standalone NAT traversal, P2P & Relay tunnel CLI for Sunlight"
)]
struct Cli {
    #[arg(long, default_value = "127.0.0.1:21116")]
    rendezvous: String,
    #[arg(long, default_value_t = 21115)]
    nat_port: u16,
    #[arg(long)]
    relay: Option<String>,
    #[arg(long)]
    server_key: Option<String>,
    #[arg(long, alias = "access-token", env = "SUNLIGHT_ACCESS_TOKEN", default_value = "")]
    token: String,
    #[arg(long, default_value = "./sunlight-identity.json")]
    identity: PathBuf,
    #[command(subcommand)]
    cmd: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Print or generate the local 9-digit Peer ID & Ed25519 public key
    ShowId,
    /// Classify NAT type against the rendezvous server
    NatTest,
    /// Publish a local Sunshine host to the rendezvous network
    Host {
        #[arg(long, default_value = "127.0.0.1")]
        target_host: String,
        #[arg(long, default_value_t = 47989)]
        target_base_port: u16,
        #[arg(long, default_value_t = false)]
        force_relay: bool,
    },
    /// Dial a remote Sunlight Peer ID and expose local Sunshine/Moonlight loopback ports
    Dial {
        #[arg(long)]
        peer_id: String,
        #[arg(long, default_value_t = false)]
        ephemeral: bool,
        #[arg(long, default_value_t = 47989)]
        base_port: u16,
        #[arg(long, default_value_t = false)]
        force_relay: bool,
        #[arg(long, default_value_t = false)]
        json: bool,
        #[arg(long)]
        stats_file: Option<PathBuf>,
    },
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    let cli = Cli::parse();
    let access_token = (!cli.token.trim().is_empty()).then(|| cli.token.trim().to_owned());
    let mut net_cfg = NetworkConfig {
        rendezvous_server: cli.rendezvous,
        nat_test_port: cli.nat_port,
        relay_server: cli.relay,
        server_public_key: cli.server_key,
        access_token: access_token.clone(),
        ..Default::default()
    };

    match cli.cmd {
        Command::ShowId => {
            let id = PeerIdentity::load_or_create(&cli.identity)?;
            println!("Peer ID   : {}", id.formatted_id());
            println!("Raw ID    : {}", id.id);
            println!("Public Key: {}", id.keypair.public_b64);
        }
        Command::NatTest => {
            let nt = test_nat_type(
                &net_cfg.rendezvous_server,
                net_cfg.nat_test_port,
                net_cfg.server_public_key.as_deref(),
            )
            .await?;
            println!("Detected NAT type: {nt:?}");
        }
        Command::Host {
            target_host,
            target_base_port,
            force_relay,
        } => {
            net_cfg.force_relay = force_relay;
            let id = PeerIdentity::load_or_create(&cli.identity)?;
            println!("Publishing Sunlight Host");
            println!("  Peer ID   : {} ({})", id.formatted_id(), id.id);
            println!("  Rendezvous: {}", net_cfg.rendezvous_server);
            println!("  Target    : {target_host}:{target_base_port}");
            let _ = std::io::stdout().flush();

            let handle = start_rendezvous_agent(
                net_cfg,
                HostBridgeConfig {
                    target_base_port,
                    target_host,
                },
                id,
            )
            .await?;

            tokio::signal::ctrl_c().await?;
            handle.stop().await;
        }
        Command::Dial {
            peer_id,
            ephemeral,
            base_port,
            force_relay,
            json,
            stats_file,
        } => {
            let bridge = dial_peer_bridge(
                1,
                &net_cfg,
                &DialOptions {
                    peer_id,
                    force_relay: Some(force_relay),
                    port_mode: if ephemeral {
                        PortMode::Ephemeral
                    } else {
                        PortMode::StandardOrOffset(base_port)
                    },
                    token: cli.token,
                },
            )
            .await?;
            let ep = &bridge.endpoints;
            if json {
                println!("{}", serde_json::to_string(ep)?);
            } else {
                println!("Connected to peer {} via {:?}", ep.peer_id, ep.transport_mode);
                println!("  HTTP   : {}:{}", ep.bind_ip, ep.http_port);
                println!("  HTTPS  : {}:{}", ep.bind_ip, ep.https_port);
                println!("  RTSP   : {}:{}", ep.bind_ip, ep.rtsp_port);
                println!("  Video  : {}:{} (UDP)", ep.bind_ip, ep.video_port);
                println!("  Control: {}:{} (UDP)", ep.bind_ip, ep.control_port);
                println!("  Audio  : {}:{} (UDP)", ep.bind_ip, ep.audio_port);
            }
            let _ = std::io::stdout().flush();

            if let Some(ref path) = stats_file {
                let mut tick = tokio::time::interval(Duration::from_secs(1));
                loop {
                    tokio::select! {
                        _ = tokio::signal::ctrl_c() => break,
                        _ = tick.tick() => {
                            if let Ok(s) = serde_json::to_string_pretty(&bridge.stats()) {
                                let _ = std::fs::write(path, s);
                            }
                            if bridge.is_closed() {
                                break;
                            }
                        }
                    }
                }
                let _ = std::fs::write(path, serde_json::to_string_pretty(&bridge.stats())?);
            } else {
                tokio::signal::ctrl_c().await?;
            }
            bridge.close().await;
        }
    }

    Ok(())
}
