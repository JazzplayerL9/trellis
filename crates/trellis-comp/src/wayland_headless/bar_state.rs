//! What the bar and the AI are told of the windows, kept until something in it changes.
//!
//! It is asked for in every round of the loop, and making it copies every title. The parts that do
//! not come from the core are compared each time, without copying anything.

use std::sync::Arc;

use trellis_proto::WmState;

use super::HeadlessWaylandServer;

/// What [`HeadlessWaylandServer::bar_state`] said last.
#[derive(Debug)]
pub(super) struct Said {
    /// Of the core when it was made.
    revision: u64,
    wm: Arc<WmState>,
}

impl HeadlessWaylandServer {
    /// [`Self::wm_state_for_bar`], made anew only after a change.
    pub fn bar_state(&mut self) -> Arc<WmState> {
        if let Some(said) = self.said.as_ref().filter(|said| self.still_true(said)) {
            return Arc::clone(&said.wm);
        }
        let wm = Arc::new(self.wm_state_for_bar());
        self.said = Some(Said {
            revision: self.state.core.revision(),
            wm: Arc::clone(&wm),
        });
        wm
    }

    fn still_true(&self, said: &Said) -> bool {
        let wm = &said.wm;
        // The shortcuts change only with the settings, which the core has too.
        said.revision == self.state.core.revision()
            && wm.scene_quiet == self.state.scene_windows.quiet
            && wm.focused_window_id
                == self
                    .state
                    .focus_to_show(self.state.core.focused_window_id())
            && wm
                .windows
                .iter()
                .chain(&wm.hidden_tabs)
                .all(|window| window.pid == self.pid_to_show(window.id))
    }

    /// Checks in debug builds, and so in every test, that no change is missed.
    pub(super) fn check_bar_state(&mut self) {
        if cfg!(debug_assertions) {
            let said = self.bar_state();
            debug_assert_eq!(*said, self.wm_state_for_bar(), "a change was missed");
        }
    }
}

#[cfg(test)]
mod tests {
    use trellis_proto::TrellisConfig;
    use trellis_test_support::scratch::ScratchDir;

    use super::*;

    #[test]
    fn it_is_made_anew_only_after_a_change() -> Result<(), Box<dyn std::error::Error>> {
        let dir = ScratchDir::new("bar-state")?;
        let config = TrellisConfig::default();
        let mut server =
            HeadlessWaylandServer::bind_in_dir(&dir, "wayland-trellis-said-0", config, 800, 600)?;
        server.pump_once()?;
        let first = server.bar_state();
        for _ in 0..3 {
            server.pump_once()?;
            assert!(Arc::ptr_eq(&first, &server.bar_state()), "nothing happened");
        }
        server.state_mut().scene_windows.quiet = true;
        let second = server.bar_state();
        assert!(second.scene_quiet && !Arc::ptr_eq(&first, &second));
        server.state_mut().core.focus_window(None);
        assert!(!Arc::ptr_eq(&second, &server.bar_state()), "it may have");
        Ok(())
    }
}
