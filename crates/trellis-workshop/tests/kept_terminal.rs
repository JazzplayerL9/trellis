//! The project of a terminal whose shell a real `shpool` keeps.
//!
//! It runs with a socket, home and runtime directory of its own, never the user's daemon, and
//! `script` plays the terminal. Skipped if `shpool` is not installed.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use trellis_test_support::scratch::ScratchDir;
use trellis_workshop::discover::{Evidence, is_terminal, project_of_process};

type TestResult = Result<(), Box<dyn std::error::Error>>;

struct Killer(Child);

impl Drop for Killer {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn isolated(program: &str, dir: &Path) -> Command {
    let mut command = Command::new(program);
    command
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", dir)
        .env("SHELL", "/bin/sh")
        .env("TERM", "xterm")
        .env("XDG_RUNTIME_DIR", dir)
        .current_dir(dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    command
}

fn soon(mut done: impl FnMut() -> bool) -> bool {
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(10) {
        if done() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    false
}

/// A terminal with a session of its own, whose shell starts in `at`. A name is looked for in every
/// daemon of the user, so it has to be one of a kind, as those of Trellis are.
fn terminal(dir: &Path, name: &str, at: &Path) -> std::io::Result<Killer> {
    let attach = format!(
        "shpool --socket {}/s attach --dir {} {name}-{}",
        dir.display(),
        at.display(),
        std::process::id()
    );
    isolated("script", dir)
        .args(["-qfc", &attach, "/dev/null"])
        .spawn()
        .map(Killer)
}

#[test]
fn each_kept_terminal_has_the_project_its_shell_is_in() -> TestResult {
    if Command::new("shpool").arg("version").output().is_err() {
        return Ok(());
    }
    let dir = ScratchDir::new("kept")?;
    let project = |name: &str| -> std::io::Result<PathBuf> {
        let at = dir.join(name);
        std::fs::create_dir_all(at.join(".git"))?;
        Ok(at)
    };
    let (game, song) = (project("game")?, project("song")?);
    let _daemon = Killer(
        isolated("shpool", &dir)
            .arg("--socket")
            .arg(dir.join("s"))
            .arg("daemon")
            .spawn()?,
    );
    assert!(soon(|| dir.join("s").exists()), "the daemon");

    let open = [
        (terminal(&dir, "one", &game)?, Some(game)),
        (terminal(&dir, "two", &song)?, Some(song)),
        (terminal(&dir, "three", &dir)?, None),
    ];
    for (window, wanted) in &open {
        let pid = window.0.id();
        assert!(soon(|| is_terminal(pid)), "a terminal");
        let Some(wanted) = wanted else {
            assert_eq!(project_of_process(pid, Some(&dir)), None);
            continue;
        };
        let mut found = None;
        soon(|| {
            found = project_of_process(pid, Some(&dir)).map(|m| (m.root, m.evidence));
            // Until the shell is there, only the folder in the command line is.
            matches!(found, Some((_, Evidence::WorkingDirectory)))
        });
        assert_eq!(found, Some((wanted.clone(), Evidence::WorkingDirectory)));
    }
    Ok(())
}
