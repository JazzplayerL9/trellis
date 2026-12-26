//! What `trellis-ai ask` and `trellis-conjure` print on a real terminal (a pseudoterminal of a
//! given width) and into a pipe. The AI is a shell script; each run has a cleared environment
//! and a temporary home.

use std::fs::File;
use std::io::Read as _;
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

use rustix::pty::{OpenptFlags, grantpt, openpt, ptsname, unlockpt};
use rustix::termios::{Winsize, tcsetwinsize};
use trellis_test_support::install_executable;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// How long anything may take before the test fails.
const PATIENCE: Duration = Duration::from_secs(60);

struct Home(PathBuf);

impl Home {
    fn new(name: &str) -> Result<Self, Box<dyn std::error::Error>> {
        let dir = std::env::temp_dir().join(format!("trellis-tty-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for sub in ["config", "state", "run"] {
            std::fs::create_dir_all(dir.join(sub))?;
        }
        Ok(Self(dir))
    }

    fn command(&self, program: &str) -> Command {
        let mut command = Command::new(program);
        command
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", &self.0)
            .env("XDG_CONFIG_HOME", self.0.join("config"))
            .env("XDG_STATE_HOME", self.0.join("state"))
            .env("XDG_RUNTIME_DIR", self.0.join("run"))
            .stdin(Stdio::null());
        command
    }

    /// `trellis-ai ask` with a `claude` that runs `script`.
    fn ask(&self, script: &str) -> Result<Command, Box<dyn std::error::Error>> {
        let claude = self.0.join("claude");
        let script = format!("#!/bin/sh\ncat > /dev/null\n{script}\n");
        install_executable(&claude, script.as_bytes())?;
        let mut command = self.command(env!("CARGO_BIN_EXE_trellis-ai"));
        command
            .args(["ask", "--provider", "claude", "--claude"])
            .arg(claude)
            .arg("--supervisor-socket")
            .arg(self.0.join("run/none.sock"))
            .arg("--capture-socket")
            .arg(self.0.join("run/no-capture.sock"))
            .arg("hi");
        Ok(command)
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A program on a terminal of its own.
struct OnTerminal {
    terminal: OwnedFd,
    child: Child,
    pieces: Receiver<Vec<u8>>,
    seen: String,
}

const fn columns(ws_col: u16) -> Winsize {
    Winsize {
        ws_row: 24,
        ws_col,
        ws_xpixel: 0,
        ws_ypixel: 0,
    }
}

impl OnTerminal {
    fn start(mut command: Command, width: u16) -> Result<Self, Box<dyn std::error::Error>> {
        let terminal = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY)?;
        grantpt(&terminal)?;
        unlockpt(&terminal)?;
        tcsetwinsize(&terminal, columns(width))?;
        let path = ptsname(&terminal, Vec::new())?;
        let inside = File::options()
            .read(true)
            .write(true)
            .open(Path::new(path.to_str()?))?;
        let child = command.stdout(inside.try_clone()?).stderr(inside).spawn()?;
        // Drops this process's copies of the terminal's inside, so that reading it ends.
        drop(command);
        let mut reader = File::from(terminal.try_clone()?);
        let (send, pieces) = channel();
        std::thread::spawn(move || {
            let mut buffer = [0; 4096];
            // Reading fails once nothing has the inside open any more.
            while let Ok(n @ 1..) = reader.read(&mut buffer) {
                let piece = buffer.get(..n).unwrap_or_default().to_vec();
                if send.send(piece).is_err() {
                    break;
                }
            }
        });
        Ok(Self {
            terminal,
            child,
            pieces,
            seen: String::new(),
        })
    }

    /// Reads until `text` was printed.
    fn wait_for(&mut self, text: &str) -> TestResult {
        while !self.seen.contains(text) {
            let piece = self
                .pieces
                .recv_timeout(PATIENCE)
                .map_err(|e| format!("{e}, waiting for {text:?} after {:?}", self.seen))?;
            self.seen += &String::from_utf8(piece)?.replace("\r\n", "\n");
        }
        Ok(())
    }

    /// Everything it printed, once it has ended.
    fn all(mut self) -> Result<String, Box<dyn std::error::Error>> {
        while let Ok(piece) = self.pieces.recv_timeout(PATIENCE) {
            self.seen += &String::from_utf8(piece)?.replace("\r\n", "\n");
        }
        self.child.wait()?;
        Ok(self.seen)
    }
}

fn delta(text: &str) -> String {
    let event = serde_json::json!({ "type": "stream_event", "event": { "type":
        "content_block_delta", "index": 0, "delta": { "type": "text_delta", "text": text } } });
    format!("cat <<'EOF'\n{event}\nEOF\n")
}

/// A complete block and the end of the reply.
fn done(text: &str) -> String {
    let init = serde_json::json!({ "type": "system", "subtype": "init", "session_id": "s" });
    let block = serde_json::json!({ "type": "assistant", "message": { "content": [
        { "type": "text", "text": text } ] } });
    let result = serde_json::json!({ "type": "result", "subtype": "success", "is_error": false,
        "result": text, "session_id": "s" });
    format!("cat <<'EOF'\n{init}\n{block}\n{result}\nEOF\n")
}

const REPLY: &str = "CPU is at 38% CPU load, see `top -b -n 1` or /proc/loadavg.";

#[test]
fn a_reply_is_wrapped_on_a_terminal_and_untouched_in_a_pipe() -> TestResult {
    let home = Home::new("wrap")?;
    let end = "\ntrellis-ai: answered by claude\n";
    for (width, expected) in [
        (100, REPLY),
        (
            40,
            "CPU is at 38% CPU load, see\n`top -b -n 1` or /proc/loadavg.",
        ),
        (
            16,
            "CPU is at 38%\nCPU load, see\n`top -b -n 1` or\n/proc/loadavg.",
        ),
    ] {
        let printed = OnTerminal::start(home.ask(&done(REPLY))?, width)?.all()?;
        let end = if width == 16 {
            "\ntrellis-ai:\nanswered by\nclaude\n"
        } else {
            end
        };
        assert_eq!(printed, format!("{expected}{end}"), "{width}");
    }
    // Into a pipe, only complete blocks count, as before.
    let script = delta("CPU is") + &done(REPLY);
    let piped = home.ask(&script)?.output()?;
    assert_eq!(String::from_utf8(piped.stdout)?, format!("{REPLY}\n"));
    Ok(())
}

#[test]
fn a_reply_appears_as_it_is_written_and_follows_the_terminals_width() -> TestResult {
    let home = Home::new("stream")?;
    let go = home.0.join("go");
    let script = format!(
        "{}while [ ! -e '{}' ]; do sleep 0.05; done\n{}{}",
        delta("CPU is at 38% CP"),
        go.display(),
        delta("U load, see "),
        done(REPLY)
    );
    let mut running = OnTerminal::start(home.ask(&script)?, 60)?;
    running.wait_for("CPU is at 38%")?;
    tcsetwinsize(&running.terminal, columns(17))?;
    std::fs::write(&go, "")?;
    let printed = running.all()?;
    // Nothing twice, though the complete block repeats what was shown.
    assert_eq!(
        printed,
        "CPU is at 38% CPU\nload, see\n`top -b -n 1` or\n/proc/loadavg.\n\
         trellis-ai:\nanswered by\nclaude\n"
    );
    Ok(())
}

#[test]
fn a_block_that_ends_up_different_is_shown_again() -> TestResult {
    let home = Home::new("other")?;
    let script = delta("Half a th") + &done("Something else.");
    let printed = OnTerminal::start(home.ask(&script)?, 60)?.all()?;
    assert_eq!(
        printed,
        "Half a th\nSomething else.\ntrellis-ai: answered by claude\n"
    );
    Ok(())
}

#[test]
fn help_and_errors_fit_the_terminal_too() -> TestResult {
    let home = Home::new("help")?;
    for (program, args) in [
        (env!("CARGO_BIN_EXE_trellis-conjure"), vec!["--help"]),
        (env!("CARGO_BIN_EXE_trellis-ai"), vec!["ask", "--help"]),
        (
            env!("CARGO_BIN_EXE_trellis-ai"),
            vec!["memory", "add", "I like short answers in the evening"],
        ),
        (env!("CARGO_BIN_EXE_trellis-conjure"), vec!["close", "tea"]),
    ] {
        let mut command = home.command(program);
        command.args(&args);
        let printed = OnTerminal::start(command, 64)?.all()?;
        assert_ne!(printed.trim(), "");
        for line in printed.lines() {
            let whole = !line.trim().contains(' ') || line.contains('`') || line.contains('<');
            assert!(line.chars().count() <= 64 || whole, "{args:?}: {line:?}");
        }
    }
    Ok(())
}
