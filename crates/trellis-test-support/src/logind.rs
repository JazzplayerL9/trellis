//! A stand-in `systemd-logind` on a [`PrivateBus`]: it hands out inhibitor locks that behave like
//! the real ones, writes requests to sleep, restart or power off down instead of obeying, and
//! keeps what the session says about its lock screen.

use std::io::{self, Read as _};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::sync::{Arc, Mutex, PoisonError, mpsc};
use std::time::Duration;

use tokio::sync::oneshot;

use crate::PrivateBus;

type LockEntry = (String, String, String, String, u32, u32);

/// A lock [`FakeLogind`] handed out.
#[derive(Debug)]
pub struct HeldLock {
    /// What it covers.
    pub what: String,
    /// The mode it was asked for.
    pub mode: String,
    /// Our end; at end-of-file every copy of the other end is closed.
    watch: UnixStream,
}

impl HeldLock {
    /// Whether any process still holds a copy of the lock.
    #[must_use]
    pub fn is_held(&self) -> bool {
        matches!(
            (&self.watch).read(&mut [0_u8; 1]),
            Err(err) if err.kind() == io::ErrorKind::WouldBlock
        )
    }
}

#[derive(Debug, Default)]
struct Book {
    calls: Vec<String>,
    locks: Vec<Arc<HeldLock>>,
    others: Vec<LockEntry>,
    refuse: bool,
    cannot_hibernate: bool,
    locked_hints: Vec<bool>,
}

#[derive(Clone, Default)]
struct Manager(Arc<Mutex<Book>>);

