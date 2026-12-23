//! Stay awake ("caffeine"): the words, files and status shared by `trellis-comp`, the
//! `trellis-awake` command and the bar.
//!
//! The compositor owns the state. `trellis-awake on|sleep|off|toggle` drops a one-word
//! [`AwakeCommand`] into the private trigger file ([`trigger_path`]); the compositor consumes
//! it, applies it, and rewrites the status file ([`status_path`], an [`AwakeStatus`] as JSON)
//! that `trellis-awake status` and the bar read. Both files live in the per-session
//! `$XDG_RUNTIME_DIR/trellis/` directory, exactly like `trellis-reload`'s `reload.trigger`.
//!
//! ## Levels
//! - [`StayAwakeLevel::Idle`] (`on`): no automatic idle lock and no idle screen-off. This is
//!   what an app's `zwp_idle_inhibitor_v1` also gets (video playback).
//! - [`StayAwakeLevel::Sleep`]: the above, plus a `systemd-logind` *block* inhibitor for
//!   `sleep:idle:handle-lid-switch`, so neither a suspend request nor closing the lid puts the
//!   machine to sleep.
//!
//! Two levels follow KDE Plasma's battery applet ("Manually block sleep and screen locking")
//! and GNOME's Caffeine extension, which both separate "keep the screen on" from "never
//! suspend"; the research is in `trellis_comp::stay_awake` and `ATTRIBUTION.md`.
//!
//! This module is pure (no I/O); `trellis_comp::stay_awake` reads and writes the files.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// How hard the machine is kept awake by hand.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum StayAwakeLevel {
    /// Normal behaviour: idle lock, idle screen-off and sleep all happen as configured.
    #[default]
    Off,
    /// No automatic idle lock or idle screen-off. Sleep (suspend, lid close) still happens.
    /// Accepted as `"on"` too, matching `trellis-awake on`.
    #[serde(alias = "on")]
    Idle,
    /// As [`Self::Idle`], plus a `systemd-logind` block inhibitor on sleep, idle and the lid
    /// switch.
    Sleep,
}

impl StayAwakeLevel {
    /// The canonical word (`off`, `idle`, `sleep`) used in config and the status file.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Idle => "idle",
            Self::Sleep => "sleep",
        }
    }

    /// Parses `off`, `on`/`idle` or `sleep` (surrounding whitespace ignored, case-sensitive).
    #[must_use]
    pub fn parse_word(word: &str) -> Option<Self> {
        match word.trim() {
            "off" => Some(Self::Off),
            "on" | "idle" => Some(Self::Idle),
            "sleep" => Some(Self::Sleep),
            _ => None,
        }
    }

    /// Whether automatic idle actions (idle lock, idle screen-off, `ext-idle-notify`
    /// "idled") are held off.
    #[must_use]
    pub const fn blocks_automatic_idle(self) -> bool {
        matches!(self, Self::Idle | Self::Sleep)
    }

    /// Whether a `systemd-logind` sleep/lid block inhibitor should be held.
    #[must_use]
    pub const fn blocks_sleep(self) -> bool {
        matches!(self, Self::Sleep)
    }
}

/// One request written to the trigger file by `trellis-awake` or produced by a keybinding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AwakeCommand {
    /// Switch to exactly this level.
    Set(StayAwakeLevel),
    /// Off → this level; any other level → off.
    Toggle(StayAwakeLevel),
}

/// Longest trigger file the compositor reads (one word and a newline fit easily).
pub const MAX_TRIGGER_BYTES: u64 = 64;

/// Longest status file a reader accepts.
pub const MAX_STATUS_BYTES: u64 = 64 * 1024;

/// At most this many inhibiting `app_id`s are reported in the status file.
pub const MAX_REPORTED_APP_IDS: usize = 16;

/// Reported `app_id`s are cut to this many characters.
pub const MAX_REPORTED_APP_ID_CHARS: usize = 128;

impl AwakeCommand {
    /// Parses one trigger word: `off`, `on`/`idle`, `sleep`, `toggle` (toggles `idle`) or
    /// `toggle-sleep`. Surrounding whitespace is ignored; anything else is `None`.
    #[must_use]
    pub fn parse(word: &str) -> Option<Self> {
        match word.trim() {
            "toggle" => Some(Self::Toggle(StayAwakeLevel::Idle)),
            "toggle-sleep" => Some(Self::Toggle(StayAwakeLevel::Sleep)),
            other => StayAwakeLevel::parse_word(other).map(Self::Set),
        }
    }

