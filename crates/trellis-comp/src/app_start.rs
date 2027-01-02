//! Starting an installed application: for the AI, for a scene, or for the user's shortcut.
//!
//! Each application runs in a systemd scope of its own where there is systemd, so that it ends
//! with the session and its windows can be told apart by who started it: the scope's name begins
//! with what the caller says.

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::io;
use std::path::{Path, PathBuf};

use trellis_proto::desktop_apps::{InstalledApp, application_dirs, find_app};

use trellis_proto::terminals::{self, Look, Terminal};

use crate::autostart::{AppRunner as _, SystemdScopeRunner, escape_unit_component, session_env};
use crate::terminal_app::{RUN_IN_TERMINAL_FLAG, RUNNER_PROGRAM};
use crate::wayland_headless::HeadlessWaylandServer;
use trellis_proto::programs::program_on_path;

/// Toolkit hints every app started by Trellis gets, so it opens a Wayland window.
const WAYLAND_ENV: &[(&str, &str)] = &[
    ("ELECTRON_OZONE_PLATFORM_HINT", "wayland"),
    ("MOZ_ENABLE_WAYLAND", "1"),
    ("QT_QPA_PLATFORM", "wayland;xcb"),
    ("QT_WAYLAND_RECONNECT", "1"),
    ("GDK_BACKEND", "wayland,x11"),
    ("SDL_VIDEODRIVER", "wayland"),
];

/// Finds installed applications and starts them.
#[derive(Debug)]
pub struct AppStarter {
    dirs: Vec<PathBuf>,
    runner: SystemdScopeRunner,
    /// Prepended to an application's command line (`trellis-shell --exec-app`, which adds the
    /// flags Chromium browsers need, as for `Super+R`).
    wrapper: Vec<String>,
}

/// Why an application was not started.
#[derive(Debug, thiserror::Error)]
pub enum NotStarted {
    /// It needs this program, which is not there.
    #[error("it needs the program `{0}`, which is not installed")]
    Missing(String),
    /// The system refused.
    #[error("it could not be started: {0}")]
    Refused(#[from] io::Error),
}

impl AppStarter {
    /// The real session: installed applications in `systemd --user` scopes.
    pub fn live() -> Self {
        let path = std::env::var_os("PATH");
        let installed = |program: &str| program_on_path(program, path.as_deref());
        let wrapper = ["trellis-shell", "--exec-app"].map(str::to_owned).to_vec();
        Self {
            dirs: application_dirs(),
            runner: SystemdScopeRunner::new(&installed),
            wrapper: if installed("trellis-shell") {
                wrapper
            } else {
                Vec::new()
            },
        }
    }

    /// Applications from `dirs`, started without systemd (tests).
    pub fn isolated(dirs: Vec<PathBuf>) -> Self {
        Self {
            dirs,
            runner: SystemdScopeRunner::new(&|_| false),
            wrapper: Vec::new(),
        }
    }

    /// The folders with desktop files.
    pub fn dirs(&self) -> &[PathBuf] {
        &self.dirs
    }

    /// The application with this desktop-file id.
    pub fn find(&self, id: &str) -> Option<InstalledApp> {
        find_app(&self.dirs, id)
    }

    /// Starts `app` in a scope whose name begins with `prefix`, and returns that name. With
    /// `sessions`, a terminal program runs in a shpool session if it can, and so lives through
    /// a reload.
    pub fn start(
        &mut self,
        server: &HeadlessWaylandServer,
        app: &InstalledApp,
        prefix: &str,
        sessions: bool,
    ) -> Result<String, NotStarted> {
        let env = app_env(server);
        let path = env.get("PATH").map(OsStr::new);
        let program = app.argv.first().map(String::as_str);
        let terminal = terminals::usual();
        let needed = [program, app.terminal.then_some(terminal.program())];
        let mut needed = needed.into_iter().flatten();
        if let Some(missing) = needed.find(|program| !program_on_path(program, path)) {
            return Err(NotStarted::Missing(missing.to_owned()));
        }
        let sessions = sessions && program_on_path(RUNNER_PROGRAM, path);
        let argv = app_command(app, &self.wrapper, (!sessions).then_some(&terminal));
        let scope = scope_name(prefix, &app.id, self.runner.random());
        let pid = self.runner.start(&scope, &argv, &env)?;
        tracing::info!(app_id = app.id, pid, %scope, "started an application");
        Ok(scope)
    }

    /// Collects the programs that have ended. Call it once per frame.
    pub fn reap(&mut self) {
        let _ = self.runner.reap();
    }
}

/// The full command line for `app`. A terminal program runs in `terminal`, or without one in a
/// shpool session ([`crate::terminal_app`]).
pub fn app_command(
    app: &InstalledApp,
    wrapper: &[String],
    terminal: Option<&Terminal>,
) -> Vec<String> {
    let mut argv = wrapper.to_vec();
    if app.terminal && terminal.is_none() {
        argv.extend([
            RUNNER_PROGRAM.to_owned(),
            RUN_IN_TERMINAL_FLAG.to_owned(),
            format!("--title={}", app.name),
            "--".to_owned(),
        ]);
    } else if let Some(terminal) = terminal.filter(|_| app.terminal) {
        argv.extend(terminal.command(Look::default(), []));
    }
    argv.extend(app.argv.iter().cloned());
    argv
}

/// The name of a scope for the application `id`.
pub fn scope_name(prefix: &str, id: &str, random: u64) -> String {
    format!("{prefix}{}-{random:016x}.scope", escape_unit_component(id))
}

/// The scope whose name begins with `prefix` that process `pid` runs in, if it does.
pub fn scope_of_process_named(pid: i32, prefix: &str) -> Option<String> {
    let contents = std::fs::read_to_string(format!("/proc/{pid}/cgroup")).ok()?;
    scope_in_cgroup(&contents, prefix)
}

/// The scope in the contents of a `/proc/PID/cgroup` (cgroup v2, the `0::` line).
pub fn scope_in_cgroup(contents: &str, prefix: &str) -> Option<String> {
    contents
        .lines()
        .find_map(|line| line.strip_prefix("0::"))?
        .split('/')
        .find(|part| {
            part.strip_suffix(".scope")
                .is_some_and(|name| name.starts_with(prefix))
        })
        .map(str::to_owned)
}

/// The environment of an application in the session of `server`.
fn app_env(server: &HeadlessWaylandServer) -> BTreeMap<String, String> {
    let mut env = session_env(
        std::env::vars_os(),
        server.socket_name(),
        server.x11_display(),
    );
    if let Some(dir) = server.socket_path().parent().and_then(Path::to_str) {
        env.insert("XDG_RUNTIME_DIR".to_owned(), dir.to_owned());
    }
    env.extend(
        WAYLAND_ENV
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned())),
    );
    env
}
