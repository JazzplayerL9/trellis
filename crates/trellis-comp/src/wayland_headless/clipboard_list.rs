//! The compositor's side of the clipboard list (`trellis-shell --clipboard`, `Super+V`).
//!
//! The compositor opens and closes the list and says "one step on" for the shortcut. It never
//! learns what is in it: the list goes from the keeper (`trellis-clip`) to the window over a
//! socket pair that is made here, given away and closed here.
//!
//! # What the keys do
//! - **One tap** opens the list, with the entry before the current one marked, and it stays
//!   open when `Super` is let go: arrows, `Enter`, typing and the pointer work in the window.
//!   `Super+V` again goes one entry on.
//! - **More taps while `Super` is held** walk on, and letting go takes the entry reached, as in
//!   `Super+Tab`. That works before the window is on screen: the keeper counts, not the window.
//! - `Super+Shift+V` goes the other way, first to the oldest.
//! - `Escape` closes the list, also with `Super` held. Any other shortcut closes it and runs.
//! - Until the window has the keyboard, `Enter` and the up and down arrows do here what they do
//!   in it, and other plain keys do nothing, so that a fast `Super+V`, `Enter` does not end up
//!   in the program below.
//!
//! # Rules
//! - Never on the lock screen, on a dark screen, over the power menu or in Privacy Blackout; it
//!   closes for each of them, and nothing is taken.
//! - The program is the `trellis-shell` next to this compositor's own, not one from `PATH`, and
//!   its environment holds only what it needs: it is trusted with a line of every copy.
//! - It gets its Wayland connection as it is started, one end of a socket pair, and is not told
//!   where the compositor's socket is: whoever put another socket in that place would see the
//!   list and could press its keys. Without that connection no list is opened.
//! - The window is known by that connection ([`TrellisClientData`]), never by the namespace of
//!   its surface, which any program can use.
//! - It is not in screenshots, screen sharing or what the AI sees
//!   ([`HeadlessWaylandState::capture_scene`]).
//! - Without a keeper, or with `[clipboard] enabled = false`, it opens with a sentence that
//!   says so and nothing else.
//!
//! # Research (Rule #0; see `ATTRIBUTION.md`), upstream source read 2026-12-30
//! **Klipper** (plasma-workspace `139ed4b`, GPL, behaviour only): `Meta+V` opens the list at
//! the pointer and it closes when it loses the keyboard; two more actions without default keys
//! step through the history and show a small notice with the entry reached, which is the
//! clipboard at once. Trellis has both on one key, and the clipboard changes only when `Super`
//! is let go. Neither pastes by itself.

use std::io::ErrorKind;
use std::os::fd::{AsFd as _, OwnedFd};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use smithay::reexports::wayland_server::Resource as _;
use smithay::wayland::compositor::with_states;
use smithay::wayland::shell::wlr_layer::LayerSurface;
use tracing::{debug, info, warn};
use trellis_proto::clipboard::ListOrder;

use super::selection_policy::{AFTER_SHORTCUT, AFTER_WINDOW, Choice};
use super::{CapturedShmBuffer, HeadlessWaylandServer, HeadlessWaylandState, TrellisClientData};
use crate::actions::{KeyModifiers, KeySymbol};
use crate::hold_gesture::Tap;

/// How long a new window may take to appear.
const APPEAR_LIMIT: Duration = Duration::from_secs(5);

/// What the window inherits of the compositor's environment, besides where the session is.
const PASSED_ON: [&str; 12] = [
    "HOME",
    "LANG",
    "LANGUAGE",
    "LC_ALL",
    "LC_CTYPE",
    "LC_MESSAGES",
    "XDG_CACHE_HOME",
    "XDG_CONFIG_HOME",
    "XDG_CONFIG_DIRS",
    "XDG_DATA_HOME",
    "XDG_DATA_DIRS",
    "XDG_STATE_HOME",
];

/// Where the window finds programs (`fc-match`, which chooses its fonts): not in a folder that
/// other programs of the user can write to.
const PATH: &str = "/usr/bin:/bin";

/// The descriptor on which the window finds its Wayland connection: its standard output, as a
/// child gets that without any other child ever being able to.
const WINDOWS_CONNECTION: &str = "1";

/// Marks a surface of the window with the list. It stays on the surface when the connection
/// is gone, so that a window that has just ended is still left out of captures.
struct OfTheList;

/// Marks `surface`, a new one, if it is of the window that was started for the list.
pub(super) fn record_surface(surface: &LayerSurface) {
    let client = surface.wl_surface().client();
    let of_the_list = client.is_some_and(|client| {
        client
            .get_data::<TrellisClientData>()
            .is_some_and(|data| data.clipboard_list)
    });
    if of_the_list {
        with_states(surface.wl_surface(), |states| {
            states.data_map.insert_if_missing_threadsafe(|| OfTheList);
        });
    }
}

/// Whether `surface` is of the window that was started for the list.
pub(super) fn is_the_list(surface: &LayerSurface) -> bool {
    with_states(surface.wl_surface(), |states| {
        states.data_map.get::<OfTheList>().is_some()
    })
}

