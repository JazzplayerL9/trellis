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
//!   the mask that Privacy Blackout leaves on the clipboard.
//! - It may fill an empty clipboard, and replace another copy only when the user chose that in
//!   the list ([`super::selection_policy`]).
//! - **Locked, and in Privacy Blackout:** it reads nothing. What it kept stays, unless
//!   `[clipboard] clear_on_lock` is set: then it is dropped, and the clipboard is empty if the
//!   keeper was its owner. The same when `[clipboard] enabled` is switched off.
//! - **Cleared on purpose stays cleared.** A program that sets an empty selection
//!   (`wl-copy --clear`, a password manager after its time is up) means it, one that is gone
//!   does not; only the compositor can tell, and tells the keeper. Not covered: X11 programs,
//!   where Smithay reports both the same way: a clear by one of them is undone, and the kept
//!   copy comes back. Only that copy is dropped; the list stays.
//! - All of this goes over the channel ([`KeeperMessage`]), and before the change of the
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
use std::time::Instant;

use rustix::net::{SendAncillaryBuffer, SendAncillaryMessage, SendFlags, sendmsg};
use smithay::reexports::wayland_server::Resource as _;
use smithay::reexports::wayland_server::{Client, DisplayHandle};
use smithay::wayland::selection::SelectionTarget;
use smithay::wayland::selection::data_device::{
    clear_data_device_selection, set_data_device_focus,
};
use smithay::wayland::selection::ext_data_control::DataControlHandler;
pub(super) use smithay::wayland::selection::ext_data_control::DataControlState;
use tracing::{debug, warn};
use trellis_proto::clipboard::{KeeperMessage, KeeperOrder, ListOrder};
use trellis_proto::clipboard_config::ClipboardConfig;

use super::selection_policy::Choice;
use super::selections::offer_to_x11;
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
    /// Whether the keeper is changing the clipboard right now.
    pub(super) setting: bool,
    /// Whether the user is choosing in the list.
    pub(super) choice: Choice,
    /// Whether the keeper was at work by the settings when last looked at.
    enabled: bool,
    /// What the keeper was told last; `forget` and `cleared` are orders that could not be sent
    /// yet.
    told: KeeperOrder,
}

/// What the keeper's orders follow from.
#[derive(Debug, Clone)]
struct Now {
    locked: bool,
    blackout: bool,
    /// A program has just emptied the clipboard on purpose.
    cleared: bool,
    settings: ClipboardConfig,
}

impl KeeperLink {
    fn new(channel: OwnedFd) -> Self {
        Self {
            channel,
            connection: None,
            gone_seen: CLIENTS_GONE.load(Ordering::SeqCst),
            owns_clipboard: false,
            setting: false,
            choice: Choice::None,
            enabled: true,
            told: KeeperOrder::default(),
        }
    }

    /// The order for the state of the session now, and whether what is kept is to be dropped
    /// from this moment on.
    const fn order(&mut self, now: &Now) -> (KeeperOrder, bool) {
        let just_locked = now.locked && !self.told.locked;
        let just_disabled = !now.settings.enabled && self.enabled;
        self.enabled = now.settings.enabled;
        let drop_all = just_disabled || (just_locked && now.settings.clear_on_lock);
        let order = KeeperOrder {
            paused: now.locked || now.blackout || !now.settings.enabled,
            locked: now.locked,
            forget: self.told.forget || drop_all,
            cleared: self.told.cleared || now.cleared,
            entries: now.settings.entries,
        };
        (order, drop_all)
    }

    /// Sends `order` if it says anything new. What cannot be sent is kept for the next time.
    fn tell(&mut self, order: KeeperOrder) {
        if order == self.told && !order.forget && !order.cleared {
            return;
        }
        match self.send(KeeperMessage::State(order), None) {
            Ok(()) => {
                self.told = KeeperOrder {
                    forget: false,
                    cleared: false,
                    ..order
                };
            }
            Err(err) => {
                self.told.forget = order.forget;
                self.told.cleared = order.cleared;
                debug!(error = %err, "the clipboard keeper did not take an order yet");
            }
        }
    }

    /// Tells the keeper what the user did with the list; `window` is the socket to it, for
    /// [`ListOrder::Open`].
    ///
    /// # Errors
    /// If the keeper takes no orders now.
    pub(super) fn send_list(
        &self,
        order: ListOrder,
        window: Option<BorrowedFd<'_>>,
    ) -> std::io::Result<()> {
        self.send(KeeperMessage::List(order), window)
    }

    /// The connection, while it lives.
    fn living(&self) -> Option<&Connection> {
        self.connection
            .as_deref()
            .filter(|connection| connection.alive.load(Ordering::SeqCst))
    }

