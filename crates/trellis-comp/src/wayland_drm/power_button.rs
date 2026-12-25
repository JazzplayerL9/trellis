//! The power button on `--drm`: hands its key events to
//! [`HeadlessWaylandServer::handle_power_key`](crate::HeadlessWaylandServer::handle_power_key) and
//! looks after the lock that keeps logind from powering off ([`crate::power_key_lock`]).

use std::path::Path;
use std::time::Instant;

use tracing::warn;

use super::{DrmRuntime, SessionExit};
use crate::logind::LogindBus;
use crate::power_key_lock::{HOLD_COMMAND, PowerKeyLock};

/// What the backend keeps about the button.
#[derive(Debug)]
pub(super) struct ButtonState {
    /// Taken at the end of the session.
    lock: Option<PowerKeyLock>,
}

impl ButtonState {
    /// Asks logind for the lock right away if `wanted`. Called first thing, so that a helper
    /// from before a reload sees that this process has started.
    pub(super) fn start(runtime_dir: &Path, wanted: bool) -> Self {
        let mut lock = PowerKeyLock::new(LogindBus::system(), runtime_dir);
        lock.sync(wanted, Instant::now());
        Self { lock: Some(lock) }
    }

    /// The compositor is about to exit. For a reload, a helper keeps the lock until the next
    /// one has its own; otherwise the button is logind's again.
    pub(super) fn finish(&mut self, exit: SessionExit, runtime_dir: &Path) {
        let Some(lock) = self.lock.take() else {
            return;
        };
        if exit == SessionExit::Logout {
            lock.end_session();
        } else if let Some(copy) = lock.hand_over() {
            let helper = crate::awake_reload::helper_program();
            if let Err(err) =
                crate::awake_reload::spawn_holder_for(HOLD_COMMAND, &helper, runtime_dir, copy)
            {
                warn!(error = %err, helper = %helper.display(), "the power button is not held during this reload");
            }
        }
    }
}

/// Whether the user's services outlive a logout (`loginctl enable-linger`).
pub(super) fn user_lingers() -> bool {
    std::env::var_os("USER").is_some_and(|user| {
        !user.is_empty() && Path::new("/var/lib/systemd/linger").join(user).exists()
    })
}

impl DrmRuntime {
    /// Handles a key event if it is the power button's; `false` means it is a key like any other.
    pub(super) fn take_power_key(&mut self, evdev_code: u32, pressed: bool) -> bool {
        if !self.server.handles_power_key(evdev_code) {
            return false;
        }
        // The press that woke the machine may arrive before the tick that notices the sleep.
        self.wake_screens_after_suspend();
        self.server
            .handle_power_key(pressed, self.power.off, Instant::now());
        true
    }

    /// Once per tick: keeps the lock in step with the config, and ends the session when the
    /// user chose Log out in the menu.
    pub(super) fn tick_power_button(&mut self) {
        if let Some(lock) = &mut self.power_button.lock {
            lock.sync(self.config.input.power_button_menu, Instant::now());
        }
        if self.server.take_log_out_request() {
            self.exit_reason = Some(SessionExit::Logout);
        }
    }
}
