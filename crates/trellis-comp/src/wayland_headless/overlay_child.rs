//! A program of ours with one window over the screen, started for each use: the list of shortcuts
//! ([`super::key_sheet`]) and the editor for zones ([`super::zone_editor`]).

use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use smithay::reexports::wayland_server::Resource as _;

use super::{CapturedShmBuffer, HeadlessWaylandServer, layer_shell};

/// How long a new window may take to appear.
const APPEAR_LIMIT: Duration = Duration::from_secs(5);

/// The program, with its window on screen or on its way there.
#[derive(Debug)]
pub(super) struct OverlayChild {
    child: Child,
    started: Instant,
    /// Its surface was seen on screen.
    appeared: bool,
}

impl OverlayChild {
    pub(super) fn new(child: Child) -> Self {
        Self {
            child,
            started: Instant::now(),
            appeared: false,
        }
    }

    /// Whether it has ended by itself.
    pub(super) fn has_ended(&mut self) -> bool {
        !matches!(self.child.try_wait(), Ok(None))
    }

    /// Whether its window should be there by now and is not; `on_screen`: it is there now.
    pub(super) fn is_missing(&mut self, on_screen: bool) -> bool {
        self.appeared |= on_screen;
        !self.appeared && self.started.elapsed() >= APPEAR_LIMIT
    }

    /// Ends it by force, so that one that hangs cannot keep the keyboard. The process is left to be
    /// waited for.
    pub(super) fn end(mut self) -> Child {
        let _ = self.child.kill();
        self.child
    }
}

impl HeadlessWaylandServer {
    /// Closes such a window when it may not stay; called once per pump.
    pub(super) fn sync_overlays(&mut self) {
        self.sync_key_sheet();
        self.sync_zone_editor();
    }

    /// `trellis-shell`, or `program` in tests, as a client of this compositor. What it says goes
    /// nowhere.
    pub(super) fn overlay_command(&self, program: Option<&Path>) -> Command {
        let mut command = Command::new(program.unwrap_or_else(|| Path::new("trellis-shell")));
        command
            .env("WAYLAND_DISPLAY", &self.socket_name)
            .env("XDG_RUNTIME_DIR", self.session_runtime_dir())
            .env("XDG_SESSION_TYPE", "wayland")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        command
    }

    /// What the surface with this namespace last drew; `None` while it is not on screen.
    pub(super) fn overlay_buffer(&self, namespace: &str) -> Option<&CapturedShmBuffer> {
        self.state
            .layer_surfaces
            .iter()
            .filter(|surface| layer_shell::has_namespace(surface, namespace))
            .find_map(|surface| self.state.shm_buffers.get(&surface.wl_surface().id()))
    }

    /// Whether no such window may be there: on the lock screen, on a dark one, while nothing is
    /// started, and over the power menu.
    pub(super) const fn overlays_must_not_show(&self) -> bool {
        self.state.is_session_locked()
            || self.state.screens_dark()
            || self.spawns_frozen
            || self.power_menu_open()
    }
}