    /// Sends `message`, and with it the descriptor `with`. Never blocks.
    fn send(&self, message: KeeperMessage, with: Option<BorrowedFd<'_>>) -> std::io::Result<()> {
        let message = message.to_bytes();
        let fds: Vec<BorrowedFd<'_>> = with.into_iter().collect();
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

impl DataControlHandler for HeadlessWaylandState {
    fn data_control_state(&self) -> &DataControlState {
        &self.data_control_state
    }
}

impl HeadlessWaylandState {
    /// Tells the keeper what changed: whether it may read, and whether to drop what it kept.
    /// `cleared` says that a program has just emptied the clipboard on purpose. Cheap when
    /// there is nothing to tell.
    ///
    /// Call it before anything about the change is sent to clients.
    pub(super) fn tell_keeper(&mut self, cleared: bool) {
        // The same moments matter to the session's process.
        self.report_guards();
        let now = Now {
            locked: self.session_locked,
            blackout: self.core.privacy_gate().state().active,
            cleared,
            settings: self.core.config().clipboard.clone(),
        };
        let Some(link) = &mut self.keeper else {
            return;
        };
        let (order, drop_all) = link.order(&now);
        link.tell(order);
        if drop_all && std::mem::take(&mut link.owns_clipboard) {
            clear_data_device_selection(&self.display_handle, &self.seat);
            if let Some(xwm) = &mut self.xwm
                && let Err(err) = offer_to_x11(xwm, SelectionTarget::Clipboard, None)
            {
                debug!(error = %err, "X11 programs were not told of the empty clipboard");
            }
        }
    }

    /// Whether the keeper may change the clipboard now; see [`super::selection_policy`].
    pub(super) fn keeper_may_set_the_clipboard(&mut self) -> bool {
        if self.session_locked {
            return false;
        }
        let Some(link) = &mut self.keeper else {
            return false;
        };
        link.choice.take(Instant::now()) || link.owns_clipboard || self.clipboard_is_empty()
    }

    /// Marks the change of the clipboard that is being made as the keeper's.
    pub(super) const fn keeper_is_setting(&mut self, setting: bool) {
        if let Some(link) = &mut self.keeper {
            link.setting = setting;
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
        self.state.keeper = Some(KeeperLink::new(channel));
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
            link.send(KeeperMessage::State(link.told), Some(theirs.as_fd()))?;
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
                link.told.cleared = false;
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
    ///
    /// While the session is locked it waits: nobody has the selection's focus then, and it gets
    /// a new one when the lock ends.
    pub(super) fn drop_copies_of_closed_programs(&mut self) {
        if self.state.session_locked {
            return;
        }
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

    const CALM: Now = Now {
        locked: false,
        blackout: false,
        cleared: false,
        settings: ClipboardConfig {
            enabled: true,
            entries: 100,
            clear_on_lock: false,
        },
    };

    #[test]
    fn an_order_that_could_not_be_sent_is_sent_later_and_never_twice() -> std::io::Result<()> {
        let (compositors_end, keepers_end) = crate::clipboard_process::keeper_channel()?;
        let mut link = KeeperLink::new(compositors_end);
        let received = || {
            let mut message = [0_u8; 8];
            let flags = rustix::net::RecvFlags::DONTWAIT;
            rustix::net::recv(&keepers_end, &mut message, flags)
                .ok()
                .and_then(|(bytes, _)| KeeperMessage::from_bytes(message.get(..bytes)?))
        };
        let order = |paused, locked, forget, cleared| {
            Some(KeeperMessage::State(KeeperOrder {
                paused,
                locked,
                forget,
                cleared,
                entries: 100,
            }))
        };
        let clearing = ClipboardConfig {
            clear_on_lock: true,
            ..CALM.settings
        };
        let locked = Now {
            locked: true,
            settings: clearing,
            ..CALM
        };

        // Nobody reads: the channel fills up, and then the session is locked.
        let nothing_new = KeeperMessage::State(KeeperOrder::default());
        while link.send(nothing_new, None).is_ok() {}
        let (locking, drop_all) = link.order(&locked);
        assert!(drop_all);
        link.tell(locking);
        while received().is_some() {}
        // Looked at again: still locked, and the order is still owed.
        let (again, _) = link.order(&locked);
        link.tell(again);
        assert_eq!(received(), order(true, true, true, false));
        let (again, drop_all) = link.order(&locked);
        assert!(!drop_all);
        link.tell(again);
        assert_eq!(received(), None, "told twice");

        // Unlocked into Privacy Blackout, out of it, cleared twice, locked, unlocked, off, on.
        let blackout = Now {
            blackout: true,
            ..CALM
        };
        let cleared = Now {
            cleared: true,
            ..CALM
        };
        let locked = Now {
            locked: true,
            ..CALM
        };
        let mut off = CALM;
        off.settings.enabled = false;
        for (now, expected) in [
            (blackout, order(true, false, false, false)),
            (CALM, order(false, false, false, false)),
            (cleared.clone(), order(false, false, false, true)),
            (cleared, order(false, false, false, true)),
            (locked, order(true, true, false, false)),
            (CALM, order(false, false, false, false)),
            (off.clone(), order(true, false, true, false)),
            (off, None),
            (CALM, order(false, false, false, false)),
        ] {
            let (next, _) = link.order(&now);
            link.tell(next);
            assert_eq!(received(), expected, "{now:?}");
        }
        Ok(())
    }
}
