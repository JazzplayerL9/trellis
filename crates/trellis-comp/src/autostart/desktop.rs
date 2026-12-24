//! Planning autostart: reading XDG autostart files, filtering them per the Desktop Application
//! Autostart Specification, and adding the polkit agent and `[[autostart]]` entries.
//!
//! Everything here is pure apart from reading directories: the "is this program installed"
//! check is injected ([`PlanInputs::is_installed`]) so tests never depend on the host.

use std::ffi::OsStr;
use std::io::Read as _;
use std::path::{Path, PathBuf};

use trellis_proto::config::AutostartEntry;
use trellis_proto::desktop_exec::{ExecContext, expand_exec};
use trellis_proto::session_config::{POLKIT_AGENT_FALLBACKS, SessionConfig};

/// Largest `.desktop` file read (bigger files are skipped as unreadable).
pub const MAX_DESKTOP_FILE_BYTES: u64 = 64 * 1024;

/// Most files considered per autostart directory.
pub const MAX_FILES_PER_DIR: usize = 512;

/// Where a planned app comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AppSource {
    /// The session polkit authentication agent (`[session] polkit_agent`).
    PolkitAgent,
    /// An XDG autostart file (the one that won the override-by-name).
    Xdg(PathBuf),
    /// A `[[autostart]]` entry in `trellis.toml`.
    Config,
}

/// One app the session will start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedApp {
    /// Stable key, unique within a plan: `polkit-agent`, `xdg:<desktop id>` or
    /// `config:<name>`.
    pub key: String,
    /// The `AppID` used in the scope name (desktop-file id, config name, or agent file name).
    pub app_id: String,
    /// Where it comes from.
    pub source: AppSource,
    /// Program and arguments, run directly (never through a shell).
    pub argv: Vec<String>,
}

impl PlannedApp {
    /// `true` for the polkit agent, which is restarted at reload even if it exited earlier.
    #[must_use]
    pub const fn is_essential(&self) -> bool {
        matches!(self.source, AppSource::PolkitAgent)
    }
}

/// Why an autostart entry is not started.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SkipReason {
    /// `Hidden=true` (the spec's "deleted" marker; a user file can hide a system one).
    Hidden,
    /// `X-GNOME-Autostart-enabled=false`.
    Disabled,
    /// `OnlyShowIn=` does not list the current desktop.
    OnlyShowIn(String),
    /// `NotShowIn=` lists the current desktop.
    NotShowIn(String),
    /// `TryExec=` names a program that is not installed.
    TryExecMissing(String),
    /// The `Exec=` program is not installed.
    ExecMissing(String),
    /// No usable `Exec=`.
    NoExec,
    /// `Type=` is something other than `Application`.
    NotApplication(String),
    /// `Terminal=true` (Trellis has no terminal to start autostart apps in).
    Terminal,
    /// Listed in `[session] autostart_skip`.
    SkipList,
    /// `[session] xdg_autostart = false`.
    XdgAutostartOff,
    /// The same program is already started as the session polkit agent.
    IsPolkitAgent,
    /// No polkit agent is installed (configured one and all fallbacks missing).
    NoPolkitAgent(String),
    /// The file could not be read (permissions, too big, not UTF-8).
    Unreadable,
}

impl std::fmt::Display for SkipReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Hidden => f.write_str("Hidden=true"),
            Self::Disabled => f.write_str("X-GNOME-Autostart-enabled=false"),
            Self::OnlyShowIn(list) => write!(f, "OnlyShowIn={list} excludes this desktop"),
            Self::NotShowIn(list) => write!(f, "NotShowIn={list} includes this desktop"),
            Self::TryExecMissing(p) => write!(f, "TryExec={p} is not installed"),
            Self::ExecMissing(p) => write!(f, "program `{p}` is not installed"),
            Self::NoExec => f.write_str("no usable Exec="),
            Self::NotApplication(t) => write!(f, "Type={t} is not Application"),
            Self::Terminal => f.write_str("Terminal=true is not supported"),
            Self::SkipList => f.write_str("listed in [session] autostart_skip"),
            Self::XdgAutostartOff => f.write_str("[session] xdg_autostart = false"),
            Self::IsPolkitAgent => f.write_str("already started as the session polkit agent"),
            Self::NoPolkitAgent(p) => write!(f, "no polkit agent installed (tried {p})"),
            Self::Unreadable => f.write_str("unreadable or larger than 64 KiB"),
        }
    }
}