/// The window on screen, or on its way there.
#[derive(Debug)]
struct RunningList {
    child: Child,
    started: Instant,
    /// Its surface was seen on screen.
    appeared: bool,
    /// The keeper shows the list in it; otherwise it only says why there is none.
    served: bool,
    /// The shortcut was tapped again while held: letting go takes the entry.
    walking: bool,
}

/// Everything the compositor remembers about the list.
#[derive(Debug, Default)]
pub(super) struct ClipboardListLink {
    /// Overrides the program next to this one (tests).
    program: Option<PathBuf>,
    open: Option<RunningList>,
}

impl HeadlessWaylandState {
    /// Whether the window with the list has the keyboard.
    fn clipboard_list_has_keyboard(&self) -> bool {
        let Some(focus) = self.keyboard.current_focus() else {
            return false;
        };
        self.layer_surfaces
            .iter()
            .any(|surface| surface.wl_surface() == focus.surface() && is_the_list(surface))
    }
}

impl HeadlessWaylandServer {
    /// Overrides the program started for the clipboard list (default: the `trellis-shell` next
    /// to the running program). Tests use it to run the binary under test.
    pub fn set_clipboard_list_program(&mut self, program: impl Into<PathBuf>) {
        self.clipboard_list.program = Some(program.into());
    }

    /// Whether the clipboard list is open or opening.
    #[must_use]
    pub const fn clipboard_list_open(&self) -> bool {
        self.clipboard_list.open.is_some()
    }

    /// What the clipboard list last drew; `None` while it is not on screen. For tests: no
    /// protocol hands it out.
    #[must_use]
    pub fn clipboard_list_buffer(&self) -> Option<&CapturedShmBuffer> {
        self.state
            .layer_surfaces
            .iter()
            .filter(|surface| is_the_list(surface))
            .find_map(|surface| self.state.shm_buffers.get(&surface.wl_surface().id()))
    }

    /// `Super+V` or `Super+Shift+V` was pressed.
    pub(super) fn clipboard_list_tap(&mut self, older: bool) {
        // Shift only says which way, so it is not part of what is held.
        let tap = self
            .state
            .hold
            .tap(KeyModifiers::SUPER, KeySymbol::Letter('v'));
        if tap == Tap::Repeat {
            return;
        }
        // It may have closed itself a moment ago.
        self.reap_clipboard_list();
        if self.clipboard_list.open.is_none() {
            self.open_clipboard_list();
        } else if tap == Tap::Further
            && let Some(open) = &mut self.clipboard_list.open
        {
            open.walking = true;
        }
        self.step_clipboard_list(older);
    }

    fn step_clipboard_list(&self, older: bool) {
        self.tell_clipboard_list(if older {
            ListOrder::Older
        } else {
            ListOrder::Newer
        });
    }

    /// Passes `order` on to the keeper, if it serves the list.
    fn tell_clipboard_list(&self, order: ListOrder) {
        if !self.clipboard_list.open.as_ref().is_some_and(|l| l.served) {
            return;
        }
        if let Some(keeper) = &self.state.keeper
            && let Err(err) = keeper.send_list(order, None)
        {
            warn!(error = %err, "the clipboard keeper did not take an order for the list");
        }
    }

    const fn clipboard_list_must_not_show(&self) -> bool {
        self.state.is_session_locked()
            || self.state.screens_dark()
            || self.spawns_frozen
            || self.power_menu_open()
            || self.state.core.privacy_gate().state().active
    }

    fn open_clipboard_list(&mut self) {
        if self.clipboard_list_must_not_show() {
            return;
        }
        // The end of a pause is told once per pump, and a paused keeper opens no list.
        self.state.tell_keeper(false);
        let instead = if !self.state.core.config().clipboard.enabled {
            Some("The clipboard list is switched off ([clipboard] enabled = false).")
        } else if !self.clipboard_keeper_connected() {
            Some("The clipboard keeper (trellis-clip) is not running, so nothing is kept.")
        } else {
            None
        };
        match self.start_clipboard_list(instead) {
            Ok(child) => {
                info!(pid = child.id(), "opened the clipboard list");
                self.clipboard_list.open = Some(RunningList {
                    child,
                    started: Instant::now(),
                    appeared: false,
                    served: instead.is_none(),
                    walking: false,
                });
                if instead.is_none() {
                    self.choice_in_the_list(Choice::Open);
                }
            }
            Err(err) => warn!(error = %err, "could not show the clipboard list"),
        }
    }

    const fn choice_in_the_list(&mut self, choice: Choice) {
        if let Some(keeper) = &mut self.state.keeper {
            keeper.choice = choice;
        }
    }

