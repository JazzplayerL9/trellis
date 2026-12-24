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
//! picture_projects = ["~/Projects/game"]  # these projects' notes carry a picture (default: none)
//! read_paths = ["~/sdk"]                  # folders builds need besides the Rust toolchain
//! ```
//!
//! ## `allowed_tools`
//! Can only narrow what the worker has: a tool that is not in [`crate::cage::TOOLS`] (a web
//! search, say) is refused. The `disallowed_tools` patterns keep an obedient worker tidy. They
//! are not what keeps a fooled one in; see [`crate::cage`] for that.
//!
//! ## `picture_projects`
//! For the projects listed here (and no others), `trellis-workshop note` also captures the
//! window the remark is about (through the compositor's trusted capture socket, as
//! `trellis-shot` does) and keeps the PNG with the note. **The picture is sent to Claude (the
//! model)** along with the remark: the worker is told its path and reads it. Whatever the window
//! shows is text the worker reads, so list a project only if its windows show your own work and
//! not web pages or chats. Nothing is captured during Privacy Blackout or while the session is
//! locked, and a picture is thrown away if blackout began while it was being taken. Taking a
//! project off the list also keeps the pictures its queued notes already have from being sent.
//!
//! ## `read_paths`
//! The worker's commands see neither the home folder nor the network. A project whose build
//! needs something from the home folder (an SDK, an asset library) needs it listed here. The
//! folders can be read, not written.

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Deserialize;

use crate::WorkshopError;
use crate::cage::{TOOLS, tool_name};

/// Commands the worker is refused by default: publishing, rewiring remotes, privilege, and
/// history rewriting.
///
/// Claude Code matches `Bash(<prefix>:*)` by command prefix, which is easy to
/// get around, so this only stops mistakes; the limits are in [`crate::cage`].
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
    /// The tools it has, all from [`TOOLS`], optionally narrowed (`Bash(cargo test:*)`).
    pub allowed_tools: Vec<String>,
    /// Always-refused tools (win over `allowed_tools`).
    pub disallowed_tools: Vec<String>,
    /// Time limit per batch, in minutes.
    pub timeout_minutes: u64,
    /// Send a desktop notification when a batch finishes.
    pub notify: bool,
    /// The projects whose notes carry a picture of their window, sent to the model. See the
    /// [module docs](self).
    pub picture_projects: Vec<PathBuf>,
    /// Tools a Claude Code update added that Trellis should put up with. A run that has a tool
    /// Trellis did not allow is stopped and its outcome names the tool; list it here only if
    /// you know what it does.
    pub accept_tools: Vec<String>,
    /// Folders the worker's commands may read besides its clone and the Rust toolchain.
    pub read_paths: Vec<PathBuf>,
}

impl Default for WorkerConfig {
    fn default() -> Self {
        Self {
            command: PathBuf::from("claude"),
            model: None,
            allowed_tools: TOOLS.iter().map(|s| (*s).to_owned()).collect(),
            disallowed_tools: DEFAULT_DISALLOWED_TOOLS
                .iter()
                .map(|s| (*s).to_owned())
                .collect(),
            timeout_minutes: 45,
            notify: true,
            picture_projects: Vec::new(),
            accept_tools: Vec::new(),
            read_paths: Vec::new(),
        }
    }
}

impl WorkerConfig {
    /// The per-batch time limit.
    #[must_use]
    pub const fn timeout(&self) -> Duration {
        Duration::from_secs(self.timeout_minutes.saturating_mul(60))
    }

    /// Whether the user turned pictures on for the project at `root`.
    #[must_use]
    pub fn pictures_for(&self, root: &Path) -> bool {
        self.picture_projects
            .iter()
            .any(|listed| is_same_folder(&expand_home(listed), root))
    }

