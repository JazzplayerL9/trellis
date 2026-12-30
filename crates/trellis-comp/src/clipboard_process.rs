//! Starting the clipboard keeper (`trellis-clip`) and keeping it running.
//!
//! The keeper reads every copy, so no other program may ever be in its place. A socket in the
//! file system cannot give that: whoever connects first is the keeper. So the session starts
//! the keeper itself and hands it one end of a socket pair that has no name.
//!
//! # Who holds what
//! - `trellis-comp --session` (`session_wrapper`), the process that outlives every live reload,
//!   makes the pair ([`keeper_channel`]), starts the keeper with one end as its standard input
//!   and starts it again when it ends ([`KeeperProcess`]).
//! - The other end goes to each compositor (`trellis-comp --drm --clip-fd N`), the same way as
//!   the Wayland socket. The compositor makes a fresh Wayland connection and sends it to the
//!   keeper over the channel (`wayland_headless::clipboard_keeper`).
//! - Both ends are close-on-exec, so no app of the session gets one: the keeper's is given to
//!   exactly that child, the compositor's is inheritable only while a compositor is started.
//!
//! So a live reload leaves the keeper and what it kept alone: the new compositor finds the same
//! channel and sends a new connection. When the wrapper and the compositor are gone, the
//! channel is closed and the keeper ends; the wrapper also ends it when the session is over.
//!
//! # The keeper's surroundings
//! Its environment is empty (no `LD_PRELOAD`, nothing it could be steered with), its folder is
//! `/`, and the program is the one next to `trellis-comp`, not one found through `PATH`. What
//! it does to shield itself is in `trellis-clip`'s `shield` module.
//!
//! # What this does not protect against
//! With Yama's `ptrace_scope` at 0 every program of the same user may trace the compositor and
//! the wrapper, so any of them can take their end of the channel and with it read every copy
//! (Arch's default is 1, which allows it to root and to parents only). A program that can
//! write to the folder of the programs can replace them.
//!
//! # Research (Rule #5; see `ATTRIBUTION.md`)
//! Mutter starts its own helpers with a connected socket (`WAYLAND_SOCKET`) and knows them by
//! that; `trellis-supervisor::helpers` does the same for AI helpers. Here the socket pair
//! carries connections instead of being one, because the helper lives longer than the compositor.

use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use rustix::net::{AddressFamily, SocketFlags, SocketType, socketpair};
use tracing::{info, warn};

/// File name of the keeper, installed next to `trellis-comp`.
pub const KEEPER_BINARY: &str = "trellis-clip";

/// How long to wait before the keeper is started again after it ended for the first time.
const FIRST_DELAY: Duration = Duration::from_secs(1);

/// The longest wait between two starts, and how long a keeper must have run for the wait to
/// begin again at [`FIRST_DELAY`].
const LONGEST_DELAY: Duration = Duration::from_secs(60);

/// Makes the channel between compositor and keeper: `(compositor's end, keeper's end)`, both
/// close-on-exec, keeping the bounds of messages.
///
/// # Errors
/// The OS error if no socket pair can be made.
pub fn keeper_channel() -> std::io::Result<(OwnedFd, OwnedFd)> {
    Ok(socketpair(
        AddressFamily::UNIX,
        SocketType::SEQPACKET,
        SocketFlags::CLOEXEC,
        None,
    )?)
}

/// How long to wait before the next start. Doubles with every keeper that did not last.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Backoff(Duration);

impl Backoff {
    /// The wait after a keeper that `lived` this long.
    fn after(&mut self, lived: Duration) -> Duration {
        if lived >= LONGEST_DELAY {
            self.0 = FIRST_DELAY;
        }
        let wait = self.0;
        self.0 = self.0.saturating_mul(2).min(LONGEST_DELAY);
        wait
    }
}

