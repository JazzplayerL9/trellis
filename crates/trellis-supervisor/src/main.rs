//! Binary entrypoint for `trellis-supervisor`.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use clap::Parser;
use tracing::{info, warn};
use tracing_subscriber::EnvFilter;
use trellis_proto::TrellisConfig;
use trellis_proto::ai_actions::ACTION_LOG_DIR;
use trellis_proto::ai_web_config::AiWebConfig;
use trellis_proto::desktop_apps::application_dirs;
use trellis_proto::runtime_paths::pieces_file;
use trellis_proto::xdg::{BaseDir, trellis_path};
use trellis_supervisor::actions::{ActionDesk, ActionLog};
use trellis_supervisor::ai_status::spawn_ai_status;
use trellis_supervisor::broker::SupervisorBroker;
use trellis_supervisor::confirm::WEB_READ_FILE;
use trellis_supervisor::consent::{CONSENT_DIR, Consent};
use trellis_supervisor::dbus::spawn_system_bus_bridge;
use trellis_supervisor::pipewire::spawn_pipewire_bridge;
use trellis_supervisor::server::{bind_socket, serve};
use trellis_supervisor::watcher::{
    default_config_path, default_socket_path, load_or_create_default_config, spawn_config_watcher,
};
use trellis_watch::Watchdog;
use trellis_watch::record::Record;

/// Command-line flags for `trellis-supervisor`.
#[derive(Debug, Parser)]
#[command(
    name = "trellis-supervisor",
    about = "State Graph broker, hot-reload config watcher, and Privacy Blackout gate for Trellis Desktop"
)]
struct Cli {
    /// Path to the settings file (defaults to `$XDG_CONFIG_HOME/trellis/trellis.toml`, or
    /// `config.toml` beside it if there is no `trellis.toml`).
    #[arg(long)]
    config: Option<PathBuf>,

    /// Path to the supervisor Unix domain socket (defaults to `$XDG_RUNTIME_DIR/trellis/supervisor.sock`).
    #[arg(long)]
    socket: Option<PathBuf>,

    /// Disable live `systemd-logind` / `UPower` / `power-profiles-daemon` system D-Bus bridge.
    #[arg(long, default_value_t = false)]
    no_system_bus: bool,

    /// Disable live `PipeWire` (`pw-dump --monitor`) audio graph bridge.
    #[arg(long, default_value_t = false)]
    no_pipewire: bool,
}

/// Longer than this, and everybody who asks the supervisor something notices.
const MAX_ANSWER_TIME: Duration = Duration::from_millis(50);

/// Tells the service manager that the broker still answers: a lock that never comes free is as bad
/// as a loop that stands still.
async fn vouch(mut watchdog: Watchdog, broker: SupervisorBroker) {
    while let Some(every) = watchdog.every() {
        let started = Instant::now();
        let _ = broker.is_privacy_active().await;
        broker.note("answering", started, MAX_ANSWER_TIME);
        let _ = watchdog.alive(Instant::now());
        tokio::time::sleep(every).await;
    }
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
    let socket_path = match cli.socket {
        Some(path) => path,
        None => default_socket_path()?,
    };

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
            let mut config = TrellisConfig::default();
            // What the user allowed the AI is unknown, so nothing is.
            config.ai.actions.allow.clear();
            config.ai.web = AiWebConfig::default();
            config
        }
    };

    // Commands the user approves run in their home folder.
    let home = std::env::var("HOME").ok();
    let record = Record::new(pieces_file("supervisor"));
    let mut broker = SupervisorBroker::new(initial_config).with_record(record);
    if let Some(dir) = trellis_path(BaseDir::State, ACTION_LOG_DIR) {
        broker = broker.with_actions(
            ActionDesk::with_log(ActionLog::new(dir))
                .with_app_dirs(application_dirs())
                .with_home(home.clone().map(PathBuf::from))
                .with_confirm(|desk| {
                    let consent = trellis_path(BaseDir::State, CONSENT_DIR);
                    let mark = consent.as_ref().map(|dir| dir.join(WEB_READ_FILE));
                    let consent = consent.map_or_else(Consent::default, Consent::new);
                    desk.with_dir(home)
                        .with_consent(consent)
                        .with_web_mark(mark, trellis_path(BaseDir::State, "ai"))
                }),
        );
    } else {
        warn!("no state folder ($HOME is unset): AI actions will not be logged");
    }
    let _watcher = spawn_config_watcher(config_path.clone(), broker.clone())?;
    let _ai_status_task = spawn_ai_status(broker.clone());
    trellis_supervisor::stalls::watch(broker.clone());
    let _dbus_task = if cli.no_system_bus {
        None
    } else {
        Some(spawn_system_bus_bridge(broker.clone()))
    };
    let _pipewire_task = if cli.no_pipewire {
        None
    } else {
        Some(spawn_pipewire_bridge(broker.clone()))
    };
    let listener = bind_socket(&socket_path)?;
    let _watchdog_task = tokio::spawn(vouch(Watchdog::from_env(), broker.clone()));

    info!(
        config = %config_path.display(),
        socket = %socket_path.display(),
        "trellis-supervisor running"
    );

    serve(listener, socket_path, broker).await?;
    Ok(())
}
