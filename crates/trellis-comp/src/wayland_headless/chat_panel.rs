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
//! ## Research notes (Rule #5)
//! `SwayNotificationCenter` and GNOME's message tray keep one process with the panel hidden and
//! toggle it over IPC; `fuzzel`/`bemenu` start fresh each time and hold no state. The chat
//! panel must keep a running reply while closed, so it follows the first shape.

use std::os::unix::net::UnixDatagram;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use smithay::reexports::wayland_server::Resource as _;
use tracing::{info, warn};
use trellis_proto::PrivacyTrigger;
use trellis_proto::chat_signal::{CHAT_PANEL_NAMESPACE, ChatAction, ChatSignal, socket_path};

use super::{CapturedShmBuffer, HeadlessWaylandServer, layer_shell};

/// How long after starting the panel its state is re-sent until it arrives: a blackout or lock
/// may begin after the process was spawned but before its socket exists.
const ANNOUNCE_WINDOW: Duration = Duration::from_secs(10);

/// What the compositor remembers about the panel.
#[derive(Debug, Default)]
pub(super) struct ChatPanelLink {
    socket: Option<UnixDatagram>,
    /// `(blackout, locked)` as last sent.
    told: Option<(bool, bool)>,
    /// Until when an undelivered state is retried.
    announce_until: Option<Instant>,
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
        self.state
            .layer_surfaces
            .iter()
            .filter(|ls| layer_shell::has_namespace(ls, CHAT_PANEL_NAMESPACE))
            .find_map(|ls| self.state.shm_buffers.get(&ls.wl_surface().id()))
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
        }
        sent
    }

    /// Opens or closes the chat panel, starting its process if needed. During Privacy Blackout
    /// it still opens, to say why it will not answer.
    pub(super) fn toggle_chat_panel(&mut self) {
        if self.spawns_frozen || self.signal_chat_panel(ChatAction::Toggle) {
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

    /// Closes the panel if it is open, because something else is about to need the keyboard,
    /// which the open panel holds exclusively.
    pub(super) fn hide_chat_panel(&mut self) {
        if self.chat_panel.told.is_some() {
            let _ = self.signal_chat_panel(ChatAction::Hide);
        }
    }

    /// Tells the panel when Privacy Blackout or the session lock changed. Cheap when nothing
    /// did; called once per pump.
    pub(super) fn sync_chat_panel(&mut self) {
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
