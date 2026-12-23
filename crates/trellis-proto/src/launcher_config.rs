//! `[launcher]`: what `Super+R` runs.
//!
//! By default `trellis-comp` builds a themed **bemenu** launcher: `j4-dmenu-desktop` lists the
//! installed `.desktop` applications and pipes them into `bemenu`, styled from the bar's font
//! and the theme palette so the menu looks like part of the bar. This section keeps that
//! surface small: how many rows the list shows, where the menu sits, and an escape hatch
//! (`command`) that runs any other launcher (`["fuzzel"]`, `["bemenu-run"]`, `["wofi",
//! "--show", "drun"]`) exactly as written.
//!
//! `command` is an argv vector, never a shell line: the first element is the program (looked
//! up on `PATH` or an absolute path) and the rest are its arguments, passed through unchanged.
//! Validation rejects what `execve` cannot carry or what would silently never run (blank or
//! whitespace-padded program names, control characters, a leading `-`, oversized vectors).
//!
//! The command-line building itself (theme to bemenu flags, quoting for
//! `j4-dmenu-desktop --dmenu`, fallbacks when the tools are missing) lives in
//! `trellis-comp`'s `launcher` module, next to the code that spawns it.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::error::ProtoError;

/// Default number of rows the bemenu list shows ([`LauncherConfig::lines`]).
pub const DEFAULT_LAUNCHER_LINES: u16 = 12;
/// Largest accepted [`LauncherConfig::lines`].
pub const MAX_LAUNCHER_LINES: u16 = 50;
/// Most elements accepted in [`LauncherConfig::command`].
pub const MAX_LAUNCHER_ARGS: usize = 64;
/// Longest accepted element of [`LauncherConfig::command`], in bytes.
pub const MAX_LAUNCHER_ARG_BYTES: usize = 4096;

/// Where the default bemenu launcher appears on the output.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum LauncherPosition {
    /// Centered on the output (`bemenu -c`), the default.
    #[default]
    Center,
    /// Along the top edge, below a top bar (`bemenu -n`).
    Top,
    /// Along the bottom edge, above a bottom bar (`bemenu -b -n`).
    Bottom,
}

/// `Super+R` launcher settings (`[launcher]`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct LauncherConfig {
    /// A launcher to run instead of the built-in bemenu one, as an argv vector
    /// (`["fuzzel"]`, `["bemenu-run", "-i"]`). Run exactly as written, without a shell, with
    /// the session's Wayland environment. Unset (the default) means the themed bemenu
    /// launcher; when `j4-dmenu-desktop` or `bemenu` is missing, the older terminal launcher
    /// (`foot` running `trellis-shell --launcher`).
    pub command: Option<Vec<String>>,
    /// Rows in the bemenu list (`1..=50`, default 12). Ignored when `command` is set.
    pub lines: u16,
    /// Where the bemenu menu appears (`center`, `top`, `bottom`). Ignored when `command` is
    /// set.
    pub position: LauncherPosition,
}

impl Default for LauncherConfig {
    fn default() -> Self {
        Self {
            command: None,
            lines: DEFAULT_LAUNCHER_LINES,
            position: LauncherPosition::Center,
        }
    }
}

impl LauncherConfig {
    /// Validates `lines` and, when set, `command`.
    ///
    /// `command` must hold at least one and at most [`MAX_LAUNCHER_ARGS`] elements, each at most
    /// [`MAX_LAUNCHER_ARG_BYTES`] bytes with no control characters (NUL cannot cross
    /// `execve`; a newline is never intended). The program (first element) must also be
    /// non-blank, carry no leading or trailing whitespace (it would be looked up literally and
    /// never found) and not start with `-`. Arguments may be empty or contain spaces.
    ///
    /// # Errors
    /// Returns [`ProtoError::Validation`] on `launcher.lines` or `launcher.command`.
    pub fn validate(&self) -> Result<(), ProtoError> {
        if !(1..=MAX_LAUNCHER_LINES).contains(&self.lines) {
            return Err(ProtoError::Validation {
                field: "launcher.lines".to_owned(),
                reason: format!(
                    "lines {} must be within 1..={MAX_LAUNCHER_LINES}",
                    self.lines
                ),
            });
        }
        if let Some(argv) = &self.command
            && let Some(reason) = command_problem(argv)
        {
            return Err(ProtoError::Validation {
                field: "launcher.command".to_owned(),
                reason,
            });
        }
        Ok(())
    }
}

