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
//! A click on the AI's name in the bar arrives as a file ([`chat_request_path`]), which is looked
//! for once per pump; the bar's next commit causes one.
//!
//! Only the panel itself can unmap its window. So that a hung one cannot keep the keyboard,
//! one that is still mapped [`CLOSE_LIMIT`] after it was told to close loses it for good.
//!
//! `Super+Ctrl+Space` has the panel listen for as long as the chord is held. Whether its window
//! opens is the panel's business (`[ai.workflow]`; normally not), so a process that has to be
//! started for it starts without one (`--talk`). The panel may not have the keyboard, so the release of the space bar is watched for here ([`Talk`]).
//! What opens the microphone is only ever sent while the chord is down, and its end is sent
//! until it arrives, so neither a panel that is still starting nor a busy one listens on. Only
//! letting go of the space bar ends it as something to send. When input goes away or the power
//! menu opens, the panel is told so ([`HeadlessWaylandServer::cut_talk`]) whether or not the
//! chord is down: it may be listening because of its own key or button.
//!
//! ## Research notes (Rule #5)
//! `SwayNotificationCenter` and GNOME's message tray keep one process with the panel hidden and
//! toggle it over IPC; `fuzzel`/`bemenu` start fresh each time and hold no state. The chat
//! panel must keep a running reply while closed, so it follows the first shape.

use std::os::unix::net::UnixDatagram;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use smithay::backend::input::KeyState;
use smithay::input::pointer::MotionEvent;
use smithay::reexports::wayland_server::Resource as _;
use smithay::reexports::wayland_server::backend::ObjectId;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::wayland::shell::wlr_layer::{Layer, LayerSurface};
use tracing::{info, warn};
use trellis_proto::PrivacyTrigger;
use trellis_proto::chat_signal::{
    CHAT_PANEL_NAMESPACE, ChatAction, ChatSignal, chat_request_path, event_ms, socket_path,
};

use super::{CapturedShmBuffer, HeadlessWaylandServer, HeadlessWaylandState, layer_shell};

/// How long after starting the panel its state is re-sent until it arrives: a blackout or lock
/// may begin after the process was spawned but before its socket exists.
const ANNOUNCE_WINDOW: Duration = Duration::from_secs(10);

/// How long the panel may take to close before it loses the keyboard.
const CLOSE_LIMIT: Duration = Duration::from_millis(500);

/// How old a click in the bar may be when it is noticed. An older one was made for a compositor
/// that is gone.
const REQUEST_LASTS: Duration = Duration::from_secs(5);

/// XKB keycode of the space bar (`KEY_SPACE` 57 + 8).
const SPACE_KEYCODE: u32 = 65;

/// `Super+Ctrl+Space`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Talk {
    /// Up, and the panel knows.
    #[default]
    Up,
    /// Down; whether the panel knows.
    Down(bool),
    /// Up, but the panel could not be told in this way yet.
    Ending(ChatAction),
}

