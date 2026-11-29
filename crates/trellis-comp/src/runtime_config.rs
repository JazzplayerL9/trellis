//! Runtime configuration loading, lightweight `trellis.toml` hot-reload polling, and
//! local wall-clock formatting for the compositor status bar.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use chrono::Local;
use tracing::{info, warn};
use trellis_proto::TrellisConfig;

/// Resolves the user's declarative Trellis configuration path.
///
/// Looks inside `$XDG_CONFIG_HOME/trellis` (or `$HOME/.config/trellis`), preferring
/// `trellis.toml` when present and falling back to `config.toml` if present.
#[must_use]
pub fn default_user_config_path() -> Option<PathBuf> {
    let dir = if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME")
        && !xdg.trim().is_empty()
    {
        PathBuf::from(xdg).join("trellis")
    } else {
        std::env::var("HOME")
            .ok()
            .filter(|h| !h.trim().is_empty())
            .map(|home| PathBuf::from(home).join(".config").join("trellis"))?
    };
    let primary = dir.join("trellis.toml");
    if primary.exists() {
        return Some(primary);
    }
    let supervisor_default = dir.join("config.toml");
    if supervisor_default.exists() {
        return Some(supervisor_default);
    }
    Some(primary)
}

/// Loads and validates `trellis.toml` from `path`, falling back gracefully to
/// [`TrellisConfig::default`] if the file does not exist or contains invalid TOML.
#[must_use]
pub fn load_config_or_default(path: Option<&Path>) -> TrellisConfig {
    let Some(cfg_path) = path else {
        return TrellisConfig::default();
    };
    if !cfg_path.exists() {
        return TrellisConfig::default();
    }
    match std::fs::read_to_string(cfg_path) {
        Ok(raw) => match TrellisConfig::parse_and_validate(&raw) {
            Ok(cfg) => {
                info!(path = %cfg_path.display(), "loaded user trellis.toml configuration");
                cfg
            }
            Err(err) => {
                warn!(
                    path = %cfg_path.display(),
                    error = %err,
                    "invalid trellis.toml; keeping safe default configuration"
                );
                TrellisConfig::default()
            }
        },
        Err(err) => {
            warn!(
                path = %cfg_path.display(),
                error = %err,
                "could not read trellis.toml; keeping safe default configuration"
            );
            TrellisConfig::default()
        }
    }
}

/// Formats the current local wall-clock time using `chrono` format string `fmt`
/// (falling back to `"%a %b %d  %H:%M"` if `fmt` is empty).
#[must_use]
pub fn format_local_clock_with(fmt: &str) -> String {
    let effective = if fmt.trim().is_empty() {
        "%a %b %d  %H:%M"
    } else {
        fmt
    };
    Local::now()
        .format(effective)
        .to_string()
        .to_ascii_uppercase()
}

/// Formats the current local wall-clock time for the status bar (e.g., `"SUN NOV 29  07:10"`).
#[must_use]
pub fn format_local_clock() -> String {
    format_local_clock_with("%a %b %d  %H:%M")
}

/// Lightweight modification-time poller for live `trellis.toml` hot-reloading inside
/// compositor event loops (never crashes on partial writes or invalid edits).
#[derive(Debug, Clone)]
pub struct ConfigFilePoller {
    path: Option<PathBuf>,
    last_mtime: Option<SystemTime>,
}

impl ConfigFilePoller {
    /// Creates a new poller seeded with the current file modification timestamp (if present).
    #[must_use]
    pub fn new(path: Option<PathBuf>) -> Self {
        let last_mtime = path
            .as_deref()
            .and_then(|p| std::fs::metadata(p).ok())
            .and_then(|m| m.modified().ok());
        Self { path, last_mtime }
    }

    /// Checks whether the config file has been created or modified since the last check;
    /// returns `Some(TrellisConfig)` only when a new valid configuration is parsed.
    pub fn poll_changed(&mut self) -> Option<TrellisConfig> {
        let path = self.path.as_deref()?;
        let mtime = std::fs::metadata(path).ok()?.modified().ok()?;
        if self.last_mtime == Some(mtime) {
            return None;
        }
        self.last_mtime = Some(mtime);
        let raw = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(err) => {
                warn!(path = %path.display(), error = %err, "failed reading updated trellis.toml");
                return None;
            }
        };
        match TrellisConfig::parse_and_validate(&raw) {
            Ok(cfg) => {
                info!(path = %path.display(), "hot-reloaded updated trellis.toml");
                Some(cfg)
            }
            Err(err) => {
                warn!(
                    path = %path.display(),
                    error = %err,
                    "ignoring invalid trellis.toml edit (retaining active config)"
                );
                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_poller_hot_reloads_valid_toml_and_ignores_broken_edits() {
        let dir = std::env::temp_dir().join(format!("trellis-cfg-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("trellis.toml");

        let mut poller = ConfigFilePoller::new(Some(path.clone()));
        assert!(poller.poll_changed().is_none());

        // Write a valid override disabling focus_follows_mouse.
        let _ = std::fs::write(&path, "[input]\nfocus_follows_mouse = false\nrepeat_delay_ms = 500\n");
        let reloaded = poller.poll_changed();
        assert!(reloaded.is_some());
        if let Some(cfg) = reloaded {
            assert!(!cfg.input.focus_follows_mouse);
            assert_eq!(cfg.input.repeat_delay_ms, 500);
        }
        // Polling again without modification is a no-op.
        assert!(poller.poll_changed().is_none());

        // Invalid TOML must be rejected without panicking.
        std::thread::sleep(std::time::Duration::from_millis(20));
        let _ = std::fs::write(&path, "[input]\nrepeat_delay_ms = 999999\n");
        assert!(poller.poll_changed().is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn local_clock_format_is_uppercase_ascii_and_non_empty() {
        let clock = format_local_clock();
        assert_ne!(clock, "");
        assert!(clock.contains(':'));
        assert!(clock.is_ascii());
    }
}
