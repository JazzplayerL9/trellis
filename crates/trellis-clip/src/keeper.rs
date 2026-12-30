//! The keeper itself: a Wayland client that follows the clipboard through
//! `ext-data-control-v1`, keeps the newest copy and offers it again when its program is gone.
//!
//! One loop, one thread, nothing that blocks: the Wayland connection and every pipe are
//! waited on together ([`Session::turn`]), and each copy has a time limit.
//!
//! # What happens when
//! - **A program copies.** The offer's types arrive. If the password hint is among them, it
//!   is read first and alone; a secret copy is not read, and nothing is offered when that
//!   program closes: an older entry never comes back in place of a password. Otherwise the types worth keeping
//!   are read one after another, within [`COPY_TIME_LIMIT`] and the size limit; what arrived
//!   whole by then goes on top of the list ([`crate::history`]).
//! - **The clipboard goes empty** (the program closed, or cleared it). The keeper offers the
//!   newest entry, if that is the copy that was current, as the new owner. Programs paste from it as from any other.
//! - **The keeper's own offer comes back** from the compositor: known by its mark, not read.
//! - **The session is locked:** what is kept is dropped, a copy on its way in too, and nothing
//!   is read until it is unlocked. **Privacy Blackout:** nothing is read; what was kept stays.
//!   A copy made meanwhile is not read later either.
//! - **The clipboard is cleared on purpose** (`wl-copy --clear`, a password manager after its
//!   time is up): what is kept is dropped, so it does not come back. The compositor says so on
//!   the channel; the protocol alone does not tell this from a program that closed, so on
//!   another compositor the newest entry comes back.
//! - **Another program copies:** the keeper's offer is cancelled and the new copy is read.

use std::collections::VecDeque;
use std::os::fd::{AsFd as _, OwnedFd};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::{Duration, Instant};

use rustix::event::{PollFd, PollFlags, Timespec, poll};
use wayland_client::protocol::{wl_registry, wl_seat};
use wayland_client::{Connection, Dispatch, EventQueue, QueueHandle, event_created_child};
use wayland_protocols::ext::data_control::v1::client::{
    ext_data_control_device_v1 as device, ext_data_control_manager_v1 as manager,
    ext_data_control_offer_v1 as offer, ext_data_control_source_v1 as source,
};

use crate::channel::{Channel, ChannelError, News};
use crate::entry::{
    Entry, EntryBuilder, Kind, OfferedTypes, PASSWORD_HINT, hint_says_secret, is_own, types_to_keep,
};
use crate::history::History;
use crate::transfer::{ReadStep, Reading, Writing};

/// How long a program has to deliver one copy, all types together.
pub const COPY_TIME_LIMIT: Duration = Duration::from_secs(5);

/// How long a program has to deliver the password hint. Until then nothing else is read.
pub const HINT_TIME_LIMIT: Duration = Duration::from_secs(1);

/// How long a pasting program has to take what it asked for.
pub const PASTE_TIME_LIMIT: Duration = Duration::from_secs(30);

/// The most bytes read of a password hint (`secret` has six).
const HINT_BYTES: usize = 64;

/// The most pastes served at the same time; further ones get nothing.
const MAX_PASTES: usize = 32;