impl Manager {
    fn with<T>(&self, use_book: impl FnOnce(&mut Book) -> T) -> T {
        use_book(&mut self.0.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// Flags other than 0 would ask for a password or override other programs.
    fn request(&self, name: &str, flags: u64) -> zbus::fdo::Result<()> {
        if flags != 0 {
            return Err(zbus::fdo::Error::InvalidArgs(format!("flags {flags}")));
        }
        self.with(|book| {
            if book.refuse {
                return Err(zbus::fdo::Error::AccessDenied("refused".to_owned()));
            }
            book.calls.push(name.to_owned());
            Ok(())
        })
    }
}

#[zbus::interface(name = "org.freedesktop.login1.Manager")]
impl Manager {
    #[allow(clippy::needless_pass_by_value, reason = "D-Bus arguments are owned")]
    fn inhibit(
        &self,
        what: String,
        who: String,
        why: String,
        mode: String,
    ) -> zbus::fdo::Result<zbus::zvariant::OwnedFd> {
        let failed = |err: io::Error| zbus::fdo::Error::Failed(err.to_string());
        let (lock, watch) = UnixStream::pair().map_err(failed)?;
        watch.set_nonblocking(true).map_err(failed)?;
        self.with(|book| {
            book.calls.push(format!("Inhibit {what} {who} {why}"));
            book.locks.push(Arc::new(HeldLock { what, mode, watch }));
        });
        Ok(zbus::zvariant::OwnedFd::from(OwnedFd::from(lock)))
    }

    fn list_inhibitors(&self) -> Vec<LockEntry> {
        self.with(|book| book.others.clone())
    }

    fn reboot_with_flags(&self, flags: u64) -> zbus::fdo::Result<()> {
        self.request("Reboot", flags)
    }

    fn power_off_with_flags(&self, flags: u64) -> zbus::fdo::Result<()> {
        self.request("PowerOff", flags)
    }

    fn can_hibernate(&self) -> String {
        self.with(|book| {
            let blocked = book.others.iter().any(|(what, _, _, mode, ..)| {
                mode == "block" && what.split(':').any(|what| what == "sleep")
            });
            match (book.cannot_hibernate, blocked) {
                (true, _) => "na",
                (false, true) => "inhibited",
                (false, false) => "yes",
            }
        })
        .to_owned()
    }

    fn hibernate_with_flags(&self, flags: u64) -> zbus::fdo::Result<()> {
        self.request("Hibernate", flags)
    }

    fn sleep(&self, flags: u64) -> zbus::fdo::Result<()> {
        self.request("Sleep", flags)
    }
}

/// The caller's session (`/org/freedesktop/login1/session/auto`).
struct Session(Manager);

#[zbus::interface(name = "org.freedesktop.login1.Session")]
impl Session {
    fn set_locked_hint(&self, locked: bool) -> zbus::fdo::Result<()> {
        self.0.with(|book| {
            if book.refuse {
                return Err(zbus::fdo::Error::AccessDenied("refused".to_owned()));
            }
            book.locked_hints.push(locked);
            Ok(())
        })
    }
}

/// The stand-in; it leaves its bus when dropped.
pub struct FakeLogind {
    manager: Manager,
    stop: Option<oneshot::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl FakeLogind {
    /// Starts serving on `bus`.
    ///
    /// # Errors
    /// Returns an error if the service cannot be set up within ten seconds.
    pub fn start(bus: &PrivateBus) -> io::Result<Self> {
        let manager = Manager::default();
        let (address, served) = (bus.address().to_owned(), manager.clone());
        let session = Session(manager.clone());
        let (ready_tx, ready) = mpsc::channel();
        let (stop, stopped) = oneshot::channel::<()>();
        let thread = std::thread::Builder::new().spawn(move || {
            let result = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|err| err.to_string())
                .and_then(|runtime| {
                    runtime.block_on(async {
                        let connection = async {
                            zbus::connection::Builder::address(address.as_str())?
                                .name("org.freedesktop.login1")?
                                .serve_at("/org/freedesktop/login1", served)?
                                .serve_at("/org/freedesktop/login1/session/auto", session)?
                                .build()
                                .await
                        }
                        .await
                        .map_err(|err: zbus::Error| err.to_string())?;
                        let _ = ready_tx.send(Ok(()));
                        let _ = stopped.await;
                        drop(connection);
                        Ok(())
                    })
                });
            if let Err(err) = result {
                let _ = ready_tx.send(Err(err));
            }
        })?;
        let fake = Self {
            manager,
            stop: Some(stop),
            thread: Some(thread),
        };
        ready
            .recv_timeout(Duration::from_secs(10))
            .map_err(io::Error::other)?
            .map_err(io::Error::other)?;
        Ok(fake)
    }

    /// Requests that would have put the machine to sleep, restarted it or powered it off.
    #[must_use]
    pub fn power_calls(&self) -> Vec<String> {
        self.manager.with(|book| {
            let calls = book.calls.iter();
            calls
                .filter(|call| !call.starts_with("Inhibit"))
                .cloned()
                .collect()
        })
    }

    /// The locks handed out so far, oldest first.
    #[must_use]
    pub fn locks(&self) -> Vec<Arc<HeldLock>> {
        self.manager.with(|book| book.locks.clone())
    }

    /// Every `SetLockedHint` so far, oldest first.
    #[must_use]
    pub fn locked_hints(&self) -> Vec<bool> {
        self.manager.with(|book| book.locked_hints.clone())
    }

    /// Lets another program hold a lock: `(what, who, why, mode)`, by another user.
    pub fn add_inhibitor(&self, what: &str, who: &str, why: &str, mode: &str) {
        self.manager.with(|book| {
            book.others.push((
                what.to_owned(),
                who.to_owned(),
                why.to_owned(),
                mode.to_owned(),
                0,
                1,
            ));
        });
    }

    /// Makes this a machine where hibernating is not set up.
    pub fn forbid_hibernating(&self) {
        self.manager.with(|book| book.cannot_hibernate = true);
    }

    /// From now on every request to sleep, restart or power off, and every locked hint, is refused.
    pub fn refuse_everything(&self) {
        self.manager.with(|book| book.refuse = true);
    }
}

impl Drop for FakeLogind {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}
