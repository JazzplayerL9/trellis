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
//! - Its global is visible only to a connection the compositor itself made and sent to the
//!   keeper over the private channel it shares with the keeper's process
//!   ([`crate::clipboard_process`]). There is no socket to connect to, so no other program can
//!   become the keeper: not before it starts, not after it crashed, not during a reload.
//! - **One keeper.** A new connection is made only when the last one has ended.
//! - What the keeper offers after a program closed is not a copy by the user: it does not lift
//!   the mask that Privacy Blackout leaves on the clipboard ([`is_a_programs_copy`]).
//! - **Locked:** what the keeper kept is dropped, and the clipboard is empty if the keeper was
//!   its owner. While the session is locked and during Privacy Blackout it reads nothing.
//! - **Cleared on purpose stays cleared.** A program that sets an empty selection
//!   (`wl-copy --clear`, a password manager after its time is up) means it, one that is gone
//!   does not; only the compositor can tell, and tells the keeper. Not covered: X11 programs,
//!   where Smithay reports both the same way: a clear by one of them is undone, and the kept
//!   copy comes back.
//! - All of this goes over the channel ([`KeeperOrder`]), and before the change of the
//!   clipboard it is about, so the keeper never acts on that first.
//! - **A copy whose program is gone is gone at once.** Smithay notices a dead owner only at
//!   the next change of focus; until then the clipboard would offer what nobody can deliver,
//!   and the keeper would not hear that it should take over. So after a client disconnected,
//!   the clipboard is looked at again ([`HeadlessWaylandServer::drop_copies_of_closed_programs`]).
//!   Not covered: a program that destroys its copy and keeps running; that is seen at the
//!   next change of focus, as before.
//! - Clients on the normal socket, the capture socket and `XWayland` never see the global, so
//!   `wl-paste --watch`, a Flatpak program or an AI tool cannot follow the clipboard.
//!
//! # Known gaps
//! - **A copy in the instant of the take-over is lost.** If a program copies after another one
//!   closed and before the keeper's offer has arrived, that offer replaces the new copy with the
//!   kept one. Nothing leaks: the keeper offers only what was the current copy a moment before.
//!   To be solved before the list of earlier copies comes.
//! - A keeper started again after a blackout reads what the clipboard holds then, also if it
//!   was copied during the blackout.
//!
//! What a program of the same user could still do is in the docs of
//! [`crate::clipboard_process`].
//!
//! # Research (Rule #5; see `ATTRIBUTION.md`), read 2026-12-30
//! - **Smithay** 0.7 (MIT, `wayland/selection/ext_data_control`): the global takes a filter
//!   per client, checked when a client lists or binds globals; its devices get every selection
//!   without focus. Used as it is.
//! - **`KWin`** (GPL, behaviour only) offers data control to every client outside a sandbox;
//!   Klipper is one of them. **sway**/wlroots and **niri** do the same, which is why
//!   `wl-paste --watch` and `cliphist` work there, and any other program can watch too.
//!   Trellis is stricter on purpose: its own keeper only.
//! - **ext-data-control-v1** (MIT, wayland-protocols) says nothing about who may bind it;
//!   that is left to the compositor.

