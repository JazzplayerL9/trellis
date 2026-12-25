//! The compositor's side of the chat panel (`Super+Space`, `trellis-shell --chat`).
//!
//! The panel is one resident process that keeps its conversation while hidden. The compositor
//! toggles it with a datagram ([`trellis_proto::chat_signal`]) and starts it when nobody is
//! listening, so only the first press pays for starting a process. Sending never blocks: the
//! socket is non-blocking, and a full queue counts as delivered (the panel is alive but busy;
//! a second copy would not help).
//!
//! The panel is told about Privacy Blackout and the session lock as soon as they change
//! ([`HeadlessWaylandServer::sync_chat_panel`], once per pump), because it must stop a running
//! reply on blackout and close on lock even though no chord reaches it then. While locked, the
//! panel is neither drawn nor focused regardless ([`super::layer_shell`]).
//!
//! The panel gets the keyboard when it opens and shares it from then on: clicking a window or
//! a focus chord hands it to that window while the panel stays open, clicking the panel or
//! `Super+Space` hands it back (`on_demand` in [`super::layer_shell`]).
//!
//! Only the panel itself can unmap its window. So that a hung one cannot keep the keyboard,
//! one that is still mapped [`CLOSE_LIMIT`] after it was told to close loses it for good.
//!
//! ## Research notes (Rule #5)
//! `SwayNotificationCenter` and GNOME's message tray keep one process with the panel hidden and
//! toggle it over IPC; `fuzzel`/`bemenu` start fresh each time and hold no state. The chat
//! panel must keep a running reply while closed, so it follows the first shape.

use std::os::unix::net::UnixDatagram;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use smithay::reexports::wayland_server::Resource as _;
use smithay::reexports::wayland_server::backend::ObjectId;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::wayland::shell::wlr_layer::{Layer, LayerSurface};
use tracing::{info, warn};
use trellis_proto::PrivacyTrigger;
use trellis_proto::chat_signal::{CHAT_PANEL_NAMESPACE, ChatAction, ChatSignal, socket_path};

use super::{CapturedShmBuffer, HeadlessWaylandServer, layer_shell};

/// How long after starting the panel its state is re-sent until it arrives: a blackout or lock
/// may begin after the process was spawned but before its socket exists.
const ANNOUNCE_WINDOW: Duration = Duration::from_secs(10);

/// How long the panel may take to close before it loses the keyboard.
const CLOSE_LIMIT: Duration = Duration::from_millis(500);

/// What the compositor remembers about the panel.
#[derive(Debug, Default)]
pub(super) struct ChatPanelLink {
    socket: Option<UnixDatagram>,
    /// `(blackout, locked)` as last sent.
    told: Option<(bool, bool)>,
    /// Until when an undelivered state is retried.
    announce_until: Option<Instant>,
    /// The surface that was told to close, and when.
    closing: Option<(ObjectId, Instant)>,
}

impl ChatPanelLink {
    /// Sends `signal` to the panel at `path`. `false` if nobody is listening there.
    fn send(&mut self, path: &Path, signal: ChatSignal) -> bool {
        if self.socket.is_none() {
            self.socket = UnixDatagram::unbound()
                .and_then(|socket| socket.set_nonblocking(true).map(|()| socket))
                .ok();
        }
        let Some(socket) = &self.socket else {
            return false;
        };
        match socket.send_to(signal.encode().as_bytes(), path) {
            Ok(_) => true,
            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                warn!("the chat panel is not reading its signals");
                true
            }
            Err(_) => false,
        }
    }
}

impl HeadlessWaylandServer {
    /// Overrides the program started for the chat panel (default: `trellis-shell` from `PATH`).
    /// Tests use it to run the binary under test.
    pub fn set_chat_panel_program(&mut self, program: impl Into<std::path::PathBuf>) {
        self.chat_panel_program = program.into();
    }

    /// What the open chat panel last drew; `None` while it is closed.
    #[must_use]
    pub fn chat_panel_buffer(&self) -> Option<&CapturedShmBuffer> {
        self.state.shm_buffers.get(&self.open_chat_panel()?.id())
    }

    /// Whether the open panel is on the `overlay` layer, where it goes while a proposal waits
    /// for the user (for tests and tools).
    #[must_use]
    pub fn chat_panel_is_in_front(&self) -> bool {
        self.state
            .layer_surfaces
            .iter()
            .filter(|ls| layer_shell::has_namespace(ls, CHAT_PANEL_NAMESPACE))
            .any(|ls| layer_shell::cached_state(ls).layer == Layer::Overlay)
    }

    /// The open panel's surface.
    fn open_chat_panel(&self) -> Option<WlSurface> {
        self.state
            .layer_surfaces
            .iter()
            .filter(|ls| layer_shell::has_namespace(ls, CHAT_PANEL_NAMESPACE))
            .map(LayerSurface::wl_surface)
            .find(|surface| self.state.shm_buffers.contains_key(&surface.id()))
            .cloned()
    }

    /// `(blackout, locked)` now. Both stop a running reply. The lock usually turns Privacy
    /// Blackout on too, but it closes the panel, while a blackout the user asked for is shown.
    fn chat_panel_state(&self) -> (bool, bool) {
        let privacy = self.state.core.privacy_gate().state();
        (
            privacy.active && privacy.trigger != Some(PrivacyTrigger::ScreenLock),
            self.state.session_locked,
        )
    }