/// Why the keeper cannot go on with this connection.
#[derive(Debug, thiserror::Error)]
pub enum KeeperError {
    /// The socket could not be reached.
    #[error("cannot reach the compositor: {0}")]
    Connect(String),
    /// The compositor does not offer `ext-data-control-v1` to this client, or has no seat.
    #[error("the compositor offers no clipboard control to this program")]
    NotOffered,
    /// The connection broke.
    #[error("the connection to the compositor ended: {0}")]
    Lost(String),
    /// The channel to the compositor that started this keeper is over, and so is the keeper.
    #[error(transparent)]
    Channel(#[from] ChannelError),
}

/// One type being read: its name, what it is (`None` for the password hint), and the pipe.
struct Arriving {
    name: String,
    kind: Option<Kind>,
    reading: Reading,
}

/// A copy on its way in.
struct Copying {
    offer: offer::ExtDataControlOfferV1,
    /// The types still to read, in order.
    queue: VecDeque<(String, Kind)>,
    arriving: Option<Arriving>,
    builder: EntryBuilder,
    deadline: Instant,
}

/// What the Wayland handlers work on.
#[derive(Default)]
struct State {
    manager: Option<manager::ExtDataControlManagerV1>,
    seat: Option<wl_seat::WlSeat>,
    device: Option<device::ExtDataControlDeviceV1>,
    /// Offers announced and not yet named as the selection, with their types so far.
    announced: Vec<(offer::ExtDataControlOfferV1, OfferedTypes)>,
    copying: Option<Copying>,
    history: History,
    /// The keeper's own source while it owns the clipboard.
    owned: Option<source::ExtDataControlSourceV1>,
    pastes: Vec<(Writing, Instant)>,
    /// Pipe ends handed to the compositor; closed here once the request is on its way.
    handed_over: Vec<OwnedFd>,
    /// The compositor ended the device.
    finished: bool,
    /// No copy is read: the session is locked, or in Privacy Blackout.
    paused: bool,
}

impl State {
    /// Follows the orders in `news`, but for the end of a pause: that is [`Self::resume`], for
    /// when the events from before it have been handled.
    fn obey(&mut self, news: &News) {
        self.paused |= news.paused_meanwhile || news.paused == Some(true);
        if (self.paused || news.forget)
            && let Some(copying) = self.copying.take()
        {
            copying.offer.destroy();
        }
        if news.forget {
            // The compositor takes the clipboard from the keeper itself, if it is the owner. A
            // paste that comes before that gets nothing.
            self.history.forget();
            self.pastes.clear();
        }
    }

    /// Ends the pause, if `news` says so.
    fn resume(&mut self, news: &News) {
        self.paused = news.paused.unwrap_or(self.paused);
    }

    /// The clipboard changed: `offer` is what it holds now.
    fn selection(&mut self, offer: Option<offer::ExtDataControlOfferV1>, qh: &QueueHandle<Self>) {
        if let Some(copying) = self.copying.take() {
            copying.offer.destroy();
        }
        let Some(offer) = offer else {
            self.take_over(qh);
            return;
        };
        let types = self
            .announced
            .iter()
            .position(|(announced, _)| announced == &offer)
            .map(|at| self.announced.swap_remove(at).1)
            .unwrap_or_default();
        // The mark alone proves nothing, any program can offer it: it is the keeper's own only
        // while the keeper owns the clipboard.
        if self.owned.is_some() && is_own(types.names()) {
            offer.destroy();
            return;
        }
        // A new copy by a program. The newest entry is of the past now, whatever becomes of
        // this one.
        self.history.set_all_past();
        if self.paused {
            offer.destroy();
            return;
        }
        let mut copying = Copying {
            offer,
            queue: types_to_keep(types.names()).into(),
            arriving: None,
            builder: EntryBuilder::default(),
            deadline: Instant::now() + COPY_TIME_LIMIT,
        };
        if types.has_password_hint() {
            copying.deadline = Instant::now() + HINT_TIME_LIMIT;
            copying.arriving =
                self.ask_for(&copying.offer, PASSWORD_HINT.to_owned(), None, HINT_BYTES);
            if copying.arriving.is_none() {
                // The hint cannot be read: as good as secret.
                copying.offer.destroy();
                return;
            }
            self.copying = Some(copying);
        } else {
            self.copying = Some(copying);
            self.read_next();
        }
    }

    /// Asks the program for one type and opens the pipe for it.
    fn ask_for(
        &mut self,
        offer: &offer::ExtDataControlOfferV1,
        name: String,
        kind: Option<Kind>,
        limit: usize,
    ) -> Option<Arriving> {
        let (reading, write) = Reading::open(limit).ok()?;
        offer.receive(name.clone(), write.as_fd());
        self.handed_over.push(write);
        Some(Arriving {
            name,
            kind,
            reading,
        })
    }

