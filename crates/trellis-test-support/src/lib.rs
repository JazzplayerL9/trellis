//! # trellis-test-support
//!
//! Helpers for Trellis integration tests. Only ever a `[dev-dependencies]` entry.
//!
//! ## Writing executables without `ETXTBSY`
//! A test that writes a script and then runs it races every other test thread in the same
//! process. If another thread forks while our file is still open for writing, the child holds
//! that writable descriptor until it execs, and running the file in that window fails with
//! "Text file busy". [`install_executable`] pipes the bytes to `install(1)`, so the test process
//! never opens the destination (or any intermediate file) for writing, and no child forked by
//! another test thread can inherit a writable descriptor to it. (Writing a staging file
//! in-process and having `install` copy it still raced in practice, so nothing is written
//! in-process at all.)
//! Running the file afterwards is then deterministic, with no sleeps or retries.
//!
//! ## A private D-Bus
//! [`PrivateBus`] runs a throwaway `dbus-daemon`, so bus tests never see the host session bus.
//! [`FakeLogind`] is a stand-in `systemd-logind` on one: it only writes down what it is asked.
//!
//! ## Folders
//! [`scratch::ScratchDir`] is a folder for one test that is gone after it, failed or not.

mod dbus;
mod logind;
pub mod scratch;

use std::io;
use std::path::Path;
use std::process::Command;

/// See [`notes_folder`].
pub const NOTES: &str = "notes";

pub use dbus::PrivateBus;
pub use logind::{FakeLogind, HeldLock};

/// What the user asked, out of a `message` as a provider gets it: without the first line, which
/// says when it was sent. `None` if that line is missing.
#[must_use]
pub fn without_time(message: &str) -> Option<&str> {
    let (line, rest) = message.split_once("\n\n")?;
    let time = line.strip_prefix("[Trellis: sent ")?;
    (time.ends_with(" AM]") || time.ends_with(" PM]")).then_some(rest)
}

/// The folder `NOTES` in the test's folder `dir`, in which a stand-in for an AI's program can
/// write: it is where they keep their conversations in the home folder `dir/home`, all that they
/// are allowed.
///
/// # Errors
/// The I/O error if it cannot be made.
pub fn notes_folder(dir: &Path) -> io::Result<()> {
    let notes = dir.join(NOTES);
    std::fs::create_dir_all(&notes)?;
    let dir = dir.canonicalize()?;
    let projects = dir.join("home/.claude/projects");
    std::fs::create_dir_all(&projects)?;
    std::os::unix::fs::symlink(&notes, dir.join("home/.gemini"))?;
    for works_in in ["state/trellis/ai", "run/trellis/web-search"] {
        let name = dir.join(works_in).to_string_lossy().into_owned();
        let plain = |c: char| if c.is_ascii_alphanumeric() { c } else { '-' };
        let name: String = name.chars().map(plain).collect();
        std::os::unix::fs::symlink(&notes, projects.join(name))?;
    }
    Ok(())
}

/// Writes `contents` to `dest` with mode `0755`, race-free with respect to other test threads
/// spawning processes (see the crate docs).
///
/// # Errors
/// Returns an error if `install` cannot run, its stdin cannot be written, or it fails.
pub fn install_executable(dest: &Path, contents: &[u8]) -> io::Result<()> {
    use std::io::Write as _;
    let mut child = Command::new("install")
        .args(["-m", "755", "/dev/stdin"])
        .arg(dest)
        .stdin(std::process::Stdio::piped())
        .spawn()?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(contents)?;
    }
    let status = child.wait()?;
    if status.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "install {} failed: {status}",
            dest.display()
        )))
    }
}

/// Copies the existing file `source` to `dest` with mode `0755` through `install(1)` (for
/// example, a copy of `/bin/sleep` posing as a game binary), with the same race-freedom as
/// [`install_executable`].
///
/// # Errors
/// Returns an error if `install` cannot run or fails.
pub fn install_file(source: &Path, dest: &Path) -> io::Result<()> {
    let status = Command::new("install")
        .args(["-m", "755"])
        .arg(source)
        .arg(dest)
        .status()?;
    if status.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "install {} {} failed: {status}",
            source.display(),
            dest.display()
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn installed_scripts_run_immediately_even_under_concurrent_spawning() -> io::Result<()> {
        let dir = std::env::temp_dir().join(format!("trellis-test-support-{}", std::process::id()));
        std::fs::create_dir_all(&dir)?;
        // Other threads spawn processes continuously, the situation that produces ETXTBSY.
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let spawners: Vec<_> = (0..4)
            .map(|_| {
                let stop = stop.clone();
                std::thread::spawn(move || {
                    while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                        let _ = Command::new("/bin/true").status();
                    }
                })
            })
            .collect();
        let mut result = Ok(());
        for i in 0..200 {
            let script = dir.join(format!("s{i}"));
            install_executable(&script, b"#!/bin/sh\nexit 3\n")?;
            match Command::new(&script).status() {
                Ok(status) if status.code() == Some(3) => {}
                other => {
                    result = Err(io::Error::other(format!("run {i}: {other:?}")));
                    break;
                }
            }
        }
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
        for spawner in spawners {
            let _ = spawner.join();
        }
        std::fs::remove_dir_all(&dir)?;
        result
    }

    #[test]
    fn failures_are_reported() {
        let missing = Path::new("/nonexistent-dir-for-trellis-tests/x");
        assert!(install_executable(missing, b"x").is_err());
        assert!(install_file(Path::new("/nonexistent-source"), Path::new("/tmp/never")).is_err());
    }
}
