//! One chat panel per Wayland display, and the socket the compositor signals it on.
//!
//! The first `trellis-shell --chat` takes a lock file (`flock`, released by the kernel however
//! the process ends) and binds the datagram socket of [`trellis_proto::chat_signal`]. Any later
//! one finds the lock taken, passes its request on to the first, and exits. The lock decides,
//! not the socket file: a crash leaves the file behind, and two starts at once could both find
//! it missing.
//!
//! Every program of the user can write to the socket, and some signals open the microphone. The
//! kernel says which process sent each message (`SO_PASSCRED`, `unix(7)`), and only the one that
//! started the panel is believed in everything: the compositor. Not the process at the other end
//! of the Wayland connection: in a session that is the wrapper which opened the socket. A panel
//! started by hand therefore has no `Super+Ctrl+Space`, but everything in the panel works.
//!
//! What only restricts the panel is obeyed whoever says it: a panel started by hand has to hear
//! of the lock and Privacy Blackout, too. That they are over is believed of the compositor, or
//! the user closes the panel with Escape ([`Switch::forgive`]).

use std::fs::{File, OpenOptions, TryLockError};
use std::io;
use std::mem::MaybeUninit;
use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
use std::os::unix::net::UnixDatagram;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use super::listen::switch::Switch;
use rustix::net::sockopt::set_socket_passcred;
use rustix::net::{RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, SocketAddrUnix, recvmsg};
use rustix::process::Pid;
use trellis_proto::chat_signal::{ChatAction, ChatSignal, MAX_CHAT_SIGNAL_BYTES, socket_path};

/// How long a second start waits for the first one's socket to appear.
const HANDOVER_TIMEOUT: Duration = Duration::from_secs(2);

/// Being the only panel of a display. Dropping it removes the socket file.
#[derive(Debug)]
pub struct Instance {
    socket: UnixDatagram,
    path: PathBuf,
    /// Held for as long as the panel runs.
    _lock: File,
}

/// A message to obey.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Heard {
    /// What it says; from another process than the compositor only what it may say.
    pub signal: ChatSignal,
    /// Whether the compositor sent it.
    pub sure: bool,
}

impl Heard {
    /// `None` if there is nothing in it to obey. Another process than the compositor may ask for
    /// the panel, close it, end a recording without sending it, and say that Privacy Blackout or
    /// the lock is on. It may not start a recording, have one sent, or say that they are off.
    #[must_use]
    pub fn new(signal: ChatSignal, sure: bool) -> Option<Self> {
        if sure {
            return Some(Self { signal, sure });
        }
        let blackout = signal.blackout.filter(|on| *on);
        let locked = signal.locked.filter(|on| *on);
        let action = match signal.action {
            ChatAction::Talk | ChatAction::TalkEnd => ChatAction::Status,
            other => other,
        };
        let empty = action == ChatAction::Status && blackout.is_none() && locked.is_none();
        let signal = ChatSignal {
            action,
            blackout,
            locked,
            held_ms: None,
        };
        (!empty).then_some(Self { signal, sure })
    }
}

/// What came of starting.
#[derive(Debug)]
pub enum Claim {
    /// This is the panel.
    First(Instance),
    /// Another one runs and got the request.
    HandedOver,
}

