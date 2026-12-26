//! Runs a locker *program* against a headless compositor and kills it.
//!
//! The program is the real one, so it must not reach the machine it runs on: it gets no
//! environment but a home of its own and the test's compositor, and an empty `PATH`, so that it
//! finds no `fprintd-verify`. No key is typed, so PAM is never asked.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use trellis_comp::HeadlessWaylandServer;
use trellis_proto::TrellisConfig;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const DISPLAY: &str = "wayland-trellis-locker-0";

/// A started locker, ended with the test.
struct Locker(Child);

impl Drop for Locker {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// The compositor and its folder, removed with the test.
struct Desk {
    comp: HeadlessWaylandServer,
    dir: PathBuf,
}

impl Drop for Desk {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl Desk {
    fn new(tag: &str) -> Result<Self, Box<dyn std::error::Error>> {
        let dir = std::env::temp_dir().join(format!("trellis-{tag}-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("empty"))?;
        let config = TrellisConfig::default();
        let comp = HeadlessWaylandServer::bind_in_dir(&dir, DISPLAY, config, 800, 600)?;
        Ok(Self { comp, dir })
    }

    fn lock(&self, program: &Path, args: &[&str]) -> std::io::Result<Locker> {
        Command::new(program)
            .args(args)
            .env_clear()
            .env("HOME", &self.dir)
            .env("USER", "someone")
            .env("PATH", self.dir.join("empty"))
            .env("XDG_RUNTIME_DIR", &self.dir)
            .env("WAYLAND_DISPLAY", DISPLAY)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .spawn()
            .map(Locker)
    }

    /// Runs the compositor until `done` or for `limit`; whether `done` came true.
    fn run(
        &mut self,
        limit: Duration,
        done: impl Fn(&HeadlessWaylandServer) -> bool,
    ) -> Result<bool, Box<dyn std::error::Error>> {
        let end = Instant::now() + limit;
        while Instant::now() < end {
            self.comp.pump_once()?;
            if done(&self.comp) {
                return Ok(true);
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        Ok(false)
    }
}

/// Locked, with nothing of the desktop to be captured.
const fn is_locked(comp: &HeadlessWaylandServer) -> bool {
    let state = comp.state();
    state.is_session_locked() && state.core.privacy_gate().state().active
}

/// Locked, and a locker's surface is on the screen.
const fn is_covered(comp: &HeadlessWaylandServer) -> bool {
    is_locked(comp)
        && comp.state().lock_surface_count() >= 1
        && comp.state().is_lock_surface_committed()
}

/// Locks with `program`, kills it, checks that the session stays locked, and that the program can
/// be started again to take over.
///
/// # Errors
/// If any of that does not hold, or the test cannot be set up.
pub fn stays_locked_when_killed(tag: &str, program: &Path, args: &[&str]) -> TestResult {
    let mut desk = Desk::new(tag)?;
    let mut first = desk.lock(program, args)?;
    if !desk.run(Duration::from_secs(20), is_covered)? {
        return Err("the program did not lock the session".into());
    }

    first.0.kill()?; // SIGKILL: no time to tidy up, as in a crash
    first.0.wait()?;
    if desk.run(Duration::from_millis(500), |comp| !is_locked(comp))? {
        return Err("the session was unlocked when the locker died".into());
    }

    // Until a new lock begins, the compositor still counts the dead one's surface.
    let mut second = desk.lock(program, args)?;
    let begun = |comp: &HeadlessWaylandServer| !comp.state().is_lock_surface_committed();
    if !desk.run(Duration::from_secs(20), begun)?
        || !desk.run(Duration::from_secs(20), is_covered)?
    {
        return Err("a new locker could not take over".into());
    }
    // It holds the lock; one that was refused would have ended.
    if desk.run(Duration::from_millis(500), |comp| !is_locked(comp))?
        || second.0.try_wait()?.is_some()
    {
        return Err("the new locker does not hold the lock".into());
    }
    Ok(())
}
