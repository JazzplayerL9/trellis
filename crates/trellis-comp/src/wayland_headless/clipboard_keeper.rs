//! Who may read every copy: the clipboard keeper, and nobody else.
//!
//! Without help, what was copied is gone when its program closes: data goes from program to
//! program and the compositor keeps none. The keeper (`trellis-clip`, a process of its own)
//! reads each copy and offers it again once its program is gone. For that it needs what no
//! ordinary program gets: every copy, without having the keyboard. This module is the
//! decision who gets that.
//!
//! # Rules
//! - The standard protocol `ext-data-control-v1` is served, for the clipboard only (not the
//!   primary selection, which changes with every selected word).
//! - Its global is visible only to a client accepted on the keeper's own socket
//!   (`$XDG_RUNTIME_DIR/trellis-clip-<display>`, mode `0600`, see
//!   [`trellis_proto::clipboard`]). The decision is made when the connection is accepted and
//!   never changes, as for screen capture; it does not go by a name or a path of a program.
//! - **One keeper at a time.** While one connection on that socket lives, every further one is
//!   closed at once. With the keeper running, no other program gets in this way.
//! - What the keeper offers after a program closed is not a copy by the user: it does not lift
//!   the mask that Privacy Blackout leaves on the clipboard ([`is_a_programs_copy`]).
//! - **A copy whose program is gone is gone at once.** Smithay notices a dead owner only at
//!   the next change of focus; until then the clipboard would offer what nobody can deliver,
//!   and the keeper would not hear that it should take over. So after a client disconnected,
//!   the clipboard is looked at again ([`HeadlessWaylandServer::drop_copies_of_closed_programs`]).
//!   Not covered: a program that destroys its copy and keeps running; that is seen at the
//!   next change of focus, as before.
//! - Clients on the normal socket, the capture socket and `XWayland` never see the global, so
//!   `wl-paste --watch`, a Flatpak program or an AI tool cannot follow the clipboard.
//!
//! # What this does not protect against
//! The socket separates users and sandboxes, not programs: a program of the same user outside
//! a sandbox can connect to it **while no keeper is running** (before it starts, or between a
//! crash and the restart) and is then the keeper. Such a program could also read the keeper's
//! memory or replace its file, so the socket is not the weakest point; it is still the first
//! thing a review should look at. Sandboxed programs (Flatpak, the AI's helpers) reach only
//! the normal socket.
//!
//! # Research (Rule #5; see `ATTRIBUTION.md`), read 2026-12-30
//! - **Smithay** 0.7 (MIT, `wayland/selection/ext_data_control`): the global takes a filter
//!   per client, checked when a client lists or binds globals; its devices get every selection
//!   without focus. Used as it is.
//! - **`KWin`** (GPL, behaviour only) offers data control to every client outside a sandbox;
//!   Klipper is one of them. **sway**/wlroots and **niri** do the same, which is why
//!   `wl-paste --watch` and `cliphist` work there, and any other program can watch too.
//!   Trellis is stricter on purpose: its own keeper only, on the model of its capture socket.
//! - **ext-data-control-v1** (MIT, wayland-protocols) says nothing about who may bind it;
//!   that is left to the compositor.

use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use smithay::delegate_ext_data_control;
use smithay::reexports::wayland_server::Resource as _;
use smithay::reexports::wayland_server::{Client, DisplayHandle};
use smithay::wayland::selection::SelectionSource;
use smithay::wayland::selection::data_device::set_data_device_focus;
use smithay::wayland::selection::ext_data_control::DataControlHandler;
pub(super) use smithay::wayland::selection::ext_data_control::DataControlState;
use tracing::{info, warn};

use super::{HeadlessError, HeadlessWaylandServer, HeadlessWaylandState, TrellisClientData};

/// How many clients have disconnected, on any server of this process. A server compares it
/// with what it saw last ([`KeeperListener::gone_seen`]).
static CLIENTS_GONE: AtomicU64 = AtomicU64::new(0);

/// A client disconnected: the owner of the clipboard may be gone.
pub(super) fn note_client_gone() {
    CLIENTS_GONE.fetch_add(1, Ordering::SeqCst);
}

/// The keeper's socket and whether a keeper is connected to it.
#[derive(Debug)]
pub(super) struct KeeperListener {
    listener: UnixListener,
    path: PathBuf,
    /// `true` from accepting a keeper until its connection ends.
    connected: Arc<AtomicBool>,
    /// The value of [`CLIENTS_GONE`] when the clipboard was last looked at.
    gone_seen: AtomicU64,
}

impl KeeperListener {
    /// Where the socket is.
    pub(super) fn path(&self) -> &Path {
        &self.path
    }

    /// The listening socket, for waiting on.
    pub(super) const fn listener(&self) -> &UnixListener {
        &self.listener
    }
}

/// Whether `client` is the clipboard keeper: accepted on its socket, nothing else.
fn client_is_keeper(client: &Client) -> bool {
    client
        .get_data::<TrellisClientData>()
        .is_some_and(|data| data.clipboard_keeper.is_some())
}

/// Makes the data-control global, hidden from every client but the keeper.
pub(super) fn new_data_control_state(display: &DisplayHandle) -> DataControlState {
    DataControlState::new::<HeadlessWaylandState, _>(display, None, client_is_keeper)
}