impl Instance {
    /// Becomes the panel of `wayland_display`, or passes `request` to the one that is.
    ///
    /// # Errors
    /// The I/O error if the lock or socket cannot be made, or the running panel does not
    /// take the request.
    pub fn claim(
        runtime_dir: &Path,
        wayland_display: &str,
        request: ChatSignal,
    ) -> io::Result<Claim> {
        let path = socket_path(runtime_dir, wayland_display);
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .mode(0o600)
            .open(path.with_extension("lock"))?;
        match lock.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => {
                hand_over(&path, request)?;
                return Ok(Claim::HandedOver);
            }
            Err(TryLockError::Error(err)) => return Err(err),
        }
        // Whatever is there now belonged to a panel that is gone.
        match std::fs::remove_file(&path) {
            Err(err) if err.kind() != io::ErrorKind::NotFound => return Err(err),
            _ => {}
        }
        // Asked for before it has a name: a message sent earlier would come without its sender.
        let socket = UnixDatagram::unbound()?;
        set_socket_passcred(&socket, true)?;
        rustix::net::bind(&socket, &SocketAddrUnix::new(&path)?)?;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
        Ok(Claim::First(Self {
            socket,
            path,
            _lock: lock,
        }))
    }

    /// Obeys every message from now on: `switch` hears of it at once, on the thread that
    /// receives, and `later` passes it on to the event loop, which may be busy.
    ///
    /// # Errors
    /// The I/O error if the socket cannot be shared with the thread.
    pub fn obey(
        &self,
        compositor: Option<Pid>,
        switch: Switch,
        later: impl Fn(Heard) + Send + 'static,
    ) -> io::Result<()> {
        self.listen(compositor, move |heard| {
            switch.hear(heard);
            later(heard);
        })
    }

    /// Calls `on_toggle` when another start asks for the window that is open already, for a
    /// program the compositor sends nothing to (the drawer). Every other message is ignored.
    ///
    /// # Errors
    /// The I/O error if the socket cannot be shared with the thread.
    pub fn on_toggle(&self, on_toggle: impl Fn() + Send + 'static) -> io::Result<()> {
        self.listen(None, move |heard| {
            if heard.signal.action == ChatAction::Toggle {
                on_toggle();
            }
        })
    }

    /// Calls `on_signal` for every message from now on, on a thread of its own. `compositor` is
    /// the process to believe in everything.
    ///
    /// # Errors
    /// The I/O error if the socket cannot be shared with the thread.
    fn listen(
        &self,
        compositor: Option<Pid>,
        on_signal: impl Fn(Heard) + Send + 'static,
    ) -> io::Result<()> {
        let socket = self.socket.try_clone()?;
        std::thread::spawn(move || {
            // One byte more than allowed, so a longer message is seen to be too long.
            let mut buffer = [0_u8; MAX_CHAT_SIGNAL_BYTES + 1];
            loop {
                match receive(&socket, &mut buffer) {
                    Ok((len, sender)) => {
                        let known = sender.is_some() && sender == compositor;
                        let heard = ChatSignal::parse(buffer.get(..len).unwrap_or_default())
                            .and_then(|signal| Heard::new(signal, known));
                        if let Some(heard) = heard {
                            on_signal(heard);
                        } else {
                            tracing::warn!(?sender, "ignoring a chat panel message");
                        }
                    }
                    Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
                    Err(err) => {
                        tracing::warn!(error = %err, "the chat panel's socket failed");
                        return;
                    }
                }
            }
        });
        Ok(())
    }
}

impl Drop for Instance {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Waits for a message. Returns its length and the process that sent it.
fn receive(socket: &UnixDatagram, buffer: &mut [u8]) -> io::Result<(usize, Option<Pid>)> {
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmCredentials(1))];
    let mut control = RecvAncillaryBuffer::new(&mut space);
    let message = recvmsg(
        socket,
        &mut [io::IoSliceMut::new(buffer)],
        &mut control,
        RecvFlags::CMSG_CLOEXEC,
    )?;
    let sender = control.drain().find_map(|part| match part {
        RecvAncillaryMessage::ScmCredentials(sender) => Some(sender.pid),
        _ => None,
    });
    Ok((message.bytes, sender))
}

