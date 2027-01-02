//! What the shortcuts of programs ([`crate::app_keys`]) need of the windows.

use super::HeadlessWaylandServer;
use crate::app_keys::AppAsked;
use crate::app_start::scope_of_process_named;

impl HeadlessWaylandServer {
    /// The shortcut of a program that was pressed since the last call.
    pub(crate) const fn take_app_asked(&mut self) -> Option<AppAsked> {
        self.state.app_asked.take()
    }

    /// The windows, also those behind a tab, whose `app_id` or class is one of `names` (lower
    /// case).
    pub(crate) fn windows_called(&self, names: &[String]) -> Vec<u64> {
        let core = &self.state.core;
        let mut windows = core.windows_with_tabs();
        windows.retain(|&id| {
            core.window_app_id(id)
                .is_some_and(|name| names.contains(&name.to_lowercase()))
        });
        windows
    }

    /// What a window of a program in the systemd scope `scope` calls itself, in lower case.
    pub(crate) fn name_of_window_in(&self, scope: &str) -> Option<String> {
        let core = &self.state.core;
        core.windows_with_tabs().into_iter().find_map(|id| {
            let pid = self.client_pid_for_window(id).filter(|&pid| pid > 0)?;
            scope_of_process_named(pid, scope.strip_suffix(".scope")?)?;
            let name = core.window_app_id(id)?.to_lowercase();
            (!name.is_empty()).then_some(name)
        })
    }

    /// Brings window `id` into view and gives it the keyboard, as for a key that moves the
    /// focus.
    pub(crate) fn go_to_window(&mut self, id: u64) {
        if self.state.core.show_and_focus_window(id) {
            let _ = self.state.release_on_demand_layer();
            self.state.after_core_change();
        }
    }
}
