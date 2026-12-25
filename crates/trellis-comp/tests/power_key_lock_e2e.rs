//! The lock behind the power button, against a stand-in logind on a private D-Bus: it is
//! released by a crash, survives a reload without a gap, and follows the config.
//!
//! The helper is the real `trellis-awake hold-power-key`. The host's logind is never contacted.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use trellis_comp::awake_reload::spawn_holder_for;
use trellis_comp::logind::LogindBus;
use trellis_comp::power_key_lock::{HOLD_COMMAND, PowerKeyLock, status_path};
use trellis_test_support::{FakeLogind, PrivateBus};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// Set for the process that plays a compositor and gets killed: `<bus address>\n<directory>`.
const VICTIM: &str = "TRELLIS_TEST_POWER_KEY_VICTIM";

struct Setup {
    logind: FakeLogind,
    bus: PrivateBus,
    dir: PathBuf,
}

impl Setup {
    fn new(tag: &str) -> TestResult<Self> {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "trellis-power-key-{tag}-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir)?;
        let bus = PrivateBus::start(&format!("key-{tag}"))?;
        Ok(Self {
            logind: FakeLogind::start(&bus)?,
            bus,
            dir,
        })
    }

    fn lock(&self) -> PowerKeyLock {
        PowerKeyLock::new(LogindBus::at(self.bus.address()), &self.dir)
    }

    /// Whether grant number `index` is still held by any process.
    fn held(&self, index: usize) -> bool {
        self.logind.locks().get(index).is_some_and(|l| l.is_held())
    }

    /// Ends `lock`'s compositor the way a reload does.
    fn reload_exit(&self, lock: PowerKeyLock) -> TestResult<Helper> {
        let copy = lock.hand_over().ok_or("no lock to share")?;
        let program = Path::new(env!("CARGO_BIN_EXE_trellis-awake"));
        let child = spawn_holder_for(HOLD_COMMAND, program, &self.dir, copy)?;
        Ok(Helper(child))
    }
}

impl Drop for Setup {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// The helper process, stopped even when a test fails.
struct Helper(Child);

impl Helper {
    fn leaves(&mut self) -> bool {
        wait_until(|| matches!(self.0.try_wait(), Ok(Some(_))))
    }
}

impl Drop for Helper {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn wait_until(mut check: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        if check() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    check()
}

fn sync_until_held(lock: &mut PowerKeyLock) -> bool {
    wait_until(|| {
        lock.sync(true, Instant::now());
        lock.is_held()
    })
}

#[test]
fn the_lock_covers_the_power_key_and_follows_the_config() -> TestResult {
    let setup = Setup::new("config")?;
    let mut lock = setup.lock();
    lock.sync(false, Instant::now());
    std::thread::sleep(Duration::from_millis(200));
    assert!(setup.logind.locks().is_empty(), "turned off: none is taken");

    assert!(sync_until_held(&mut lock));
    let locks = setup.logind.locks();
    let granted = locks.first().ok_or("no lock")?;
    assert_eq!(
        (granted.what.as_str(), granted.mode.as_str()),
        ("handle-power-key", "block")
    );
    lock.sync(false, Instant::now());
    assert!(wait_until(|| !setup.held(0)), "turning it off releases it");
    assert!(sync_until_held(&mut lock), "and on again takes a new one");
    assert!(setup.held(1));

    lock.end_session();
    assert!(wait_until(|| !setup.held(1)), "logging out releases it");
    assert!(!status_path(&setup.dir).exists());
    Ok(())
}

#[test]
fn a_killed_compositor_leaves_the_button_to_logind() -> TestResult {
    if let Ok(target) = std::env::var(VICTIM) {
        let (address, dir) = target.split_once('\n').ok_or("bad target")?;
        let mut lock = PowerKeyLock::new(LogindBus::at(address), Path::new(dir));
        assert!(sync_until_held(&mut lock));
        std::thread::sleep(Duration::from_secs(60));
        return Ok(());
    }
    let setup = Setup::new("crash")?;
    let mut victim = Helper(
        Command::new(std::env::current_exe()?)
            .args(["--exact", "a_killed_compositor_leaves_the_button_to_logind"])
            .env(
                VICTIM,
                format!("{}\n{}", setup.bus.address(), setup.dir.display()),
            )
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?,
    );
    assert!(wait_until(|| setup.held(0)), "it holds the lock");
    std::thread::sleep(Duration::from_millis(100));
    assert!(setup.held(0));
    victim.0.kill()?;
    victim.0.wait()?;
    assert!(wait_until(|| !setup.held(0)), "SIGKILL releases it");
    Ok(())
}

#[test]
fn a_reload_has_no_moment_without_a_lock() -> TestResult {
    let setup = Setup::new("reload")?;
    let mut old = setup.lock();
    assert!(sync_until_held(&mut old));
    let mut helper = setup.reload_exit(old)?;
    // No compositor at all for a while.
    std::thread::sleep(Duration::from_millis(500));
    assert!(setup.held(0), "the helper holds it");

    let mut next = setup.lock();
    let covered = wait_until(|| {
        assert!(setup.held(0) || setup.held(1), "a gap");
        next.sync(true, Instant::now());
        next.is_held()
    });
    assert!(covered);
    assert!(helper.leaves(), "it leaves once it is not needed");
    assert!(wait_until(|| !setup.held(0)));
    assert!(setup.held(1));
    Ok(())
}

#[test]
fn the_helper_leaves_when_nobody_wants_the_lock() -> TestResult {
    for logout in [false, true] {
        let setup = Setup::new(if logout { "logout" } else { "off" })?;
        let mut old = setup.lock();
        assert!(sync_until_held(&mut old));
        let mut helper = setup.reload_exit(old)?;
        std::thread::sleep(Duration::from_millis(200));
        assert!(setup.held(0));
        let mut next = setup.lock();
        if logout {
            next.end_session();
        } else {
            next.sync(false, Instant::now());
        }
        assert!(helper.leaves());
        assert!(wait_until(|| !setup.held(0)));
    }
    Ok(())
}