/// An entry that will not start, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkippedEntry {
    /// Desktop-file id (or `polkit-agent`).
    pub id: String,
    /// The file, for XDG entries.
    pub path: Option<PathBuf>,
    /// Why.
    pub reason: SkipReason,
}

/// What the session starts, and what it skips.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AutostartPlan {
    /// Apps to start, in order: polkit agent, XDG autostart (by id), `[[autostart]]`.
    pub apps: Vec<PlannedApp>,
    /// Entries not started.
    pub skipped: Vec<SkippedEntry>,
}

/// Everything [`plan_autostart`] needs, injected so tests stay off the host.
pub struct PlanInputs<'a> {
    /// Autostart directories, most important first (see [`autostart_dirs_from`]).
    pub dirs: &'a [PathBuf],
    /// The current desktop names (`XDG_CURRENT_DESKTOP` split on `:`).
    pub desktops: &'a [String],
    /// `[session]` settings.
    pub session: &'a SessionConfig,
    /// `[[autostart]]` entries.
    pub config_entries: &'a [AutostartEntry],
    /// Whether a program (absolute path or name looked up on `PATH`) is installed.
    pub is_installed: &'a dyn Fn(&str) -> bool,
}

/// Autostart directories per the spec, most important first.
///
/// `$XDG_CONFIG_HOME/autostart` (default `$HOME/.config`), then each `$XDG_CONFIG_DIRS` entry's `autostart` (default `/etc/xdg`).
/// Relative values are ignored, as the XDG Base Directory spec requires; duplicates dropped.
#[must_use]
pub fn autostart_dirs_from(
    config_home: Option<&OsStr>,
    home: Option<&OsStr>,
    config_dirs: Option<&OsStr>,
) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let absolute = |v: Option<&OsStr>| v.map(PathBuf::from).filter(|p| p.is_absolute());
    if let Some(user) = absolute(config_home).or_else(|| absolute(home).map(|h| h.join(".config")))
    {
        dirs.push(user.join("autostart"));
    }
    let system: Vec<PathBuf> = config_dirs
        .map(|v| {
            std::env::split_paths(v)
                .filter(|p| p.is_absolute())
                .collect()
        })
        .filter(|v: &Vec<PathBuf>| !v.is_empty())
        .unwrap_or_else(|| vec![PathBuf::from("/etc/xdg")]);
    for dir in system {
        let candidate = dir.join("autostart");
        if !dirs.contains(&candidate) {
            dirs.push(candidate);
        }
    }
    dirs
}

/// The `[Desktop Entry]` keys autostart cares about.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AutostartFile {
    /// `Type=`.
    pub entry_type: Option<String>,
    /// `Name=` (unlocalized).
    pub name: Option<String>,
    /// `Exec=`.
    pub exec: Option<String>,
    /// `TryExec=`.
    pub try_exec: Option<String>,
    /// `Icon=`.
    pub icon: Option<String>,
    /// `Hidden=true`.
    pub hidden: bool,
    /// `X-GNOME-Autostart-enabled=false`.
    pub gnome_disabled: bool,
    /// `Terminal=true`.
    pub terminal: bool,
    /// `OnlyShowIn=` as written.
    pub only_show_in: Option<String>,
    /// `NotShowIn=` as written.
    pub not_show_in: Option<String>,
}

/// Parses the `[Desktop Entry]` group of an autostart file. Keys in other groups, comments
/// and localized keys (`Name[de]=`) are ignored; the first occurrence of a key wins.
#[must_use]
pub fn parse_autostart_file(contents: &str) -> AutostartFile {
    let mut file = AutostartFile::default();
    let mut in_main = false;
    for raw in contents.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') {
            in_main = line == "[Desktop Entry]";
            continue;
        }
        let Some((key, value)) = line.split_once('=').filter(|_| in_main) else {
            continue;
        };
        let value = value.trim();
        let set = |slot: &mut Option<String>| {
            if slot.is_none() {
                *slot = Some(value.to_owned());
            }
        };
        let truthy = value.eq_ignore_ascii_case("true");
        match key.trim() {
            "Type" => set(&mut file.entry_type),
            "Name" => set(&mut file.name),
            "Exec" => set(&mut file.exec),
            "TryExec" => set(&mut file.try_exec),
            "Icon" => set(&mut file.icon),
            "OnlyShowIn" => set(&mut file.only_show_in),
            "NotShowIn" => set(&mut file.not_show_in),
            "Hidden" => file.hidden |= truthy,
            "Terminal" => file.terminal |= truthy,
            "X-GNOME-Autostart-enabled" => {
                file.gnome_disabled |= value.eq_ignore_ascii_case("false");
            }
            _ => {}
        }
    }
    file
}

