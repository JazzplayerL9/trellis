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
//! ```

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

/// `$XDG_CONFIG_HOME/trellis/workshop.toml`, else `$HOME/.config/trellis/workshop.toml`, from
/// explicit values (a relative `XDG_CONFIG_HOME` is ignored, per the XDG specification).
#[must_use]
pub fn config_path_from(
    xdg_config_home: Option<std::ffi::OsString>,
    home: Option<std::ffi::OsString>,
) -> Option<PathBuf> {
    let base = xdg_config_home
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| home.map(|h| PathBuf::from(h).join(".config")))?;
    Some(base.join("trellis/workshop.toml"))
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
        ] {
            assert!(WorkshopConfig::parse(bad).is_err(), "accepted {bad:?}");
        }
    }

    #[test]
    fn config_path_follows_xdg() {
        let p = |x: Option<&str>, h: Option<&str>| {
            config_path_from(x.map(Into::into), h.map(Into::into))
        };
        assert_eq!(
            p(Some("/x"), None),
            Some(PathBuf::from("/x/trellis/workshop.toml"))
        );
        assert_eq!(
            p(Some("rel"), Some("/h")),
            Some(PathBuf::from("/h/.config/trellis/workshop.toml"))
        );
        assert_eq!(p(None, None), None);
    }
}
