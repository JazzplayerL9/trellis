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
//! - [`StayAwakeLevel::Idle`] (`on`): no automatic idle lock. The displays may still go dark
//!   after `privacy.screen_off_awake_secs`, but they wake unlocked.
//! - [`StayAwakeLevel::Sleep`]: the above, plus a `systemd-logind` *block* inhibitor for
//!   `sleep:idle:handle-lid-switch`, so neither a suspend request nor closing the lid puts the
//!   machine to sleep. On battery it turns itself off when the charge runs low
//!   ([`AwakeBattery`]).
//! - [`StayAwakeLevel::Screen`]: the above, and the displays never go dark by themselves while
//!   the session is unlocked.
//!
//! An app's `zwp_idle_inhibitor_v1` (video playback) holds off the idle lock *and* keeps the
//! displays on. `trellis-awake blank` ([`AwakeCommand::Blank`]) turns them off now.
//!
//! ## For a while
//! `trellis-awake on --for 1h` and the bar's menu give a level an end
//! ([`AwakeCommand::Until`]). The end is a second of the kernel's boot clock
//! (`CLOCK_BOOTTIME`): it counts on while the machine sleeps, does not care when somebody sets
//! the clock, and means the same to every process until the next boot. The compositor ends the
//! level; the others only read [`AwakeStatus::until_boot_secs`].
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
    /// No automatic idle lock; a screen that goes dark wakes unlocked. Sleep (suspend, lid
    /// close) still happens.
    /// Accepted as `"on"` too, matching `trellis-awake on`.
    #[serde(alias = "on")]
    Idle,
    /// As [`Self::Idle`], plus a `systemd-logind` block inhibitor on sleep, idle and the lid
    /// switch.
    Sleep,
    /// As [`Self::Sleep`], and the screen stays on until the session is locked.
    Screen,
}

impl StayAwakeLevel {
    /// The canonical word (`off`, `idle`, `sleep`, `screen`) used in config and the status file.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Idle => "idle",
            Self::Sleep => "sleep",
            Self::Screen => "screen",
        }
    }

    /// Parses `off`, `on`/`idle`, `sleep` or `screen` (surrounding whitespace ignored, case-sensitive).
    #[must_use]
    pub fn parse_word(word: &str) -> Option<Self> {
        match word.trim() {
            "off" => Some(Self::Off),
            "on" | "idle" => Some(Self::Idle),
            "sleep" => Some(Self::Sleep),
            "screen" => Some(Self::Screen),
            _ => None,
        }
    }

    /// Whether automatic idle actions (idle lock, `privacy.screen_off_idle_secs`,
    /// `ext-idle-notify` "idled") are held off.
    #[must_use]
    pub const fn blocks_automatic_idle(self) -> bool {
        !matches!(self, Self::Off)
    }

    /// Whether a `systemd-logind` sleep/lid block inhibitor should be held.
    #[must_use]
    pub const fn blocks_sleep(self) -> bool {
        matches!(self, Self::Sleep | Self::Screen)
    }

    /// Whether an unlocked screen stays on whatever `privacy.screen_off_awake_secs` says.
    #[must_use]
    pub const fn keeps_screen_on(self) -> bool {
        matches!(self, Self::Screen)
    }
}

/// The longest a level can be asked for ([`AwakeCommand::Until`]): a week.
pub const MAX_AWAKE_SECS: u64 = 7 * 24 * 60 * 60;

/// Reads a span such as `45m`, `1h`, `1h30m` or `90s` into seconds. `None` for anything else, for
/// zero, and for more than [`MAX_AWAKE_SECS`].
#[must_use]
pub fn parse_span(text: &str) -> Option<u64> {
    let mut rest = text.trim();
    let mut total = 0_u64;
    let mut last_unit = u64::MAX;
    while !rest.is_empty() {
        let digits = rest.find(|c: char| !c.is_ascii_digit())?;
        let (number, tail) = rest.split_at_checked(digits)?;
        let mut chars = tail.chars();
        let unit = match chars.next()? {
            'h' => 3600,
            'm' => 60,
            's' => 1,
            _ => return None,
        };
        // Each unit once, the largest first.
        if unit >= last_unit {
            return None;
        }
        last_unit = unit;
        total = number
            .parse::<u64>()
            .ok()?
            .checked_mul(unit)?
            .checked_add(total)?;
        rest = chars.as_str();
    }
    (1..=MAX_AWAKE_SECS).contains(&total).then_some(total)
}

