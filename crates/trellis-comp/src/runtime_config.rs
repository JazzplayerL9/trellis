//! Runtime configuration loading, lightweight `trellis.toml` hot-reload polling, and
//! local wall-clock formatting for the compositor status bar.

use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime};

use chrono::Local;
use tracing::{info, warn};
use trellis_proto::TrellisConfig;

use crate::config_notice::{ConfigNotice, mistake};

/// Resolves the user's declarative Trellis configuration path.
///
/// Looks inside `$XDG_CONFIG_HOME/trellis` (or `$HOME/.config/trellis`), preferring
/// `trellis.toml` when present and falling back to `config.toml` if present.
#[must_use]
pub fn default_user_config_path() -> Option<PathBuf> {
    let dir = trellis_proto::xdg::base_dir(trellis_proto::xdg::BaseDir::Config)?.join("trellis");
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

/// Loads and validates `trellis.toml` from `path`.
///
/// Falls back to [`TrellisConfig::default`] if the file does not exist or contains invalid
/// TOML. In the second case the AI may only look: what the user allows it is unknown.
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
                without_ai_actions(TrellisConfig::default())
            }
        },
        Err(err) => {
            warn!(
                path = %cfg_path.display(),
                error = %err,
                "could not read trellis.toml; keeping safe default configuration"
            );
            without_ai_actions(TrellisConfig::default())
        }
    }
}

/// The default settings, for a compositor that crashes with the user's; except for those that
/// protect the user, which it must not weaken.
#[must_use]
pub fn safe_mode_config(path: Option<&Path>) -> TrellisConfig {
    let user = load_config_or_default(path);
    TrellisConfig {
        privacy: user.privacy,
        clipboard: user.clipboard,
        ai: user.ai,
        ..TrellisConfig::default()
    }
}

/// `config` with an empty `[ai.actions] allow`.
fn without_ai_actions(mut config: TrellisConfig) -> TrellisConfig {
    config.ai.actions.allow.clear();
    config
}

/// Formats the current local wall-clock time using `chrono` format string `fmt`, falling
/// back to [`trellis_proto::DEFAULT_CLOCK_FORMAT`] if `fmt` is empty or invalid (never panics).
#[must_use]
pub fn format_local_clock_with(fmt: &str) -> String {
    trellis_proto::format_clock(&Local::now(), fmt).to_ascii_uppercase()
}

/// Formats the current local wall-clock time for the status bar (e.g., `"SUN NOV 29  07:10"`).
#[must_use]
pub fn format_local_clock() -> String {
    format_local_clock_with(trellis_proto::DEFAULT_CLOCK_FORMAT)
}

/// Lightweight modification-time poller for live `trellis.toml` hot-reloading inside
/// compositor event loops (never crashes on partial writes or invalid edits).
#[derive(Debug, Clone)]
pub struct ConfigFilePoller {
    explicit_path: Option<PathBuf>,
    dynamic_user_config: bool,
    last_stamp: Option<(PathBuf, SystemTime, u64)>,
    notice: ConfigNotice,
}

impl ConfigFilePoller {
    /// Creates a new poller seeded with the current file stamp (if present).
    #[must_use]
    pub fn new(path: Option<PathBuf>) -> Self {
        let last_stamp = path.as_deref().and_then(read_file_stamp);
        Self {
            explicit_path: path,
            dynamic_user_config: false,
            last_stamp,
            notice: ConfigNotice::default(),
        }
    }

    /// Creates a poller that resolves [`default_user_config_path`] dynamically on each tick so
    /// newly created `trellis.toml` overrides take effect immediately even if `config.toml`
    /// already existed.
    #[must_use]
    pub fn for_user_config() -> Self {
        let resolved = default_user_config_path();
        let last_stamp = resolved.as_deref().and_then(read_file_stamp);
        let mut notice = ConfigNotice::default();
        let text = resolved.as_deref().map(std::fs::read_to_string);
        if let Some(Ok(text)) = text {
            let error = TrellisConfig::parse_and_validate(&text).err();
            notice.at_start(error.map(|error| mistake(&text, &error)), Instant::now());
        }
        Self {
            explicit_path: resolved,
            dynamic_user_config: true,
            last_stamp,
            notice,
        }
    }

    /// What to tell the user about a mistake in the file, when it is time to; once.
    pub fn take_mistake(&mut self) -> Option<String> {
        self.notice.take_due(Instant::now())
    }

