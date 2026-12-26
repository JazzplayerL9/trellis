//! Stopping an answer that is under way when the user locks or turns on Privacy Blackout.
//!
//! The chain asks [`Watch::check`] before each provider, and runs the provider inside
//! [`Watch::during`], which asks again every [`POLL`]. When the answer is no, the provider's
//! whole process group is ended (SIGTERM, then SIGKILL after [`GRACE`]), so the MCP servers a
//! CLI started go with it. The state is only believed when it was read: a supervisor that
//! does not answer, asked twice, counts as a no, as in `trellis-workshop`'s `run_guarded`. No
//! supervisor socket at all means no session is running, which is fine, except for the chat
//! panel: it runs inside a session, so there a missing socket is a supervisor that is gone.
//!
//! A provider that hangs is ended too, after [`ANSWER_LIMIT`].
//!
//! `run_guarded` itself is not reused: it collects output until the end and signals only the
//! one process, while here replies stream and the CLIs have children of their own.
//!
//! # Process groups
//! Each CLI runs in a group of its own, led by its [guard](crate::guard), so ending it never touches whoever started `trellis-ai`. The
//! price is that signals sent to `trellis-ai`'s group (Ctrl+C, the chat panel's stop) no longer
//! reach the CLI by themselves; [`Watch::end_on_signals`] passes them on. A group id may be
//! signalled only until its leader is reaped (the number can be reused after that). The guard is
//! reaped last; for a CLI that leads its own group, [`Watch::reap`] waits with `WNOWAIT` and reaps
//! under the same lock signals are sent under.
//!
//! A CLI is started through [`Watch::spawn`], which says beforehand that one is on its way:
//! whoever ends everything in that moment waits for it (up to [`GRACE`]), and it is killed as
//! soon as its group is known. The lock is not held while it starts, because `execve(2)` can
//! take long on a slow disk and the signals must not wait behind it.

use std::io;
use std::path::PathBuf;
use std::process::{Child, ExitStatus};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, mpsc};
use std::time::{Duration, Instant};

use rustix::process::{Pid, Signal, WaitId, WaitIdOptions, getpgid, kill_process_group, waitid};
use trellis_client::Answer;

use crate::provider::ProviderError;

/// How often the state is read while a provider runs.
pub const POLL: Duration = Duration::from_secs(1);

/// How long a provider gets to end after SIGTERM.
pub const GRACE: Duration = Duration::from_secs(1);

/// How long one provider may take to answer. Long enough for any real answer; it is there so
/// that a hung provider does not run forever.
pub const ANSWER_LIMIT: Duration = Duration::from_mins(30);

/// How long to wait before asking a supervisor again that did not answer.
const RETRY_AFTER: Duration = Duration::from_millis(250);

/// Why the AI may not run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Paused {
    /// Privacy Blackout is on; locking the screen turns it on too.
    #[error("Privacy Blackout is on or the screen is locked; the AI is paused")]
    Blackout,
    /// The supervisor did not give a usable answer.
    #[error("The desktop's privacy state cannot be read, so the AI is paused")]
    Unreadable,
    /// The provider took longer than [`ANSWER_LIMIT`].
    #[error("The AI did not finish in time and was stopped")]
    TooLong,
    /// `trellis-ai` was told to end.
    #[error("interrupted")]
    Interrupted,
}

/// Reads the state now: `None` means the AI may run.
pub type Check = Box<dyn FnMut() -> Option<Paused> + Send>;

/// A [`Check`] that asks the supervisor at `socket`, once more if it gives no answer: one
/// missed answer (it is restarting, or busy) must not end a reply. `in_session` says that
/// there has to be a supervisor.
///
/// # Errors
/// The I/O error if the runtime it needs cannot be made.
pub fn supervisor_check(socket: PathBuf, in_session: bool) -> io::Result<Check> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let read = move || match runtime.block_on(trellis_client::query(&socket)) {
        Ok(Answer::NoSession) if in_session => {
            tracing::warn!("the supervisor is gone");
            Some(Paused::Unreadable)
        }
        Ok(answer) => trellis_client::require_clear(&answer)
            .err()
            .map(|_| Paused::Blackout),
        Err(error) => {
            tracing::warn!(%error, "cannot read the privacy state");
            Some(Paused::Unreadable)
        }
    };
    Ok(Box::new(move || {
        let first = read();
        if first != Some(Paused::Unreadable) {
            return first;
        }
        std::thread::sleep(RETRY_AFTER);
        read()
    }))
}