    /// Starts on the next type of the copy coming in, or finishes it.
    fn read_next(&mut self) {
        let Some(mut copying) = self.copying.take() else {
            return;
        };
        while let Some((name, kind)) = copying.queue.pop_front() {
            let room = copying.builder.room();
            copying.arriving = self.ask_for(&copying.offer, name, Some(kind), room);
            if copying.arriving.is_some() {
                self.copying = Some(copying);
                return;
            }
        }
        self.finish(copying);
    }

    /// The copy is over: what arrived whole is kept.
    fn finish(&mut self, copying: Copying) {
        copying.offer.destroy();
        if let Some(entry) = copying.builder.finish() {
            tracing::debug!(kept = ?entry, "a copy was read");
            self.history.add(entry);
        }
    }

    /// Offers what is kept, as the owner of the clipboard, if there is something and it is
    /// not offered already.
    fn take_over(&mut self, qh: &QueueHandle<Self>) {
        if self.owned.is_some() {
            return;
        }
        let (Some(entry), Some(manager), Some(device)) =
            (self.history.current(), &self.manager, &self.device)
        else {
            return;
        };
        let source = manager.create_data_source(qh, ());
        for name in entry.offered_types() {
            source.offer(name);
        }
        device.set_selection(Some(&source));
        self.owned = Some(source);
    }

    /// A program pastes from the keeper.
    fn paste(&mut self, name: &str, fd: OwnedFd) {
        let Some(content) = self
            .history
            .current()
            .and_then(|entry| entry.content_for(name))
        else {
            return;
        };
        if self.pastes.len() >= MAX_PASTES {
            return;
        }
        if let Ok(writing) = Writing::start(fd, content) {
            self.pastes
                .push((writing, Instant::now() + PASTE_TIME_LIMIT));
        }
    }

    /// Moves every pipe as far as it goes now and ends what is over or late.
    fn step_pipes(&mut self, now: Instant) {
        self.pastes
            .retain_mut(|(writing, deadline)| !writing.step() && now < *deadline);
        let Some(mut copying) = self.copying.take() else {
            return;
        };
        let step = copying
            .arriving
            .as_mut()
            .map_or(ReadStep::Failed, |arriving| arriving.reading.step());
        let late = now >= copying.deadline;
        let arrived = copying.arriving.as_ref().map(|a| (a.name.clone(), a.kind));
        match (step, arrived) {
            (ReadStep::Wait, _) if !late => self.copying = Some(copying),
            // The hint, read whole.
            (ReadStep::Done(data), Some((_, None))) if !hint_says_secret(Some(&data)) => {
                copying.arriving = None;
                copying.deadline = now + COPY_TIME_LIMIT;
                self.copying = Some(copying);
                self.read_next();
            }
            // The hint says secret, or did not arrive: nothing is read, nothing is kept.
            (_, Some((_, None))) => copying.offer.destroy(),
            (ReadStep::Done(data), Some((name, Some(kind)))) if !late => {
                let _ = copying.builder.add(name, kind, data);
                copying.arriving = None;
                self.copying = Some(copying);
                self.read_next();
            }
            // Too big or broken: go on with the next type. Late: keep what is whole.
            (ReadStep::TooBig | ReadStep::Failed, _) if !late => {
                copying.arriving = None;
                self.copying = Some(copying);
                self.read_next();
            }
            (ReadStep::Done(data), Some((name, Some(kind)))) => {
                let _ = copying.builder.add(name, kind, data);
                self.finish(copying);
            }
            _ => self.finish(copying),
        }
    }

