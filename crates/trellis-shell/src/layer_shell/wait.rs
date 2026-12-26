//! Sleeping until the bar has something to do: the Wayland half of [`crate::bar_loop`].

use std::io::ErrorKind;
use std::os::fd::BorrowedFd;
use std::time::Instant;

use rustix::event::{PollFd, PollFlags, poll};
use rustix::io::Errno;
use rustix::time::Timespec;
use wayland_client::backend::WaylandError;

use super::{LayerBarState, LayerShellClient, LayerShellError};

impl LayerBarState {
    /// When a surface needs attention although nothing happens, as seen at `now`.
    fn next_deadline(&self, now: Instant) -> Option<Instant> {
        let overlay = self.popups.time_left().map(|left| now + left);
        [self.tooltip_due(now), overlay, self.awake_words_due(now)]
            .into_iter()
            .flatten()
            .min()
    }
}

impl LayerShellClient {
    /// Sends what is queued; `false` if the compositor does not take all of it now.
    pub(super) fn flush(&self) -> Result<bool, LayerShellError> {
        match self.queue.flush() {
            Ok(()) => Ok(true),
            Err(WaylandError::Io(err)) if err.kind() == ErrorKind::WouldBlock => Ok(false),
            Err(err) => Err(LayerShellError::Dispatch(err.to_string())),
        }
    }

    fn dispatch(&mut self) -> Result<usize, LayerShellError> {
        self.queue
            .dispatch_pending(&mut self.state)
            .map_err(|err| LayerShellError::Dispatch(err.to_string()))
    }

    /// Sleeps until the compositor sends something, one of `sources` is readable, `until` is
    /// reached, or a tooltip or the volume overlay is due; then handles the compositor's events.
    ///
    /// It may also return early. The caller looks at everything again and calls
    /// [`Self::sync_popups`] before it waits again.
    ///
    /// # Errors
    /// Returns [`LayerShellError`] if the connection broke or waiting is impossible.
    pub fn wait(
        &mut self,
        sources: &[BorrowedFd<'_>],
        until: Option<Instant>,
    ) -> Result<(), LayerShellError> {
        if self.dispatch()? > 0 || self.is_closed() {
            return Ok(());
        }
        // One reading of the clock for both, or a tooltip due in between would be missed.
        let now = Instant::now();
        self.state.sync_tooltip(now);
        let deadline = [until, self.state.next_deadline(now)]
            .into_iter()
            .flatten()
            .min();
        let sent = self.flush()?;
        let Some(guard) = self.queue.prepare_read() else {
            return Ok(());
        };
        let interest = if sent {
            PollFlags::IN
        } else {
            PollFlags::IN | PollFlags::OUT
        };
        let mut fds = vec![PollFd::from_borrowed_fd(guard.connection_fd(), interest)];
        fds.extend(
            sources
                .iter()
                .map(|fd| PollFd::from_borrowed_fd(*fd, PollFlags::IN)),
        );
        let timeout = deadline
            .map(|at| Timespec::try_from(at.saturating_duration_since(Instant::now())))
            .transpose()
            .map_err(|err| LayerShellError::Wait(std::io::Error::other(err)))?;
        match poll(&mut fds, timeout.as_ref()) {
            Ok(_) => {}
            Err(Errno::INTR) => return Ok(()),
            Err(err) => return Err(LayerShellError::Wait(err.into())),
        }
        // Errors and a hang-up count as readable; reading then reports them.
        let ready = fds
            .first()
            .is_some_and(|fd| !(fd.revents() - PollFlags::OUT).is_empty());
        drop(fds);
        if !ready {
            return Ok(());
        }
        match guard.read() {
            Ok(_) => {}
            Err(WaylandError::Io(err)) if err.kind() == ErrorKind::WouldBlock => {}
            Err(err) => return Err(LayerShellError::Dispatch(err.to_string())),
        }
        self.dispatch().map(|_| ())
    }
}