/// The keeper of one session: started by [`Self::poll`], started again when it ends, killed
/// when this is dropped.
#[derive(Debug)]
pub struct KeeperProcess {
    program: PathBuf,
    keepers_end: OwnedFd,
    compositors_end: OwnedFd,
    running: Option<(Child, Instant)>,
    /// When to start it; at once at first.
    start_at: Option<Instant>,
    backoff: Backoff,
}

impl KeeperProcess {
    /// Makes the channel for the keeper `program`. Nothing is started before [`Self::poll`].
    ///
    /// # Errors
    /// The OS error if the channel cannot be made.
    pub fn new(program: impl Into<PathBuf>) -> std::io::Result<Self> {
        let (compositors_end, keepers_end) = keeper_channel()?;
        Ok(Self {
            program: program.into(),
            keepers_end,
            compositors_end,
            running: None,
            start_at: None,
            backoff: Backoff(FIRST_DELAY),
        })
    }

    /// The end of the channel for the compositor.
    #[must_use]
    pub fn compositors_end(&self) -> BorrowedFd<'_> {
        self.compositors_end.as_fd()
    }

    /// The keeper's process, while it runs.
    #[must_use]
    pub fn pid(&self) -> Option<u32> {
        self.running.as_ref().map(|(child, _)| child.id())
    }

    /// Starts the keeper if it does not run and its wait is over. Call it regularly.
    pub fn poll(&mut self, now: Instant) {
        if let Some((child, since)) = &mut self.running {
            let status = match child.try_wait() {
                Ok(None) => return,
                Ok(Some(status)) => status.to_string(),
                Err(err) => err.to_string(),
            };
            let wait = self.backoff.after(now.saturating_duration_since(*since));
            warn!(status, again_in = ?wait, "the clipboard keeper ended");
            self.running = None;
            self.start_at = now.checked_add(wait);
        }
        if self.start_at.is_some_and(|at| now < at) {
            return;
        }
        match self.start() {
            Ok(child) => {
                info!(pid = child.id(), "started the clipboard keeper");
                self.running = Some((child, now));
            }
            Err(err) => {
                let wait = self.backoff.after(Duration::ZERO);
                warn!(error = %err, program = %self.program.display(), again_in = ?wait,
                    "the clipboard keeper cannot be started");
                self.start_at = now.checked_add(wait);
            }
        }
    }

    fn start(&self) -> std::io::Result<Child> {
        Command::new(&self.program)
            .arg("--handed-over")
            .env_clear()
            .current_dir("/")
            .stdin(Stdio::from(self.keepers_end.try_clone()?))
            .stdout(Stdio::null())
            .spawn()
    }
}

impl Drop for KeeperProcess {
    fn drop(&mut self) {
        if let Some((mut child, _)) = self.running.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt as _;
    use std::path::Path;

    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// A folder with a stand-in for the keeper that runs `script`.
    struct StandIn(PathBuf);

    impl StandIn {
        fn new(name: &str, script: &str) -> std::io::Result<Self> {
            let dir =
                std::env::temp_dir().join(format!("trellis-kp-{name}-{}", std::process::id()));
            std::fs::create_dir_all(&dir)?;
            let text = script.replace("DIR", &dir.display().to_string());
            let program = dir.join(KEEPER_BINARY);
            std::fs::write(&program, format!("#!/bin/sh\n{text}\n"))?;
            std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700))?;
            Ok(Self(dir))
        }