use std::io::IoSlice;
use std::mem::MaybeUninit;
use std::os::fd::{AsFd as _, BorrowedFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use rustix::net::{SendAncillaryBuffer, SendAncillaryMessage, SendFlags, sendmsg};
use smithay::delegate_ext_data_control;
use smithay::reexports::wayland_server::Resource as _;
use smithay::reexports::wayland_server::{Client, DisplayHandle};
use smithay::wayland::selection::data_device::{
    clear_data_device_selection, set_data_device_focus,
};
use smithay::wayland::selection::ext_data_control::DataControlHandler;
pub(super) use smithay::wayland::selection::ext_data_control::DataControlState;
use smithay::wayland::selection::{SelectionSource, SelectionTarget};
use tracing::{debug, warn};
use trellis_proto::clipboard::KeeperOrder;

use super::{HeadlessWaylandServer, HeadlessWaylandState, TrellisClientData};

/// How many clients have disconnected, on any server of this process. A server compares it
/// with what it saw last ([`KeeperLink::gone_seen`]).
static CLIENTS_GONE: AtomicU64 = AtomicU64::new(0);

/// A client disconnected: the owner of the clipboard may be gone.
pub(super) fn note_client_gone() {
    CLIENTS_GONE.fetch_add(1, Ordering::SeqCst);
}

/// The Wayland connection made for the keeper, as the server and the client's own data see it.
#[derive(Debug)]
pub(super) struct Connection {
    /// `true` until the connection ends.
    alive: AtomicBool,
    /// Whether the keeper has taken it up and asked for the globals.
    in_use: AtomicBool,
}

impl Connection {
    /// The keeper's connection ended.
    pub(super) fn ended(&self) {
        self.alive.store(false, Ordering::SeqCst);
    }
}

/// The compositor's end of the channel to the keeper, and the connection made last.
#[derive(Debug)]
pub(super) struct KeeperLink {
    channel: OwnedFd,
    connection: Option<Arc<Connection>>,
    /// The value of [`CLIENTS_GONE`] when the clipboard was last looked at.
    gone_seen: u64,
    /// Whether the clipboard holds the keeper's offer.
    pub(super) owns_clipboard: bool,
    /// Whether the session was locked when last looked at.
    locked: bool,
    /// What the keeper was told last; `forget` is an order that could not be sent yet.
    told: KeeperOrder,
}

impl KeeperLink {
    /// The order for the state of the session now, and whether it was locked just now.
    const fn order(&mut self, locked: bool, blackout: bool, cleared: bool) -> (KeeperOrder, bool) {
        let just_locked = locked && !self.locked;
        self.locked = locked;
        let order = KeeperOrder {
            paused: locked || blackout,
            forget: self.told.forget || cleared || just_locked,
        };
        (order, just_locked)
    }

    /// Sends `order` if it says anything new. What cannot be sent is kept for the next time.
    fn tell(&mut self, order: KeeperOrder) {
        if order == self.told && !order.forget {
            return;
        }
        match self.send(order, None) {
            Ok(()) => {
                self.told = KeeperOrder {
                    forget: false,
                    ..order
                };
            }
            Err(err) => {
                self.told.forget = order.forget;
                debug!(error = %err, "the clipboard keeper did not take an order yet");
            }
        }
    }

    /// The connection, while it lives.
    fn living(&self) -> Option<&Connection> {
        self.connection
            .as_deref()
            .filter(|connection| connection.alive.load(Ordering::SeqCst))
    }

    /// Sends `order`, and with it `connection` if there is a new one. Never blocks.
    fn send(&self, order: KeeperOrder, connection: Option<BorrowedFd<'_>>) -> std::io::Result<()> {
        let message = order.to_bytes();
        let fds: Vec<BorrowedFd<'_>> = connection.into_iter().collect();
        let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
        let mut control = SendAncillaryBuffer::new(&mut space);
        if !fds.is_empty() && !control.push(SendAncillaryMessage::ScmRights(&fds)) {
            return Err(std::io::ErrorKind::InvalidInput.into());
        }
        sendmsg(
            &self.channel,
            &[IoSlice::new(&message)],
            &mut control,
            SendFlags::DONTWAIT | SendFlags::NOSIGNAL,
        )?;
        Ok(())
    }
}

/// Whether `client` is the clipboard keeper: the connection made for it, nothing else. Asked
/// when a client lists or binds globals, so the keeper has taken the connection up then.
fn client_is_keeper(client: &Client) -> bool {
    client
        .get_data::<TrellisClientData>()
        .and_then(|data| data.clipboard_keeper.as_ref())
        .inspect(|connection| connection.in_use.store(true, Ordering::SeqCst))
        .is_some()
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

impl HeadlessWaylandState {
    /// Tells the keeper what changed: whether it may read, and whether to drop what it kept.
    /// `cleared` says that a program has just emptied the clipboard on purpose. Cheap when
    /// there is nothing to tell.
    ///
    /// Call it before anything about the change is sent to clients.
    pub(super) fn tell_keeper(&mut self, cleared: bool) {
        let locked = self.session_locked;
        let blackout = self.core.privacy_gate().state().active;
        let Some(link) = &mut self.keeper else {
            return;
        };
        let (order, just_locked) = link.order(locked, blackout, cleared);
        link.tell(order);
        if just_locked && std::mem::take(&mut link.owns_clipboard) {
            clear_data_device_selection(&self.display_handle, &self.seat);
            if let Some(xwm) = &mut self.xwm
                && let Err(err) = xwm.new_selection(SelectionTarget::Clipboard, None)
            {
                debug!(error = %err, "X11 programs were not told of the empty clipboard");
            }
        }
    }
}

impl HeadlessWaylandServer {
    /// Serves the clipboard to the keeper at the other end of `channel`
    /// ([`crate::clipboard_process::keeper_channel`]): it alone can read every copy. A
    /// connection is made and sent to it now, and again whenever the last one ended, so a
    /// keeper that was started again gets one too.
    ///
    /// Whoever holds the other end is trusted; keep it from every other program.
    pub fn enable_clipboard_keeper(&mut self, channel: OwnedFd) {
        self.state.keeper = Some(KeeperLink {
            channel,
            connection: None,
            gone_seen: CLIENTS_GONE.load(Ordering::SeqCst),
            owns_clipboard: false,
            locked: false,
            told: KeeperOrder::default(),
        });
        self.connect_clipboard_keeper();
        self.state.tell_keeper(false);
    }

    /// Whether a clipboard keeper is at work now: it took up its connection, which lives.
    #[must_use]
    pub fn clipboard_keeper_connected(&self) -> bool {
        self.state
            .keeper
            .as_ref()
            .and_then(KeeperLink::living)
            .is_some_and(|connection| connection.in_use.load(Ordering::SeqCst))
    }

    /// Makes a connection for the keeper if it has none and sends it. One that waits in the
    /// channel for a keeper not started yet counts, so there is never more than one.
    pub(super) fn connect_clipboard_keeper(&mut self) {
        let mut display = self.display.handle();
        let Some(link) = &mut self.state.keeper else {
            return;
        };
        if link.living().is_some() {
            return;
        }
        let connection = Arc::new(Connection {
            alive: AtomicBool::new(true),
            in_use: AtomicBool::new(false),
        });
        let made = UnixStream::pair().and_then(|(ours, theirs)| {
            link.send(link.told, Some(theirs.as_fd()))?;
            let data = TrellisClientData {
                clipboard_keeper: Some(Arc::clone(&connection)),
                ..TrellisClientData::default()
            };
            display.insert_client(ours, Arc::new(data))
        });
        match made {
            Ok(_) => {
                link.connection = Some(connection);
                link.told.forget = false;
                link.owns_clipboard = false;
            }
            // The channel is full: nobody has taken up earlier connections for long.
            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                debug!("the clipboard keeper's channel is full");
            }
            Err(err) => {
                warn!(error = %err, "the clipboard keeper cannot be reached; doing without");
                self.state.keeper = None;
            }
        }
    }

    /// After a client disconnected: if it owned the clipboard, the clipboard is empty from now
    /// on and everybody is told, the keeper first of all. Does nothing without a keeper's
    /// channel, where nobody could take over.
    ///
    /// Smithay looks for a dead owner only when the focus of the selection changes, so the
    /// focus is taken away and given back: with a dead owner the first step clears the
    /// selection and tells every device; with a living one the client with the keyboard is
    /// offered the same copy once more, which is harmless.
    pub(super) fn drop_copies_of_closed_programs(&mut self) {
        let Some(link) = &mut self.state.keeper else {
            return;
        };
        let gone = CLIENTS_GONE.load(Ordering::SeqCst);
        if std::mem::replace(&mut link.gone_seen, gone) == gone {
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

    #[test]
    fn an_order_that_could_not_be_sent_is_sent_later_and_never_twice() -> std::io::Result<()> {
        let (compositors_end, keepers_end) = crate::clipboard_process::keeper_channel()?;
        let mut link = KeeperLink {
            channel: compositors_end,
            connection: None,
            gone_seen: 0,
            owns_clipboard: false,
            locked: false,
            told: KeeperOrder::default(),
        };
        let received = || {
            let mut message = [0_u8; 8];
            let flags = rustix::net::RecvFlags::DONTWAIT;
            rustix::net::recv(&keepers_end, &mut message, flags)
                .ok()
                .and_then(|(bytes, _)| KeeperOrder::from_bytes(message.get(..bytes)?))
        };
        let order = |paused, forget| Some(KeeperOrder { paused, forget });

        // Nobody reads: the channel fills up, and then the session is locked.
        while link.send(KeeperOrder::default(), None).is_ok() {}
        let (locking, just_locked) = link.order(true, false, false);
        assert!(just_locked);
        assert_eq!(Some(locking), order(true, true));
        link.tell(locking);
        while received().is_some() {}
        // Looked at again: still locked, and the order is still owed.
        let (again, just_locked) = link.order(true, false, false);
        assert!(!just_locked);
        link.tell(again);
        assert_eq!(received(), order(true, true));
        let (again, _) = link.order(true, false, false);
        link.tell(again);
        assert_eq!(received(), None, "told twice");

        // Unlocked into Privacy Blackout, out of it, and cleared.
        for (locked, blackout, cleared, expected) in [
            (false, true, false, None),
            (false, false, false, order(false, false)),
            (false, false, true, order(false, true)),
            (false, false, true, order(false, true)),
            (false, true, false, order(true, false)),
        ] {
            let (next, _) = link.order(locked, blackout, cleared);
            link.tell(next);
            assert_eq!(received(), expected);
        }
        Ok(())
    }
}
