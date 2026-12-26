//! Windows of applications the AI started, and whether they may take the keyboard.
//!
//! A new window normally gets the focus: the user just asked for it. One the AI opened may
//! appear at any moment, also long after the request, and whatever the user is typing (a
//! password, Enter) would go to it. So such a window takes the focus only if nobody loses it:
//! no window has it, a window of the same application has it, or a layer surface such as the
//! chat panel has the keyboard anyway. In that last case the panel keeps it
//! ([`HeadlessWaylandState::sync_keyboard_focus`]) and the new window gets it when the panel
//! closes.
//!
//! # Recognizing them
//! By the client's cgroup: [`crate::ai_actions`] starts applications in
//! `app-trellisai-….scope`, which everything they start inherits. Flatpaks move to a scope of
//! their own, so for [`EXPECTED_FOR`] after a launch a window whose `app_id` is the launched
//! id counts too. An application that was already running and only opens another window for
//! the launch is recognized the second way as well, if it names its windows after its
//! desktop file, that file's `StartupWMClass=` or its program. One that uses another name
//! does take the focus with such a window.
//!
//! # Windows that are there already
//! No window can raise itself: one that asks for the focus gets it only for a key press or
//! click of the user just before ([`super::activation`]), and `_NET_ACTIVE_WINDOW` requests of X11 programs are ignored. (Among X11 windows alone, a
//! program can still move X's own input focus while one of them has the keyboard.) But an
//! application may show a new document in the window the user is in. The AI opens none while
//! the keyboard is in a window of the same application ([`HeadlessWaylandState::user_is_in`]).
//!
//! # Research
//! - **`GNOME` Mutter focus-stealing prevention** (`_NET_WM_USER_TIME`, "demands attention")
//!   and **`KWin`'s** focus stealing prevention levels: a window opened without a recent user
//!   action does not take the focus from the active one, but does within its own application.
//!   The same rule here, decided by who started the program.
//! - **`xdg-activation-v1`**: tokens could let the launch carry that information, but most
//!   applications would not pass one back.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use super::HeadlessWaylandState;

/// How long after a launch a window with the application's id counts as its window.
pub const EXPECTED_FOR: Duration = Duration::from_mins(1);

/// Finds the AI scope a process runs in.
pub type ScopeLookup = Box<dyn Fn(i32) -> Option<String> + Send>;

/// What is known about windows the AI opened.
pub struct AiWindows {
    scope_of: ScopeLookup,
    /// The application behind each of them.
    owners: BTreeMap<u64, String>,
    /// Lower-case ids of recent launches.
    expected: Vec<(Instant, String)>,
}

impl Default for AiWindows {
    fn default() -> Self {
        Self {
            scope_of: Box::new(crate::ai_actions::scope_of_process),
            owners: BTreeMap::new(),
            expected: Vec::new(),
        }
    }
}

impl AiWindows {
    /// The AI-started application a window belongs to, or `None` for the user's own.
    fn owner(&self, pid: Option<i32>, app_id: &str) -> Option<String> {
        let app_id = app_id.to_lowercase();
        pid.and_then(|pid| (self.scope_of)(pid)).or_else(|| {
            self.expected
                .iter()
                .any(|(since, id)| *id == app_id && since.elapsed() < EXPECTED_FOR)
                .then_some(app_id)
        })
    }
}

impl HeadlessWaylandState {
    /// Replaces the cgroup lookup (tests).
    pub fn set_ai_scope_lookup(&mut self, scope_of: ScopeLookup) {
        self.ai_windows.scope_of = scope_of;
    }

    /// Locks the session without the blackout a real lock also starts, so a test sees what
    /// the lock alone stops.
    #[cfg(test)]
    pub(crate) const fn lock_without_blackout(&mut self) {
        self.session_locked = true;
    }

    /// Whether what the user types goes to a window with one of these application names (in
    /// lower case).
    pub(crate) fn user_is_in(&self, names: &[String]) -> bool {
        let focused = self.core.focused_window_id();
        self.keyboard_layer().is_none()
            && focused
                .and_then(|id| self.core.window_app_id(id))
                .is_some_and(|app_id| names.contains(&app_id.to_lowercase()))
    }

    /// Notes that the AI just launched an application whose windows may be named `app_id`.
    pub(crate) fn expect_ai_window(&mut self, app_id: &str) {
        let expected = &mut self.ai_windows.expected;
        expected.retain(|(since, _)| since.elapsed() < EXPECTED_FOR);
        expected.push((Instant::now(), app_id.to_lowercase()));
    }

    /// Whether a window that is about to map (or map again) may take the focus, and the
    /// AI-started application it belongs to. See the [module docs](self).
    pub(crate) fn focus_on_map(&self, pid: Option<i32>, app_id: &str) -> (bool, Option<String>) {
        let Some(owner) = self.ai_windows.owner(pid, app_id) else {
            return (true, None);
        };
        let allowed = self.keyboard_layer().is_some()
            || self
                .core
                .focused_window_id()
                .is_none_or(|focused| self.ai_windows.owners.get(&focused) == Some(&owner));
        (allowed, Some(owner))
    }

    /// Remembers who opened window `id`.
    pub(crate) fn note_window_owner(&mut self, id: u64, owner: Option<String>) {
        let core = &self.core;
        self.ai_windows
            .owners
            .retain(|window, _| core.has_window(*window));
        if let Some(owner) = owner {
            self.ai_windows.owners.insert(id, owner);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_launched_id_is_expected_for_a_while() -> Result<(), Box<dyn std::error::Error>> {
        let long_ago = Instant::now()
            .checked_sub(EXPECTED_FOR)
            .ok_or("the machine just started")?;
        let windows = AiWindows {
            scope_of: Box::new(|pid| (pid == 7).then(|| "scope".to_owned())),
            owners: BTreeMap::new(),
            expected: vec![
                (Instant::now(), "org.example.app".to_owned()),
                (long_ago, "old".to_owned()),
            ],
        };
        // The scope decides first; a sandboxed or already running app is known by its id.
        assert_eq!(windows.owner(Some(7), "x").as_deref(), Some("scope"));
        assert_eq!(
            windows.owner(Some(8), "org.example.App").as_deref(),
            Some("org.example.app")
        );
        for app_id in ["old", "foot", ""] {
            assert_eq!(windows.owner(None, app_id), None, "{app_id}");
        }
        Ok(())
    }
}