    fn start_clipboard_list(&self, instead: Option<&str>) -> std::io::Result<Child> {
        let program = match &self.clipboard_list.program {
            Some(program) => program.clone(),
            None => std::env::current_exe()?.with_file_name("trellis-shell"),
        };
        if !program.is_absolute() {
            return Err(ErrorKind::InvalidInput.into());
        }
        let (x, y) = self.state.pointer_position();
        let (ours, windows) = UnixStream::pair()?;
        let data = TrellisClientData {
            clipboard_list: true,
            ..TrellisClientData::default()
        };
        let _ = self.display.handle().insert_client(ours, Arc::new(data))?;
        let mut command = Command::new(program);
        command
            .arg("--clipboard")
            .arg(format!(
                "--at={},{}",
                x.max(0.0).floor(),
                y.max(0.0).floor()
            ))
            .env_clear()
            .envs(
                PASSED_ON
                    .iter()
                    .filter_map(|name| Some((name, std::env::var_os(name)?))),
            )
            .env("PATH", PATH)
            .env("WAYLAND_SOCKET", WINDOWS_CONNECTION)
            .env("XDG_RUNTIME_DIR", self.session_runtime_dir())
            .env("XDG_SESSION_TYPE", "wayland")
            .stdout(OwnedFd::from(windows))
            .stderr(Stdio::null());
        if let Some(sentence) = instead {
            return command
                .arg(format!("--say={sentence}"))
                .stdin(Stdio::null())
                .spawn();
        }
        // Both ends are close-on-exec: the window gets one as its standard input, the keeper
        // the other over its channel, and none is left here or in any other child.
        let (windows, keepers) = UnixStream::pair()?;
        let mut child = command.stdin(OwnedFd::from(windows)).spawn()?;
        let sent = self
            .state
            .keeper
            .as_ref()
            .ok_or_else(|| std::io::Error::from(ErrorKind::NotConnected))
            .and_then(|keeper| keeper.send_list(ListOrder::Open, Some(keepers.as_fd())));
        if let Err(err) = sent {
            let _ = child.kill();
            let _ = child.wait();
            return Err(err);
        }
        Ok(child)
    }

    /// Forgets a window that has ended. What was chosen in it may still be on its way.
    fn reap_clipboard_list(&mut self) {
        let ended = |list: &mut RunningList| !matches!(list.child.try_wait(), Ok(None));
        if self.clipboard_list.open.as_mut().is_some_and(ended) {
            self.clipboard_list.open = None;
            self.choice_in_the_list(Choice::Until(Instant::now() + AFTER_WINDOW));
        }
    }

    /// Ends the window, if there is one, and says `last` to the keeper.
    fn end_clipboard_list(&mut self, last: ListOrder, choice: Choice) {
        if self.clipboard_list.open.is_none() {
            return;
        }
        self.tell_clipboard_list(last);
        self.choice_in_the_list(choice);
        if let Some(mut list) = self.clipboard_list.open.take() {
            let _ = list.child.kill();
            self.spawned_children.push(list.child);
        }
    }

    /// Closes the list; nothing is taken.
    pub(super) fn close_clipboard_list(&mut self) {
        self.end_clipboard_list(ListOrder::Close, Choice::None);
    }

    /// The entry reached becomes the clipboard, and the list closes.
    fn take_from_clipboard_list(&mut self) {
        let until = Instant::now() + AFTER_SHORTCUT;
        self.end_clipboard_list(ListOrder::Take, Choice::Until(until));
    }

    /// Ends a walk whose modifier has been let go, by taking the entry; closes a list that may
    /// not be there. Called before each key and once per pump.
    pub(super) fn settle_clipboard_list(&mut self) {
        let Some(open) = &self.clipboard_list.open else {
            return;
        };
        let walked = open.walking && !self.state.hold.is_held();
        if self.clipboard_list_must_not_show() {
            self.close_clipboard_list();
        } else if walked {
            debug!("an entry was chosen with the shortcut");
            self.take_from_clipboard_list();
        }
    }

    /// A key that is the list's while it is open: `true` if it is used up. See the module docs.
    pub(super) fn clipboard_list_takes_key(&mut self, mods: KeyModifiers, key: KeySymbol) -> bool {
        self.settle_clipboard_list();
        self.reap_clipboard_list();
        if self.clipboard_list.open.is_none() {
            return false;
        }
        if key == KeySymbol::Escape {
            self.close_clipboard_list();
            return true;
        }
        let plain = !mods.super_key() && !mods.ctrl() && !mods.alt();
        if !plain || self.state.clipboard_list_has_keyboard() {
            return false;
        }
        match key {
            KeySymbol::Return => self.take_from_clipboard_list(),
            KeySymbol::Up => self.step_clipboard_list(false),
            KeySymbol::Down => self.step_clipboard_list(true),
            _ => {}
        }
        true
    }

    /// Closes the window when it may not stay or does not appear; called once per pump.
    pub(super) fn sync_clipboard_list(&mut self) {
        self.reap_clipboard_list();
        self.settle_clipboard_list();
        let on_screen = self.clipboard_list_buffer().is_some();
        let Some(open) = &mut self.clipboard_list.open else {
            return;
        };
        open.appeared |= on_screen;
        if !open.appeared && open.started.elapsed() >= APPEAR_LIMIT {
            warn!("ending a clipboard list that does not appear");
            self.close_clipboard_list();
        }
    }
}
