//! The server's side of terminals it did not start itself: recognizing shpool sessions the
//! launcher started ([`crate::terminal_app`]), and finding programs a reload would end
//! ([`crate::reload_guard`]).

use std::path::PathBuf;
use std::process::{Command, Stdio};

use tracing::{info, warn};

use super::HeadlessWaylandServer;
use crate::reload::{SavedAs, resolve_client_cmdline, saved_as};
use crate::reload_guard::{
    child_processes, describe_loss, is_terminal_program, refusal_notice, running_programs,
};

/// Windows of Trellis itself, which a reload neither saves nor loses anything in.
pub(super) fn is_own_window(app_id_lower: &str) -> bool {
    matches!(
        app_id_lower,
        "trellis-launcher" | "trellis-shell" | super::NOTE_POPUP_APP_ID
    )
}

/// The recovery shell's window: started again as it is after a reload, and no reason to refuse
/// one (it is where a user repairs a broken session).
pub(super) const SAFE_SHELL_APP_ID: &str = "trellis-safe-shell";

impl HeadlessWaylandServer {
    /// Uses `program` as `shpool` and turns terminal sessions on (tests: a stand-in, so no
    /// session is ever created on the host).
    pub fn set_session_program(&mut self, program: impl Into<PathBuf>) {
        self.shpool_program = program.into();
        self.terminal_persistence = true;
    }

    /// Whether terminals run in shpool sessions that survive a reload.
    #[must_use]
    pub const fn terminal_sessions_enabled(&self) -> bool {
        self.terminal_persistence
    }

    /// The shpool session shown by terminal process `pid`, if it is a Trellis one.
    #[must_use]
    pub fn terminal_session(&self, pid: u32) -> Option<&str> {
        self.terminal_sessions.get(&pid).map(String::as_str)
    }

    /// Starts tracking sessions of terminals the launcher started, once their window is there,
    /// and ends those whose window is gone.
    pub(super) fn track_launched_terminals(&mut self) {
        if !self.terminal_persistence {
            return;
        }
        let shown = self.live_toplevel_client_pids();
        let gone: Vec<u32> = self
            .launched_terminals
            .iter()
            .copied()
            .filter(|pid| i32::try_from(*pid).is_ok_and(|p| !shown.contains(&p)))
            .collect();
        for pid in gone {
            let _ = self.launched_terminals.remove(&pid);
            let _ = self.terminal_mapped.remove(&pid);
            // After a reload checkpoint is saved, sessions belong to the next compositor.
            if let Some(session) = self.terminal_sessions.remove(&pid)
                && !self.spawns_frozen
            {
                self.kill_terminal_session(&session);
            }
        }
        for pid in &shown {
            if !self.inspected_clients.contains(pid)
                && let Ok(key) = u32::try_from(*pid)
                && !self.terminal_sessions.contains_key(&key)
                && crate::reload::shares_our_mount_namespace(*pid)
                && let Ok(cmdline) = std::fs::read(format!("/proc/{pid}/cmdline"))
                && let Some(session) = crate::terminal_app::session_of_terminal(&cmdline)
                && !self.terminal_sessions.values().any(|s| *s == session)
            {
                info!(pid, %session, "tracking a terminal the launcher started");
                self.terminal_sessions.insert(key, session);
                self.launched_terminals.insert(key);
            }
        }
        self.inspected_clients = shown;
    }

    /// Programs a reload would end, one line each (see [`crate::reload_guard`]).
    #[must_use]
    pub fn reload_losses(&self) -> Vec<String> {
        let mut losses = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for window in &self.state.core.export_wm_state().windows {
            let app_id = window.app_id.to_ascii_lowercase();
            let Some(pid) = self.client_pid_for_window(window.id) else {
                continue;
            };
            let owns_session =
                u32::try_from(pid).is_ok_and(|p| self.terminal_sessions.contains_key(&p));
            if owns_session
                || is_own_window(&app_id)
                || app_id == SAFE_SHELL_APP_ID
                || !seen.insert(pid)
            {
                continue;
            }
            let in_app_scope = crate::autostart::unit::pid_in_trellis_app_scope(pid);
            // Autostarted terminals are started again by the session, as at login.
            let Some(kind) = saved_as(&app_id, false, in_app_scope) else {
                continue;
            };
            let program = resolve_client_cmdline(pid)
                .and_then(|argv| argv.into_iter().next())
                .unwrap_or_default();
            if kind == SavedAs::Terminal || is_terminal_program(&program) {
                losses.extend(
                    running_programs(&program, &child_processes(pid))
                        .iter()
                        .map(|name| describe_loss(name, window.tag_mask)),
                );
            }
        }
        losses
    }

    /// Tells the user why the reload did not happen. Best effort: the log and a second press
    /// of the chord work without any notification service.
    pub fn notify_reload_refused(&mut self, losses: &[String]) {
        warn!(?losses, "reload refused: these programs would end");
        let (summary, body) = refusal_notice(losses);
        self.notify_user(&summary, &body);
    }

    /// [`Self::notify_user`] with a body that is plain text, shortened.
    pub(crate) fn notify_plain(&mut self, summary: &str, body: &str) {
        let body: String = body.chars().take(300).collect();
        let body = body
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;");
        self.notify_user(summary, &body);
    }

    /// Shows a notification of Trellis's own, if something shows notifications. `body` may have
    /// their markup in it.
    pub(crate) fn notify_user(&mut self, summary: &str, body: &str) {
        match Command::new("notify-send")
            .args(["--app-name=Trellis", "--", summary, body])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            Ok(child) => self.spawned_children.push(child),
            Err(err) => warn!(error = %err, "could not show a notification"),
        }
    }
}
