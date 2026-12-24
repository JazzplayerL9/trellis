//! Stopping an answer that is under way when the user locks or turns on Privacy Blackout.
//!
//! The chain asks [`Watch::check`] before each provider, and runs the provider inside
//! [`Watch::during`], which asks again every [`POLL`]. When the answer is no, the provider's
//! whole process group is ended (SIGTERM, then SIGKILL after [`GRACE`]), so the MCP servers a
//! CLI started go with it. The state is only believed when it was read: a supervisor that
//! does not answer counts as a no, as in `trellis-workshop`'s `run_guarded`. No supervisor
//! socket at all means no session is running, which is fine.
//!
//! `run_guarded` itself is not reused: it collects output until the end and signals only the
//! one process, while here replies stream and the CLIs have children of their own.
//!
//! # Process groups
//! Each CLI leads its own group, so ending it never touches whoever started `trellis-ai`. The
//! price is that signals sent to `trellis-ai`'s group (Ctrl+C, the chat panel's stop) no longer
//! reach the CLI by themselves; [`Watch::end_on_signals`] passes them on. A group id may be
//! signalled only until its leader is reaped (the number can be reused after that), so
//! [`Watch::reap`] waits with `WNOWAIT` and reaps under the same lock signals are sent under.

use std::path::PathBuf;
use std::process::{Child, ExitStatus};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, mpsc};
use std::time::{Duration, Instant};

use rustix::process::{Pid, Signal, WaitId, WaitIdOptions, kill_process_group, waitid};

use crate::provider::ProviderError;

/// How often the state is read while a provider runs.
pub const POLL: Duration = Duration::from_secs(1);

/// How long a provider gets to end after SIGTERM.
pub const GRACE: Duration = Duration::from_secs(1);

/// Why the AI may not run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Paused {
    /// Privacy Blackout is on; locking the screen turns it on too.
    #[error("Privacy Blackout is on or the screen is locked; the AI is paused")]
    Blackout,
    /// The supervisor did not give a usable answer.
    #[error("The desktop's privacy state cannot be read, so the AI is paused")]
    Unreadable,
    /// `trellis-ai` was told to end.
    #[error("interrupted")]
    Interrupted,
}

/// Reads the state now: `None` means the AI may run.
pub type Check = Box<dyn FnMut() -> Option<Paused> + Send>;

/// A [`Check`] that asks the supervisor at `socket`.
///
/// # Errors
/// The I/O error if the runtime it needs cannot be made.
pub fn supervisor_check(socket: PathBuf) -> std::io::Result<Check> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    Ok(Box::new(move || {
        match runtime.block_on(trellis_client::query(&socket)) {
            Ok(answer) => trellis_client::require_clear(&answer)
                .err()
                .map(|_| Paused::Blackout),
            Err(error) => {
                tracing::warn!(%error, "cannot read the privacy state");
                Some(Paused::Unreadable)
            }
        }
    }))
}

#[derive(Debug, Default)]
struct Running {
    /// Why everything has to stop, once it does. Never cleared.
    stopped: Option<Paused>,
    /// The running CLI's process group, until it is reaped.
    group: Option<Pid>,
}

struct Shared {
    check: Mutex<Check>,
    running: Mutex<Running>,
    poll: Duration,
}

/// Whether the AI may (still) run, for one `ask`. Clones share their state.
#[derive(Clone)]
pub struct Watch(Arc<Shared>);

impl std::fmt::Debug for Watch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("Watch").field(&*self.running()).finish()
    }
}

impl Watch {
    /// A watch that reads the state with `check`, every `poll` while a provider runs.
    #[must_use]
    pub fn new(poll: Duration, check: Check) -> Self {
        Self(Arc::new(Shared {
            check: Mutex::new(check),
            running: Mutex::default(),
            poll,
        }))
    }

    fn running(&self) -> MutexGuard<'_, Running> {
        self.0
            .running
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Why everything has to stop, if it was already found out.
    #[must_use]
    pub fn stopped(&self) -> Option<Paused> {
        self.running().stopped
    }

    /// Reads the state now. Once it was a no, it stays a no for this `ask`.
    ///
    /// # Errors
    /// Why the AI may not run.
    pub fn check(&self) -> Result<(), Paused> {
        let read = self.stopped().or_else(|| {
            let mut check = self.0.check.lock().unwrap_or_else(PoisonError::into_inner);
            check()
        });
        read.map_or(Ok(()), |why| {
            self.stop(why);
            Err(why)
        })
    }

    /// Runs `work`, meanwhile reading the state and ending the running CLI when it is a no.
    pub fn during<T>(&self, work: impl FnOnce() -> T) -> T {
        std::thread::scope(|scope| {
            let (finished, ticks) = mpsc::channel::<()>();
            scope.spawn(move || {
                while ticks.recv_timeout(self.0.poll) == Err(mpsc::RecvTimeoutError::Timeout) {
                    if self.check().is_err() {
                        if ticks.recv_timeout(GRACE) == Err(mpsc::RecvTimeoutError::Timeout) {
                            self.kill();
                        }
                        return;
                    }
                }
            });
            let result = work();
            drop(finished);
            result
        })
    }