/// `secs` in words, in whole minutes rounded up: `48 min`, `2 h`, `1 h 20 min`.
#[must_use]
pub fn span_words(secs: u64) -> String {
    let minutes = secs.div_ceil(60);
    match (minutes / 60, minutes % 60) {
        (0, 0..=1) => "1 min".to_owned(),
        (0, m) => format!("{m} min"),
        (h, 0) => format!("{h} h"),
        (h, m) => format!("{h} h {m} min"),
    }
}

/// One request written to the trigger file by `trellis-awake` or the bar, or produced by a
/// keybinding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AwakeCommand {
    /// Switch to exactly this level, until something changes it.
    Set(StayAwakeLevel),
    /// Switch to exactly this level, and to [`StayAwakeLevel::Off`] at this second of the boot
    /// clock.
    Until(StayAwakeLevel, u64),
    /// Off → this level; any other level → off.
    Toggle(StayAwakeLevel),
    /// Turn the displays off now; the level stays as it is.
    Blank,
    /// Lock the session now, as `Super+Shift+L` does; the level stays as it is.
    Lock,
    /// A lock program was started elsewhere and will lock the session in a moment: if the
    /// compositor crashes before that, it starts locked.
    WillLock,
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
    /// Parses one trigger word: `off`, `on`/`idle`, `sleep`, `screen`, `toggle` (toggles
    /// `idle`), `toggle-sleep`, `toggle-screen`, `blank` or `lock`; or a level other than `off`
    /// with ` until N`, a second of the boot clock. Surrounding whitespace is ignored; anything else is `None`.
    #[must_use]
    pub fn parse(word: &str) -> Option<Self> {
        match word.trim() {
            "toggle" => Some(Self::Toggle(StayAwakeLevel::Idle)),
            "toggle-sleep" => Some(Self::Toggle(StayAwakeLevel::Sleep)),
            "toggle-screen" => Some(Self::Toggle(StayAwakeLevel::Screen)),
            "blank" => Some(Self::Blank),
            "lock" => Some(Self::Lock),
            "will-lock" => Some(Self::WillLock),
            other => match other.split_once(" until ") {
                None => StayAwakeLevel::parse_word(other).map(Self::Set),
                Some((level, end)) => StayAwakeLevel::parse_word(level)
                    .filter(|level| *level != StayAwakeLevel::Off)
                    .zip(end.trim().parse().ok())
                    .map(|(level, end)| Self::Until(level, end)),
            },
        }
    }

    /// The trigger text that [`Self::parse`] reads back as `self`.
    #[must_use]
    pub fn to_text(self) -> String {
        let word = |level| match level {
            StayAwakeLevel::Off => "off",
            StayAwakeLevel::Idle => "on",
            StayAwakeLevel::Sleep => "sleep",
            StayAwakeLevel::Screen => "screen",
        };
        match self {
            Self::Set(level) | Self::Until(level @ StayAwakeLevel::Off, _) => word(level),
            Self::Until(level, end) => return format!("{} until {end}", word(level)),
            Self::Toggle(StayAwakeLevel::Sleep) => "toggle-sleep",
            Self::Toggle(StayAwakeLevel::Screen) => "toggle-screen",
            Self::Toggle(StayAwakeLevel::Idle | StayAwakeLevel::Off) => "toggle",
            Self::Blank => "blank",
            Self::Lock => "lock",
            Self::WillLock => "will-lock",
        }
        .to_owned()
    }

    /// Whether this sets the level, rather than acting on the screen.
    #[must_use]
    pub const fn sets_level(self) -> bool {
        !matches!(self, Self::Blank | Self::Lock | Self::WillLock)
    }

    /// When the level this sets ends by itself, on the boot clock.
    #[must_use]
    pub const fn ends_at(self) -> Option<u64> {
        match self {
            Self::Until(level, end) if level.blocks_automatic_idle() => Some(end),
            _ => None,
        }
    }

    /// The level after applying `self` to `current`.
    ///
    /// `Toggle(Off)` behaves as `Toggle(Idle)`, so a toggle never leaves stay-awake off when
    /// it was off.
    #[must_use]
    pub const fn apply(self, current: StayAwakeLevel) -> StayAwakeLevel {
        match self {
            Self::Blank | Self::Lock | Self::WillLock => current,
            Self::Toggle(_) if !matches!(current, StayAwakeLevel::Off) => StayAwakeLevel::Off,
            Self::Toggle(StayAwakeLevel::Off) => StayAwakeLevel::Idle,
            Self::Set(level) | Self::Until(level, _) | Self::Toggle(level) => level,
        }
    }
}