    /// The `read_paths` that exist, with `~` replaced. The home folder itself, or a folder
    /// above it, is left out: listing it would undo what the sandbox hides.
    #[must_use]
    pub fn read_dirs(&self) -> Vec<PathBuf> {
        let home = std::env::var_os("HOME").and_then(|home| std::fs::canonicalize(home).ok());
        self.read_paths
            .iter()
            .map(|path| expand_home(path))
            .filter_map(|path| std::fs::canonicalize(path).ok())
            .filter(|path| !home.as_ref().is_some_and(|home| home.starts_with(path)))
            .collect()
    }
}

/// `path` with a leading `~/` replaced by `$HOME`.
fn expand_home(path: &Path) -> PathBuf {
    match (path.strip_prefix("~"), std::env::var_os("HOME")) {
        (Ok(rest), Some(home)) => PathBuf::from(home).join(rest),
        _ => path.to_path_buf(),
    }
}

/// Whether both name the same folder, links resolved.
fn is_same_folder(a: &Path, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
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
        if let Some(other) = config
            .worker
            .allowed_tools
            .iter()
            .find(|rule| !TOOLS.contains(&tool_name(rule)))
        {
            return Err(WorkshopError::Config(format!(
                "worker.allowed_tools: `{other}` is not one of {}",
                TOOLS.join(", ")
            )));
        }
        for (key, paths) in [
            ("picture_projects", &config.worker.picture_projects),
            ("read_paths", &config.worker.read_paths),
        ] {
            // The whole home folder (or everything) would undo what the sandbox hides.
            let precise = |path: &&PathBuf| {
                path.is_absolute() && path.parent().is_some()
                    || path.starts_with("~") && path.components().count() > 1
            };
            if let Some(bad) = paths.iter().find(|path| !precise(path)) {
                return Err(WorkshopError::Config(format!(
                    "worker.{key}: `{}` must be a folder, written from `/` or `~/`",
                    bad.display()
                )));
            }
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
            !defaults.worker.pictures_for(Path::new("/")),
            "no project has pictures by default"
        );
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
            // Pictures are per project; there is no switch for all of them.
            "[worker]\nattach_screenshots = true\n",
            "[worker]\npicture_projects = [\"game\"]\n",
            "[worker]\nread_paths = [\"~\"]\n",
            "[worker]\nread_paths = [\"/\"]\n",
            // The tool list can be narrowed, not widened.
            "[worker]\nallowed_tools = [\"Read\", \"WebFetch\"]\n",
            "[worker]\nallowed_tools = [\"mcp__files\"]\n",
        ] {
            assert!(WorkshopConfig::parse(bad).is_err(), "accepted {bad:?}");
        }
    }

    #[test]
    fn pictures_are_on_only_for_listed_projects() -> TestResult {
        let base =
            std::env::temp_dir().join(format!("trellis-workshop-cfg-{}", std::process::id()));
        let (game, other) = (base.join("game"), base.join("other"));
        std::fs::create_dir_all(&game)?;
        std::fs::create_dir_all(&other)?;
        let link = base.join("link");
        std::os::unix::fs::symlink(&game, &link)?;
        let config = WorkshopConfig::parse(&format!(
            "[worker]\npicture_projects = [{:?}]\nread_paths = [{:?}, \"/nonexistent/sdk\"]\n",
            link.display().to_string(),
            other.display().to_string()
        ))?;
        assert!(config.worker.pictures_for(&game), "links are resolved");
        assert!(!config.worker.pictures_for(&other));
        assert!(!config.worker.pictures_for(&base), "not its parent");
        assert_eq!(config.worker.read_dirs(), [std::fs::canonicalize(&other)?]);
        let home = std::env::var_os("HOME").ok_or("no HOME")?;
        let whole = WorkerConfig {
            read_paths: vec![home.into()],
            ..WorkerConfig::default()
        };
        assert_eq!(
            whole.read_dirs(),
            Vec::<PathBuf>::new(),
            "never all of home"
        );
        std::fs::remove_dir_all(&base)?;
        Ok(())
    }
}