    fn signal_chat_panel(&mut self, action: ChatAction) -> bool {
        let (blackout, locked) = self.chat_panel_state();
        let path = socket_path(
            self.socket_path
                .parent()
                .unwrap_or_else(|| Path::new("/tmp")),
            &self.socket_name,
        );
        let sent = self.chat_panel.send(
            &path,
            ChatSignal {
                action,
                blackout: Some(blackout),
                locked: Some(locked),
            },
        );
        if sent {
            self.chat_panel.told = Some((blackout, locked));
            self.chat_panel.announce_until = None;
            if action != ChatAction::Status {
                self.expect_chat_panel_to_close();
            }
        }
        sent
    }

    /// Both `Hide` and `Toggle` close the window that is open now, if any. Asking again does
    /// not give a hung panel more time.
    fn expect_chat_panel_to_close(&mut self) {
        let open = self.open_chat_panel().map(|surface| surface.id());
        if self.chat_panel.closing.as_ref().map(|(id, _)| id) != open.as_ref() {
            self.chat_panel.closing = open.map(|id| (id, Instant::now()));
        }
    }

    /// Takes the keyboard from a panel that did not close in time.
    fn release_overdue_chat_panel(&mut self) {
        let Some((id, since)) = &self.chat_panel.closing else {
            return;
        };
        if self.open_chat_panel().map(|surface| surface.id()).as_ref() != Some(id) {
            self.chat_panel.closing = None;
        } else if since.elapsed() >= CLOSE_LIMIT && self.state.overdue_layer.as_ref() != Some(id) {
            warn!("the chat panel does not close; the keyboard goes back to the windows");
            self.state.overdue_layer = Some(id.clone());
            self.state.refresh_exclusive_layer_focus();
        }
    }

    /// Opens the chat panel, starting its process if needed. An open one gets the keyboard if a
    /// window has it, and closes if it has the keyboard itself. During Privacy Blackout
    /// it still opens, to say why it will not answer.
    pub(super) fn toggle_chat_panel(&mut self) {
        if let Some(surface) = self.open_chat_panel()
            && self.chat_panel.closing.is_none()
            && self.state.on_demand_layer.as_ref() != Some(&surface)
        {
            self.state.focus_on_demand_layer(&surface);
            return;
        }
        // An open panel can still be closed while nothing new may start.
        if self.signal_chat_panel(ChatAction::Toggle) || self.spawns_frozen {
            return;
        }
        let (blackout, locked) = self.chat_panel_state();
        let runtime_dir = self
            .socket_path
            .parent()
            .unwrap_or_else(|| Path::new("/tmp"));
        let mut cmd = Command::new(&self.chat_panel_program);
        cmd.arg("--chat");
        if blackout {
            cmd.arg("--blackout");
        }
        cmd.env("WAYLAND_DISPLAY", &self.socket_name)
            .env("XDG_RUNTIME_DIR", runtime_dir)
            .env("XDG_SESSION_TYPE", "wayland")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        match cmd.spawn() {
            Ok(child) => {
                info!(pid = child.id(), "started the Super+Space chat panel");
                self.spawned_children.push(child);
                self.chat_panel.told = Some((blackout, locked));
                self.chat_panel.announce_until = Some(Instant::now() + ANNOUNCE_WINDOW);
            }
            Err(err) => {
                warn!(error = %err, program = %self.chat_panel_program.display(), "failed to start the Super+Space chat panel");
            }
        }
    }

    /// Closes the panel if it is open, because something else is about to need the keyboard
    /// or its place on the screen.
    pub(super) fn hide_chat_panel(&mut self) {
        if self.chat_panel.told.is_some() {
            let _ = self.signal_chat_panel(ChatAction::Hide);
        }
    }

    /// Whether [`Self::pump_once`] must keep running promptly for the panel's sake: it was told
    /// to close and its close limit (500 ms) has not been acted on yet, or a panel that just
    /// started is still being told the privacy state. For backends that slow their tick down
    /// when nothing happens.
    #[must_use]
    pub fn chat_panel_needs_ticks(&self) -> bool {
        let closing = self
            .chat_panel
            .closing
            .as_ref()
            .is_some_and(|(id, _)| self.state.overdue_layer.as_ref() != Some(id));
        let announcing = self
            .chat_panel
            .announce_until
            .is_some_and(|until| Instant::now() < until);
        closing || announcing
    }

    /// Tells the panel when Privacy Blackout or the session lock changed, and takes the
    /// keyboard from one that hangs. Cheap when there is nothing to do; called once per pump.
    pub(super) fn sync_chat_panel(&mut self) {
        self.release_overdue_chat_panel();
        let now = self.chat_panel_state();
        let retrying = self
            .chat_panel
            .announce_until
            .is_some_and(|until| Instant::now() < until);
        if self.chat_panel.told == Some(now) && !retrying {
            return;
        }
        if !self.signal_chat_panel(ChatAction::Status) && !retrying {
            // Nobody is listening. A panel started later is told at its start.
            self.chat_panel.told = Some(now);
            self.chat_panel.announce_until = None;
        }
    }
}
