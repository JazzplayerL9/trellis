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
    made_of: MadeOf,
    wm: Arc<WmState>,
}

/// Which core and which shortcuts it was made of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct MadeOf {
    core: u64,
    shortcuts: u64,
    main_key: &'static str,
}

impl HeadlessWaylandServer {
    const fn made_of(&self) -> MadeOf {
        MadeOf {
            core: self.state.core.revision(),
            shortcuts: self.state.shortcuts.table.revision(),
            main_key: self.state.main_key(),
        }
    }

    /// [`Self::wm_state_for_bar`], made anew only after a change.
    pub fn bar_state(&mut self) -> Arc<WmState> {
        if let Some(said) = self.said.as_ref().filter(|said| self.still_true(said)) {
            return Arc::clone(&said.wm);
        }
        let wm = Arc::new(self.wm_state_for_bar());
        self.said = Some(Said {
            made_of: self.made_of(),
            wm: Arc::clone(&wm),
        });
        wm
    }

    fn still_true(&self, said: &Said) -> bool {
        let wm = &said.wm;
        said.made_of == self.made_of()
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
        server.state_mut().scene_windows.quiet = Some(1);
        let second = server.bar_state();
        assert!(second.scene_quiet == Some(1) && !Arc::ptr_eq(&first, &second));
        // The shortcuts in it are called by another key.
        server.state_mut().use_alt_as_super(true);
        let third = server.bar_state();
        assert_ne!(second.layout_keys, third.layout_keys);
        let second = third;
        server.state_mut().core.focus_window(None);
        assert!(!Arc::ptr_eq(&second, &server.bar_state()), "it may have");
        Ok(())
    }
}
