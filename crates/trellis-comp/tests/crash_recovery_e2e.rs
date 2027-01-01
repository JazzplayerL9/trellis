//! What the compositor does for the session to go on after a crash: it says what guards the
//! user before any program can know, starts locked, and never leaves a locked screen without a
//! lock program. The session's process is tested in `session_wrapper`.

#[path = "clipboard_support/mod.rs"]
mod clipboard_support;

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use clipboard_support::lock::Lock;
use clipboard_support::{Desktop, TestResult, check};
use trellis_comp::crash_recovery::{GuardWatch, Guards, Reason, TakeOver, guard_channel};
use trellis_comp::stay_awake::{ThreadedSleepBlocker, write_trigger};
use trellis_comp::{KeyModifiers, KeySymbol};
use trellis_proto::stay_awake::AwakeCommand;
use trellis_test_support::install_executable;

const LOCKED: Guards = Guards {
    locked: true,
    ..Guards::NONE
};

/// A desktop that started after a crash, if `over` says so. Its lock program only writes a
/// line to a file.
fn start(
    name: &str,
    over: Option<TakeOver>,
) -> Result<(Desktop, GuardWatch), Box<dyn std::error::Error>> {
    let mut desktop = Desktop::start_with(name, "[privacy]\nblackout_on_screen_lock = false\n")?;
    let program = desktop.dir.join("locker");
    let log = desktop.dir.join("lockers");
    let script = format!("#!/bin/sh\necho \"$1\" >> '{}'\n", log.display());
    install_executable(&program, script.as_bytes())?;
    desktop.server.set_locker_program(program);
    let (end, watch) = guard_channel()?;
    desktop.server.enable_crash_recovery(Some(end), over);
    Ok((desktop, watch))
}

fn lockers(dir: &Path) -> usize {
    std::fs::read_to_string(dir.join("lockers")).map_or(0, |text| text.lines().count())
}

fn pump(desktop: &mut Desktop, time: Duration, done: impl Fn(&Desktop) -> bool) -> TestResult {
    let end = Instant::now() + time;
    while Instant::now() < end && !done(desktop) {
        desktop.server.pump_once()?;
        std::thread::sleep(Duration::from_millis(5));
    }
    Ok(())
}

#[test]
fn it_says_what_guards_the_user_as_soon_as_that_changes() -> TestResult {
    let (mut desktop, mut watch) = start("guards", None)?;
    assert_eq!(watch.latest(), Guards::NONE);

    let blackout = (KeyModifiers::SUPER_SHIFT, KeySymbol::Letter('p'));
    desktop.server.simulate_key(blackout.0, blackout.1)?;
    let latest = watch.latest();
    assert!(latest.blackout && latest.clipboard_masked && !latest.locked);
    desktop.server.simulate_key(blackout.0, blackout.1)?;
    assert!(!watch.latest().blackout);

    // Before the lock program has even started: the user has pressed the keys and walks away.
    let lock_keys = (KeyModifiers::SUPER_SHIFT, KeySymbol::Letter('l'));
    desktop.server.simulate_key(lock_keys.0, lock_keys.1)?;
    assert!(!desktop.server.state().is_session_locked());
    assert!(watch.latest().locked);

    let lock = Lock::close(&mut desktop.server)?;
    assert!(watch.latest().locked);
    lock.open(&mut desktop.server)?;
    assert!(!watch.latest().locked);

    // Another program's lock counts as well, and its death unlocks nothing.
    let lock = Lock::ask(&mut desktop.server)?;
    desktop.server.pump_once()?;
    assert!(watch.latest().locked);
    drop(lock);
    pump(&mut desktop, Duration::from_millis(100), |_| false)?;
    assert!(desktop.server.state().is_session_locked());
    assert!(watch.latest().locked);
    Ok(())
}

