//! `[session]`: what the login session starts besides the compositor.
//!
//! Read by `trellis-comp --session` (the long-lived wrapper that outlives `trellis-reload`)
//! once per login, when it plans autostart. Kept apart from `config.rs` so the session knobs
//! and their validation sit together.
//!
//! ```toml
//! [session]
//! xdg_autostart = true                      # run ~/.config/autostart + /etc/xdg/autostart
//! autostart_skip = ["pam_kwallet_init"]     # desktop-file ids never autostarted
//! polkit_agent = "/usr/lib/polkit-kde-authentication-agent-1"   # "" disables
//! ```

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::error::ProtoError;

/// Default polkit authentication agent: KDE's, the one shipped with Plasma on Arch.
pub const DEFAULT_POLKIT_AGENT: &str = "/usr/lib/polkit-kde-authentication-agent-1";

/// Agents tried, in order, when the configured [`SessionConfig::polkit_agent`] is missing.
pub const POLKIT_AGENT_FALLBACKS: &[&str] = &[
    DEFAULT_POLKIT_AGENT,
    "/usr/lib/polkit-gnome/polkit-gnome-authentication-agent-1",
    "/usr/bin/lxqt-policykit-agent",
    "/usr/lib/mate-polkit/polkit-mate-authentication-agent-1",
    // Debian and Ubuntu keep them elsewhere, and so do Fedora and RHEL.
    "/usr/lib/policykit-1-gnome/polkit-gnome-authentication-agent-1",
    "/usr/libexec/polkit-mate-authentication-agent-1",
    "/usr/lib/x86_64-linux-gnu/libexec/polkit-kde-authentication-agent-1",
    "/usr/libexec/kf6/polkit-kde-authentication-agent-1",
];

/// Desktop-file ids skipped by default.
///
/// `pam_kwallet_init` is already run by `trellis-session` before the compositor starts (with
/// `QT_QPA_PLATFORM=offscreen`), so starting it again from `/etc/xdg/autostart` would only
/// repeat the wallet hand-off.
pub const DEFAULT_AUTOSTART_SKIP: &[&str] = &["pam_kwallet_init"];

/// Longest desktop-file id accepted in [`SessionConfig::autostart_skip`] (a file name).
pub const MAX_DESKTOP_ID_BYTES: usize = 255;

/// Most entries accepted in [`SessionConfig::autostart_skip`].
pub const MAX_AUTOSTART_SKIP: usize = 256;

/// Longest accepted [`SessionConfig::polkit_agent`] path.
pub const MAX_POLKIT_AGENT_BYTES: usize = 4096;

/// Session startup settings (`[session]`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct SessionConfig {
    /// Start XDG autostart entries (`~/.config/autostart`, `/etc/xdg/autostart`) at login,
    /// filtered per the Desktop Application Autostart Specification. `[[autostart]]` entries
    /// and the polkit agent run either way.
    pub xdg_autostart: bool,
    /// Desktop-file ids (file name without `.desktop`, e.g. `"baloo_file"`) never autostarted.
    /// A trailing `.desktop` is accepted and ignored.
    pub autostart_skip: Vec<String>,
    /// Absolute path of the polkit authentication agent started with the session (not subject
    /// to `OnlyShowIn`). If it is missing, the known agents in [`POLKIT_AGENT_FALLBACKS`] are
    /// tried. An empty string disables the agent entirely.
    pub polkit_agent: String,
    /// Keep Trellis terminals (and whatever runs in them) alive across a logout; the next
    /// login reopens them. Off by default: logging out normally ends its shells. Needs
    /// `shpool`, and lingering (`loginctl enable-linger`), or systemd stops them anyway.
    pub keep_terminals_on_logout: bool,
}

impl Default for SessionConfig {
    fn default() -> Self {
        Self {
            xdg_autostart: true,
            autostart_skip: DEFAULT_AUTOSTART_SKIP
                .iter()
                .map(|s| (*s).to_owned())
                .collect(),
            polkit_agent: DEFAULT_POLKIT_AGENT.to_owned(),
            keep_terminals_on_logout: false,
        }
    }
}

impl SessionConfig {
    /// The skip list normalized to bare desktop-file ids (`.desktop` suffix removed).
    #[must_use]
    pub fn skip_ids(&self) -> Vec<&str> {
        self.autostart_skip
            .iter()
            .map(|id| id.strip_suffix(".desktop").unwrap_or(id))
            .collect()
    }