/// Whether `source` was set by an ordinary program through `wl_data_device`: a copy by the
/// user, as opposed to the keeper's offer of what a closed program had copied.
///
/// Smithay 0.7 keeps the kind of a source private, so this reads it from the `Debug` output
/// (`SelectionSourceProvider::DataDevice`). Should a later Smithay change that text, no copy
/// counts as the user's any more: the mask then stays on, which is the safe side, and the test
/// `the_keepers_offer_does_not_lift_the_mask_of_privacy_blackout` fails.
pub(super) fn is_a_programs_copy(source: &SelectionSource) -> bool {
    names_a_data_device(&format!("{source:?}"))
}

/// The text part of [`is_a_programs_copy`].
fn names_a_data_device(debug: &str) -> bool {
    debug.starts_with("SelectionSource { provider: DataDevice(")
}

impl DataControlHandler for HeadlessWaylandState {
    fn data_control_state(&self) -> &DataControlState {
        &self.data_control_state
    }
}
delegate_ext_data_control!(HeadlessWaylandState);

impl HeadlessWaylandServer {
    /// Binds the clipboard keeper's socket next to the Wayland socket (named by
    /// [`trellis_proto::clipboard::clip_socket_name`], mode `0600`) and returns its path.
    ///
    /// Only the client that connects through it, one at a time, can read every copy; see the
    /// module docs of `clipboard_keeper` for what that does and does not protect. Calling it
    /// again returns the existing path. A stale file at the path is replaced. The directory
    /// should be private (`0700`).
    ///
    /// # Errors
    /// Returns [`HeadlessError::Io`] if the path cannot be derived or the socket cannot be
    /// bound.
    pub fn enable_clipboard_socket(&mut self) -> Result<PathBuf, HeadlessError> {
        use std::os::unix::fs::PermissionsExt as _;
        if let Some(keeper) = &self.clipboard_listener {
            return Ok(keeper.path.clone());
        }
        let dir = self.socket_path.parent().unwrap_or_else(|| Path::new("."));
        let path = trellis_proto::clipboard::clip_socket_path(dir, &self.socket_name).ok_or_else(
            || {
                HeadlessError::Io(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "no clipboard socket name for this Wayland display",
                ))
            },
        )?;
        if path.exists() {
            std::fs::remove_file(&path)?;
        }
        let listener = UnixListener::bind(&path)?;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
        listener.set_nonblocking(true)?;
        info!(socket = %path.display(), "serving the clipboard to its keeper");
        self.clipboard_listener = Some(KeeperListener {
            listener,
            path: path.clone(),
            connected: Arc::new(AtomicBool::new(false)),
            gone_seen: AtomicU64::new(CLIENTS_GONE.load(Ordering::SeqCst)),
        });
        Ok(path)
    }

    /// Whether a clipboard keeper is connected now.
    #[must_use]
    pub fn clipboard_keeper_connected(&self) -> bool {
        self.clipboard_listener
            .as_ref()
            .is_some_and(|keeper| keeper.connected.load(Ordering::SeqCst))
    }

    /// After a client disconnected: if it owned the clipboard, the clipboard is empty from now
    /// on and everybody is told, the keeper first of all. Does nothing without the keeper's
    /// socket, where nobody could take over.
    ///
    /// Smithay looks for a dead owner only when the focus of the selection changes, so the
    /// focus is taken away and given back: with a dead owner the first step clears the
    /// selection and tells every device; with a living one the client with the keyboard is
    /// offered the same copy once more, which is harmless.
    pub(super) fn drop_copies_of_closed_programs(&self) {
        let Some(keeper) = &self.clipboard_listener else {
            return;
        };
        let gone = CLIENTS_GONE.load(Ordering::SeqCst);
        if keeper.gone_seen.swap(gone, Ordering::SeqCst) == gone {
            return;
        }
        let state = &self.state;
        let focused = state
            .keyboard
            .current_focus()
            .and_then(|focus| state.display_handle.get_client(focus.surface().id()).ok());
        set_data_device_focus(&state.display_handle, &state.seat, None);
        set_data_device_focus(&state.display_handle, &state.seat, focused);
    }

    /// Accepts what waits on the keeper's socket: the first connection becomes the keeper,
    /// every other one is closed while that one lives.
    pub(super) fn accept_clipboard_keeper(&self) -> Result<(), HeadlessError> {
        let Some(keeper) = &self.clipboard_listener else {
            return Ok(());
        };
        loop {
            match keeper.listener.accept() {
                Ok((stream, _)) => {
                    if keeper.connected.swap(true, Ordering::SeqCst) {
                        warn!("a second clipboard keeper was turned away");
                        drop(stream);
                        continue;
                    }
                    let data = TrellisClientData {
                        clipboard_keeper: Some(Arc::clone(&keeper.connected)),
                        ..TrellisClientData::default()
                    };
                    if let Err(err) = self.display.handle().insert_client(stream, Arc::new(data)) {
                        keeper.connected.store(false, Ordering::SeqCst);
                        return Err(HeadlessError::Io(err));
                    }
                }
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => return Ok(()),
                Err(err) => return Err(HeadlessError::Io(err)),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_source_known_to_be_a_programs_lifts_the_mask() {
        assert!(names_a_data_device(
            "SelectionSource { provider: DataDevice(WlDataSource { id: 1 }) }"
        ));
        for other in [
            "SelectionSource { provider: ExtDataControl(ExtDataControlSourceV1 { id: 1 }) }",
            "SelectionSource { provider: WlrDataControl(x) }",
            // A later Smithay with other names: unknown is not the user's copy.
            "SelectionSource { provider: ExtDataCtl(x) }",
            "SelectionSource { provider: ExtDataControl(DataDevice(x)) }",
            "SelectionSource",
            "",
        ] {
            assert!(!names_a_data_device(other), "{other}");
        }
    }
}