fn pid_of(child: &Child) -> Option<Pid> {
    i32::try_from(child.id()).ok().and_then(Pid::from_raw)
}

#[derive(Debug, Default)]
struct Running {
    /// Why everything has to stop, once it does. Never cleared.
    stopped: Option<Paused>,
    /// The running CLI's process group, until it is reaped.
    group: Option<Pid>,
    /// A CLI is being started, and its group is not known yet.
    starting: bool,
}

/// Why [`Watch::spawn`] started nothing.
#[derive(Debug, thiserror::Error)]
pub enum SpawnError {
    /// Everything was stopped before.
    #[error(transparent)]
    Stopped(Paused),
    /// The program cannot be run.
    #[error(transparent)]
    Io(#[from] io::Error),
}

struct Shared {
    check: Mutex<Check>,
    running: Mutex<Running>,
    poll: Duration,
    limit: Duration,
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
        Self::with_limit(poll, ANSWER_LIMIT, check)
    }

    /// The same, giving each provider `limit` to answer.
    #[must_use]
    pub fn with_limit(poll: Duration, limit: Duration, check: Check) -> Self {
        Self(Arc::new(Shared {
            check: Mutex::new(check),
            running: Mutex::default(),
            poll,
            limit,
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

    /// Runs `work`, meanwhile reading the state and ending the running CLI when it is a no or
    /// it has run too long.
    pub fn during<T>(&self, work: impl FnOnce() -> T) -> T {
        std::thread::scope(|scope| {
            let (finished, ticks) = mpsc::channel::<()>();
            let started = Instant::now();
            scope.spawn(move || {
                while ticks.recv_timeout(self.0.poll) == Err(mpsc::RecvTimeoutError::Timeout) {
                    if started.elapsed() >= self.0.limit {
                        self.stop(Paused::TooLong);
                    }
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

    /// Runs `start`, whose child must not be in this process's group, and notes it as the running
    /// CLI. If everything was stopped meanwhile, it is killed at once.
    ///
    /// # Errors
    /// [`SpawnError::Stopped`] if everything was stopped before (`start` is not called), and
    /// the error of `start`.
    pub fn spawn(&self, start: impl FnOnce() -> io::Result<Child>) -> Result<Child, SpawnError> {
        {
            let mut running = self.running();
            if let Some(why) = running.stopped {
                return Err(SpawnError::Stopped(why));
            }
            running.starting = true;
        }
        let started = start();
        let mut running = self.running();
        running.starting = false;
        if let Ok(child) = &started {
            running.group = pid_of(child).and_then(|pid| getpgid(Some(pid)).ok());
            if running.stopped.is_some()
                && let Some(group) = running.group
            {
                let _ = kill_process_group(group, Signal::KILL);
            }
        }
        drop(running);
        Ok(started?)
    }

    /// Ends the running CLI's group, and one that is just being started. Returns when it is
    /// gone, or after [`GRACE`].
    fn end(&self) {
        self.stop(Paused::Interrupted);
        let deadline = Instant::now() + GRACE;
        let busy = || {
            let running = self.running();
            running.starting || running.group.is_some()
        };
        while busy() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        self.kill();
    }

    /// Waits for the tracked `child` to exit. When everything was stopped, what is left of
    /// its group is killed first.
    ///
    /// # Errors
    /// The I/O error if waiting fails.
    pub fn reap(&self, child: &mut Child) -> io::Result<ExitStatus> {
        let group = self.running().group;
        if let Some(pid) = pid_of(child) {
            let options = WaitIdOptions::EXITED | WaitIdOptions::NOWAIT;
            while matches!(
                waitid(WaitId::Pid(pid), options),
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
    pub fn end_on_signals(&self) -> io::Result<()> {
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
            watch.end();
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

    #[test]
    fn a_provider_that_never_finishes_is_ended() {
        let short = Duration::from_millis(100);
        let watch = Watch::with_limit(Duration::from_millis(20), short, Box::new(|| None));
        let started = Instant::now();
        let result = watch.during(|| watch.or_stop(|| std::thread::sleep(Duration::from_secs(30))));
        assert!(result.is_err());
        assert_eq!(watch.stopped(), Some(Paused::TooLong));
        assert!(started.elapsed() >= short && started.elapsed() < Duration::from_secs(10));
    }

    /// A child in its own group that would run for a minute.
    fn sleeper() -> io::Result<Child> {
        use std::os::unix::process::CommandExt as _;
        std::process::Command::new("sleep")
            .arg("60")
            .process_group(0)
            .spawn()
    }

    /// The signal comes after the program started and before anybody knows its group.
    #[test]
    fn a_signal_while_the_provider_starts_ends_it() -> Result<(), Box<dyn std::error::Error>> {
        let watch = clear();
        let (ended, end) = mpsc::channel();
        let stopper = watch.clone();
        let mut early = false;
        let mut child = watch.spawn(|| {
            let child = sleeper()?;
            std::thread::spawn(move || {
                stopper.end();
                let _ = ended.send(());
            });
            while watch.stopped().is_none() {
                std::thread::yield_now();
            }
            // Whoever ends everything would exit now if it did not wait.
            early = end.recv_timeout(Duration::from_millis(200)).is_ok();
            Ok(child)
        })?;
        let started = Instant::now();
        let status = watch.reap(&mut child)?;
        assert!(!early, "it left while a provider was starting");
        assert!(!status.success());
        assert!(started.elapsed() < Duration::from_secs(10), "it was ended");
        end.recv_timeout(Duration::from_secs(10))?;
        Ok(())
    }

    #[test]
    fn a_start_that_hangs_does_not_hold_the_end_up() -> Result<(), Box<dyn std::error::Error>> {
        let watch = clear();
        let mut child = watch.spawn(|| {
            let ended = watch.clone();
            let (done, end) = mpsc::channel();
            let started = Instant::now();
            std::thread::spawn(move || {
                ended.end();
                let _ = done.send(());
            });
            let in_time = end.recv_timeout(GRACE * 5);
            assert!(in_time.is_ok(), "it does not wait for ever");
            assert!(started.elapsed() >= GRACE, "it gave it time");
            sleeper()
        })?;
        // Nobody is left to end it, so whoever started it does.
        let started = Instant::now();
        while child.try_wait()?.is_none() && started.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(10));
        }
        let alive = child.try_wait()?.is_none();
        let _ = child.kill();
        let _ = child.wait();
        assert!(!alive, "it was killed");
        Ok(())
    }

    #[test]
    fn a_start_that_fails_is_over() {
        let watch = clear();
        let result = watch.spawn(|| Err(io::ErrorKind::NotFound.into()));
        assert!(matches!(result, Err(SpawnError::Io(_))));
        let started = Instant::now();
        watch.end();
        assert!(started.elapsed() < GRACE);
    }

    #[test]
    fn nothing_starts_once_everything_is_stopped() {
        let watch = clear();
        watch.stop(Paused::Blackout);
        let mut called = false;
        let result = watch.spawn(|| {
            called = true;
            sleeper()
        });
        assert!(matches!(result, Err(SpawnError::Stopped(Paused::Blackout))));
        assert!(!called);
    }

    #[test]
    fn a_missing_socket_is_fine_only_outside_a_session() -> io::Result<()> {
        let nowhere = std::env::temp_dir().join("trellis-ai-watch-test/none.sock");
        assert_eq!(supervisor_check(nowhere.clone(), false)?(), None);
        assert_eq!(supervisor_check(nowhere, true)?(), Some(Paused::Unreadable));
        Ok(())
    }
}