/// A way for a client to lose the pointer, for [`HeadlessWaylandServer::lose_pointer`].
#[doc(hidden)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PointerLoss {
    /// It leaves the surface although a button is down, as when a grab is broken.
    Leave,
    /// The seat has no pointer any more.
    Unplugged,
    /// The seat itself is gone.
    Seat,
}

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
    /// The last signal found the panel's queue full and was lost. The flags in it are owed.
    full: bool,
    talk: Talk,
    /// When `Super+Ctrl+Space` went down, in event time.
    talk_since: u32,
    /// How long it was down, once it is up.
    talk_held: Option<u32>,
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
        let was_full = std::mem::take(&mut self.full);
        match socket.send_to(signal.encode().as_bytes(), path) {
            Ok(_) => true,
            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                self.full = true;
                if !was_full {
                    warn!("the chat panel is not reading its signals");
                }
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
                held_ms: (action == ChatAction::TalkEnd)
                    .then_some(self.chat_panel.talk_held)
                    .flatten(),
            },
        );
        if sent {
            // One that was lost is sent again by `sync_chat_panel`.
            self.chat_panel.told = Some((blackout, locked));
            self.chat_panel.announce_until = None;
            if matches!(action, ChatAction::Toggle | ChatAction::Hide) {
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
        self.start_chat_panel(&[]);
    }

    /// Does what a click on the AI's name in the bar asks for: opens the panel, or closes the one
    /// that is open, whoever has the keyboard. A request in a folder others can write to, one from
    /// before a reload, and one made while the session is locked are thrown away.
    fn take_chat_request(&mut self) {
        let Some(runtime_dir) = self.socket_path.parent() else {
            return;
        };
        let path = chat_request_path(runtime_dir);
        let Ok(found) = std::fs::symlink_metadata(&path) else {
            return;
        };
        if let Some(dir) = path.parent()
            && let Err(err) = trellis_proto::runtime_paths::verify_private_dir(dir)
        {
            warn!(error = %err, "ignoring a request for the chat in a non-private directory");
            return;
        }
        // One that cannot be removed would open and close the panel for ever.
        if let Err(err) = std::fs::remove_file(&path) {
            warn!(error = %err, "ignoring a request for the chat that cannot be removed");
            return;
        }
        let fresh = found
            .modified()
            .is_ok_and(|at| at.elapsed().is_ok_and(|age| age < REQUEST_LASTS));
        if !fresh || self.state.session_locked {
            return;
        }
        if !self.signal_chat_panel(ChatAction::Toggle) && !self.spawns_frozen {
            self.start_chat_panel(&[]);
        }
    }

    /// Has the chat panel listen until [`Self::end_talk`]. One that is open gets the keyboard.
    pub(super) fn talk_to_chat_panel(&mut self) {
        // Frozen: the session is about to be locked or replaced. No time to open a microphone.
        if self.spawns_frozen || self.power_menu_open() || self.chat_panel.talk != Talk::Up {
            return;
        }
        self.chat_panel.talk = Talk::Down(false);
        self.chat_panel.talk_since = self.state.elapsed_ms();
        if let Some(surface) = self.open_chat_panel()
            && self.chat_panel.closing.is_none()
        {
            self.state.focus_on_demand_layer(&surface);
        }
        if !self.signal_talk(ChatAction::Talk) {
            self.start_chat_panel(&["--talk"]);
        }
    }

    /// Ends the talk when the space bar goes up.
    pub(super) fn chat_talk_key(&mut self, xkb_keycode: u32, state: KeyState) {
        if xkb_keycode == SPACE_KEYCODE && state == KeyState::Released {
            self.end_talk();
        }
    }

    /// The user let go of `Super+Ctrl+Space`.
    fn end_talk(&mut self) {
        match self.chat_panel.talk {
            Talk::Down(true) => {
                // Now, because the panel may be told later.
                let now = self.state.elapsed_ms();
                self.chat_panel.talk_held = Some(event_ms(self.chat_panel.talk_since, now));
                self.signal_talk(ChatAction::TalkEnd);
            }
            Talk::Down(false) => self.chat_panel.talk = Talk::Up,
            Talk::Up | Talk::Ending(_) => {}
        }
    }

    /// Ends listening, however it was started, without the user having let go.
    fn cut_talk(&mut self, how: ChatAction) {
        if self.chat_panel.talk == Talk::Ending(ChatAction::TalkDrop) {
            return;
        }
        self.signal_talk(how);
    }

    /// Input no longer reaches the compositor (another terminal is shown). Call it before
    /// releasing the keys that are held, so that no release looks like the user's.
    pub fn talk_loses_input(&mut self) {
        self.cut_talk(ChatAction::TalkDrop);
    }

    /// The power menu takes the keyboard.
    pub(super) fn talk_meets_power_menu(&mut self) {
        self.cut_talk(ChatAction::TalkKeep);
    }

    /// Takes the pointer away from the clients. For tests: no input here breaks a pointer grab,
    /// and the seat stays for good, but the panel must not rely on that.
    #[doc(hidden)]
    pub fn lose_pointer(&mut self, how: PointerLoss) {
        let state = &mut self.state;
        match how {
            PointerLoss::Leave => {
                let (serial, time) = (state.alloc_serial(), state.elapsed_ms());
                let pointer = state.pointer.clone();
                pointer.unset_grab(state, serial, time);
                let location = pointer.current_location();
                let event = MotionEvent {
                    location,
                    serial,
                    time,
                };
                pointer.motion(state, None, &event);
                pointer.frame(state);
            }
            PointerLoss::Unplugged => state.seat.remove_pointer(),
            PointerLoss::Seat => {
                if let Some(seat) = state.seat.global() {
                    state
                        .display_handle
                        .remove_global::<HeadlessWaylandState>(seat);
                }
            }
        }
    }

    /// Sends the start or an end of talking and notes whether it arrived. `false` if there is no panel.
    fn signal_talk(&mut self, action: ChatAction) -> bool {
        let reached = self.signal_chat_panel(action);
        let arrived = reached && !self.chat_panel.full;
        self.chat_panel.talk = match action {
            ChatAction::Talk => Talk::Down(arrived),
            _ if reached && !arrived => Talk::Ending(action),
            _ => Talk::Up,
        };
        reached
    }

    /// Sends what a starting or busy panel has missed of `Super+Ctrl+Space`.
    fn sync_talk(&mut self) {
        match self.chat_panel.talk {
            Talk::Down(false)
                if self.spawns_frozen || self.chat_panel_state() != (false, false) =>
            {
                self.chat_panel.talk = Talk::Up;
            }
            Talk::Down(false) => {
                self.signal_talk(ChatAction::Talk);
            }
            Talk::Ending(how) => {
                self.signal_talk(how);
            }
            Talk::Up | Talk::Down(true) => {}
        }
    }

    /// Starts the panel's process with `args`; it opens by itself unless they say otherwise.
    fn start_chat_panel(&mut self, args: &[&str]) {
        let (blackout, locked) = self.chat_panel_state();
        let runtime_dir = self
            .socket_path
            .parent()
            .unwrap_or_else(|| Path::new("/tmp"));
        let mut cmd = Command::new(&self.chat_panel_program);
        cmd.arg("--chat").args(args);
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
    /// started is still being told the privacy state, or something it was told did not fit into
    /// its queue. For backends that slow their tick down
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
        let talk_owed = matches!(self.chat_panel.talk, Talk::Down(false) | Talk::Ending(_));
        closing || announcing || talk_owed || self.chat_panel.full
    }

    /// Tells the panel when Privacy Blackout or the session lock changed, and takes the
    /// keyboard from one that hangs. Cheap when there is nothing to do; called once per pump.
    pub(super) fn sync_chat_panel(&mut self) {
        self.take_chat_request();
        self.release_overdue_chat_panel();
        self.sync_talk();
        let now = self.chat_panel_state();
        let retrying = self
            .chat_panel
            .announce_until
            .is_some_and(|until| Instant::now() < until);
        if self.chat_panel.told == Some(now) && !retrying && !self.chat_panel.full {
            return;
        }
        if !self.signal_chat_panel(ChatAction::Status) && !retrying {
            // Nobody is listening. A panel started later is told at its start.
            self.chat_panel.full = false;
            self.chat_panel.told = Some(now);
            self.chat_panel.announce_until = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use trellis_proto::TrellisConfig;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// A server, and a panel that only reads when it is asked to.
    struct Rig {
        server: HeadlessWaylandServer,
        panel: UnixDatagram,
        path: std::path::PathBuf,
        dir: std::path::PathBuf,
    }

    impl Drop for Rig {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    impl Rig {
        fn new(label: &str) -> Result<Self, Box<dyn std::error::Error>> {
            let dir =
                std::env::temp_dir().join(format!("trellis-talk-{label}-{}", std::process::id()));
            std::fs::create_dir_all(&dir)?;
            let name = "wayland-talk-0";
            let config = TrellisConfig::default();
            let server = HeadlessWaylandServer::bind_in_dir(&dir, name, config, 640, 480)?;
            let path = socket_path(&dir, name);
            let panel = UnixDatagram::bind(&path)?;
            panel.set_nonblocking(true)?;
            Ok(Self {
                server,
                panel,
                path,
                dir,
            })
        }

        /// The signals in the panel's queue, which is empty afterwards.
        fn read(&self) -> Vec<ChatSignal> {
            let mut signals = Vec::new();
            let mut buffer = [0; 256];
            while let Ok(length) = self.panel.recv(&mut buffer) {
                signals.extend(ChatSignal::parse(buffer.get(..length).unwrap_or_default()));
            }
            signals
        }

        fn actions(&self) -> Vec<ChatAction> {
            self.read().iter().map(|signal| signal.action).collect()
        }

        /// Fills the panel's queue. One sender may run into its own buffer's limit first, so the
        /// queue is full when a new one cannot send anything.
        fn fill(&self) -> std::io::Result<()> {
            loop {
                let other = UnixDatagram::unbound()?;
                other.set_nonblocking(true)?;
                if other.send_to(b"x", &self.path).is_err() {
                    return Ok(());
                }
                while other.send_to(b"x", &self.path).is_ok() {}
            }
        }

        /// Runs `event` while the queue is full, and returns what arrives once it is not.
        fn late(
            &mut self,
            event: impl FnOnce(&mut HeadlessWaylandServer),
        ) -> std::io::Result<Vec<ChatAction>> {
            self.fill()?;
            event(&mut self.server);
            self.server.sync_chat_panel();
            assert!(self.server.chat_panel_needs_ticks(), "it is owed");
            self.read();
            self.server.sync_chat_panel();
            self.server.sync_chat_panel();
            assert!(!self.server.chat_panel_needs_ticks());
            Ok(self.actions())
        }
    }

    #[test]
    fn a_busy_panel_hears_of_the_chord_and_its_end_later() -> TestResult {
        let mut rig = Rig::new("busy")?;
        let heard = rig.late(HeadlessWaylandServer::talk_to_chat_panel)?;
        assert_eq!(heard, [ChatAction::Talk]);
        assert_eq!(
            rig.late(HeadlessWaylandServer::end_talk)?,
            [ChatAction::TalkEnd]
        );

        // Let go before it was heard of: never sent.
        rig.fill()?;
        rig.server.talk_to_chat_panel();
        rig.server.end_talk();
        rig.read();
        rig.server.sync_chat_panel();
        assert_eq!(rig.actions(), [ChatAction::Status]);
        Ok(())
    }

    /// The panel tells a tap from a message by this, so it must not grow while the panel is busy.
    #[test]
    fn a_late_release_says_how_long_the_chord_was_down() -> TestResult {
        let mut rig = Rig::new("held")?;
        rig.server.talk_to_chat_panel();
        // As if the clock had wrapped around meanwhile.
        rig.server.chat_panel.talk_since = rig.server.state.elapsed_ms().wrapping_sub(700);
        rig.read();
        rig.fill()?;
        rig.server.end_talk();
        std::thread::sleep(std::time::Duration::from_millis(400));
        rig.read();
        rig.server.sync_chat_panel();
        let heard = rig.read();
        let [end] = heard[..] else {
            return Err(format!("{heard:?}").into());
        };
        assert_eq!(end.action, ChatAction::TalkEnd);
        assert!(
            end.held_ms.is_some_and(|ms| (700..1_000).contains(&ms)),
            "{end:?}"
        );
        Ok(())
    }

    #[test]
    fn a_held_chord_keeps_asking_for_a_panel() -> TestResult {
        let mut rig = Rig::new("nobody")?;
        rig.server.set_chat_panel_program("/nonexistent/panel");
        std::fs::remove_file(&rig.path)?;
        rig.server.talk_to_chat_panel();
        rig.server.sync_chat_panel();
        assert!(rig.server.chat_panel_needs_ticks());
        rig.server.end_talk();
        assert!(!rig.server.chat_panel_needs_ticks());
        Ok(())
    }

    /// Asks as the bar does.
    fn click(rig: &Rig) -> std::io::Result<std::path::PathBuf> {
        let request = chat_request_path(&rig.dir);
        trellis_proto::runtime_paths::write_private_atomic(&request, b"toggle\n")?;
        Ok(request)
    }

    #[test]
    fn a_click_in_the_bar_is_passed_on_once() -> TestResult {
        let mut rig = Rig::new("click")?;
        rig.server.sync_chat_panel();
        rig.read();
        let request = click(&rig)?;
        rig.server.sync_chat_panel();
        assert_eq!(rig.actions(), [ChatAction::Toggle]);
        assert!(!request.exists());
        rig.server.sync_chat_panel();
        assert_eq!(rig.actions(), []);
        Ok(())
    }

    #[test]
    fn a_click_is_forgotten_when_locked_or_old_or_from_a_stranger() -> TestResult {
        use std::os::unix::fs::PermissionsExt as _;
        let mut rig = Rig::new("no-click")?;
        // Locked.
        rig.server.state.session_locked = true;
        rig.server.sync_chat_panel();
        rig.read();
        let request = click(&rig)?;
        rig.server.sync_chat_panel();
        assert!(!request.exists());
        assert_eq!(rig.actions(), []);
        rig.server.state.session_locked = false;
        rig.server.sync_chat_panel();
        rig.read();
        // Made before this compositor ran.
        click(&rig)?;
        let long_ago = std::time::SystemTime::now()
            .checked_sub(REQUEST_LASTS)
            .ok_or("the clock is at its start")?;
        std::fs::File::options()
            .write(true)
            .open(&request)?
            .set_modified(long_ago)?;
        rig.server.sync_chat_panel();
        assert!(!request.exists());
        assert_eq!(rig.actions(), []);
        // In a folder where others may write.
        click(&rig)?;
        let shared = request.parent().ok_or("no folder")?;
        std::fs::set_permissions(shared, std::fs::Permissions::from_mode(0o777))?;
        rig.server.sync_chat_panel();
        assert_eq!(rig.actions(), []);
        Ok(())
    }

    #[test]
    fn only_letting_go_is_an_end_to_send() -> TestResult {
        let mut rig = Rig::new("cut")?;
        rig.server.sync_chat_panel();
        rig.read();
        // The panel may listen because of its own key, so it is told without the chord, too.
        rig.server.talk_loses_input();
        rig.server.talk_meets_power_menu();
        assert_eq!(rig.actions(), [ChatAction::TalkDrop, ChatAction::TalkKeep]);
        // The release that follows a cut says nothing.
        rig.server.talk_to_chat_panel();
        rig.server.talk_loses_input();
        rig.server.end_talk();
        assert_eq!(rig.actions(), [ChatAction::Talk, ChatAction::TalkDrop]);
        // Lost, it is repeated, and nothing weaker takes its place.
        let heard = rig.late(|server| {
            server.talk_loses_input();
            server.talk_meets_power_menu();
        })?;
        assert_eq!(heard, [ChatAction::TalkDrop]);
        Ok(())
    }

    #[test]
    fn a_blackout_that_a_busy_panel_missed_is_told_again() -> TestResult {
        let mut rig = Rig::new("notice")?;
        rig.server.sync_chat_panel();
        rig.read();
        rig.fill()?;
        rig.server
            .state
            .core
            .privacy_gate_mut()
            .toggle_user_hotkey();
        rig.server.sync_chat_panel();
        assert!(rig.server.chat_panel_needs_ticks());
        rig.read();
        rig.server.sync_chat_panel();
        let heard = rig.read();
        assert!(
            heard.iter().any(|signal| signal.blackout == Some(true)),
            "{heard:?}"
        );
        assert!(!rig.server.chat_panel_needs_ticks());
        Ok(())
    }
}
