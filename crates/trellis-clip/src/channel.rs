//! The private channel from Trellis's compositor to the keeper.
//!
//! The compositor hands the keeper its Wayland connection on it, and tells it when to pause,
//! when to forget and what the user does with the list (see [`trellis_proto::clipboard`]).
//!
//! The keeper gets its end from the process that starts it and never opens anything itself.
//! Whoever holds the other end decides, so it is close-on-exec everywhere but in the
//! compositor.

use std::io::IoSliceMut;
use std::mem::MaybeUninit;
use std::os::fd::{AsFd as _, BorrowedFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::time::Duration;

use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::io::Errno;
use rustix::net::{RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, recvmsg};
use trellis_proto::clipboard::{KEEPER_MESSAGE_BYTES, KeeperMessage, KeeperOrder, ListOrder};

/// Why nothing more comes from the channel. In every case the keeper ends.
#[derive(Debug, thiserror::Error)]
pub enum ChannelError {
    /// The other end is closed: the session is over.
    #[error("the session is over")]
    Ended,
    /// A message of another version, or none of this protocol.
    #[error("the compositor speaks another version of the keeper's channel")]
    NotUnderstood,
    /// The channel failed.
    #[error("the channel to the compositor failed: {0}")]
    Failed(#[from] Errno),
}

/// Everything that waited on the channel, taken together.
#[derive(Debug, Default)]
pub struct News {
    /// How to behave from now on; `None` if no such order came. What is to be dropped is
    /// below, as an earlier order may have asked for it.
    pub order: Option<KeeperOrder>,
    /// Whether any of the orders was to pause, even if a later one ended it.
    pub paused_meanwhile: bool,
    /// Whether to drop what is kept.
    pub forget: bool,
    /// Whether a program is clearing the clipboard on purpose.
    pub cleared: bool,
    /// What the user did with the list, in order, with the socket to its window for
    /// [`ListOrder::Open`].
    pub list: Vec<(ListOrder, Option<UnixStream>)>,
    /// The newest Wayland connection. An older one that waited too is closed: it belongs to a
    /// compositor that is gone.
    pub connection: Option<UnixStream>,
}

/// The keeper's end of the channel.
#[derive(Debug)]
pub struct Channel(OwnedFd);

impl Channel {
    /// Uses `end`, a `SOCK_SEQPACKET` socket from the process that started this one.
    #[must_use]
    pub const fn new(end: OwnedFd) -> Self {
        Self(end)
    }

    /// The descriptor to wait on.
    #[must_use]
    pub fn fd(&self) -> BorrowedFd<'_> {
        self.0.as_fd()
    }

    /// Takes everything that waits, without blocking.
    ///
    /// Everything, even after a message that is not understood: the keeper ends then, and what
    /// is left would end the one that is started next.
    ///
    /// # Errors
    /// [`ChannelError`] when nothing more can come.
    pub fn take(&self) -> Result<News, ChannelError> {
        let mut news = News::default();
        let mut understood = true;
        loop {
            let mut message = [0_u8; KEEPER_MESSAGE_BYTES + 1];
            let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
            let mut control = RecvAncillaryBuffer::new(&mut space);
            let received = recvmsg(
                &self.0,
                &mut [IoSliceMut::new(&mut message)],
                &mut control,
                RecvFlags::CMSG_CLOEXEC | RecvFlags::DONTWAIT,
            );
            let bytes = match received {
                Ok(received) => received.bytes,
                Err(Errno::AGAIN) if understood => return Ok(news),
                Err(Errno::AGAIN) => return Err(ChannelError::NotUnderstood),
                Err(Errno::INTR) => continue,
                Err(Errno::CONNRESET) => return Err(ChannelError::Ended),
                Err(err) => return Err(err.into()),
            };
            if bytes == 0 {
                return Err(ChannelError::Ended);
            }
            let message = KeeperMessage::from_bytes(message.get(..bytes).unwrap_or_default());
            let mut with = None;
            for part in control.drain() {
                if let RecvAncillaryMessage::ScmRights(fds) = part {
                    with = fds.last().map(UnixStream::from);
                }
            }
            match message {
                None => understood = false,
                Some(KeeperMessage::State(order)) => {
                    news.order = Some(order);
                    news.paused_meanwhile |= order.paused;
                    news.forget |= order.forget;
                    news.cleared |= order.cleared;
                    news.connection = with.or(news.connection);
                }
                Some(KeeperMessage::List(order)) => news.list.push((order, with)),
            }
        }
    }

    /// Waits at most `wait` for something to [`Self::take`].
    ///
    /// # Errors
    /// [`ChannelError::Failed`] if waiting fails.
    pub fn wait(&self, wait: Duration) -> Result<(), ChannelError> {
        let timeout = Timespec {
            tv_sec: i64::try_from(wait.as_secs()).unwrap_or(i64::MAX),
            tv_nsec: i64::from(wait.subsec_nanos()),
        };
        let mut fds = [PollFd::new(&self.0, PollFlags::IN)];
        match poll(&mut fds, Some(&timeout)) {
            Ok(_) | Err(Errno::INTR) => Ok(()),
            Err(err) => Err(err.into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::{IoSlice, Read as _, Write as _};

    use rustix::net::{
        AddressFamily, SendAncillaryBuffer, SendAncillaryMessage, SendFlags, SocketFlags,
        SocketType, sendmsg, socketpair,
    };

    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn pair() -> Result<(OwnedFd, Channel), Errno> {
        let (ours, theirs) = socketpair(
            AddressFamily::UNIX,
            SocketType::SEQPACKET,
            SocketFlags::CLOEXEC,
            None,
        )?;
        Ok((ours, Channel::new(theirs)))
    }

    fn send(to: &OwnedFd, message: &[u8], with: Option<&UnixStream>) -> TestResult {
        let fds: Vec<_> = with.iter().map(|stream| stream.as_fd()).collect();
        let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
        let mut control = SendAncillaryBuffer::new(&mut space);
        if !fds.is_empty() {
            assert!(control.push(SendAncillaryMessage::ScmRights(&fds)));
        }
        let parts = [IoSlice::new(message)];
        sendmsg(to, &parts, &mut control, SendFlags::empty())?;
        Ok(())
    }

    #[test]
    fn what_waited_is_taken_together_and_the_newest_connection_wins() -> TestResult {
        let (compositor, keeper) = pair()?;
        let news = keeper.take()?;
        assert_eq!((news.order, news.forget), (None, false));
        assert!(news.connection.is_none());

        let (mut old, old_theirs) = UnixStream::pair()?;
        let (mut new, new_theirs) = UnixStream::pair()?;
        let forget = KeeperOrder {
            paused: true,
            forget: true,
            cleared: true,
            ..KeeperOrder::default()
        };
        let last = KeeperOrder {
            entries: 7,
            ..KeeperOrder::default()
        };
        let state = |order| KeeperMessage::State(order).to_bytes();
        send(&compositor, &state(forget), Some(&old_theirs))?;
        send(&compositor, &state(last), Some(&new_theirs))?;
        drop((old_theirs, new_theirs));
        let news = keeper.take()?;
        // The last order says whether to pause; an order to forget is never lost.
        assert_eq!(news.order, Some(last));
        assert!(news.forget && news.cleared);
        assert!(news.paused_meanwhile, "the pause in between is lost");
        let mut connection = news.connection.ok_or("no connection came")?;
        new.write_all(b"x")?;
        let mut got = [0_u8; 1];
        connection.read_exact(&mut got)?;
        assert_eq!(&got, b"x");
        assert_eq!(old.read(&mut got)?, 0, "the old connection is still open");
        let flags = rustix::io::fcntl_getfd(&connection)?;
        assert!(flags.contains(rustix::io::FdFlags::CLOEXEC));
        Ok(())
    }

    #[test]
    fn messages_of_another_version_end_one_keeper_and_not_the_next() -> TestResult {
        let (compositor, keeper) = pair()?;
        for _ in 0..3 {
            send(&compositor, &[1, 0], None)?;
        }
        assert!(matches!(keeper.take(), Err(ChannelError::NotUnderstood)));
        assert_eq!(keeper.take()?.order, None, "the next keeper ends too");
        Ok(())
    }

    #[test]
    fn what_the_user_does_with_the_list_stays_in_order() -> TestResult {
        let (compositor, keeper) = pair()?;
        let (mut window, theirs) = UnixStream::pair()?;
        let list = |order| KeeperMessage::List(order).to_bytes();
        send(&compositor, &list(ListOrder::Open), Some(&theirs))?;
        send(&compositor, &list(ListOrder::Older), None)?;
        send(&compositor, &list(ListOrder::Take), None)?;
        drop(theirs);
        let news = keeper.take()?;
        assert!(news.connection.is_none(), "a window is no compositor");
        let orders: Vec<_> = news.list.iter().map(|(order, _)| *order).collect();
        assert_eq!(orders, [ListOrder::Open, ListOrder::Older, ListOrder::Take]);
        let mut list = news.list.into_iter().find_map(|(_, with)| with);
        window.write_all(b"x")?;
        let mut got = [0_u8; 1];
        list.as_mut().ok_or("no socket")?.read_exact(&mut got)?;
        assert_eq!(&got, b"x");
        Ok(())
    }

    #[test]
    fn a_closed_channel_and_a_strange_message_end_it() -> TestResult {
        let (compositor, keeper) = pair()?;
        send(&compositor, &[9, 0, 0, 1, 0], None)?;
        assert!(matches!(keeper.take(), Err(ChannelError::NotUnderstood)));
        // Too long is not cut to something that is understood.
        send(&compositor, &[2, 0, 0, 1, 0, 0], None)?;
        assert!(matches!(keeper.take(), Err(ChannelError::NotUnderstood)));
        drop(compositor);
        keeper.wait(Duration::from_secs(10))?;
        assert!(matches!(keeper.take(), Err(ChannelError::Ended)));
        Ok(())
    }
}
