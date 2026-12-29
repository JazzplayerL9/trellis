//! A real `shpool` gives a new terminal the session's environment.
//!
//! It runs with a socket, home and runtime directory of its own, never the user's daemon.
//! Skipped if `shpool` is not installed.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use trellis_comp::shpool_config::attach_command;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// The daemon and its folder, gone on drop.
struct Daemon(Child, PathBuf);

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
        let _ = std::fs::remove_dir_all(&self.1);
    }
}

fn shpool(dir: &Path) -> Command {
    let mut command = Command::new("shpool");
    command
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", dir)
        .env("XDG_RUNTIME_DIR", dir)
        .current_dir(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    command
}

fn wait_for(what: &str, mut done: impl FnMut() -> bool) -> TestResult {
    let start = Instant::now();
    while !done() {
        if start.elapsed() > Duration::from_secs(10) {
            return Err(format!("timed out waiting for {what}").into());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    Ok(())
}

#[test]
fn a_terminal_knows_the_session_bus_and_wayland() -> TestResult {
    if Command::new("shpool").arg("version").output().is_err() {
        return Ok(());
    }
    let dir = std::env::temp_dir().join(format!("trellis-shpool-env-{}", std::process::id()));
    std::fs::create_dir_all(&dir)?;
    let socket = dir.join("s");
    let daemon = shpool(&dir)
        .arg("--socket")
        .arg(&socket)
        .arg("daemon")
        .spawn()?;
    let _daemon = Daemon(daemon, dir.clone());
    wait_for("the daemon", || socket.exists())?;

    let attach = attach_command(&dir);
    let status = shpool(&dir)
        .arg("--socket")
        .arg(&socket)
        .args(attach.iter().skip(1))
        .args([
            "-b",
            "--cmd",
            "/bin/sh -c 'env > env.tmp; mv env.tmp env'",
            "t",
        ])
        .args(["--dir", "."])
        .env("DBUS_SESSION_BUS_ADDRESS", "unix:path=/nowhere/bus")
        .env("WAYLAND_DISPLAY", "wayland-test")
        .env("COLORTERM", "truecolor")
        .env("NOT_FORWARDED", "1")
        .status()?;
    assert!(status.success());
    wait_for("the shell", || dir.join("env").exists())?;
    let env = std::fs::read_to_string(dir.join("env"))?;
    let has = |line: &str| env.lines().any(|l| l == line);
    assert!(
        has("DBUS_SESSION_BUS_ADDRESS=unix:path=/nowhere/bus"),
        "{env}"
    );
    assert!(has("WAYLAND_DISPLAY=wayland-test"), "{env}");
    assert!(has("COLORTERM=truecolor"), "{env}");
    assert!(!env.contains("NOT_FORWARDED"), "{env}");
    Ok(())
}
