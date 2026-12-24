//! The logind inhibitor across a compositor reload, with a socket pair instead of logind: like
//! logind, the test sees end-of-file on its end once *every* copy of the lock is closed.
//!
//! The helper is the real `trellis-awake hold-for-reload` process. Everything else is
//! in-process: headless servers in a fresh temp dir, never the host's logind.

use std::io::Read as _;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::Child;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use trellis_comp::HeadlessWaylandServer;
use trellis_comp::awake_reload::spawn_holder;
use trellis_comp::stay_awake::{InhibitGuard, ThreadedSleepBlocker};
use trellis_proto::TrellisConfig;
use trellis_proto::stay_awake::{AwakeCommand, StayAwakeLevel};

type TestResult = Result<(), Box<dyn std::error::Error>>;

struct Scratch(PathBuf);

impl Scratch {
    fn new(tag: &str) -> Result<Self, Box<dyn std::error::Error>> {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        Ok(Self(std::env::temp_dir().join(format!(
            "trellis-awake-reload-{tag}-{}-{nanos}",
            std::process::id()
        ))))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A fake logind: every granted lock is one end of a socket pair, the other end is kept here.
type Grants = Arc<Mutex<Vec<UnixStream>>>;

fn server(
    dir: &Path,
    grants: &Grants,
) -> Result<HeadlessWaylandServer, Box<dyn std::error::Error>> {
    let mut server = HeadlessWaylandServer::bind_in_dir(
        dir,
        "wayland-trellis-hold-0",
        TrellisConfig::default(),
        64,
        64,
    )?;
    server.freeze_spawns();
    let grants = Arc::clone(grants);
    let call = Arc::new(move || {
        let (lock, watch) = UnixStream::pair().map_err(|err| err.to_string())?;
        watch.set_nonblocking(true).map_err(|err| err.to_string())?;
        grants
            .lock()
            .map_err(|_| "poisoned".to_owned())?
            .push(watch);
        Ok(Box::new(OwnedFd::from(lock)) as InhibitGuard)
    });
    server.enable_stay_awake(dir, Box::new(ThreadedSleepBlocker::with_call(call)));
    Ok(server)
}

/// Whether grant number `index` is still held by anyone.
fn held(grants: &Grants, index: usize) -> Result<bool, Box<dyn std::error::Error>> {
    let mut watch = grants
        .lock()
        .map_err(|_| "poisoned")?
        .get(index)
        .ok_or("no such grant")?
        .try_clone()?;
    match watch.read(&mut [0_u8; 1]) {
        Ok(0) => Ok(false),
        Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => Ok(true),
        other => Err(format!("unexpected read: {other:?}").into()),
    }
}

/// Waits briefly for grant `index` to be released: another test forking its helper at this very
/// moment holds a copy of every descriptor until it execs.
fn wait_released(grants: &Grants, index: usize) -> TestResult {
    let deadline = Instant::now() + Duration::from_secs(2);
    while held(grants, index)? {
        if Instant::now() > deadline {
            return Err(format!("lock {index} is still held").into());
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    Ok(())
}

fn pump_until_held(server: &mut HeadlessWaylandServer) -> TestResult {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !server.state().stay_awake_status().sleep_inhibitor_held {
        if Instant::now() > deadline {
            return Err("the inhibitor was never granted".into());
        }
        server.pump_once()?;
        std::thread::sleep(Duration::from_millis(3));
    }
    Ok(server.pump_once()?)
}

/// Waits for the helper to exit by itself, well before its 30 s timeout.
fn wait_exit(helper: &mut Child) -> TestResult {
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        if helper.try_wait()?.is_some() {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    helper.kill()?;
    helper.wait()?;
    Err("the helper kept holding the lock".into())
}

/// Turns `sleep` on, then ends the compositor as a reload does. The helper now has the lock.
fn reload_exit(dir: &Path, grants: &Grants) -> Result<Child, Box<dyn std::error::Error>> {
    let mut old = server(dir, grants)?;
    old.state_mut()
        .apply_stay_awake(AwakeCommand::Set(StayAwakeLevel::Sleep));
    pump_until_held(&mut old)?;
    let lock = old.hand_over_stay_awake().ok_or("no lock to share")?;
    let helper = spawn_holder(Path::new(env!("CARGO_BIN_EXE_trellis-awake")), dir, lock)?;
    drop(old);
    Ok(helper)
}

#[test]
fn a_reload_never_drops_the_lock_and_the_helper_leaves_once_the_next_one_is_held() -> TestResult {
    let dir = Scratch::new("ok")?;
    let grants = Grants::default();
    let mut helper = reload_exit(&dir.0, &grants)?;
    // The gap: no compositor at all.
    std::thread::sleep(Duration::from_millis(400));
    assert!(helper.try_wait()?.is_none(), "the helper is waiting");
    assert!(held(&grants, 0)?, "sleep stays blocked during the reload");

    let mut next = server(&dir.0, &grants)?;
    assert_eq!(
        next.state().stay_awake_status().level,
        StayAwakeLevel::Sleep,
        "the level survives a reload"
    );
    pump_until_held(&mut next)?;
    wait_exit(&mut helper)?;
    wait_released(&grants, 0)?;
    assert!(held(&grants, 1)?, "the new one is held");

    // From here on the compositor alone decides.
    next.state_mut()
        .apply_stay_awake(AwakeCommand::Set(StayAwakeLevel::Off));
    wait_released(&grants, 1)?;
    Ok(())
}

#[test]
fn turning_stay_awake_off_or_logging_out_right_after_a_reload_releases_the_helper() -> TestResult {
    for logout in [false, true] {
        let dir = Scratch::new(if logout { "logout" } else { "off" })?;
        let grants = Grants::default();
        let mut helper = reload_exit(&dir.0, &grants)?;
        let mut next = server(&dir.0, &grants)?;
        if logout {
            next.end_stay_awake();
        } else {
            next.state_mut()
                .apply_stay_awake(AwakeCommand::Set(StayAwakeLevel::Off));
        }
        wait_exit(&mut helper)?;
        wait_released(&grants, 0)?;
    }
    Ok(())
}

#[test]
fn a_crash_releases_the_lock_and_the_next_login_starts_from_the_default() -> TestResult {
    let dir = Scratch::new("crash")?;
    let grants = Grants::default();
    let mut crashed = server(&dir.0, &grants)?;
    crashed
        .state_mut()
        .apply_stay_awake(AwakeCommand::Set(StayAwakeLevel::Sleep));
    pump_until_held(&mut crashed)?;
    drop(crashed);
    wait_released(&grants, 0)?;
    let login = server(&dir.0, &grants)?;
    assert_eq!(login.state().stay_awake_status().level, StayAwakeLevel::Off);
    Ok(())
}