/// `true` if any desktop name in `desktops` appears in the `;`-separated `list`
/// (ASCII case-insensitive, so files written for the older lowercase `trellis` still match).
#[must_use]
pub fn desktop_list_matches(list: &str, desktops: &[String]) -> bool {
    list.split(';')
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .any(|name| desktops.iter().any(|d| d.eq_ignore_ascii_case(name)))
}

/// Decides one autostart file: `Ok(argv)` to start it, or why not.
///
/// # Errors
/// Returns the [`SkipReason`] when the entry must not be started.
pub fn decide_autostart_file(
    file: &AutostartFile,
    path: &Path,
    desktops: &[String],
    is_installed: &dyn Fn(&str) -> bool,
) -> Result<Vec<String>, SkipReason> {
    if file.hidden {
        return Err(SkipReason::Hidden);
    }
    if file.gnome_disabled {
        return Err(SkipReason::Disabled);
    }
    if let Some(t) = file.entry_type.as_deref().filter(|t| *t != "Application") {
        return Err(SkipReason::NotApplication(t.to_owned()));
    }
    if let Some(list) = &file.only_show_in
        && !desktop_list_matches(list, desktops)
    {
        return Err(SkipReason::OnlyShowIn(list.clone()));
    }
    if let Some(list) = &file.not_show_in
        && desktop_list_matches(list, desktops)
    {
        return Err(SkipReason::NotShowIn(list.clone()));
    }
    if let Some(try_exec) = file.try_exec.as_deref().filter(|t| !t.is_empty())
        && !is_installed(try_exec)
    {
        return Err(SkipReason::TryExecMissing(try_exec.to_owned()));
    }
    if file.terminal {
        return Err(SkipReason::Terminal);
    }
    let ctx = ExecContext {
        name: file.name.clone(),
        icon: file.icon.clone().filter(|i| !i.is_empty()),
        desktop_file: Some(path.to_string_lossy().into_owned()),
    };
    let argv = file
        .exec
        .as_deref()
        .map(|exec| expand_exec(exec, &ctx))
        .unwrap_or_default();
    let program = argv.first().ok_or(SkipReason::NoExec)?;
    if !is_installed(program) {
        return Err(SkipReason::ExecMissing(program.clone()));
    }
    Ok(argv)
}

/// The `.desktop` files that apply, by id: for each file name the first (most important)
/// directory wins. Sorted by id. Directories that do not exist are skipped.
#[must_use]
pub fn effective_autostart_files(dirs: &[PathBuf]) -> Vec<(String, PathBuf)> {
    let mut found: std::collections::BTreeMap<String, PathBuf> = std::collections::BTreeMap::new();
    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        let mut names: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().and_then(OsStr::to_str) == Some("desktop"))
            .take(MAX_FILES_PER_DIR)
            .collect();
        names.sort();
        for path in names {
            let Some(id) = path
                .file_stem()
                .and_then(OsStr::to_str)
                .map(ToOwned::to_owned)
            else {
                continue;
            };
            found.entry(id).or_insert(path);
        }
    }
    found.into_iter().collect()
}

fn read_bounded(path: &Path) -> Option<String> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > MAX_DESKTOP_FILE_BYTES {
        return None;
    }
    let mut raw = String::new();
    std::fs::File::open(path)
        .ok()?
        .take(MAX_DESKTOP_FILE_BYTES)
        .read_to_string(&mut raw)
        .ok()?;
    Some(raw)
}

