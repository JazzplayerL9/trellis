//! Running the autostart plan and deciding, at each compositor reload, what to start again.
//!
//! [`AutostartManager`] is a small state machine driven by the session wrapper:
//! [`AutostartManager::on_compositor_ready`] (login, then after every reload),
//! [`AutostartManager::poll`] (reap exits while the compositor runs) and
//! [`AutostartManager::on_compositor_exit`] (remember what was running when it went away).
//! Process spawning sits behind [`AppRunner`], so tests drive it with a fake and never run
//! `systemd-run`; [`SystemdScopeRunner`] is the live implementation.
//!
//! The rules are in the parent module docs ([`super`]); [`reload_decision`] is the pure core.

use std::collections::{BTreeMap, HashMap};
use std::ffi::OsString;
use std::io::{self, Write as _};
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde::Serialize;
use tracing::{info, warn};

use super::desktop::PlannedApp;
use super::unit::scope_unit_name;
use super::{DESKTOP_NAME, DESKTOP_SESSION};

/// An exit within this long of the app's start counts towards [`CRASH_LOOP_LIMIT`].
pub const CRASH_WINDOW: Duration = Duration::from_secs(60);

/// After this many quick exits in a row (each within [`CRASH_WINDOW`] of its start), the app
/// is given up on for the rest of the login.
pub const CRASH_LOOP_LIMIT: u32 = 3;

/// Variables never passed on to apps: per-process or per-service values of the wrapper.
const DROPPED_ENV: &[&str] = &[
    "WAYLAND_SOCKET",
    "NOTIFY_SOCKET",
    "LISTEN_FDS",
    "LISTEN_PID",
    "LISTEN_FDNAMES",
    "INVOCATION_ID",
    "JOURNAL_STREAM",
    "DESKTOP_STARTUP_ID",
    "XDG_ACTIVATION_TOKEN",
];

/// Starts apps and reports on them. Implemented by [`SystemdScopeRunner`] live and by fakes in
/// tests.
pub trait AppRunner {
    /// Starts `argv` with exactly `env` in the transient scope `unit`; returns the PID.
    ///
    /// # Errors
    /// Returns the spawn error (program or `systemd-run` missing, ...).
    fn start(
        &mut self,
        unit: &str,
        argv: &[String],
        env: &BTreeMap<String, String>,
    ) -> io::Result<u32>;
    /// Whether scope `unit` still has processes (an app that forked and let its first process
    /// exit is still running).
    fn scope_active(&mut self, unit: &str) -> bool;
    /// PIDs of started processes that have exited since the last call.
    fn reap(&mut self) -> Vec<u32>;
    /// A fresh random value for the scope name.
    fn random(&mut self) -> u64;
}

/// Where one planned app stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EntryStatus {
    /// Not started yet (before the first compositor is ready).
    NotStarted,
    /// Its process (or scope) is alive.
    Running,
    /// It exited.
    Exited,
    /// Starting it failed.
    FailedToStart,
    /// It kept dying right after starting; not started again this login.
    GaveUp,
}

/// What a reload does with one app ([`reload_decision`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReloadDecision {
    /// Still alive (e.g. a Qt6 app that reconnected): leave it alone.
    KeepRunning,
    /// Killed by the compositor restart (or the polkit agent is down): start it again.
    Restart,
    /// It was not running before the reload (the user quit it): leave it stopped.
    StayStopped,
    /// Crash loop: stop trying for this login.
    GiveUp,
}

/// The reload rule for one app.
///
/// `alive`: process or scope still running now; `was_running`: it was running when the old
/// compositor exited; `essential`: the polkit agent; `quick_exits`: consecutive exits within
/// [`CRASH_WINDOW`] of a start.
#[must_use]
pub const fn reload_decision(
    status: EntryStatus,
    alive: bool,
    was_running: bool,
    essential: bool,
    quick_exits: u32,
) -> ReloadDecision {
    if matches!(status, EntryStatus::GaveUp) {
        return ReloadDecision::StayStopped;
    }
    if alive {
        return ReloadDecision::KeepRunning;
    }
    if !was_running && !essential {
        return ReloadDecision::StayStopped;
    }
    if quick_exits >= CRASH_LOOP_LIMIT {
        return ReloadDecision::GiveUp;
    }
    ReloadDecision::Restart
}

