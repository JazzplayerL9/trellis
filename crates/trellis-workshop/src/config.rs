//! Optional `workshop.toml`: how the worker runs. Projects need no configuration at all.
//!
//! ```toml
//! [worker]
//! command = "claude"                      # Claude Code CLI
//! model = "opus"                          # optional; Claude Code's default otherwise
//! allowed_tools = ["Read", "Edit", "Write", "Glob", "Grep", "Bash"]
//! disallowed_tools = ["Bash(git push:*)", "Bash(sudo:*)"]
//! timeout_minutes = 45                    # per batch of notes
//! notify = true                           # desktop notification when a batch finishes
//! attach_screenshots = true               # a picture of the window goes with each note
//! ```
//!
//! ## `attach_screenshots`
//! When on (the default), `trellis-workshop note` also captures the window the remark is about
//! (through the compositor's trusted capture socket, as `trellis-shot` does) and keeps the PNG
//! with the note. **The picture is sent to Claude (the model) as part of the brief**, along
//! with the remark itself: the worker is told the picture's path and reads it. Nothing is
//! captured during Privacy Blackout or while the session is locked, and a picture is thrown
//! away if blackout began while it was being taken. Set it to `false` to send words only.

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Deserialize;

use crate::WorkshopError;

/// Tools the worker may use by default: read and edit the worktree, run commands there.
pub const DEFAULT_ALLOWED_TOOLS: &[&str] = &["Read", "Edit", "Write", "Glob", "Grep", "Bash"];

/// Commands the worker may never run by default: publishing, rewiring remotes, privilege,
/// and history rewriting. Claude Code matches `Bash(<prefix>:*)` by command prefix.
pub const DEFAULT_DISALLOWED_TOOLS: &[&str] = &[
    "Bash(git push:*)",
    "Bash(git remote:*)",
    "Bash(git reset --hard:*)",
    "Bash(git rebase:*)",
    "Bash(git worktree:*)",
    "Bash(git checkout:*)",
    "Bash(git switch:*)",
    "Bash(git branch -D:*)",
    "Bash(sudo:*)",
    "Bash(rm -rf /:*)",
    "Bash(rm -rf ~:*)",
];

/// The `[worker]` table.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct WorkerConfig {
    /// The Claude Code executable.
    pub command: PathBuf,
    /// Model override.
    pub model: Option<String>,
    /// Pre-approved tools.
    pub allowed_tools: Vec<String>,
    /// Always-refused tools (win over `allowed_tools`).
    pub disallowed_tools: Vec<String>,
    /// Time limit per batch, in minutes.
    pub timeout_minutes: u64,
    /// Send a desktop notification when a batch finishes.
    pub notify: bool,
    /// Capture the window a remark is about and keep the picture with the note. The picture is
    /// sent to the model with the brief. Read by `note`, not by the worker: turning it off
    /// stops new pictures; notes already taken keep theirs.
    pub attach_screenshots: bool,
}

impl Default for WorkerConfig {
    fn default() -> Self {
        Self {
            command: PathBuf::from("claude"),
            model: None,
            allowed_tools: DEFAULT_ALLOWED_TOOLS
                .iter()
                .map(|s| (*s).to_owned())
                .collect(),
            disallowed_tools: DEFAULT_DISALLOWED_TOOLS
                .iter()
                .map(|s| (*s).to_owned())
                .collect(),
            timeout_minutes: 45,
            notify: true,
            attach_screenshots: true,
        }
    }
}

impl WorkerConfig {
    /// The per-batch time limit.
    #[must_use]
    pub const fn timeout(&self) -> Duration {
        Duration::from_secs(self.timeout_minutes.saturating_mul(60))
    }
}

/// The whole file.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct WorkshopConfig {
    /// The worker.
    pub worker: WorkerConfig,
}