/// The polkit agent to start: the configured path if installed, else the first installed
/// fallback. `Err` carries why there is none (disabled or nothing installed).
fn resolve_polkit_agent(
    session: &SessionConfig,
    is_installed: &dyn Fn(&str) -> bool,
) -> Result<Option<String>, SkipReason> {
    if session.polkit_agent.is_empty() {
        return Ok(None);
    }
    let mut candidates = vec![session.polkit_agent.as_str()];
    candidates.extend(
        POLKIT_AGENT_FALLBACKS
            .iter()
            .copied()
            .filter(|c| *c != session.polkit_agent),
    );
    candidates
        .iter()
        .find(|c| is_installed(c))
        .map(|c| Some((*c).to_owned()))
        .ok_or_else(|| SkipReason::NoPolkitAgent(candidates.join(", ")))
}

/// Builds the session's [`AutostartPlan`].
#[must_use]
pub fn plan_autostart(inputs: &PlanInputs<'_>) -> AutostartPlan {
    let mut plan = AutostartPlan::default();
    let agent = match resolve_polkit_agent(inputs.session, inputs.is_installed) {
        Ok(agent) => agent,
        Err(reason) => {
            plan.skipped.push(SkippedEntry {
                id: "polkit-agent".to_owned(),
                path: None,
                reason,
            });
            None
        }
    };
    if let Some(agent) = &agent {
        let app_id = Path::new(agent)
            .file_name()
            .and_then(OsStr::to_str)
            .unwrap_or("polkit-agent")
            .to_owned();
        plan.apps.push(PlannedApp {
            key: "polkit-agent".to_owned(),
            app_id,
            source: AppSource::PolkitAgent,
            argv: vec![agent.clone()],
        });
    }
    plan_xdg(inputs, agent.as_deref(), &mut plan);
    for entry in inputs.config_entries {
        let mut argv = vec![entry.command.clone()];
        argv.extend(entry.args.iter().cloned());
        plan.apps.push(PlannedApp {
            key: format!("config:{}", entry.name),
            app_id: entry.name.clone(),
            source: AppSource::Config,
            argv,
        });
    }
    plan
}

fn plan_xdg(inputs: &PlanInputs<'_>, agent: Option<&str>, plan: &mut AutostartPlan) {
    let skip = inputs.session.skip_ids();
    for (id, path) in effective_autostart_files(inputs.dirs) {
        let decision = if !inputs.session.xdg_autostart {
            Err(SkipReason::XdgAutostartOff)
        } else if skip.contains(&id.as_str()) {
            Err(SkipReason::SkipList)
        } else {
            read_bounded(&path).map_or(Err(SkipReason::Unreadable), |raw| {
                decide_autostart_file(
                    &parse_autostart_file(&raw),
                    &path,
                    inputs.desktops,
                    inputs.is_installed,
                )
            })
        };
        let decision = decision.and_then(|argv| {
            if agent.is_some() && argv.first().map(String::as_str) == agent {
                Err(SkipReason::IsPolkitAgent)
            } else {
                Ok(argv)
            }
        });
        match decision {
            Ok(argv) => plan.apps.push(PlannedApp {
                key: format!("xdg:{id}"),
                app_id: id,
                source: AppSource::Xdg(path),
                argv,
            }),
            Err(reason) => plan.skipped.push(SkippedEntry {
                id,
                path: Some(path),
                reason,
            }),
        }
    }
}

/// Human-readable plan for `trellis-session autostart --dry-run`.
#[must_use]
pub fn format_plan(plan: &AutostartPlan, desktops: &[String]) -> String {
    use std::fmt::Write as _;
    let mut out = format!(
        "Trellis autostart plan (XDG_CURRENT_DESKTOP={})\n",
        desktops.join(":")
    );
    for app in &plan.apps {
        let from = match &app.source {
            AppSource::PolkitAgent => "session polkit agent".to_owned(),
            AppSource::Xdg(path) => path.display().to_string(),
            AppSource::Config => "trellis.toml [[autostart]]".to_owned(),
        };
        let _ = writeln!(
            out,
            "start  {:<34} {}  ({from})",
            app.key,
            app.argv.join(" ")
        );
    }
    for skipped in &plan.skipped {
        let _ = writeln!(out, "skip   {:<34} {}", skipped.id, skipped.reason);
    }
    out
}

#[cfg(test)]
mod tests;