/// Why `argv` is not a runnable launcher command, or `None` when it is.
fn command_problem(argv: &[String]) -> Option<String> {
    let Some(program) = argv.first() else {
        return Some("command must name a program (got an empty list)".to_owned());
    };
    if argv.len() > MAX_LAUNCHER_ARGS {
        return Some(format!(
            "command has {} elements; the limit is {MAX_LAUNCHER_ARGS}",
            argv.len()
        ));
    }
    if let Some((index, _)) = argv
        .iter()
        .enumerate()
        .find(|(_, arg)| arg.len() > MAX_LAUNCHER_ARG_BYTES)
    {
        return Some(format!(
            "command[{index}] is longer than {MAX_LAUNCHER_ARG_BYTES} bytes"
        ));
    }
    if let Some((index, _)) = argv
        .iter()
        .enumerate()
        .find(|(_, arg)| arg.chars().any(char::is_control))
    {
        return Some(format!("command[{index}] contains a control character"));
    }
    if program.trim().is_empty() {
        return Some("command[0] (the program) cannot be blank".to_owned());
    }
    if program.trim() != program {
        return Some(
            "command[0] (the program) must not have leading or trailing whitespace".to_owned(),
        );
    }
    if program.starts_with('-') {
        return Some("command[0] (the program) must not start with `-`".to_owned());
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::TrellisConfig;

    fn argv(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_owned()).collect()
    }

    fn rejected(cfg: &LauncherConfig, field: &str) -> bool {
        matches!(cfg.validate(), Err(ProtoError::Validation { field: ref f, .. }) if f == field)
    }

    #[test]
    fn defaults_are_the_centered_twelve_row_bemenu_launcher() -> Result<(), ProtoError> {
        let cfg = TrellisConfig::parse_and_validate("")?;
        assert_eq!(cfg.launcher, LauncherConfig::default());
        assert_eq!(cfg.launcher.command, None);
        assert_eq!(cfg.launcher.lines, 12);
        assert_eq!(cfg.launcher.position, LauncherPosition::Center);
        Ok(())
    }

    #[test]
    fn launcher_section_parses_every_key() -> Result<(), ProtoError> {
        let cfg = TrellisConfig::parse_and_validate(
            "[launcher]\ncommand = [\"wofi\", \"--show\", \"drun\"]\nlines = 20\nposition = \"bottom\"\n",
        )?;
        assert_eq!(
            cfg.launcher.command.as_deref(),
            Some(argv(&["wofi", "--show", "drun"]).as_slice())
        );
        assert_eq!(cfg.launcher.lines, 20);
        assert_eq!(cfg.launcher.position, LauncherPosition::Bottom);
        let top = TrellisConfig::parse_and_validate("[launcher]\nposition = \"top\"\n")?;
        assert_eq!(top.launcher.position, LauncherPosition::Top);
        Ok(())
    }

    #[test]
    fn launcher_section_round_trips_through_toml() -> Result<(), ProtoError> {
        let mut cfg = TrellisConfig::default();
        cfg.launcher.command = Some(argv(&["fuzzel", "--prompt", "Run: "]));
        cfg.launcher.lines = 7;
        cfg.launcher.position = LauncherPosition::Top;
        let text = cfg.to_toml_string()?;
        assert_eq!(TrellisConfig::parse_and_validate(&text)?, cfg);
        // Unset `command` is omitted, and reading it back keeps it unset.
        let default_text = TrellisConfig::default().to_toml_string()?;
        let table: toml::Table = toml::from_str(&default_text)?;
        let launcher = table.get("launcher").and_then(toml::Value::as_table);
        assert!(
            launcher.is_some_and(|t| !t.contains_key("command")),
            "{default_text}"
        );
        assert_eq!(
            TrellisConfig::parse_and_validate(&default_text)?.launcher,
            LauncherConfig::default()
        );
        Ok(())
    }

    #[test]
    fn lines_bounds_are_exact() {
        for (lines, ok) in [
            (0, false),
            (1, true),
            (50, true),
            (51, false),
            (u16::MAX, false),
        ] {
            let cfg = LauncherConfig {
                lines,
                ..LauncherConfig::default()
            };
            assert_eq!(cfg.validate().is_ok(), ok, "lines = {lines}");
            if !ok {
                assert!(rejected(&cfg, "launcher.lines"));
            }
        }
    }

    #[test]
    fn command_accepts_plain_argv_including_spaces_and_empty_arguments() {
        for good in [
            argv(&["fuzzel"]),
            argv(&["/opt/My Tools/menu", "--flag", ""]),
            argv(&["bemenu-run", "-p", "run; rm -rf ~"]),
        ] {
            let cfg = LauncherConfig {
                command: Some(good.clone()),
                ..LauncherConfig::default()
            };
            assert!(cfg.validate().is_ok(), "{good:?}");
        }
        let at_limit = LauncherConfig {
            command: Some(vec!["x".repeat(MAX_LAUNCHER_ARG_BYTES); MAX_LAUNCHER_ARGS]),
            ..LauncherConfig::default()
        };
        assert!(at_limit.validate().is_ok());
    }

    #[test]
    fn command_rejects_adversarial_argv() {
        for bad in [
            Vec::new(),
            argv(&[""]),
            argv(&["   "]),
            argv(&[" fuzzel"]),
            argv(&["fuzzel "]),
            argv(&["-fuzzel"]),
            argv(&["fuzzel\n"]),
            argv(&["fuz\0zel"]),
            argv(&["fuzzel", "ok", "bad\u{1b}[2J"]),
            argv(&["fuzzel", "tab\there"]),
            vec!["x".repeat(MAX_LAUNCHER_ARG_BYTES + 1)],
            vec!["x".to_owned(); MAX_LAUNCHER_ARGS + 1],
        ] {
            let cfg = LauncherConfig {
                command: Some(bad.clone()),
                ..LauncherConfig::default()
            };
            assert!(rejected(&cfg, "launcher.command"), "accepted {bad:?}");
            let whole = TrellisConfig {
                launcher: cfg,
                ..TrellisConfig::default()
            };
            assert!(
                whole.validate().is_err(),
                "top-level validate must run launcher checks"
            );
        }
    }

    #[test]
    fn unknown_keys_and_bad_positions_are_parse_errors() {
        for bad in [
            "[launcher]\ncmd = [\"x\"]\n",
            "[launcher]\nposition = \"left\"\n",
            "[launcher]\ncommand = \"fuzzel --dmenu\"\n",
            "[launcher]\nlines = -1\n",
        ] {
            assert!(
                matches!(
                    TrellisConfig::parse_and_validate(bad),
                    Err(ProtoError::TomlParse(_))
                ),
                "{bad:?}"
            );
        }
    }
}
