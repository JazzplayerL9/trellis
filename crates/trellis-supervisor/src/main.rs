//! Binary entrypoint for `trellis-supervisor`.

use std::path::PathBuf;

use clap::Parser;
use tracing::{info, warn};
use tracing_subscriber::EnvFilter;
use trellis_proto::TrellisConfig;
use trellis_supervisor::broker::SupervisorBroker;
use trellis_supervisor::server::{bind_socket, serve};
use trellis_supervisor::watcher::{
    default_config_path, default_socket_path, load_or_create_default_config, spawn_config_watcher,
};

/// Command-line flags for `trellis-supervisor`.
#[derive(Debug, Parser)]
#[command(
    name = "trellis-supervisor",
    about = "State Graph broker, hot-reload config watcher, and Privacy Blackout gate for Trellis Desktop"
)]
struct Cli {
    /// Path to `config.toml` (defaults to `$XDG_CONFIG_HOME/trellis/config.toml`).
    #[arg(long)]
    config: Option<PathBuf>,

    /// Path to the supervisor Unix domain socket (defaults to `$XDG_RUNTIME_DIR/trellis/supervisor.sock`).
    #[arg(long)]
    socket: Option<PathBuf>,
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    let cli = Cli::parse();
    let config_path = cli.config.unwrap_or_else(default_config_path);
    let socket_path = cli.socket.unwrap_or_else(default_socket_path);

    let initial_config = match load_or_create_default_config(&config_path) {
        Ok(cfg) => cfg,
        Err(err) => {
            // Rule #2: Never refuse to boot the desktop because of a broken config file!
            // Fall back cleanly to built-in defaults and surface the error in health telemetry.
            warn!(
                path = %config_path.display(),
                error = %err,
                "failed loading initial config; starting with safe built-in defaults"
            );
            TrellisConfig::default()
        }
    };

    let broker = SupervisorBroker::new(initial_config);
    let _watcher = spawn_config_watcher(config_path.clone(), broker.clone())?;
    let listener = bind_socket(&socket_path)?;

    info!(
        config = %config_path.display(),
        socket = %socket_path.display(),
        "trellis-supervisor running"
    );

    serve(listener, socket_path, broker).await?;
    Ok(())
}