#[test]
fn after_a_crash_it_starts_locked_and_only_a_lock_program_opens_it() -> TestResult {
    let after = TakeOver {
        reason: Reason::Crash,
        guards: LOCKED,
    };
    let (mut desktop, mut watch) = start("start-locked", Some(after))?;
    // Before the first program was let in.
    assert!(desktop.server.state().is_session_locked());
    assert_eq!(watch.latest(), LOCKED, "a second crash finds it locked too");

    // No shortcut works, and no window that opens gets the keyboard.
    let outcome = desktop
        .server
        .simulate_key(KeyModifiers::SUPER_CTRL, KeySymbol::Letter('d'))?;
    assert!(outcome.is_none());
    let run = desktop.open()?;
    pump(&mut desktop, Duration::from_millis(100), |_| false)?;
    assert!(desktop.server.state().is_session_locked());
    drop(run);

    let dir = desktop.dir.clone();
    pump(&mut desktop, Duration::from_secs(5), |_| lockers(&dir) > 0)?;
    // The stand-in ends at once, and one that ended is replaced after a second: on a busy machine
    // the next one may be there already.
    assert!(lockers(&dir) >= 1, "no lock program was started");

    // Another program gets no lock that it could open again.
    let stranger = Lock::ask(&mut desktop.server)?.wait(&mut desktop.server)?;
    assert!(stranger.open(&mut desktop.server).is_err(), "it was opened");
    assert!(desktop.server.state().is_session_locked() && watch.latest().locked);

    // This process stands in for the lock program.
    desktop.server.count_as_locker(std::process::id());
    let lock = Lock::close(&mut desktop.server)?;
    lock.open(&mut desktop.server)?;
    assert_eq!(watch.latest(), Guards::NONE);
    Ok(())
}

#[test]
fn a_lock_program_that_dies_is_replaced_and_the_screen_stays_locked() -> TestResult {
    let (mut desktop, _watch) = start("locker-dies", None)?;
    let dir = desktop.dir.clone();
    let lock = Lock::close(&mut desktop.server)?;
    pump(&mut desktop, Duration::from_millis(200), |_| false)?;
    assert_eq!(lockers(&dir), 0, "not while one is there");
    drop(lock);
    pump(&mut desktop, Duration::from_secs(5), |_| lockers(&dir) > 0)?;
    assert_eq!(lockers(&dir), 1);
    // Not one after another without a pause, but again and again.
    pump(&mut desktop, Duration::from_millis(500), |_| false)?;
    assert_eq!(lockers(&dir), 1);
    pump(&mut desktop, Duration::from_secs(5), |_| lockers(&dir) > 1)?;
    assert_eq!(lockers(&dir), 2);
    assert!(desktop.server.state().is_session_locked());
    desktop.server.count_as_locker(std::process::id());
    Lock::close(&mut desktop.server)?.open(&mut desktop.server)
}

#[test]
fn blackout_is_on_again_after_a_crash_locked_or_not() -> TestResult {
    for locked in [false, true] {
        let guards = Guards {
            locked,
            blackout: true,
            clipboard_masked: true,
        };
        let after = TakeOver {
            reason: Reason::SafeMode,
            guards,
        };
        let (mut desktop, mut watch) = start("blackout-again", Some(after))?;
        assert_eq!(watch.latest(), guards);
        if locked {
            desktop.server.count_as_locker(std::process::id());
            Lock::close(&mut desktop.server)?.open(&mut desktop.server)?;
        }
        let privacy = desktop.server.state().core.privacy_gate().state();
        check(privacy.active, "unlocking ended the blackout")?;
    }
    Ok(())
}

#[test]
fn a_lock_that_was_only_asked_for_is_not_lost_with_the_compositor() -> TestResult {
    // The supervisor announces its lock program before it sleeps.
    let (mut desktop, mut watch) = start("announced", None)?;
    let blocker = ThreadedSleepBlocker::with_call(Arc::new(|| Err("none here".to_owned())));
    let dir = desktop.dir.clone();
    desktop.server.enable_stay_awake(&dir, Box::new(blocker));
    write_trigger(&dir, AwakeCommand::WillLock)?;
    pump(&mut desktop, Duration::from_millis(100), |_| false)?;
    assert!(watch.latest().locked && !desktop.server.state().is_session_locked());
    assert_eq!(lockers(&dir), 0, "it was started elsewhere");

    // The compositor crashed before it saw the request.
    write_trigger(&dir, AwakeCommand::WillLock)?;
    let over = TakeOver {
        reason: Reason::Crash,
        guards: Guards::NONE,
    };
    desktop.server.enable_crash_recovery(None, Some(over));
    assert!(desktop.server.state().is_session_locked());
    Ok(())
}