/// The displays: see `trellis_comp::screen_power`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct AwakeScreen {
    /// Whether they are off right now (by timeout or `trellis-awake blank`).
    pub dark: bool,
    /// Whether a dark screen wakes to the lock screen: the session is locked, or stay-awake is
    /// off.
    pub wakes_locked: bool,
    /// `privacy.screen_off_awake_secs`; `0` is never.
    pub off_awake_secs: u64,
}

/// The battery rule of the `sleep` level: see `trellis_comp::awake_battery`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct AwakeBattery {
    /// `privacy.awake_battery_warn_pct`; `0` is off.
    pub warn_pct: u8,
    /// `privacy.awake_battery_release_pct`; `0` is off.
    pub release_pct: u8,
    /// The battery's charge. Only read while the `sleep` level is on; `None` otherwise, without
    /// a battery, or when it cannot be read.
    pub pct: Option<u8>,
    /// Whether the battery was discharging at that reading.
    pub discharging: bool,
    /// Whether the low-battery warning is showing: the charge fell to [`Self::warn_pct`] and is
    /// still discharging.
    pub warning: bool,
    /// The charge at which stay-awake turned itself off, until it is next set by hand.
    pub released_at_pct: Option<u8>,
}

impl AwakeBattery {
    /// Lines for `trellis-awake status`.
    fn describe(self, out: &mut String) {
        let rule = match (self.warn_pct, self.release_pct) {
            (0, 0) => "off".to_owned(),
            (warn, 0) => format!("warn at {warn}%, never release sleep"),
            (0, release) => format!("allow sleep again at {release}%"),
            (warn, release) => format!("warn at {warn}%, allow sleep again at {release}%"),
        };
        let now = self.pct.map_or_else(String::new, |pct| {
            let how = if self.discharging {
                "discharging"
            } else {
                "not discharging"
            };
            format!(" (now {pct}%, {how})")
        });
        let _ = writeln!(out, "battery rule: {rule}{now}");
        if self.warning {
            out.push_str("battery warning: LOW, plug in to keep the machine awake\n");
        }
        if let Some(pct) = self.released_at_pct {
            let _ = writeln!(
                out,
                "battery release: stay awake turned itself off at {pct}%"
            );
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
    /// The second of the boot clock at which the level ends by itself; `None`: when somebody
    /// turns it off.
    pub until_boot_secs: Option<u64>,
    /// Whether the compositor holds a `systemd-logind` block inhibitor right now. With
    /// [`StayAwakeLevel::Sleep`] this is `false` until logind grants it (or if it refused).
    pub sleep_inhibitor_held: bool,
    /// Why the sleep inhibitor is not held while [`StayAwakeLevel::Sleep`] wants it (logind's
    /// error text, or "unavailable" on backends that never take one).
    pub sleep_inhibitor_error: Option<String>,
    /// Whether an app's `zwp_idle_inhibitor_v1` is holding idle off, on any workspace.
    pub client_inhibitor_active: bool,
    /// `app_id`s of the windows whose inhibitors are active (deduplicated, sorted, capped at
    /// [`MAX_REPORTED_APP_IDS`]).
    pub client_app_ids: Vec<String>,
    /// `true` when [`Self::client_app_ids`] was withheld for Privacy Blackout.
    pub client_app_ids_hidden: bool,
    /// The compositor that wrote this. `None` when it handed the file to its successor during a
    /// live reload: only then does the next compositor take [`Self::level`] over. A crash
    /// leaves the pid behind, so a fresh login never inherits a stale level.
    pub compositor_pid: Option<u32>,
    /// The displays.
    pub screen: AwakeScreen,
    /// The battery rule and its state.
    pub battery: AwakeBattery,
}

impl AwakeStatus {
    /// Whether automatic idle actions are held off (by hand or by an app).
    #[must_use]
    pub const fn automatic_idle_blocked(&self) -> bool {
        self.level.blocks_automatic_idle() || self.client_inhibitor_active
    }

    /// The bar's indicator text. Sleep is only called blocked while it is.
    #[must_use]
    pub const fn bar_label(&self) -> &'static str {
        match self.level {
            StayAwakeLevel::Screen if self.sleep_inhibitor_held => "Awake: screen on",
            StayAwakeLevel::Sleep if self.sleep_inhibitor_held => "Awake: no sleep",
            StayAwakeLevel::Sleep | StayAwakeLevel::Screen
                if self.sleep_inhibitor_error.is_some() =>
            {
                "Awake: can't stop sleep"
            }
            StayAwakeLevel::Screen | StayAwakeLevel::Sleep | StayAwakeLevel::Idle => "Awake",
            StayAwakeLevel::Off if self.client_inhibitor_active => "Awake (app)",
            StayAwakeLevel::Off => "Awake off",
        }
    }

    /// Seconds until the level ends by itself, at `boot_secs` on the boot clock.
    #[must_use]
    pub fn secs_left(&self, boot_secs: u64) -> Option<u64> {
        Some(self.until_boot_secs?.saturating_sub(boot_secs))
    }

    /// Human-readable lines for `trellis-awake status`, at `boot_secs` on the boot clock.
    #[must_use]
    pub fn describe(&self, boot_secs: u64) -> String {
        let level = match self.level {
            StayAwakeLevel::Off => "off",
            StayAwakeLevel::Idle => "on (no idle lock; sleep still allowed)",
            StayAwakeLevel::Sleep => "sleep (no idle lock, no suspend or lid-close sleep)",
            StayAwakeLevel::Screen => "screen (as sleep, and the screen stays on)",
        };
        let mut out = format!("stay awake: {level}\n");
        if let Some(left) = self.secs_left(boot_secs) {
            let _ = writeln!(out, "turns itself off: in {}", span_words(left));
        }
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
        self.describe_screen(&mut out);
        self.battery.describe(&mut out);
        out
    }

    fn describe_screen(&self, out: &mut String) {
        if self.screen.dark {
            let how = if self.screen.wakes_locked {
                "locked"
            } else {
                "unlocked"
            };
            let _ = writeln!(out, "screen: dark (any input wakes it, {how})");
        } else if !self.level.blocks_automatic_idle() {
            out.push_str("screen: on\n");
        } else if self.client_inhibitor_active {
            out.push_str("screen: on (kept on by the app)\n");
        } else if self.screen.off_awake_secs == 0 {
            out.push_str("screen: on (never goes dark by itself)\n");
        } else {
            let _ = writeln!(
                out,
                "screen: on (goes dark after {} s without input, wakes unlocked)",
                self.screen.off_awake_secs
            );
        }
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
            StayAwakeLevel::Screen,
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
        assert!(!StayAwakeLevel::Sleep.keeps_screen_on());
        assert!(StayAwakeLevel::Screen.blocks_automatic_idle());
        assert!(StayAwakeLevel::Screen.blocks_sleep());
        assert!(StayAwakeLevel::Screen.keeps_screen_on());
    }

    #[test]
    fn commands_parse_round_trip_and_reject_junk() {
        use StayAwakeLevel::{Idle, Off, Screen, Sleep};
        let all = [
            AwakeCommand::Set(Screen),
            AwakeCommand::Until(Screen, 77),
            AwakeCommand::Toggle(Screen),
            AwakeCommand::Set(Off),
            AwakeCommand::Set(Idle),
            AwakeCommand::Set(Sleep),
            AwakeCommand::Toggle(Idle),
            AwakeCommand::Toggle(Sleep),
            AwakeCommand::Blank,
            AwakeCommand::Lock,
            AwakeCommand::Until(Idle, 0),
            AwakeCommand::Until(Sleep, u64::MAX),
        ];
        for cmd in all {
            assert_eq!(AwakeCommand::parse(&cmd.to_text()), Some(cmd));
            assert!(cmd.to_text().len() < 64);
        }
        assert_eq!(AwakeCommand::parse("idle\n"), Some(AwakeCommand::Set(Idle)));
        assert_eq!(AwakeCommand::Toggle(Off).to_text(), "toggle");
        assert_eq!(AwakeCommand::Until(Off, 7).to_text(), "off");
        for bad in [
            "",
            "status",
            "toggle sleep",
            "TOGGLE",
            "on off",
            "reload",
            "off until 5",
            "toggle until 5",
            "on until",
            "on until -1",
            "on until 1h",
            "sleep until 18446744073709551616",
        ] {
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
            (AwakeCommand::Blank, Off, Off),
            (AwakeCommand::Blank, Idle, Idle),
            (AwakeCommand::Blank, Sleep, Sleep),
            (AwakeCommand::Lock, Sleep, Sleep),
            (AwakeCommand::Until(Sleep, 5), Idle, Sleep),
        ];
        for (cmd, from, want) in cases {
            assert_eq!(cmd.apply(from), want, "{cmd:?} from {from:?}");
        }
    }

    #[test]
    fn only_a_timed_level_has_an_end() {
        use StayAwakeLevel::{Idle, Off, Sleep};
        assert_eq!(AwakeCommand::Until(Idle, 9).ends_at(), Some(9));
        for cmd in [
            AwakeCommand::Until(Off, 9),
            AwakeCommand::Set(Sleep),
            AwakeCommand::Toggle(Idle),
            AwakeCommand::Blank,
        ] {
            assert_eq!(cmd.ends_at(), None, "{cmd:?}");
        }
        assert!(AwakeCommand::Until(Idle, 9).sets_level() && AwakeCommand::Set(Off).sets_level());
        assert!(!AwakeCommand::Blank.sets_level() && !AwakeCommand::Lock.sets_level());
    }

    #[test]
    fn spans_are_read_and_written() {
        for (text, secs) in [
            ("30m", 1800),
            ("1h", 3600),
            (" 1h30m\n", 5400),
            ("1h30m5s", 5405),
            ("90s", 90),
            ("90m", 5400),
            ("168h", MAX_AWAKE_SECS),
        ] {
            assert_eq!(parse_span(text), Some(secs), "{text:?}");
        }
        for bad in [
            "",
            "0m",
            "30",
            "h",
            "1h30",
            "30m1h",
            "1h1h",
            "1d",
            "-1h",
            "1.5h",
            "1 h",
            "168h1s",
            "99999999999999999999h",
            "6000000000000000h",
            "1é",
        ] {
            assert_eq!(parse_span(bad), None, "{bad:?}");
        }
        for (secs, words) in [
            (0, "1 min"),
            (60, "1 min"),
            (61, "2 min"),
            (3540, "59 min"),
            (3541, "1 h"),
            (3601, "1 h 1 min"),
            (7200, "2 h"),
        ] {
            assert_eq!(span_words(secs), words, "{secs}");
        }
    }

    #[test]
    fn the_end_is_told_as_time_left() {
        let mut s = AwakeStatus {
            level: StayAwakeLevel::Idle,
            until_boot_secs: Some(5000),
            ..AwakeStatus::default()
        };
        assert_eq!(s.secs_left(1400), Some(3600));
        assert_eq!(s.secs_left(6000), Some(0), "never negative");
        assert!(s.describe(1400).contains("turns itself off: in 1 h\n"));
        s.until_boot_secs = None;
        assert_eq!(s.secs_left(1400), None);
        assert!(!s.describe(1400).contains("turns itself off"));
    }

    #[test]
    fn bar_label_shows_manual_level_first_then_an_app() {
        let mut s = AwakeStatus::default();
        assert_eq!(s.bar_label(), "Awake off");
        assert!(!s.automatic_idle_blocked());
        s.client_inhibitor_active = true;
        assert_eq!(s.bar_label(), "Awake (app)");
        assert!(s.automatic_idle_blocked());
        s.level = StayAwakeLevel::Idle;
        assert_eq!(s.bar_label(), "Awake");
        s.client_inhibitor_active = false;
        assert!(s.automatic_idle_blocked());
        s.level = StayAwakeLevel::Sleep;
        assert!(s.automatic_idle_blocked());
        assert_eq!(s.bar_label(), "Awake", "not granted yet: no claim");
        s.sleep_inhibitor_error = Some("Access denied".to_owned());
        assert_eq!(s.bar_label(), "Awake: can't stop sleep");
        s.sleep_inhibitor_held = true;
        assert_eq!(s.bar_label(), "Awake: no sleep");
    }

    #[test]
    fn describe_names_apps_but_hides_them_in_blackout() {
        let mut s = AwakeStatus {
            level: StayAwakeLevel::Sleep,
            sleep_inhibitor_held: false,
            sleep_inhibitor_error: Some("access denied".to_owned()),
            client_inhibitor_active: true,
            client_app_ids: vec!["firefox".to_owned(), "mpv".to_owned()],
            ..AwakeStatus::default()
        };
        let text = s.describe(0);
        assert!(text.starts_with("stay awake: sleep"), "{text}");
        assert!(text.contains("sleep inhibitor: NOT held (access denied)"));
        assert!(text.contains("app inhibitor: active (firefox, mpv)"));
        s.sleep_inhibitor_held = true;
        s.client_app_ids.clear();
        s.client_app_ids_hidden = true;
        let text = s.describe(0);
        assert!(text.contains("sleep inhibitor: held"));
        assert!(text.contains("hidden during Privacy Blackout"));
        assert!(!text.contains("mpv"));
        s.level = StayAwakeLevel::Idle;
        s.client_inhibitor_active = false;
        let text = s.describe(0);
        assert!(text.starts_with("stay awake: on"));
        assert!(!text.contains("sleep inhibitor"), "{text}");
        assert!(text.contains("app inhibitor: none"));
    }

    #[test]
    fn describe_shows_the_blank_state_and_how_it_wakes() {
        let mut s = AwakeStatus {
            level: StayAwakeLevel::Idle,
            screen: AwakeScreen {
                off_awake_secs: 600,
                ..AwakeScreen::default()
            },
            ..AwakeStatus::default()
        };
        assert!(s.describe(0).contains("screen: on (goes dark after 600 s"));
        s.client_inhibitor_active = true;
        assert!(s.describe(0).contains("screen: on (kept on by the app)"));
        s.client_inhibitor_active = false;
        s.screen.off_awake_secs = 0;
        assert!(s.describe(0).contains("never goes dark by itself"));
        s.screen.dark = true;
        assert!(
            s.describe(0)
                .contains("screen: dark (any input wakes it, unlocked)")
        );
        s.screen.wakes_locked = true;
        assert!(
            s.describe(0)
                .contains("screen: dark (any input wakes it, locked)")
        );
        s.screen.dark = false;
        s.level = StayAwakeLevel::Off;
        assert!(s.describe(0).contains("screen: on\n"));
    }

    #[test]
    fn describe_shows_the_battery_rule_reading_warning_and_release() {
        let mut s = AwakeStatus::default();
        assert!(s.describe(0).contains("battery rule: off\n"));
        s.battery.warn_pct = 15;
        assert!(s.describe(0).contains("warn at 15%, never release sleep\n"));
        s.battery.release_pct = 10;
        s.battery.pct = Some(14);
        let text = s.describe(0);
        assert!(
            text.contains(
                "battery rule: warn at 15%, allow sleep again at 10% (now 14%, not discharging)"
            ),
            "{text}"
        );
        assert!(!text.contains("LOW") && !text.contains("turned itself off"));
        s.battery.discharging = true;
        s.battery.warning = true;
        let text = s.describe(0);
        assert!(text.contains("(now 14%, discharging)") && text.contains("battery warning: LOW"));
        s.battery = AwakeBattery {
            release_pct: 10,
            released_at_pct: Some(9),
            ..AwakeBattery::default()
        };
        let text = s.describe(0);
        assert!(text.contains("battery rule: allow sleep again at 10%\n"));
        assert!(text.contains("turned itself off at 9%"));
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