    /// Validates the skip list and the polkit agent path.
    ///
    /// Skip ids must be non-empty file names (no `/`, no control characters, at most
    /// [`MAX_DESKTOP_ID_BYTES`]), at most [`MAX_AUTOSTART_SKIP`] of them. `polkit_agent` must
    /// be empty or an absolute path without control characters, at most
    /// [`MAX_POLKIT_AGENT_BYTES`].
    ///
    /// # Errors
    /// Returns [`ProtoError::Validation`] naming the offending `session.*` field.
    pub fn validate(&self) -> Result<(), ProtoError> {
        if self.autostart_skip.len() > MAX_AUTOSTART_SKIP {
            return Err(ProtoError::Validation {
                field: "session.autostart_skip".to_owned(),
                reason: format!("at most {MAX_AUTOSTART_SKIP} entries are allowed"),
            });
        }
        for (idx, id) in self.autostart_skip.iter().enumerate() {
            if let Some(reason) = desktop_id_problem(id) {
                return Err(ProtoError::Validation {
                    field: format!("session.autostart_skip[{idx}]"),
                    reason,
                });
            }
        }
        let agent = &self.polkit_agent;
        let reason = if agent.is_empty() {
            None
        } else if !agent.starts_with('/') {
            Some("polkit_agent must be an absolute path (or \"\" to disable)".to_owned())
        } else if agent.chars().any(char::is_control) {
            Some("polkit_agent must not contain control characters".to_owned())
        } else if agent.len() > MAX_POLKIT_AGENT_BYTES {
            Some(format!(
                "polkit_agent is {} bytes; the limit is {MAX_POLKIT_AGENT_BYTES}",
                agent.len()
            ))
        } else {
            None
        };
        reason.map_or(Ok(()), |reason| {
            Err(ProtoError::Validation {
                field: "session.polkit_agent".to_owned(),
                reason,
            })
        })
    }
}

/// Why `id` is not a usable desktop-file id, or `None` if it is.
fn desktop_id_problem(id: &str) -> Option<String> {
    let bare = id.strip_suffix(".desktop").unwrap_or(id);
    if bare.trim().is_empty() {
        Some("desktop-file id cannot be empty".to_owned())
    } else if bare.trim() != bare {
        Some("desktop-file id must not have leading or trailing whitespace".to_owned())
    } else if bare.contains('/') {
        Some("desktop-file id is a file name and cannot contain `/`".to_owned())
    } else if bare.chars().any(char::is_control) {
        Some("desktop-file id must not contain control characters".to_owned())
    } else if bare.len() > MAX_DESKTOP_ID_BYTES {
        Some(format!(
            "desktop-file id is {} bytes; the limit is {MAX_DESKTOP_ID_BYTES}",
            bare.len()
        ))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_enable_xdg_autostart_and_the_kde_agent() -> Result<(), ProtoError> {
        // Logging out must keep ending shells unless the user opts in.
        assert!(!SessionConfig::default().keep_terminals_on_logout);
        let cfg = SessionConfig::default();
        assert!(cfg.xdg_autostart);
        assert_eq!(cfg.polkit_agent, DEFAULT_POLKIT_AGENT);
        assert_eq!(cfg.skip_ids(), ["pam_kwallet_init"]);
        cfg.validate()
    }

    #[test]
    fn skip_ids_drop_the_desktop_suffix_only_once() {
        let cfg = SessionConfig {
            autostart_skip: vec!["baloo_file.desktop".into(), "a.desktop.desktop".into()],
            ..SessionConfig::default()
        };
        assert_eq!(cfg.skip_ids(), ["baloo_file", "a.desktop"]);
    }

    #[test]
    fn malformed_values_are_rejected_with_their_field() {
        for (bad, field) in [
            ("", "session.autostart_skip[0]"),
            (".desktop", "session.autostart_skip[0]"),
            (" x", "session.autostart_skip[0]"),
            ("a/b", "session.autostart_skip[0]"),
            ("a\nb", "session.autostart_skip[0]"),
        ] {
            let cfg = SessionConfig {
                autostart_skip: vec![bad.to_owned()],
                ..SessionConfig::default()
            };
            assert!(
                matches!(cfg.validate(), Err(ProtoError::Validation { field: f, .. }) if f == field),
                "{bad:?} must be rejected"
            );
        }
        let long = SessionConfig {
            autostart_skip: vec!["x".repeat(MAX_DESKTOP_ID_BYTES)],
            ..SessionConfig::default()
        };
        assert!(long.validate().is_ok(), "exactly the limit is fine");
        let too_long = SessionConfig {
            autostart_skip: vec!["x".repeat(MAX_DESKTOP_ID_BYTES + 1)],
            ..SessionConfig::default()
        };
        assert!(too_long.validate().is_err());
        let too_many = SessionConfig {
            autostart_skip: vec!["x".to_owned(); MAX_AUTOSTART_SKIP + 1],
            ..SessionConfig::default()
        };
        assert!(too_many.validate().is_err());
        let max_many = SessionConfig {
            autostart_skip: vec!["x".to_owned(); MAX_AUTOSTART_SKIP],
            ..SessionConfig::default()
        };
        assert!(max_many.validate().is_ok());
        for bad in ["polkit-agent", "/usr/lib/a\0b", "relative/path"] {
            let cfg = SessionConfig {
                polkit_agent: bad.to_owned(),
                ..SessionConfig::default()
            };
            assert!(
                matches!(cfg.validate(), Err(ProtoError::Validation { field, .. }) if field == "session.polkit_agent"),
                "{bad:?} must be rejected"
            );
        }
        let disabled = SessionConfig {
            polkit_agent: String::new(),
            ..SessionConfig::default()
        };
        assert!(disabled.validate().is_ok(), "empty disables the agent");
        let too_long_agent = SessionConfig {
            polkit_agent: format!("/{}", "a".repeat(MAX_POLKIT_AGENT_BYTES)),
            ..SessionConfig::default()
        };
        assert!(too_long_agent.validate().is_err());
    }
}
