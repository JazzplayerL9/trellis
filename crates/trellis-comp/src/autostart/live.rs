//! Live glue for the session wrapper and `--autostart-dry-run`: the real environment, the
//! real autostart directories, `PATH` lookups, and [`SystemdScopeRunner`].
//!
//! Kept separate from the pure planning and reload logic so tests never reach this code's
//! host access; nothing here is called from tests.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::Path;
use std::time::{Duration, Instant};

use trellis_proto::TrellisConfig;

use super::desktop::{AutostartPlan, PlanInputs, autostart_dirs_from, format_plan, plan_autostart};
use crate::session_wrapper::SessionApps;

use super::manager::{AutostartManager, SystemdScopeRunner, current_desktops, session_env};

/// Default Wayland display name when `WAYLAND_DISPLAY` is unset (matches `trellis-session`).
const DEFAULT_WAYLAND_DISPLAY: &str = "wayland-trellis-0";

/// Whether `program` is installed (absolute path, or on this process's `PATH`).
fn is_installed(program: &str) -> bool {
    crate::launcher::program_on_path(program, std::env::var_os("PATH").as_deref())
}

/// Plans autostart from this process's environment and `config`.
#[must_use]
pub fn live_plan(config: &TrellisConfig, env: &BTreeMap<String, String>) -> AutostartPlan {
    let dirs = autostart_dirs_from(
        std::env::var_os("XDG_CONFIG_HOME").as_deref(),
        std::env::var_os("HOME").as_deref(),
        std::env::var_os("XDG_CONFIG_DIRS").as_deref(),
    );
    let desktops = current_desktops(env);
    plan_autostart(&PlanInputs {
        dirs: &dirs,
        desktops: &desktops,
        session: &config.session,
        config_entries: &config.autostart,
        is_installed: &is_installed,
    })
}

/// The `trellis-session autostart --dry-run` report: what would start at login, and why the
/// rest is skipped. Reads desktop files only; starts nothing.
#[must_use]
pub fn dry_run_report(config: &TrellisConfig) -> String {
    let display =
        std::env::var("WAYLAND_DISPLAY").unwrap_or_else(|_| DEFAULT_WAYLAND_DISPLAY.to_owned());
    let env = session_env(std::env::vars_os(), &display, None);
    let plan = live_plan(config, &env);
    format_plan(&plan, &current_desktops(&env))
}

/// Autostart as run by `trellis-comp --session` for one login.
#[derive(Debug)]
pub struct LiveAutostart {
    manager: AutostartManager,
    runner: SystemdScopeRunner,
    base_env: Vec<(OsString, OsString)>,
    wayland_display: String,
}

impl LiveAutostart {
    /// Plans autostart for this login (`config` read once, at login) and prepares the runner.
    /// State goes to `<runtime_dir>/trellis/autostart.json` when that directory is private.
    #[must_use]
    pub fn new(runtime_dir: &Path, wayland_display: &str, config: &TrellisConfig) -> Self {
        let base_env: Vec<(OsString, OsString)> = std::env::vars_os().collect();
        let env = session_env(base_env.iter().cloned(), wayland_display, None);
        let plan = live_plan(config, &env);
        for skipped in &plan.skipped {
            tracing::debug!(id = %skipped.id, reason = %skipped.reason, "autostart: skipped");
        }
        tracing::info!(
            apps = plan.apps.len(),
            skipped = plan.skipped.len(),
            "autostart planned (see `trellis-session autostart --dry-run`)"
        );
        let state_dir = runtime_dir.join("trellis");
        let state_path = trellis_proto::runtime_paths::ensure_private_dir(&state_dir)
            .ok()
            .map(|()| state_dir.join("autostart.json"));
        Self {
            manager: AutostartManager::new(plan.apps, env, state_path),
            runner: SystemdScopeRunner::new(&is_installed),
            base_env,
            wayland_display: wayland_display.to_owned(),
        }
    }

    fn set_display(&mut self, x11_display: Option<&str>) {
        self.manager.set_env(session_env(
            self.base_env.iter().cloned(),
            &self.wayland_display,
            x11_display,
        ));
    }
}

impl SessionApps for LiveAutostart {
    fn compositor_ready(&mut self, x11_display: Option<&str>) {
        self.set_display(x11_display);
        let _ = self
            .manager
            .on_compositor_ready(&mut self.runner, Instant::now());
    }

    fn display_ready(&mut self, x11_display: &str) {
        self.set_display(Some(x11_display));
    }

    fn poll(&mut self) {
        self.manager.poll(&mut self.runner, Instant::now());
    }

    fn compositor_exited(&mut self, took: Duration) {
        self.manager
            .on_compositor_exit(&mut self.runner, Instant::now(), took);
    }

    fn session_ended(&mut self) {
        self.manager
            .on_session_end(&mut self.runner, Instant::now());
    }
}
