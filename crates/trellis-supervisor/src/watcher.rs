//! Configuration file loading and live hot-reload filesystem watcher.

use std::path::{Path, PathBuf};

use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use tokio::sync::mpsc;
use tracing::{info, warn};
use trellis_proto::TrellisConfig;

use crate::broker::SupervisorBroker;
use crate::error::SupervisorError;

/// Resolves the default configuration file path inside `$XDG_CONFIG_HOME/trellis` (or
/// `$HOME/.config/trellis`), preferring `trellis.toml` if the user created it and otherwise
/// using `config.toml`.
#[must_use]
pub fn default_config_path() -> PathBuf {
    let dir = if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME")
        && !xdg.trim().is_empty()
    {
        Some(PathBuf::from(xdg).join("trellis"))
    } else if let Ok(home) = std::env::var("HOME")
        && !home.trim().is_empty()
    {
        Some(PathBuf::from(home).join(".config").join("trellis"))
    } else {
        None
    };
    if let Some(cfg_dir) = dir {
        let trellis_toml = cfg_dir.join("trellis.toml");
        if trellis_toml.exists() {
            return trellis_toml;
        }
        return cfg_dir.join("config.toml");
    }
    PathBuf::from("trellis-config.toml")
}

/// Resolves the default Unix socket path (`$XDG_RUNTIME_DIR/trellis/supervisor.sock`).
#[must_use]
pub fn default_socket_path() -> PathBuf {
    if let Ok(runtime) = std::env::var("XDG_RUNTIME_DIR")
        && !runtime.trim().is_empty()
    {
        return PathBuf::from(runtime)
            .join("trellis")
            .join("supervisor.sock");
    }
    PathBuf::from("/tmp/trellis-supervisor.sock")
}

/// Loads and validates `config_path` if it exists; otherwise writes a clean default TOML
/// file so the user and AI immediately have a tangible config to customize.
///
/// # Errors
/// Returns [`SupervisorError::Io`] on filesystem failure or [`SupervisorError::Proto`] if
/// an existing config file fails parsing or validation.
pub fn load_or_create_default_config(config_path: &Path) -> Result<TrellisConfig, SupervisorError> {
    if config_path.exists() {
        let raw = std::fs::read_to_string(config_path).map_err(|source| SupervisorError::Io {
            path: config_path.to_path_buf(),
            source,
        })?;
        return Ok(TrellisConfig::parse_and_validate(&raw)?);
    }

    let default_cfg = TrellisConfig::default();
    if let Some(parent) = config_path.parent() {
        std::fs::create_dir_all(parent).map_err(|source| SupervisorError::Io {
            path: parent.to_path_buf(),
            source,
        })?;
    }
    let toml_text = default_cfg.to_toml_string()?;
    std::fs::write(config_path, toml_text).map_err(|source| SupervisorError::Io {
        path: config_path.to_path_buf(),
        source,
    })?;
    Ok(default_cfg)
}

/// Starts watching the parent directory of `config_path` (so atomic rename saves by
/// editors like Vim/Neovim/VS Code are reliably detected) and triggers validated hot-reload
/// on changes.
///
/// Keep the returned [`RecommendedWatcher`] alive for as long as watching is desired.
///
/// # Errors
/// Returns [`SupervisorError::Watcher`] if the OS file watcher cannot be created or bound.
pub fn spawn_config_watcher(
    config_path: PathBuf,
    broker: SupervisorBroker,
) -> Result<RecommendedWatcher, SupervisorError> {
    let watch_dir = config_path
        .parent()
        .map_or_else(|| PathBuf::from("."), Path::to_path_buf);
    let target_name = config_path.file_name().map(std::ffi::OsStr::to_os_string);

    let (tx, mut rx) = mpsc::channel::<()>(16);

    let mut watcher =
        notify::recommended_watcher(move |res: Result<notify::Event, notify::Error>| {
            let Ok(event) = res else {
                return;
            };
            let relevant_kind = matches!(event.kind, EventKind::Modify(_) | EventKind::Create(_));
            if !relevant_kind {
                return;
            }
            let matches_target = target_name.as_ref().is_none_or(|name| {
                event
                    .paths
                    .iter()
                    .any(|p| p.file_name() == Some(name.as_os_str()))
            });
            if matches_target {
                let _ = tx.try_send(());
            }
        })?;

    watcher.watch(&watch_dir, RecursiveMode::NonRecursive)?;

    tokio::spawn(async move {
        while rx.recv().await.is_some() {
            match tokio::fs::read_to_string(&config_path).await {
                Ok(raw) => match broker.apply_config_toml(&raw).await {
                    Ok(_) => info!(path = %config_path.display(), "hot-reloaded trellis config"),
                    Err(err) => {
                        warn!(path = %config_path.display(), error = %err, "rejected invalid hot-reload config");
                    }
                },
                Err(err) => {
                    warn!(path = %config_path.display(), error = %err, "failed reading config during hot-reload");
                }
            }
        }
    });

    Ok(watcher)
}
