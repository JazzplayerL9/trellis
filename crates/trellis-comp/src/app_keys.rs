//! The user's shortcuts for programs (`[keys.apps]`): to the program's window, or a new one.
//!
//! - No window: the program is started. Pressed again while it is starting, nothing happens.
//! - Windows elsewhere: to the one used last.
//! - Already in one of them: to the next, so that repeated presses go through all of them.
//! - Terminals, programs that run in one, and those with `new = true`: a new one each time.
//!
//! # Research
//! - **GNOME Shell** (`shell_app_activate_full`): a stopped program is launched, one that is
//!   starting is left alone, a running one shows the window used last.
//! - **Awesome** (`awful.client.run_or_raise`): the search begins after the window in front, so
//!   the same key goes round; the window's tag comes into view.
//!
//! # Which windows are a program's
//! Those that go by the name of its desktop file or its `StartupWMClass=`, and only without
//! that one by its program's name: a web page installed as an application names the browser as
//! its program. A program started here that uses none of those names is known by its systemd
//! scope, and the name of its window is remembered until the next reload.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use tracing::info;
use trellis_proto::desktop_apps::InstalledApp;

use crate::app_start::AppStarter;
use crate::wayland_headless::{HeadlessWaylandServer, default_terminal};

/// How the names of the scopes begin. Not `app-trellis-`: those are left out of a reload.
const SCOPE_PREFIX: &str = "app-trelliskey-";

/// How long a program may take to show a window before the shortcut starts it again.
const STARTING_FOR: Duration = Duration::from_secs(15);

/// A shortcut of a program that was pressed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppAsked {
    /// The id of its desktop file.
    pub app: String,
    /// Start it also when it has a window.
    pub new: bool,
}

/// A program that has no window yet.
#[derive(Debug)]
struct Starting {
    app: InstalledApp,
    scope: String,
    since: Instant,
    /// The windows there were when it was last looked for.
    seen: Vec<u64>,
}

/// Carries out the shortcuts of programs for one compositor.
#[derive(Debug)]
pub struct AppKeys {
    starter: AppStarter,
    starting: Vec<Starting>,
    /// What the windows of a program call themselves, if not as its desktop file says.
    learned: BTreeMap<String, String>,
}

impl AppKeys {
    /// The real session.
    #[must_use]
    pub fn live() -> Self {
        Self::with(AppStarter::live())
    }

    /// Applications from `dirs`, started without systemd (tests).
    #[must_use]
    pub fn isolated(dirs: Vec<PathBuf>) -> Self {
        Self::with(AppStarter::isolated(dirs))
    }

    const fn with(starter: AppStarter) -> Self {
        Self {
            starter,
            starting: Vec::new(),
            learned: BTreeMap::new(),
        }
    }

    /// Carries out what was pressed. Call it once per frame.
    pub fn tick(&mut self, server: &mut HeadlessWaylandServer) {
        self.starter.reap();
        self.look_for_windows(server);
        let Some(asked) = server.take_app_asked() else {
            return;
        };
        if let Err(why) = self.carry_out(server, &asked) {
            info!(app = asked.app, why, "the shortcut of a program failed");
            server.notify_plain(&asked.app, &why);
        }
    }

    fn carry_out(
        &mut self,
        server: &mut HeadlessWaylandServer,
        asked: &AppAsked,
    ) -> Result<(), String> {
        let Some(app) = self.starter.find(&asked.app) else {
            return Err(format!(
                "Its shortcut did nothing: there is no {}.desktop that can be started.",
                asked.app
            ));
        };
        if server.spawns_frozen() {
            return Ok(());
        }
        // As with Super+Enter: it comes back with its shell after a reload.
        if app.is_terminal && app.argv.len() == 1 && default_terminal() == app.argv.first().cloned()
        {
            server.spawn_terminal();
            return Ok(());
        }
        let again = asked.new || app.is_terminal || app.terminal;
        if !again {
            let windows = server.windows_called(&self.names(&app));
            if let Some(next) = next_window(
                &windows,
                server.state().core.focused_window_id(),
                server.state().core.windows_by_use(),
            ) {
                server.go_to_window(next);
                return Ok(());
            }
            if self.starting.iter().any(|one| one.app.id == app.id) {
                return Ok(());
            }
        }
        let sessions = server.terminal_sessions_enabled();
        let scope = self
            .starter
            .start(server, &app, SCOPE_PREFIX, sessions)
            .map_err(|why| format!("{} did not start: {why}.", app.name))?;
        if !again {
            self.starting.push(Starting {
                app,
                scope,
                since: Instant::now(),
                seen: Vec::new(),
            });
        }
        Ok(())
    }

    /// Forgets programs that have a window now, or never showed one.
    fn look_for_windows(&mut self, server: &HeadlessWaylandServer) {
        if self.starting.is_empty() {
            return;
        }
        let now = server.state().core.windows_with_tabs();
        let mut starting = std::mem::take(&mut self.starting);
        starting.retain_mut(|one| {
            if one.seen != now {
                one.seen.clone_from(&now);
                if !server.windows_called(&self.names(&one.app)).is_empty() {
                    return false;
                }
                if let Some(name) = server.name_of_window_in(&one.scope) {
                    self.learned.insert(one.app.id.clone(), name);
                    return false;
                }
            }
            one.since.elapsed() < STARTING_FOR
        });
        self.starting = starting;
    }

    /// What the windows of `app` are called, in lower case.
    fn names(&self, app: &InstalledApp) -> Vec<String> {
        let learned = self.learned.get(&app.id).cloned();
        app.own_window_names().into_iter().chain(learned).collect()
    }
}

/// Where the shortcut goes: from one of `windows` to the next, from elsewhere to the one used
/// last. `by_use` has the window used last at its end.
fn next_window(windows: &[u64], focused: Option<u64>, by_use: &[u64]) -> Option<u64> {
    let mut windows = windows.to_vec();
    // The order they were opened in: that of the tiles changes as one goes through them.
    windows.sort_unstable();
    if let Some(at) = focused.and_then(|id| windows.iter().position(|&one| one == id)) {
        return windows.iter().cycle().nth(at.saturating_add(1)).copied();
    }
    let used = by_use.iter().rev().find(|id| windows.contains(id));
    used.or_else(|| windows.last()).copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn from_elsewhere_to_the_window_used_last_and_then_round() {
        let by_use = [4, 9, 2, 7];
        assert_eq!(next_window(&[9, 4, 2], Some(7), &by_use), Some(2));
        assert_eq!(next_window(&[9, 4], None, &by_use), Some(9));
        assert_eq!(next_window(&[9, 4, 2], Some(2), &by_use), Some(4));
        assert_eq!(next_window(&[9, 4, 2], Some(4), &by_use), Some(9));
        assert_eq!(next_window(&[9, 4, 2], Some(9), &by_use), Some(2));
        assert_eq!(next_window(&[9], Some(9), &by_use), Some(9));
        assert_eq!(next_window(&[11, 12], Some(7), &by_use), Some(12));
        assert_eq!(next_window(&[], Some(7), &by_use), None);
    }
}