    /// Checks whether the config file has been created or modified since the last check, and
    /// returns the configuration to apply, if any.
    ///
    /// A file that cannot be read leaves `active` in force except for `[ai.actions]`: the file
    /// may ask for less than what is allowed now, so until it is valid again the AI may only
    /// look.
    pub fn poll_changed(&mut self, active: &TrellisConfig) -> Option<TrellisConfig> {
        let suspended =
            || (!active.ai.actions.allow.is_empty()).then(|| without_ai_actions(active.clone()));
        let resolved_dyn;
        let path = if self.dynamic_user_config {
            resolved_dyn = default_user_config_path();
            resolved_dyn.as_deref()?
        } else {
            self.explicit_path.as_deref()?
        };
        let stamp = read_file_stamp(path)?;
        if self.last_stamp.as_ref() == Some(&stamp) {
            return None;
        }
        self.last_stamp = Some(stamp);
        let raw = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(err) => {
                warn!(path = %path.display(), error = %err, "failed reading updated trellis.toml; the AI may only look until it can be read");
                return suspended();
            }
        };
        match TrellisConfig::parse_and_validate(&raw) {
            Ok(cfg) => {
                info!(path = %path.display(), "hot-reloaded updated trellis.toml");
                self.notice.at_change(None, Instant::now());
                Some(cfg)
            }
            Err(err) => {
                self.notice
                    .at_change(Some(mistake(&raw, &err)), Instant::now());
                warn!(
                    path = %path.display(),
                    error = %err,
                    "ignoring invalid trellis.toml edit (retaining active config, but the AI may only look until it is valid)"
                );
                suspended()
            }
        }
    }
}

fn read_file_stamp(path: &Path) -> Option<(PathBuf, SystemTime, u64)> {
    let meta = std::fs::metadata(path).ok()?;
    let mtime = meta.modified().ok()?;
    Some((path.to_path_buf(), mtime, meta.len()))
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

        let active = TrellisConfig::default();
        let mut poller = ConfigFilePoller::new(Some(path.clone()));
        assert!(poller.poll_changed(&active).is_none());

        // Write a valid override disabling focus_follows_mouse.
        let _ = std::fs::write(
            &path,
            "[input]\nfocus_follows_mouse = false\nrepeat_delay_ms = 500\n",
        );
        let reloaded = poller.poll_changed(&active);
        assert!(reloaded.is_some());
        if let Some(cfg) = reloaded {
            assert!(!cfg.input.focus_follows_mouse);
            assert_eq!(cfg.input.repeat_delay_ms, 500);
        }
        // Polling again without modification is a no-op.
        assert!(poller.poll_changed(&active).is_none());

        // Invalid TOML keeps the active config, but the AI may not act on a list the file may
        // no longer ask for; also when the session starts with it.
        std::thread::sleep(std::time::Duration::from_millis(20));
        let _ = std::fs::write(&path, "[input]\nrepeat_delay_ms = 999999\n");
        let mut looking_only = active.clone();
        looking_only.ai.actions.allow.clear();
        assert_eq!(poller.poll_changed(&active), Some(looking_only.clone()));
        assert!(poller.poll_changed(&looking_only).is_none());
        assert_eq!(load_config_or_default(Some(&path)), looking_only);

        // Same-second overwrite with changed file size still triggers hot-reload cleanly.
        let _ = std::fs::write(
            &path,
            "[input]\nfocus_follows_mouse = false\nrepeat_delay_ms = 500\n\n[privacy]\nidle_lock_timeout_secs = 15\n",
        );
        let size_changed = poller.poll_changed(&active);
        assert_eq!(
            size_changed.map(|c| c.privacy.idle_lock_timeout_secs),
            Some(15)
        );

        // A file that is there but cannot be read as text says no more than a broken one.
        let _ = std::fs::write(&path, b"\xff\xfe");
        assert_eq!(poller.poll_changed(&active), Some(looking_only.clone()));
        assert_eq!(load_config_or_default(Some(&path)), looking_only);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn safe_mode_drops_the_settings_but_not_what_protects_the_user() -> std::io::Result<()> {
        let path = std::env::temp_dir().join(format!("trellis-safe-{}.toml", std::process::id()));
        std::fs::write(
            &path,
            "[tiling]\nmfact = 0.7\n[privacy]\nidle_lock_timeout_secs = 60\n\
             [clipboard]\nenabled = false\n[ai.actions]\nallow = []\n",
        )?;
        let safe = safe_mode_config(Some(&path));
        let default = TrellisConfig::default();
        assert_eq!(safe.tiling, default.tiling);
        assert_eq!(safe.privacy.idle_lock_timeout_secs, 60);
        assert!(!safe.clipboard.enabled && safe.ai.actions.allow.is_empty());
        // Unreadable: what the user allows the AI is not known.
        std::fs::write(&path, "[tiling")?;
        let unknown = safe_mode_config(Some(&path));
        assert_eq!(unknown.ai.actions.allow, []);
        std::fs::remove_file(&path)
    }

    #[test]
    fn local_clock_format_is_uppercase_ascii_and_non_empty() {
        let clock = format_local_clock();
        assert_ne!(clock, "");
        assert!(clock.contains(':'));
        assert!(clock.is_ascii());
    }
}