    /// The trigger word that [`Self::parse`] reads back as `self`.
    #[must_use]
    pub const fn as_word(self) -> &'static str {
        match self {
            Self::Set(StayAwakeLevel::Off) => "off",
            Self::Set(StayAwakeLevel::Idle) => "on",
            Self::Set(StayAwakeLevel::Sleep) => "sleep",
            Self::Toggle(StayAwakeLevel::Sleep) => "toggle-sleep",
            Self::Toggle(StayAwakeLevel::Idle | StayAwakeLevel::Off) => "toggle",
        }
    }

    /// The level after applying `self` to `current`.
    ///
    /// `Toggle(Off)` behaves as `Toggle(Idle)`, so a toggle never leaves stay-awake off when
    /// it was off.
    #[must_use]
    pub const fn apply(self, current: StayAwakeLevel) -> StayAwakeLevel {
        match self {
            Self::Set(level) => level,
            Self::Toggle(_) if !matches!(current, StayAwakeLevel::Off) => StayAwakeLevel::Off,
            Self::Toggle(StayAwakeLevel::Sleep) => StayAwakeLevel::Sleep,
            Self::Toggle(StayAwakeLevel::Idle | StayAwakeLevel::Off) => StayAwakeLevel::Idle,
        }
    }
}

/// What the compositor reports in the status file.
///
/// Window titles are never included. `app_id`s are left out (and
/// [`Self::client_app_ids_hidden`] set) while Privacy Blackout is active, because AI tools
/// can read this file too.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct AwakeStatus {
    /// The manual stay-awake level.
    pub level: StayAwakeLevel,
    /// Whether the compositor holds a `systemd-logind` block inhibitor right now. With
    /// [`StayAwakeLevel::Sleep`] this is `false` until logind grants it (or if it refused).
    pub sleep_inhibitor_held: bool,
    /// Why the sleep inhibitor is not held while [`StayAwakeLevel::Sleep`] wants it (logind's
    /// error text, or "unavailable" on backends that never take one).
    pub sleep_inhibitor_error: Option<String>,
    /// Whether an app's `zwp_idle_inhibitor_v1` on a visible window is holding idle off.
    pub client_inhibitor_active: bool,
    /// `app_id`s of the windows whose inhibitors are active (deduplicated, sorted, capped at
    /// [`MAX_REPORTED_APP_IDS`]).
    pub client_app_ids: Vec<String>,
    /// `true` when [`Self::client_app_ids`] was withheld for Privacy Blackout.
    pub client_app_ids_hidden: bool,
}

impl AwakeStatus {
    /// Whether automatic idle actions are held off (by hand or by an app).
    #[must_use]
    pub const fn automatic_idle_blocked(&self) -> bool {
        self.level.blocks_automatic_idle() || self.client_inhibitor_active
    }

    /// The bar's indicator text, or `None` when nothing keeps the machine awake.
    #[must_use]
    pub const fn bar_label(&self) -> Option<&'static str> {
        match self.level {
            StayAwakeLevel::Sleep => Some("Awake: no sleep"),
            StayAwakeLevel::Idle => Some("Awake"),
            StayAwakeLevel::Off if self.client_inhibitor_active => Some("Awake (app)"),
            StayAwakeLevel::Off => None,
        }
    }

    /// Human-readable lines for `trellis-awake status`.
    #[must_use]
    pub fn describe(&self) -> String {
        let level = match self.level {
            StayAwakeLevel::Off => "off",
            StayAwakeLevel::Idle => "on (no idle lock or idle screen-off; sleep still allowed)",
            StayAwakeLevel::Sleep => {
                "sleep (no idle lock, no idle screen-off, no suspend or lid-close sleep)"
            }
        };
        let mut out = format!("stay awake: {level}\n");
        if self.level.blocks_sleep() {
            if self.sleep_inhibitor_held {
                out.push_str("sleep inhibitor: held\n");
            } else {
                let why = self.sleep_inhibitor_error.as_deref().unwrap_or("pending");
                let _ = writeln!(out, "sleep inhibitor: NOT held ({why})");
            }
        }
        if self.client_inhibitor_active {
            let apps = if self.client_app_ids_hidden {
                "hidden during Privacy Blackout".to_owned()
            } else if self.client_app_ids.is_empty() {
                "unknown app".to_owned()
            } else {
                self.client_app_ids.join(", ")
            };
            let _ = writeln!(out, "app inhibitor: active ({apps})");
        } else {
            out.push_str("app inhibitor: none\n");
        }
        out
    }

    /// Serializes to the status file's JSON.
    ///
    /// # Errors
    /// Returns the `serde_json` error (not expected for this plain struct).
    pub fn to_json(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string_pretty(self)
    }

    /// Parses a status file, refusing anything longer than [`MAX_STATUS_BYTES`].
    ///
    /// # Errors
    /// Returns a description of the problem if the text is too long or not valid status JSON.
    pub fn from_json(text: &str) -> Result<Self, String> {
        if u64::try_from(text.len()).map_or(true, |len| len > MAX_STATUS_BYTES) {
            return Err(format!("status is longer than {MAX_STATUS_BYTES} bytes"));
        }
        serde_json::from_str(text).map_err(|err| err.to_string())
    }
}