impl WorkshopConfig {
    /// Parses and validates `workshop.toml` text.
    ///
    /// # Errors
    /// Returns [`WorkshopError::Config`] for invalid TOML, unknown keys, an empty command, or a
    /// zero timeout.
    pub fn parse(text: &str) -> Result<Self, WorkshopError> {
        let config: Self =
            toml::from_str(text).map_err(|e| WorkshopError::Config(e.to_string()))?;
        if config.worker.command.as_os_str().is_empty() {
            return Err(WorkshopError::Config("worker.command is empty".into()));
        }
        if config.worker.timeout_minutes == 0 {
            return Err(WorkshopError::Config(
                "worker.timeout_minutes must be at least 1".into(),
            ));
        }
        if config
            .worker
            .allowed_tools
            .iter()
            .chain(&config.worker.disallowed_tools)
            .any(|t| t.trim().is_empty() || t.contains(','))
        {
            return Err(WorkshopError::Config(
                "tool names must be non-empty and contain no commas".into(),
            ));
        }
        Ok(config)
    }

    /// Loads `path`; a missing file means the defaults.
    ///
    /// # Errors
    /// Returns [`WorkshopError::Config`] for an unreadable or invalid file.
    pub fn load(path: &Path) -> Result<Self, WorkshopError> {
        match std::fs::read_to_string(path) {
            Ok(text) => Self::parse(&text)
                .map_err(|e| WorkshopError::Config(format!("{}: {e}", path.display()))),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(WorkshopError::Config(format!("{}: {e}", path.display()))),
        }
    }
}

/// `$XDG_CONFIG_HOME/trellis/workshop.toml`, else `$HOME/.config/trellis/workshop.toml` (see
/// [`trellis_proto::xdg`]).
#[must_use]
pub fn default_config_path() -> Option<PathBuf> {
    trellis_proto::xdg::trellis_path(trellis_proto::xdg::BaseDir::Config, "workshop.toml")
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn defaults_and_overrides() -> TestResult {
        let defaults = WorkshopConfig::parse("")?;
        assert_eq!(defaults, WorkshopConfig::default());
        assert_eq!(defaults.worker.command, PathBuf::from("claude"));
        assert_eq!(defaults.worker.timeout(), Duration::from_mins(45));
        assert!(
            defaults
                .worker
                .disallowed_tools
                .iter()
                .any(|t| t == "Bash(git push:*)")
        );
        let custom = WorkshopConfig::parse(
            "[worker]\ncommand = \"/opt/claude\"\nmodel = \"opus\"\nallowed_tools = [\"Read\"]\ntimeout_minutes = 5\nnotify = false\n",
        )?;
        assert_eq!(custom.worker.model.as_deref(), Some("opus"));
        assert_eq!(custom.worker.allowed_tools, ["Read"]);
        assert_eq!(custom.worker.timeout(), Duration::from_secs(300));
        assert!(!custom.worker.notify);
        assert!(
            defaults.worker.attach_screenshots,
            "pictures are on by default"
        );
        assert!(custom.worker.attach_screenshots, "unset keeps the default");
        let words_only = WorkshopConfig::parse("[worker]\nattach_screenshots = false\n")?;
        assert!(!words_only.worker.attach_screenshots);
        // Unset keys keep their defaults.
        assert_eq!(
            custom.worker.disallowed_tools,
            WorkerConfig::default().disallowed_tools
        );
        Ok(())
    }

    #[test]
    fn invalid_files_are_refused() {
        for bad in [
            "[worker]\ncomand = \"x\"\n",
            "[workers]\n",
            "[worker]\ncommand = \"\"\n",
            "[worker]\ntimeout_minutes = 0\n",
            "[worker]\nallowed_tools = [\"Read,Edit\"]\n",
            "[worker]\ndisallowed_tools = [\" \"]\n",
            "[worker]\ntimeout_minutes = -1\n",
            "[worker]\nattach_screenshots = \"yes\"\n",
        ] {
            assert!(WorkshopConfig::parse(bad).is_err(), "accepted {bad:?}");
        }
    }
}