/// The environment apps are started with.
///
/// That is `base` (the wrapper's own environment) with `WAYLAND_DISPLAY` and, once `XWayland` is up, `DISPLAY` set; the desktop identity filled in
/// when missing (`XDG_CURRENT_DESKTOP`/`XDG_SESSION_DESKTOP=Trellis`, `DESKTOP_SESSION=trellis`,
/// `XDG_SESSION_TYPE=wayland`); and the wrapper's per-process variables removed. Variables
/// that are not valid UTF-8 are dropped.
#[must_use]
pub fn session_env(
    base: impl IntoIterator<Item = (OsString, OsString)>,
    wayland_display: &str,
    x11_display: Option<&str>,
) -> BTreeMap<String, String> {
    let mut env: BTreeMap<String, String> = base
        .into_iter()
        .filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?)))
        .filter(|(k, _)| !DROPPED_ENV.contains(&k.as_str()))
        .collect();
    env.insert("WAYLAND_DISPLAY".to_owned(), wayland_display.to_owned());
    if let Some(display) = x11_display {
        env.insert("DISPLAY".to_owned(), display.to_owned());
    }
    for (key, value) in [
        ("XDG_CURRENT_DESKTOP", DESKTOP_NAME),
        ("XDG_SESSION_DESKTOP", DESKTOP_NAME),
        ("DESKTOP_SESSION", DESKTOP_SESSION),
        ("XDG_SESSION_TYPE", "wayland"),
    ] {
        let entry = env.entry(key.to_owned()).or_default();
        if entry.trim().is_empty() {
            value.clone_into(entry);
        }
    }
    env
}

