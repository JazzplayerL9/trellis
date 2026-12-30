//! The program `trellis-clip` as a process of its own, started the way a Trellis session starts
//! it, against the real compositor (headless).

use std::path::Path;
use std::time::{Duration, Instant};

use clipboard_support::{Channels, Desktop, TEXT, TestResult, check};
use trellis_comp::clipboard_process::KeeperProcess;
use trellis_comp::{KeyModifiers, KeySymbol};

#[path = "../../trellis-comp/tests/clipboard_support/mod.rs"]
mod clipboard_support;

const KEEPER: &str = env!("CARGO_BIN_EXE_trellis-clip");

/// A desktop with the real keeper.
fn start(name: &str) -> Result<(Desktop, KeeperProcess), Box<dyn std::error::Error>> {
    let mut keeper = KeeperProcess::new(KEEPER)?;
    keeper.poll(Instant::now());
    let dir = std::env::temp_dir().join(format!("trellis-wl-{name}-{}", std::process::id()));
    // The keeper's end stays with `KeeperProcess`; what stands in for it here is unused.
    let (_, unused) = trellis_comp::clipboard_process::keeper_channel()?;
    let channel = Channels {
        compositors: keeper.compositors_end().try_clone_to_owned()?,
        keepers: unused,
    };
    let mut desktop = Desktop::start_in(dir, channel)?;
    desktop.wait_for_keeper()?;
    Ok((desktop, keeper))
}

/// Whether the process is gone, or dead and not collected yet, within some seconds.
fn ends(pid: u32) -> bool {
    let stat = format!("/proc/{pid}/stat");
    (0..500).any(|_| {
        let over = std::fs::read_to_string(&stat).map_or(true, |stat| {
            stat.rsplit(") ").next().is_some_and(|s| s.starts_with('Z'))
        });
        if !over {
            std::thread::sleep(Duration::from_millis(10));
        }
        over
    })
}

#[test]
fn the_confined_process_keeps_a_copy_over_a_reload() -> TestResult {
    let (mut desktop, mut keeper) = start("p1")?;
    let pid = keeper.pid().ok_or("the keeper does not run")?;
    let status = std::fs::read_to_string(format!("/proc/{pid}/status"))?;
    for line in ["NoNewPrivs:\t1", "Seccomp:\t2"] {
        check(status.contains(line), &format!("{line} is missing"))?;
    }
    // Not dumpable: its memory and descriptors are closed to other programs of the user.
    let is_root = std::fs::read(Path::new("/proc/self/environ")).is_ok()
        && std::fs::read_dir(format!("/proc/{pid}/fd")).is_ok();
    check(!is_root, "the keeper's descriptors can be listed")?;

    let mut writer = desktop.open()?;
    let long = "a line of text\n".repeat(20_000);
    desktop.copy_and_wait(&mut writer, &[(TEXT, &long)], 1)?;
    check(writer.app.asked == [TEXT], "the copy was not read")?;
    drop(writer);

    let mut desktop = desktop.reload(Duration::from_millis(300))?;
    keeper.poll(Instant::now());
    check(keeper.pid() == Some(pid), "it is not the same process")?;
    let mut reader = desktop.open_and_wait_for_offer()?;
    check(
        desktop.paste(&mut reader, TEXT)? == long,
        "the copy did not survive the reload",
    )
}

#[test]
fn a_keeper_that_was_killed_is_replaced_and_the_clipboard_works_again() -> TestResult {
    let (mut desktop, mut keeper) = start("p2")?;
    let pid = keeper.pid().ok_or("the keeper does not run")?;
    let target = i32::try_from(pid)?;
    let target = rustix::process::Pid::from_raw(target).ok_or("no pid")?;
    rustix::process::kill_process(target, rustix::process::Signal::KILL)?;
    check(ends(pid), "it was not killed")?;
    desktop.idle(Duration::from_secs(10), |desktop| {
        !desktop.server.clipboard_keeper_connected()
    })?;
    keeper.poll(Instant::now());
    keeper.poll(Instant::now() + Duration::from_secs(2));
    check(
        keeper.pid().is_some_and(|new| new != pid),
        "no new keeper was started",
    )?;
    desktop.wait_for_keeper()?;
    let mut writer = desktop.open()?;
    desktop.copy_and_wait(&mut writer, &[(TEXT, "again")], 1)?;
    drop(writer);
    let mut reader = desktop.open_and_wait_for_offer()?;
    check(
        desktop.paste(&mut reader, TEXT)? == "again",
        "the new keeper keeps nothing",
    )
}

#[test]
fn the_keeper_ends_when_the_compositors_side_is_gone() -> TestResult {
    let (compositors, keepers) = trellis_comp::clipboard_process::keeper_channel()?;
    let mut child = std::process::Command::new(KEEPER)
        .arg("--handed-over")
        .env_clear()
        .stdin(keepers)
        .spawn()?;
    std::thread::sleep(Duration::from_millis(300));
    check(child.try_wait()?.is_none(), "it did not wait")?;
    // As when the session's process and the compositor are killed: nobody says goodbye.
    drop(compositors);
    let ended = ends(child.id());
    let _ = child.kill();
    let status = child.wait()?;
    check(ended && status.success(), "the keeper outlived the session")
}

#[test]
fn a_copy_in_a_blackout_that_was_over_before_the_keeper_looked_is_not_read() -> TestResult {
    use rustix::process::{Pid, Signal, kill_process};
    let (mut desktop, keeper) = start("p3")?;
    let pid = keeper.pid().ok_or("the keeper does not run")?;
    let pid = Pid::from_raw(i32::try_from(pid)?).ok_or("no pid")?;
    let mut writer = desktop.open()?;

    // The keeper stands still, so it finds all of it at once: on, copy, off.
    kill_process(pid, Signal::STOP)?;
    let toggle = |desktop: &mut Desktop| {
        desktop
            .server
            .simulate_key(KeyModifiers::SUPER_SHIFT, KeySymbol::Letter('p'))
    };
    toggle(&mut desktop)?;
    desktop.copy(&mut writer, &[(TEXT, "in private")])?;
    toggle(&mut desktop)?;
    desktop.idle(Duration::from_millis(50), |_| false)?;
    kill_process(pid, Signal::CONT)?;
    let _ = desktop.work(&mut writer, Duration::from_millis(500), |_, _| false)?;
    check(writer.app.asked.is_empty(), "the private copy was read")?;

    // The pause is over all the same.
    desktop.copy_and_wait(&mut writer, &[(TEXT, "in public")], 1)?;
    check(writer.app.asked == [TEXT], "nothing is read after it")
}