/// Cleans an `app_id` for the status file: control characters become spaces and it is cut to
/// [`MAX_REPORTED_APP_ID_CHARS`] characters. An empty result reads `unknown`.
#[must_use]
pub fn sanitize_app_id(app_id: &str) -> String {
    let cleaned: String = app_id
        .trim()
        .chars()
        .take(MAX_REPORTED_APP_ID_CHARS)
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    if cleaned.trim().is_empty() {
        "unknown".to_owned()
    } else {
        cleaned
    }
}

/// The trigger file `trellis-awake` writes: `<runtime_dir>/trellis/awake.trigger`.
#[must_use]
pub fn trigger_path(runtime_dir: &Path) -> PathBuf {
    runtime_dir.join("trellis").join("awake.trigger")
}

/// The status file the compositor writes: `<runtime_dir>/trellis/awake.json`.
#[must_use]
pub fn status_path(runtime_dir: &Path) -> PathBuf {
    runtime_dir.join("trellis").join("awake.json")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn level_words_round_trip_and_on_means_idle() {
        for level in [
            StayAwakeLevel::Off,
            StayAwakeLevel::Idle,
            StayAwakeLevel::Sleep,
        ] {
            assert_eq!(StayAwakeLevel::parse_word(level.as_str()), Some(level));
        }
        assert_eq!(
            StayAwakeLevel::parse_word(" on\n"),
            Some(StayAwakeLevel::Idle)
        );
        for bad in ["", "ON", "Sleep", "o n", "offf", "1", "true"] {
            assert_eq!(StayAwakeLevel::parse_word(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn what_each_level_blocks() {
        assert!(!StayAwakeLevel::Off.blocks_automatic_idle());
        assert!(!StayAwakeLevel::Off.blocks_sleep());
        assert!(StayAwakeLevel::Idle.blocks_automatic_idle());
        assert!(!StayAwakeLevel::Idle.blocks_sleep());
        assert!(StayAwakeLevel::Sleep.blocks_automatic_idle());
        assert!(StayAwakeLevel::Sleep.blocks_sleep());
    }

    #[test]
    fn commands_parse_round_trip_and_reject_junk() {
        use StayAwakeLevel::{Idle, Off, Sleep};
        let all = [
            AwakeCommand::Set(Off),
            AwakeCommand::Set(Idle),
            AwakeCommand::Set(Sleep),
            AwakeCommand::Toggle(Idle),
            AwakeCommand::Toggle(Sleep),
        ];
        for cmd in all {
            assert_eq!(AwakeCommand::parse(cmd.as_word()), Some(cmd));
        }
        assert_eq!(AwakeCommand::parse("idle\n"), Some(AwakeCommand::Set(Idle)));
        assert_eq!(AwakeCommand::Toggle(Off).as_word(), "toggle");
        for bad in ["", "status", "toggle sleep", "TOGGLE", "on off", "reload"] {
            assert_eq!(AwakeCommand::parse(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn toggles_turn_off_anything_on_and_set_is_exact() {
        use StayAwakeLevel::{Idle, Off, Sleep};
        let cases = [
            (AwakeCommand::Toggle(Idle), Off, Idle),
            (AwakeCommand::Toggle(Idle), Idle, Off),
            (AwakeCommand::Toggle(Idle), Sleep, Off),
            (AwakeCommand::Toggle(Sleep), Off, Sleep),
            (AwakeCommand::Toggle(Sleep), Idle, Off),
            (AwakeCommand::Toggle(Sleep), Sleep, Off),
            (AwakeCommand::Toggle(Off), Off, Idle),
            (AwakeCommand::Toggle(Off), Sleep, Off),
            (AwakeCommand::Set(Sleep), Idle, Sleep),
            (AwakeCommand::Set(Idle), Sleep, Idle),
            (AwakeCommand::Set(Off), Sleep, Off),
            (AwakeCommand::Set(Off), Off, Off),
        ];
        for (cmd, from, want) in cases {
            assert_eq!(cmd.apply(from), want, "{cmd:?} from {from:?}");
        }
    }

    #[test]
    fn bar_label_shows_manual_level_first_then_an_app() {
        let mut s = AwakeStatus::default();
        assert_eq!(s.bar_label(), None);
        assert!(!s.automatic_idle_blocked());
        s.client_inhibitor_active = true;
        assert_eq!(s.bar_label(), Some("Awake (app)"));
        assert!(s.automatic_idle_blocked());
        s.level = StayAwakeLevel::Idle;
        assert_eq!(s.bar_label(), Some("Awake"));
        s.level = StayAwakeLevel::Sleep;
        assert_eq!(s.bar_label(), Some("Awake: no sleep"));
        s.client_inhibitor_active = false;
        assert!(s.automatic_idle_blocked());
        s.level = StayAwakeLevel::Idle;
        assert!(s.automatic_idle_blocked());
    }

    #[test]
    fn describe_names_apps_but_hides_them_in_blackout() {
        let mut s = AwakeStatus {
            level: StayAwakeLevel::Sleep,
            sleep_inhibitor_held: false,
            sleep_inhibitor_error: Some("access denied".to_owned()),
            client_inhibitor_active: true,
            client_app_ids: vec!["firefox".to_owned(), "mpv".to_owned()],
            client_app_ids_hidden: false,
        };
        let text = s.describe();
        assert!(text.starts_with("stay awake: sleep"), "{text}");
        assert!(text.contains("sleep inhibitor: NOT held (access denied)"));
        assert!(text.contains("app inhibitor: active (firefox, mpv)"));
        s.sleep_inhibitor_held = true;
        s.client_app_ids.clear();
        s.client_app_ids_hidden = true;
        let text = s.describe();
        assert!(text.contains("sleep inhibitor: held"));
        assert!(text.contains("hidden during Privacy Blackout"));
        assert!(!text.contains("mpv"));
        s.level = StayAwakeLevel::Idle;
        s.client_inhibitor_active = false;
        let text = s.describe();
        assert!(text.starts_with("stay awake: on"));
        assert!(!text.contains("sleep inhibitor"), "{text}");
        assert!(text.contains("app inhibitor: none"));
    }

    #[test]
    fn status_json_round_trips_and_rejects_oversize_and_garbage() -> Result<(), String> {
        let s = AwakeStatus {
            level: StayAwakeLevel::Idle,
            client_inhibitor_active: true,
            client_app_ids: vec!["mpv".to_owned()],
            ..AwakeStatus::default()
        };
        let json = s.to_json().map_err(|e| e.to_string())?;
        assert_eq!(AwakeStatus::from_json(&json)?, s);
        assert_eq!(
            AwakeStatus::from_json(r#"{"level":"on"}"#)?.level,
            StayAwakeLevel::Idle
        );
        assert!(AwakeStatus::from_json("{").is_err());
        assert!(AwakeStatus::from_json(r#"{"level":"coffee"}"#).is_err());
        let limit = usize::try_from(MAX_STATUS_BYTES).map_err(|e| e.to_string())?;
        let at_limit = format!("{{}}{}", " ".repeat(limit - 2));
        assert_eq!(AwakeStatus::from_json(&at_limit)?, AwakeStatus::default());
        let over = format!("{at_limit} ");
        assert!(AwakeStatus::from_json(&over).is_err());
        Ok(())
    }

    #[test]
    fn limits_are_what_the_docs_promise() {
        assert_eq!(MAX_STATUS_BYTES, 65_536);
        assert_eq!(MAX_TRIGGER_BYTES, 64);
        assert_eq!(MAX_REPORTED_APP_IDS, 16);
        assert_eq!(MAX_REPORTED_APP_ID_CHARS, 128);
    }

    #[test]
    fn app_ids_are_sanitized_and_capped() {
        assert_eq!(sanitize_app_id("  mpv "), "mpv");
        assert_eq!(sanitize_app_id("a\nb\tc"), "a b c");
        assert_eq!(sanitize_app_id(""), "unknown");
        assert_eq!(sanitize_app_id("\n\n"), "unknown");
        let long = "é".repeat(MAX_REPORTED_APP_ID_CHARS + 9);
        assert_eq!(
            sanitize_app_id(&long).chars().count(),
            MAX_REPORTED_APP_ID_CHARS
        );
    }

    #[test]
    fn files_live_in_the_private_trellis_dir() {
        let dir = Path::new("/run/user/1000");
        assert_eq!(
            trigger_path(dir),
            Path::new("/run/user/1000/trellis/awake.trigger")
        );
        assert_eq!(
            status_path(dir),
            Path::new("/run/user/1000/trellis/awake.json")
        );
    }
}