fn hand_over(path: &Path, request: ChatSignal) -> io::Result<()> {
    let socket = UnixDatagram::unbound()?;
    socket.set_write_timeout(Some(HANDOVER_TIMEOUT))?;
    let deadline = Instant::now() + HANDOVER_TIMEOUT;
    loop {
        match socket.send_to(request.encode().as_bytes(), path) {
            Ok(_) => return Ok(()),
            // The first one holds the lock but has not bound its socket yet.
            Err(_) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(err) => return Err(err),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::group::tests::{ends_soon, eventually, running};
    use super::super::listen::recorder::{Limits, Recorder};
    use super::*;
    use std::sync::mpsc;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const TOGGLE: ChatSignal = ChatSignal {
        action: ChatAction::Toggle,
        blackout: None,
        locked: None,
        held_ms: None,
    };

    struct Dir(PathBuf);

    impl Dir {
        fn new(name: &str) -> io::Result<Self> {
            let dir =
                std::env::temp_dir().join(format!("trellis-ctl-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir)?;
            Ok(Self(dir))
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    const fn sure(signal: ChatSignal) -> Heard {
        Heard { signal, sure: true }
    }

    #[test]
    fn a_second_start_hands_its_request_to_the_first() -> TestResult {
        let dir = Dir::new("second")?;
        let Claim::First(first) = Instance::claim(&dir.0, "wayland-t", TOGGLE)? else {
            return Err("nobody else runs".into());
        };
        let (tx, rx) = mpsc::channel();
        first.listen(Some(rustix::process::getpid()), move |signal| {
            let _ = tx.send(signal);
        })?;
        assert!(matches!(
            Instance::claim(&dir.0, "wayland-t", TOGGLE)?,
            Claim::HandedOver
        ));
        assert_eq!(rx.recv_timeout(Duration::from_secs(5))?, sure(TOGGLE));
        assert!(
            matches!(
                Instance::claim(&dir.0, "wayland-other", TOGGLE)?,
                Claim::First(_)
            ),
            "another display has its own panel"
        );
        Ok(())
    }

    #[test]
    fn a_leftover_socket_does_not_stop_a_new_panel() -> TestResult {
        let dir = Dir::new("stale")?;
        let path = socket_path(&dir.0, "wayland-t");
        drop(UnixDatagram::bind(&path)?);
        assert!(path.exists());
        let Claim::First(first) = Instance::claim(&dir.0, "wayland-t", TOGGLE)? else {
            return Err("the old one is gone".into());
        };
        assert_eq!(
            std::fs::metadata(&path)?.permissions().mode() & 0o777,
            0o600
        );
        drop(first);
        assert!(!path.exists(), "removed on the way out");
        Ok(())
    }

    #[test]
    fn junk_is_ignored_and_listening_goes_on() -> TestResult {
        let dir = Dir::new("junk")?;
        let Claim::First(first) = Instance::claim(&dir.0, "wayland-t", TOGGLE)? else {
            return Err("nobody else runs".into());
        };
        let (tx, rx) = mpsc::channel();
        first.listen(Some(rustix::process::getpid()), move |signal| {
            let _ = tx.send(signal);
        })?;
        let sender = UnixDatagram::unbound()?;
        let path = socket_path(&dir.0, "wayland-t");
        let padded = format!("{}{}", TOGGLE.encode(), " ".repeat(MAX_CHAT_SIGNAL_BYTES));
        for junk in [b"".as_slice(), b"hello", padded.as_bytes()] {
            sender.send_to(junk, &path)?;
        }
        let status = ChatSignal {
            action: ChatAction::Status,
            blackout: Some(true),
            locked: Some(false),
            held_ms: None,
        };
        sender.send_to(status.encode().as_bytes(), &path)?;
        assert_eq!(rx.recv_timeout(Duration::from_secs(5))?, sure(status));
        Ok(())
    }

    /// The event loop is stuck: what is passed on to it is never looked at. The lock must
    /// close the microphone all the same.
    #[test]
    fn a_lock_closes_the_microphone_while_the_event_loop_is_stuck() -> TestResult {
        let dir = Dir::new("stuck")?;
        let Claim::First(first) = Instance::claim(&dir.0, "wayland-t", TOGGLE)? else {
            return Err("nobody else runs".into());
        };
        let switch = Switch::default();
        let (tx, never_read) = mpsc::channel();
        first.obey(Some(rustix::process::getpid()), switch.clone(), move |s| {
            let _ = tx.send(s);
        })?;
        let file = dir.0.join("pid");
        let script = format!("echo $$ > '{}'; exec sleep 60", file.display());
        let command = ["/bin/sh".to_owned(), "-c".to_owned(), script];
        switch.begin(1, false);
        let microphone = switch.open(1, || Recorder::start(&command, Limits::default(), |_| {}))?;
        assert!(microphone.is_some());
        let mut pid = String::new();
        assert!(eventually(|| {
            pid = std::fs::read_to_string(&file).unwrap_or_default();
            pid.ends_with('\n')
        }));
        assert!(running(pid.trim()));
        let lock = ChatSignal {
            action: ChatAction::Status,
            blackout: Some(false),
            locked: Some(true),
            held_ms: None,
        };
        UnixDatagram::unbound()?
            .send_to(lock.encode().as_bytes(), socket_path(&dir.0, "wayland-t"))?;
        assert!(ends_soon(pid.trim()));
        assert_eq!(never_read.recv_timeout(Duration::from_secs(5))?, sure(lock));
        drop(microphone);
        Ok(())
    }

    #[test]
    fn a_program_the_compositor_never_calls_hears_toggles_only() -> TestResult {
        let dir = Dir::new("toggles")?;
        let Claim::First(first) = Instance::claim(&dir.0, "wayland-t", TOGGLE)? else {
            return Err("nobody else runs".into());
        };
        let (tx, rx) = mpsc::channel();
        first.on_toggle(move || {
            let _ = tx.send(());
        })?;
        let sender = UnixDatagram::unbound()?;
        for action in [ChatAction::Hide, ChatAction::Talk, ChatAction::Toggle] {
            let signal = ChatSignal { action, ..TOGGLE };
            sender.send_to(signal.encode().as_bytes(), socket_path(&dir.0, "wayland-t"))?;
        }
        rx.recv_timeout(Duration::from_secs(5))?;
        assert!(rx.recv_timeout(Duration::from_millis(100)).is_err());
        Ok(())
    }

    /// Sends `signals` as somebody the panel does not know, then a toggle; returns what of all
    /// that is obeyed before the toggle.
    fn from_a_stranger(name: &str, signals: &[ChatSignal]) -> Result<Vec<ChatSignal>, String> {
        let dir = Dir::new(name).map_err(|e| e.to_string())?;
        let claim = Instance::claim(&dir.0, "wayland-t", TOGGLE).map_err(|e| e.to_string())?;
        let Claim::First(first) = claim else {
            return Err("nobody else runs".into());
        };
        let (tx, rx) = mpsc::channel();
        first
            .listen(Some(Pid::INIT), move |heard| {
                let _ = tx.send(heard);
            })
            .map_err(|e| e.to_string())?;
        let sender = UnixDatagram::unbound().map_err(|e| e.to_string())?;
        let path = socket_path(&dir.0, "wayland-t");
        for signal in signals.iter().chain(&[TOGGLE]) {
            sender
                .send_to(signal.encode().as_bytes(), &path)
                .map_err(|e| e.to_string())?;
        }
        let mut obeyed = Vec::new();
        loop {
            let heard = rx
                .recv_timeout(Duration::from_secs(5))
                .map_err(|e| e.to_string())?;
            assert!(!heard.sure);
            if heard.signal == TOGGLE {
                return Ok(obeyed);
            }
            obeyed.push(heard.signal);
        }
    }

    #[test]
    fn a_stranger_may_not_start_or_send_a_recording_or_end_a_lock() -> TestResult {
        let all_clear = |action| ChatSignal {
            action,
            blackout: Some(false),
            locked: Some(false),
            held_ms: None,
        };
        let refused = [ChatAction::Talk, ChatAction::TalkEnd, ChatAction::Status].map(all_clear);
        assert_eq!(from_a_stranger("refused", &refused)?, []);
        // Asking for the panel is fine, but it says nothing about the lock.
        let toggle = all_clear(ChatAction::Toggle);
        assert_eq!(from_a_stranger("clearing", &[toggle])?, []);
        Ok(())
    }

    #[test]
    fn a_stranger_is_obeyed_in_what_restricts_the_panel() -> TestResult {
        let plain = |action| ChatSignal { action, ..TOGGLE };
        let blackout = ChatSignal {
            blackout: Some(true),
            ..plain(ChatAction::Status)
        };
        let lock = ChatSignal {
            locked: Some(true),
            ..plain(ChatAction::Status)
        };
        let ends = [ChatAction::Hide, ChatAction::TalkDrop, ChatAction::TalkKeep].map(plain);
        let mut said = vec![blackout, lock];
        said.extend(ends);
        assert_eq!(from_a_stranger("restricting", &said)?, said);
        // The restricting half of a mixed message counts, and nothing else of it.
        let mixed = ChatSignal {
            action: ChatAction::Talk,
            blackout: Some(false),
            locked: Some(true),
            held_ms: None,
        };
        assert_eq!(from_a_stranger("mixed", &[mixed])?, [lock]);
        Ok(())
    }
}