    /// When the next time limit runs out, if any is running.
    fn next_deadline(&self) -> Option<Instant> {
        self.pastes
            .iter()
            .map(|(_, deadline)| *deadline)
            .chain(self.copying.as_ref().map(|copying| copying.deadline))
            .min()
    }
}

impl Dispatch<wl_registry::WlRegistry, ()> for State {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        (): &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        let wl_registry::Event::Global {
            name, interface, ..
        } = event
        else {
            return;
        };
        match interface.as_str() {
            "ext_data_control_manager_v1" if state.manager.is_none() => {
                state.manager = Some(registry.bind(name, 1, qh, ()));
            }
            "wl_seat" if state.seat.is_none() => state.seat = Some(registry.bind(name, 1, qh, ())),
            _ => {}
        }
    }
}

impl Dispatch<wl_seat::WlSeat, ()> for State {
    fn event(
        _: &mut Self,
        _: &wl_seat::WlSeat,
        _: wl_seat::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<manager::ExtDataControlManagerV1, ()> for State {
    fn event(
        _: &mut Self,
        _: &manager::ExtDataControlManagerV1,
        _: manager::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<device::ExtDataControlDeviceV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &device::ExtDataControlDeviceV1,
        event: device::Event,
        (): &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        match event {
            device::Event::DataOffer { id } => {
                // A compositor that announces offers without end gets the oldest dropped.
                if state.announced.len() >= 8 {
                    let (old, _) = state.announced.remove(0);
                    old.destroy();
                }
                state.announced.push((id, OfferedTypes::default()));
            }
            device::Event::Selection { id } => state.selection(id, qh),
            // The keeper asked for the clipboard only; an offer for anything else is let go.
            device::Event::PrimarySelection { id: Some(id) } => {
                state.announced.retain(|(announced, _)| announced != &id);
                id.destroy();
            }
            device::Event::Finished => state.finished = true,
            _ => {}
        }
    }

    event_created_child!(State, device::ExtDataControlDeviceV1, [
        device::EVT_DATA_OFFER_OPCODE => (offer::ExtDataControlOfferV1, ()),
    ]);
}

impl Dispatch<offer::ExtDataControlOfferV1, ()> for State {
    fn event(
        state: &mut Self,
        offer: &offer::ExtDataControlOfferV1,
        event: offer::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let offer::Event::Offer { mime_type } = event
            && let Some((_, types)) = state
                .announced
                .iter_mut()
                .find(|(announced, _)| announced == offer)
        {
            types.note(mime_type);
        }
    }
}

impl Dispatch<source::ExtDataControlSourceV1, ()> for State {
    fn event(
        state: &mut Self,
        source: &source::ExtDataControlSourceV1,
        event: source::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let ours = state.owned.as_ref() == Some(source);
        match event {
            source::Event::Send { mime_type, fd } if ours => state.paste(&mime_type, fd),
            source::Event::Cancelled => {
                if ours {
                    // Something else is in the clipboard, or nothing: what is kept is past.
                    state.owned = None;
                    state.history.set_all_past();
                }
                source.destroy();
            }
            _ => {}
        }
    }
}

/// Loads the Wayland library, for a process that can open no file later on
/// ([`crate::shield::confine`]).
///
/// Depending on how the program was built, `libwayland-client` is opened with the first
/// connection. So one is made here, to nobody.
///
/// # Errors
/// [`KeeperError::Connect`] if the library cannot be loaded.
pub fn load_wayland() -> Result<(), KeeperError> {
    UnixStream::pair()
        .map_err(|err| err.to_string())
        .and_then(|(end, _)| Connection::from_socket(end).map_err(|err| err.to_string()))
        .map(|_| ())
        .map_err(KeeperError::Connect)
}

/// One connection of the keeper to a compositor.
pub struct Session {
    conn: Connection,
    queue: EventQueue<State>,
    state: State,
}

impl std::fmt::Debug for Session {
    /// Never content: whether something is kept, and its shape.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Session")
            .field("history", &self.state.history)
            .field("owns", &self.state.owned.is_some())
            .finish_non_exhaustive()
    }
}

impl Session {
    /// Connects to the Wayland socket at `socket`; otherwise as [`Self::on`].
    ///
    /// # Errors
    /// [`KeeperError::Connect`] if the socket cannot be reached, or as [`Self::on`].
    pub fn connect(socket: &Path, history: &mut History) -> Result<Self, KeeperError> {
        let stream =
            UnixStream::connect(socket).map_err(|err| KeeperError::Connect(err.to_string()))?;
        Self::on(stream, history)
    }