        fn program(&self) -> PathBuf {
            self.0.join(KEEPER_BINARY)
        }
    }

    impl Drop for StandIn {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn read_when_whole(path: &Path) -> Result<String, Box<dyn std::error::Error>> {
        for _ in 0..1000 {
            if let Ok(text) = std::fs::read_to_string(path)
                && text.ends_with("end\n")
            {
                return Ok(text);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        Err("the stand-in wrote nothing".into())
    }

    /// Polls at `now` until the running keeper's end was noticed.
    fn until_ended(keeper: &mut KeeperProcess, now: Instant) -> TestResult {
        for _ in 0..1000 {
            keeper.poll(now);
            if keeper.pid().is_none() {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        Err("the keeper did not end".into())
    }

    #[test]
    fn the_wait_doubles_up_to_a_minute_and_starts_over_after_a_long_run() {
        let mut backoff = Backoff(FIRST_DELAY);
        let waits: Vec<u64> = (0..8)
            .map(|_| backoff.after(Duration::ZERO).as_secs())
            .collect();
        assert_eq!(waits, [1, 2, 4, 8, 16, 32, 60, 60]);
        assert_eq!(backoff.after(Duration::from_secs(59)).as_secs(), 60);
        assert_eq!(backoff.after(LONGEST_DELAY).as_secs(), 1);
        assert_eq!(backoff.after(Duration::ZERO).as_secs(), 2);
    }

    #[test]
    fn the_keeper_gets_an_empty_environment_and_no_descriptor_but_its_end() -> TestResult {
        // The shell sets PWD, SHLVL and _ itself. `$$` is the shell, whose own descriptors
        // are looked at; 255 or 10 is the script it reads.
        let stand_in = StandIn::new(
            "env",
            "{ /usr/bin/env; for f in /proc/$$/fd/*; do echo \"fd ${f##*/} $(readlink $f)\"; done; \
             echo \"args $*\"; echo end; } > DIR/out",
        )?;
        let mut keeper = KeeperProcess::new(stand_in.program())?;
        keeper.poll(Instant::now());
        let out = read_when_whole(&stand_in.0.join("out"))?;
        for line in out.lines() {
            let known = [
                "PWD=/",
                "SHLVL=",
                "_=",
                "fd ",
                "args --handed-over",
                "end",
                "OLDPWD",
            ];
            assert!(
                known.iter().any(|start| line.starts_with(start)),
                "in the environment: {line}"
            );
        }
        assert!(out.contains("args --handed-over\n"));
        let sockets: Vec<&str> = out
            .lines()
            .filter(|line| line.starts_with("fd ") && line.contains("socket:"))
            .collect();
        assert_eq!(sockets.len(), 1, "{sockets:?}");
        assert!(sockets.iter().all(|line| line.starts_with("fd 0 ")));
        Ok(())
    }

    #[test]
    fn a_keeper_that_ends_is_started_again_after_a_wait_that_grows() -> TestResult {
        let stand_in = StandIn::new("again", "exit 1")?;
        let mut keeper = KeeperProcess::new(stand_in.program())?;
        let start = Instant::now();
        let at = |seconds: u64| start + Duration::from_secs(seconds);
        keeper.poll(start);
        let first = keeper.pid();
        assert!(first.is_some(), "started at once");
        until_ended(&mut keeper, start)?;
        keeper.poll(start + Duration::from_millis(999));
        assert_eq!(keeper.pid(), None, "started again too early");
        keeper.poll(at(1));
        assert!(keeper.pid().is_some_and(|pid| Some(pid) != first));
        until_ended(&mut keeper, at(1))?;
        keeper.poll(at(2));
        assert_eq!(keeper.pid(), None, "the wait did not grow");
        keeper.poll(at(3));
        assert!(keeper.pid().is_some());
        Ok(())
    }

    #[test]
    fn a_missing_program_is_tried_again_and_a_running_one_ends_with_its_owner() -> TestResult {
        let stand_in = StandIn::new("missing", "exec sleep 60")?;
        let mut keeper = KeeperProcess::new(stand_in.0.join("nothing"))?;
        let start = Instant::now();
        keeper.poll(start);
        assert_eq!(keeper.pid(), None);
        keeper.program = stand_in.program();
        keeper.poll(start);
        assert_eq!(keeper.pid(), None, "tried again without a wait");
        keeper.poll(start + FIRST_DELAY);
        let pid = keeper.pid().ok_or("not started")?;
        drop(keeper);
        assert!(!Path::new(&format!("/proc/{pid}")).exists());
        Ok(())
    }
}