/// The desktop names in an environment (`XDG_CURRENT_DESKTOP` split on `:`).
#[must_use]
pub fn current_desktops(env: &BTreeMap<String, String>) -> Vec<String> {
    env.get("XDG_CURRENT_DESKTOP")
        .map(|v| {
            v.split(':')
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

#[derive(Debug)]
struct Tracked {
    app: PlannedApp,
    unit: Option<String>,
    pid: Option<u32>,
    status: EntryStatus,
    started_at: Option<Instant>,
    quick_exits: u32,
    starts: u32,
    was_running: bool,
}

impl Tracked {
    fn record_exit(&mut self, now: Instant) {
        self.status = EntryStatus::Exited;
        self.pid = None;
        let lived = self
            .started_at
            .map_or(Duration::ZERO, |t| now.saturating_duration_since(t));
        if lived < CRASH_WINDOW {
            self.quick_exits = self.quick_exits.saturating_add(1);
        } else {
            self.quick_exits = 0;
        }
    }
}

/// One line of the private state file (`$XDG_RUNTIME_DIR/trellis/autostart.json`).
#[derive(Debug, Serialize)]
struct StateLine<'a> {
    key: &'a str,
    unit: Option<&'a str>,
    pid: Option<u32>,
    status: EntryStatus,
    starts: u32,
}

/// Starts the plan once per login and re-applies the reload rule after each compositor restart.
#[derive(Debug)]
pub struct AutostartManager {
    entries: Vec<Tracked>,
    env: BTreeMap<String, String>,
    state_path: Option<PathBuf>,
    logged_in: bool,
}

impl AutostartManager {
    /// A manager for `apps` started with `env`. `state_path`, when set, receives a JSON
    /// summary after every change (mode `0600`).
    #[must_use]
    pub fn new(
        apps: Vec<PlannedApp>,
        env: BTreeMap<String, String>,
        state_path: Option<PathBuf>,
    ) -> Self {
        let entries = apps
            .into_iter()
            .map(|app| Tracked {
                app,
                unit: None,
                pid: None,
                status: EntryStatus::NotStarted,
                started_at: None,
                quick_exits: 0,
                starts: 0,
                was_running: false,
            })
            .collect();
        Self {
            entries,
            env,
            state_path,
            logged_in: false,
        }
    }

    /// Replaces the environment used for later starts (e.g. a new `DISPLAY` after reload).
    pub fn set_env(&mut self, env: BTreeMap<String, String>) {
        self.env = env;
    }

    /// Status of the app with plan key `key`.
    #[must_use]
    pub fn status(&self, key: &str) -> Option<EntryStatus> {
        self.find(key).map(|t| t.status)
    }

    /// Current scope unit of `key` (changes on every restart).
    #[must_use]
    pub fn unit(&self, key: &str) -> Option<&str> {
        self.find(key).and_then(|t| t.unit.as_deref())
    }

    /// How many times `key` has been started this login.
    #[must_use]
    pub fn starts(&self, key: &str) -> u32 {
        self.find(key).map_or(0, |t| t.starts)
    }

    fn find(&self, key: &str) -> Option<&Tracked> {
        self.entries.iter().find(|t| t.app.key == key)
    }

    /// The compositor is ready: at login start everything; after a reload apply
    /// [`reload_decision`] to each app. Returns each app's decision (all `Restart` at login).
    pub fn on_compositor_ready(
        &mut self,
        runner: &mut dyn AppRunner,
        now: Instant,
    ) -> Vec<(String, ReloadDecision)> {
        self.poll(runner, now);
        let first = !self.logged_in;
        self.logged_in = true;
        let mut decisions = Vec::with_capacity(self.entries.len());
        for entry in &mut self.entries {
            let decision = if first {
                ReloadDecision::Restart
            } else {
                Self::reconcile_one(entry, runner, now)
            };
            match decision {
                ReloadDecision::Restart => Self::start_one(entry, &self.env, runner, now),
                ReloadDecision::GiveUp => {
                    entry.status = EntryStatus::GaveUp;
                    warn!(
                        app = %entry.app.key,
                        exits = entry.quick_exits,
                        "autostart app keeps exiting right after it starts; not starting it again this login"
                    );
                }
                ReloadDecision::KeepRunning | ReloadDecision::StayStopped => {}
            }
            entry.was_running = false;
            decisions.push((entry.app.key.clone(), decision));
        }
        self.write_state();
        decisions
    }

    fn reconcile_one(
        entry: &mut Tracked,
        runner: &mut dyn AppRunner,
        now: Instant,
    ) -> ReloadDecision {
        let mut alive = entry.status == EntryStatus::Running;
        if alive && entry.pid.is_none() {
            // Only the scope is left to tell whether a forked app is still running.
            alive = entry
                .unit
                .as_deref()
                .is_some_and(|u| runner.scope_active(u));
            if !alive {
                entry.record_exit(now);
            }
        }
        reload_decision(
            entry.status,
            alive,
            entry.was_running,
            entry.app.is_essential(),
            entry.quick_exits,
        )
    }

    fn start_one(
        entry: &mut Tracked,
        env: &BTreeMap<String, String>,
        runner: &mut dyn AppRunner,
        now: Instant,
    ) {
        let unit = scope_unit_name(&entry.app.app_id, runner.random());
        entry.starts = entry.starts.saturating_add(1);
        entry.started_at = Some(now);
        match runner.start(&unit, &entry.app.argv, env) {
            Ok(pid) => {
                info!(app = %entry.app.key, %unit, pid, "autostart: started");
                entry.status = EntryStatus::Running;
                entry.pid = Some(pid);
            }
            Err(err) => {
                warn!(app = %entry.app.key, %unit, error = %err, "autostart: failed to start");
                entry.status = EntryStatus::FailedToStart;
                entry.pid = None;
                entry.quick_exits = entry.quick_exits.saturating_add(1);
            }
        }
        entry.unit = Some(unit);
    }

    /// Reaps exited apps. Never restarts anything (see the reload rule).
    pub fn poll(&mut self, runner: &mut dyn AppRunner, now: Instant) {
        let exited = runner.reap();
        if exited.is_empty() {
            return;
        }
        for pid in exited {
            let Some(entry) = self
                .entries
                .iter_mut()
                .find(|t| t.pid == Some(pid) && t.status == EntryStatus::Running)
            else {
                continue;
            };
            if entry
                .unit
                .as_deref()
                .is_some_and(|u| runner.scope_active(u))
            {
                // The first process left but the app lives on in its scope (it forked).
                entry.pid = None;
                continue;
            }
            entry.record_exit(now);
            info!(app = %entry.app.key, pid, "autostart: app exited (not restarted until the next reload)");
        }
        self.write_state();
    }

    /// The compositor exited for a reload: remember which apps were running at that moment,
    /// so the next [`Self::on_compositor_ready`] restarts exactly those that died with it.
    pub fn on_compositor_exit(&mut self, runner: &mut dyn AppRunner, now: Instant) {
        self.poll(runner, now);
        for entry in &mut self.entries {
            entry.was_running = entry.status == EntryStatus::Running;
        }
    }

    fn write_state(&self) {
        let Some(path) = &self.state_path else {
            return;
        };
        let lines: Vec<StateLine<'_>> = self
            .entries
            .iter()
            .map(|t| StateLine {
                key: &t.app.key,
                unit: t.unit.as_deref(),
                pid: t.pid,
                status: t.status,
                starts: t.starts,
            })
            .collect();
        if let Err(err) = write_private_json(path, &lines) {
            warn!(path = %path.display(), error = %err, "autostart: could not write state file");
        }
    }
}

/// Writes `value` as JSON to `path` atomically (temp file + rename), mode `0600`.
fn write_private_json(path: &Path, value: &impl Serialize) -> io::Result<()> {
    let json = serde_json::to_vec_pretty(value).map_err(io::Error::other)?;
    let tmp = path.with_extension(format!("tmp.{}", std::process::id()));
    {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp)?;
        file.write_all(&json)?;
    }
    std::fs::rename(&tmp, path)
}

/// Live [`AppRunner`]: one transient `systemd --user` scope per app.
///
/// Runs `systemd-run --user --scope --unit=<unit> --slice=app.slice --collect`, with `systemd-cat` inside the scope so the app's output lands in the journal under its unit.
/// Without `systemd-run` on `PATH` it spawns the app directly (no scope).
#[derive(Debug)]
pub struct SystemdScopeRunner {
    children: HashMap<u32, Child>,
    systemd_run: bool,
    systemd_cat: bool,
    random: std::collections::hash_map::RandomState,
    counter: u64,
}

impl SystemdScopeRunner {
    /// A runner that uses `systemd-run`/`systemd-cat` when each is installed.
    #[must_use]
    pub fn new(is_installed: &dyn Fn(&str) -> bool) -> Self {
        Self {
            children: HashMap::new(),
            systemd_run: is_installed("systemd-run"),
            systemd_cat: is_installed("systemd-cat"),
            random: std::collections::hash_map::RandomState::new(),
            counter: 0,
        }
    }
}

/// The full command line the live runner executes for `argv` in `unit`.
#[must_use]
pub fn scope_command(
    unit: &str,
    argv: &[String],
    systemd_run: bool,
    systemd_cat: bool,
) -> Vec<String> {
    let mut cmd = Vec::new();
    if systemd_run {
        cmd.extend(
            [
                "systemd-run",
                "--user",
                "--scope",
                "--quiet",
                "--collect",
                "--slice=app.slice",
            ]
            .map(ToOwned::to_owned),
        );
        cmd.push(format!("--unit={unit}"));
        cmd.push("--".to_owned());
        if systemd_cat {
            let ident = unit.strip_suffix(".scope").unwrap_or(unit);
            cmd.extend([
                "systemd-cat".to_owned(),
                format!("--identifier={ident}"),
                "--".to_owned(),
            ]);
        }
    }
    cmd.extend(argv.iter().cloned());
    cmd
}

impl AppRunner for SystemdScopeRunner {
    fn start(
        &mut self,
        unit: &str,
        argv: &[String],
        env: &BTreeMap<String, String>,
    ) -> io::Result<u32> {
        let cmd = scope_command(unit, argv, self.systemd_run, self.systemd_cat);
        let (program, rest) = cmd
            .split_first()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "empty command"))?;
        let child = Command::new(program)
            .args(rest)
            .env_clear()
            .envs(env)
            .current_dir(env.get("HOME").map_or("/", String::as_str))
            .stdin(Stdio::null())
            .spawn()?;
        let pid = child.id();
        self.children.insert(pid, child);
        Ok(pid)
    }

    fn scope_active(&mut self, unit: &str) -> bool {
        self.systemd_run
            && Command::new("systemctl")
                .args(["--user", "is-active", "--quiet", unit])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .is_ok_and(|s| s.success())
    }

    fn reap(&mut self) -> Vec<u32> {
        let exited: Vec<u32> = self
            .children
            .iter_mut()
            .filter_map(|(pid, child)| (!matches!(child.try_wait(), Ok(None))).then_some(*pid))
            .collect();
        for pid in &exited {
            self.children.remove(pid);
        }
        exited
    }

    fn random(&mut self) -> u64 {
        use std::hash::{BuildHasher as _, Hasher as _};
        self.counter = self.counter.wrapping_add(1);
        let mut hasher = self.random.build_hasher();
        hasher.write_u64(self.counter);
        hasher.write_u32(std::process::id());
        hasher.finish()
    }
}

#[cfg(test)]
mod tests;