    /// Starts following the clipboard on a connected Wayland socket.
    ///
    /// `history` is what an earlier connection held; if its newest entry was the current copy,
    /// it is offered at once when the clipboard is empty. It is taken only when the connection
    /// stands: after an error it is still with the caller, for the next attempt.
    ///
    /// # Errors
    /// [`KeeperError::NotOffered`] if the compositor does not offer `ext-data-control-v1`
    /// here, [`KeeperError::Connect`] or [`KeeperError::Lost`] if the connection breaks at
    /// once.
    pub fn on(stream: UnixStream, history: &mut History) -> Result<Self, KeeperError> {
        let conn =
            Connection::from_socket(stream).map_err(|err| KeeperError::Connect(err.to_string()))?;
        let mut queue = conn.new_event_queue::<State>();
        let qh = queue.handle();
        let _registry = conn.display().get_registry(&qh, ());
        let mut state = State::default();
        queue
            .roundtrip(&mut state)
            .map_err(|err| KeeperError::Lost(err.to_string()))?;
        let (Some(manager), Some(seat)) = (&state.manager, &state.seat) else {
            return Err(KeeperError::NotOffered);
        };
        state.device = Some(manager.get_data_device(seat, &qh, ()));
        state.history = std::mem::take(history);
        Ok(Self { conn, queue, state })
    }

    /// Works for at most `wait`: handles what the compositor sent, moves the pipes, and
    /// returns. Call it in a loop.
    ///
    /// # Errors
    /// [`KeeperError::Lost`] when the connection is over; what is kept can be carried to the
    /// next one with [`Self::into_history`].
    pub fn turn(&mut self, wait: Duration) -> Result<(), KeeperError> {
        self.turn_with(wait, None).map(|_| ())
    }