    /// Stops everything because of `why` (the first reason given is kept).
    fn stop(&self, why: Paused) {
        let mut running = self.running();
        running.stopped.get_or_insert(why);
        if let Some(group) = running.group {
            let _ = kill_process_group(group, Signal::TERM);
        }
    }

    /// Kills the running CLI's group at once.
    pub fn kill(&self) {
        let running = self.running();
        if let Some(group) = running.group {
            let _ = kill_process_group(group, Signal::KILL);
        }
    }

    /// Notes that `child`, the leader of its own process group, is the running CLI. If
    /// everything was stopped just before, it is killed.
    pub fn track(&self, child: &Child) {
        let mut running = self.running();
        running.group = i32::try_from(child.id()).ok().and_then(Pid::from_raw);
        let too_late = running.stopped.is_some();
        drop(running);
        if too_late {
            self.kill();
        }
    }

    /// Waits for the tracked `child` to exit. When everything was stopped, what is left of
    /// its group is killed first.
    ///
    /// # Errors
    /// The I/O error if waiting fails.
    pub fn reap(&self, child: &mut Child) -> std::io::Result<ExitStatus> {
        let group = self.running().group;
        if let Some(leader) = group {
            let options = WaitIdOptions::EXITED | WaitIdOptions::NOWAIT;
            while matches!(
                waitid(WaitId::Pid(leader), options),
                Err(rustix::io::Errno::INTR)
            ) {}
        }
        let mut running = self.running();
        if running.stopped.is_some()
            && let Some(group) = group
        {
            let _ = kill_process_group(group, Signal::KILL);
        }
        let status = child.wait();
        running.group = None;
        drop(running);
        status
    }

    /// Runs `work` on another thread and waits for it, giving up on it (it ends with the
    /// process) when everything is stopped. For blocking calls that cannot be cancelled.
    ///
    /// # Errors
    /// [`ProviderError::Failed`] when stopped.
    pub fn or_stop<T: Send + 'static>(
        &self,
        work: impl FnOnce() -> T + Send + 'static,
    ) -> Result<T, ProviderError> {
        let stopped = |why: Paused| Err(ProviderError::Failed(why.to_string()));
        if let Some(why) = self.stopped() {
            return stopped(why);
        }
        let (done, result) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = done.send(work());
        });
        loop {
            match result.recv_timeout(Duration::from_millis(50)) {
                Ok(value) => return Ok(value),
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    if let Some(why) = self.stopped() {
                        return stopped(why);
                    }
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    return Err(ProviderError::Failed("the request broke off".to_owned()));
                }
            }
        }
    }

    /// From now on, SIGTERM, SIGINT and SIGHUP end the running CLI's group and then this
    /// process, with the shell's exit status for that signal (128 + its number).
    ///
    /// # Errors
    /// The I/O error if the signals cannot be watched.
    pub fn end_on_signals(&self) -> std::io::Result<()> {
        use tokio::signal::unix::{SignalKind, signal};
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let (mut term, mut int, mut hup) = {
            let _guard = runtime.enter();
            (
                signal(SignalKind::terminate())?,
                signal(SignalKind::interrupt())?,
                signal(SignalKind::hangup())?,
            )
        };
        let watch = self.clone();
        std::thread::spawn(move || {
            let status = runtime.block_on(async {
                tokio::select! {
                    _ = term.recv() => 143,
                    _ = int.recv() => 130,
                    _ = hup.recv() => 129,
                }
            });
            watch.stop(Paused::Interrupted);
            let deadline = Instant::now() + GRACE;
            while watch.running().group.is_some() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(10));
            }
            watch.kill();
            std::process::exit(status);
        });
        Ok(())
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A watch that never stops anything.
    pub fn clear() -> Watch {
        Watch::new(POLL, Box::new(|| None))
    }

    #[test]
    fn a_no_stays_a_no() {
        let mut answers = [None, Some(Paused::Unreadable), None].into_iter();
        let watch = Watch::new(POLL, Box::new(move || answers.next().flatten()));
        assert_eq!(watch.check(), Ok(()));
        assert_eq!(watch.stopped(), None);
        assert_eq!(watch.check(), Err(Paused::Unreadable));
        assert_eq!(watch.check(), Err(Paused::Unreadable));
        assert_eq!(watch.stopped(), Some(Paused::Unreadable));
    }

    #[test]
    fn a_blocking_call_is_given_up_when_everything_stops() {
        let mut reads = 0;
        let watch = Watch::new(
            Duration::from_millis(20),
            Box::new(move || {
                reads += 1;
                (reads > 2).then_some(Paused::Blackout)
            }),
        );
        let started = Instant::now();
        let result = watch.during(|| watch.or_stop(|| std::thread::sleep(Duration::from_secs(30))));
        assert_eq!(
            result,
            Err(ProviderError::Failed(Paused::Blackout.to_string()))
        );
        assert!(started.elapsed() < Duration::from_secs(10));
        assert!(watch.or_stop(|| ()).is_err(), "and nothing new starts");
        assert_eq!(clear().or_stop(|| 5), Ok(5));
    }
}