    /// As [`Self::turn`], and follows the orders on `channel`. Returns the next Wayland
    /// connection if one came: the compositor of this one is gone, whether or not that has
    /// been noticed here.
    ///
    /// # Errors
    /// As [`Self::turn`], and [`KeeperError::Channel`] when the keeper should end.
    pub fn turn_with(
        &mut self,
        wait: Duration,
        channel: Option<&Channel>,
    ) -> Result<Option<UnixStream>, KeeperError> {
        let lost = |err: &dyn std::fmt::Display| KeeperError::Lost(err.to_string());
        self.queue
            .dispatch_pending(&mut self.state)
            .map_err(|err| lost(&err))?;
        self.state.step_pipes(Instant::now());
        if self.state.finished {
            return Err(KeeperError::Lost("the compositor ended the device".into()));
        }
        self.flush()?;
        self.state.handed_over.clear();

        let Some(guard) = self.queue.prepare_read() else {
            return Ok(None);
        };
        let now = Instant::now();
        let wait = self
            .state
            .next_deadline()
            .map_or(wait, |at| at.saturating_duration_since(now).min(wait));
        let readable = {
            let mut fds = vec![PollFd::from_borrowed_fd(
                guard.connection_fd(),
                PollFlags::IN,
            )];
            if let Some(arriving) = self
                .state
                .copying
                .as_ref()
                .and_then(|c| c.arriving.as_ref())
            {
                fds.push(PollFd::from_borrowed_fd(
                    arriving.reading.fd(),
                    PollFlags::IN,
                ));
            }
            if let Some(channel) = channel {
                fds.push(PollFd::from_borrowed_fd(channel.fd(), PollFlags::IN));
            }
            for (writing, _) in &self.state.pastes {
                fds.push(PollFd::from_borrowed_fd(writing.fd(), PollFlags::OUT));
            }
            let timeout = Timespec {
                tv_sec: i64::try_from(wait.as_secs()).unwrap_or(i64::MAX),
                tv_nsec: i64::from(wait.subsec_nanos()),
            };
            match poll(&mut fds, Some(&timeout)) {
                Ok(_) | Err(rustix::io::Errno::INTR) => {}
                Err(err) => return Err(lost(&err)),
            }
            fds.first().is_some_and(|fd| !fd.revents().is_empty())
        };
        if readable {
            match guard.read() {
                Ok(_) => {}
                Err(wayland_client::backend::WaylandError::Io(err))
                    if err.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(err) => return Err(lost(&err)),
            }
        } else {
            drop(guard);
        }
        // Before the events that were just read are looked at: the compositor sends an order
        // before the change of the clipboard that it is about. Only the end of a pause waits
        // until after them.
        let news = channel.map(Channel::take).transpose()?.unwrap_or_default();
        self.state.obey(&news);
        self.queue
            .dispatch_pending(&mut self.state)
            .map_err(|err| lost(&err))?;
        if self.state.paused && news.paused == Some(false) {
            // A copy made during the pause was sent before its end, but may have come after the
            // read above. It must be seen while still paused.
            self.read_what_is_there()?;
        }
        self.state.resume(&news);
        self.state.step_pipes(Instant::now());
        self.flush()?;
        Ok(news.connection)
    }

    /// Reads and handles the events that have arrived, without waiting for any.
    fn read_what_is_there(&mut self) -> Result<(), KeeperError> {
        let lost = |err: &dyn std::fmt::Display| KeeperError::Lost(err.to_string());
        // Bounded, for a compositor that never stops sending.
        for _ in 0..256 {
            if let Some(guard) = self.queue.prepare_read() {
                match guard.read() {
                    Ok(0) => return Ok(()),
                    Ok(_) => {}
                    Err(wayland_client::backend::WaylandError::Io(err))
                        if err.kind() == std::io::ErrorKind::WouldBlock =>
                    {
                        return Ok(());
                    }
                    Err(err) => return Err(lost(&err)),
                }
            }
            self.queue
                .dispatch_pending(&mut self.state)
                .map_err(|err| lost(&err))?;
        }
        Ok(())
    }

    /// Sends what is waiting to go out. A full socket is not an error; the rest goes later.
    fn flush(&self) -> Result<(), KeeperError> {
        match self.conn.flush() {
            Ok(()) => Ok(()),
            Err(wayland_client::backend::WaylandError::Io(err))
                if err.kind() == std::io::ErrorKind::WouldBlock =>
            {
                Ok(())
            }
            Err(err) => Err(KeeperError::Lost(err.to_string())),
        }
    }

    /// Whether the keeper owns the clipboard now, offering what a closed program had copied.
    #[must_use]
    pub const fn owns_clipboard(&self) -> bool {
        self.state.owned.is_some()
    }

    /// The kinds and sizes of the current copy, if it is kept. No content.
    #[must_use]
    pub fn kept_shape(&self) -> Option<Vec<(Kind, usize)>> {
        self.state.history.current().map(Entry::shape)
    }

    /// How many entries the list holds.
    #[must_use]
    pub const fn history_len(&self) -> usize {
        self.state.history.len()
    }

    /// Follows orders that came before this connection was made.
    pub fn obey(&mut self, news: &News) {
        self.state.obey(news);
    }

    /// Whether it reads no copies now.
    #[must_use]
    pub const fn paused(&self) -> bool {
        self.state.paused
    }

    /// Ends the connection and hands out the list, for the next connection.
    #[must_use]
    pub fn into_history(self) -> History {
        self.state.history
    }
}
