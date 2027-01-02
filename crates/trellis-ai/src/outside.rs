//! An MCP server that runs outside the shield of the program that uses it.
//!
//! In a workshop chat Claude Code uses the user's own servers, such as a CAD program, which need
//! more of the user's files than Claude Code may have ([`crate::shields`]). What a shielded program
//! starts is shielded as well. So Claude Code starts only a relay, and `trellis-ai`, which is not
//! shielded, starts the server:
//!
//! ```text
//! trellis-ai ─starts→ claude (shielded) ─starts→ trellis-ai relay (shielded)
//!     └────starts→ server ←──────── a socket ────────────┘
//! ```
//!
//! What Claude Code can do with the server stays what the server offers over MCP. The chat
//! panel's token, without which the user is not asked anything, goes to the server directly:
//! Claude Code does not get to see it.
//!
//! The server's input and output are the socket itself, so it notices the end of Claude Code as it
//! does without a relay: its input ends. One that stays is ended.
//!
//! # Research
//! - **Flatpak's `xdg-dbus-proxy` and portals** (behaviour only): a program in a sandbox talks to
//!   one outside over a single socket that was made for it.
//! - **`shutdown(2)` on a listening socket** wakes `accept(2)` on Linux, with `EINVAL`.

use std::io::{self, BufRead as _, BufReader, Read as _};
use std::net::Shutdown;
use std::os::fd::{AsFd as _, OwnedFd};
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStderr, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use rustix::process::{Pid, Signal, kill_process, kill_process_group};
use trellis_proto::confirm::{QUESTION_ENV, random_question_token};
use trellis_proto::runtime_paths::{ensure_private_dir, runtime_base_dir};

use crate::mcp_config::ServerEntry;

/// The word that makes `trellis-ai` a relay.
pub const RELAY: &str = "relay";

/// How long a server gets to end once its input has, and again once it was told to.
const PATIENCE: Duration = Duration::from_secs(2);

/// How often a server is looked at.
const POLL: Duration = Duration::from_millis(50);

/// How long to wait after a connection that could not be taken.
const AFTER_ERROR: Duration = Duration::from_millis(200);

/// How much of what one server reports as errors goes into the log, in bytes.
const MAX_LOGGED: u64 = 16 * 1024;

/// What the name of a socket begins and ends with; the process that made it is between them.
const PREFIX: &str = "ai-";
const SUFFIX: &str = ".sock";

/// The program that runs now, to start it again as the relay. After an update the kernel names the
/// old file, which is gone; the new one is in its place.
///
/// # Errors
/// The I/O error if the system does not tell.
pub fn own_program() -> io::Result<PathBuf> {
    let program = std::env::current_exe()?;
    let replaced = program
        .to_str()
        .and_then(|at| at.strip_suffix(" (deleted)"));
    let replaced = replaced.map(PathBuf::from).filter(|at| at.exists());
    Ok(replaced.unwrap_or(program))
}

/// Removes the sockets in `dir` of processes that no longer run: one that was told to stop, or that
/// crashed, does not get to do it.
fn remove_stale(dir: &Path) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = entry.file_name();
        let owner = name
            .to_str()
            .and_then(|name| name.strip_prefix(PREFIX)?.strip_suffix(SUFFIX))
            .and_then(|name| name.split_once('-')?.0.parse::<u32>().ok());
        if owner.is_some_and(|pid| !Path::new("/proc").join(pid.to_string()).exists()) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// Whether this process started the one at the other end of `client`, directly or not. Where the
/// kernel cannot keep others of the user's programs from the socket, this does.
fn is_ours(client: &UnixStream) -> bool {
    /// Further up than any program that Claude Code starts its servers through.
    const MOST_PARENTS: usize = 16;
    let Ok(peer) = rustix::net::sockopt::socket_peercred(client) else {
        return false;
    };
    let own = i32::try_from(std::process::id()).ok();
    std::iter::successors(Some(peer.pid.as_raw_nonzero().get()), |pid| parent_of(*pid))
        .take(MOST_PARENTS)
        .any(|pid| Some(pid) == own)
}

/// The process that `pid` belongs to.
fn parent_of(pid: i32) -> Option<i32> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // "12 (a name) S 11 …": the name can have anything in it.
    let after = stat.rsplit_once(')')?.1;
    after.split_whitespace().nth(1)?.parse().ok()
}

/// The socket of one server, for one run of the program that uses it.
#[derive(Debug)]
pub struct Outside {
    server: ServerEntry,
    listener: Arc<UnixListener>,
    socket: PathBuf,
}

impl Outside {
    /// Makes the socket for `server`, in the user's private folder for the session.
    ///
    /// # Errors
    /// The I/O error if it cannot be made.
    pub fn new(server: ServerEntry) -> io::Result<Self> {
        Self::in_dir(server, &runtime_base_dir()?.join("trellis"))
    }

    fn in_dir(server: ServerEntry, dir: &Path) -> io::Result<Self> {
        ensure_private_dir(dir)?;
        remove_stale(dir);
        // Nobody else's, and short: the path of a socket has little room.
        let name = random_question_token().map_err(io::Error::other)?;
        let name = name.get(..16).unwrap_or(&name);
        let socket = dir.join(format!("{PREFIX}{}-{name}{SUFFIX}", std::process::id()));
        Ok(Self {
            listener: Arc::new(UnixListener::bind(&socket)?),
            server,
            socket,
        })
    }

    /// Where the relay connects.
    #[must_use]
    pub fn socket(&self) -> &Path {
        &self.socket
    }

    /// What is started in place of the server: `relay`, which is `trellis-ai`.
    #[must_use]
    pub fn entry(&self, relay: PathBuf) -> ServerEntry {
        ServerEntry {
            name: self.server.name,
            program: relay,
            args: vec![RELAY.to_owned(), self.socket.display().to_string()],
            question: None,
        }
    }

    /// Starts the server in `cwd` and the process group `group`, whose other processes have to end
    /// before the result is dropped, when the relay connects, until
    /// the result is dropped.
    ///
    /// # Errors
    /// The I/O error if there can be no thread for it.
    pub fn serve(&self, cwd: &Path, group: i32) -> io::Result<Serving> {
        let over = Arc::new(AtomicBool::new(false));
        let mut command = Command::new(&self.server.program);
        command
            .args(&self.server.args)
            .env_remove(QUESTION_ENV)
            .envs(self.server.question.iter().map(|q| (QUESTION_ENV, q)))
            .current_dir(cwd)
            .stderr(Stdio::piped())
            .process_group(group);
        let (listener, ended) = (Arc::clone(&self.listener), Arc::clone(&over));
        let thread = std::thread::Builder::new()
            .name("outside-server".into())
            .spawn(move || serve(&listener, &mut command, group, &ended))?;
        Ok(Serving {
            listener: Arc::clone(&self.listener),
            over,
            thread: Some(thread),
        })
    }
}

impl Drop for Outside {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.socket);
    }
}

/// A server that is there for whoever connects. Dropping this ends it.
#[derive(Debug)]
pub struct Serving {
    listener: Arc<UnixListener>,
    over: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Drop for Serving {
    fn drop(&mut self) {
        self.over.store(true, Ordering::Release);
        let _ = rustix::net::shutdown(self.listener.as_fd(), rustix::net::Shutdown::Both);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// One server for each connection, one after the other.
fn serve(listener: &UnixListener, command: &mut Command, group: i32, over: &AtomicBool) {
    while !over.load(Ordering::Acquire) {
        let client = match listener.accept() {
            Ok((client, _)) => client,
            Err(_) if over.load(Ordering::Acquire) => return,
            Err(error) => {
                tracing::warn!(%error, "the workshop's server cannot take a connection");
                std::thread::sleep(AFTER_ERROR);
                continue;
            }
        };
        if !is_ours(&client) {
            tracing::warn!("another program asked for the workshop's server, and did not get it");
            continue;
        }
        match start(command, client) {
            Ok(mut server) => {
                if let Some(errors) = server.stderr.take() {
                    std::thread::spawn(move || log(errors));
                }
                wait(&mut server, group, over);
            }
            // The relay sees the connection close, and the program reports a server that failed.
            Err(error) => tracing::warn!(%error, "cannot start the workshop's server"),
        }
        // They hold the connection, which has to close with the server.
        command.stdin(Stdio::null()).stdout(Stdio::null());
    }
}

fn start(command: &mut Command, client: UnixStream) -> io::Result<Child> {
    let input = OwnedFd::from(client.try_clone()?);
    command.stdin(input).stdout(OwnedFd::from(client)).spawn()
}

/// Writes what a server reports to the log, and reads on past that: a full pipe would block it.
fn log(mut errors: ChildStderr) {
    for line in BufReader::new((&mut errors).take(MAX_LOGGED)).split(b'\n') {
        let Ok(line) = line else {
            return;
        };
        tracing::info!("workshop server: {}", String::from_utf8_lossy(&line));
    }
    let _ = io::copy(&mut errors, &mut io::sink());
}

/// Returns once `server` has ended; sees to it that it does when all is `over`.
fn wait(server: &mut Child, group: i32, over: &AtomicBool) {
    let ended = |server: &mut Child| !matches!(server.try_wait(), Ok(None));
    while !over.load(Ordering::Acquire) {
        if ended(server) {
            return;
        }
        std::thread::sleep(POLL);
    }
    let pid = i32::try_from(server.id()).ok().and_then(Pid::from_raw);
    for signal in [None, Some(Signal::TERM)] {
        if let (Some(pid), Some(signal)) = (pid, signal) {
            let _ = kill_process(pid, signal);
        }
        let until = Instant::now() + PATIENCE;
        while Instant::now() < until {
            if ended(server) {
                return;
            }
            std::thread::sleep(POLL);
        }
    }
    // With what it has started, which it did not get to end.
    if let Some(group) = Pid::from_raw(group) {
        let _ = kill_process_group(group, Signal::KILL);
    }
    let _ = server.kill();
    let _ = server.wait();
}

/// Passes on what comes in at stdin to `socket`, and what comes from there to stdout, until the
/// server closes the connection.
///
/// # Errors
/// The I/O error that ended it early.
pub fn relay(socket: &Path) -> io::Result<()> {
    let server = UnixStream::connect(socket)?;
    let to_server = server.try_clone()?;
    // Ends with the process: nothing can wake it from stdin.
    std::thread::Builder::new()
        .name("relay-in".into())
        .spawn(move || {
            let _ = io::copy(&mut io::stdin().lock(), &mut &to_server);
            let _ = to_server.shutdown(Shutdown::Write);
        })?;
    // Without the buffer of `Stdout`, which would hold back what is not a whole line.
    let mut out = std::fs::File::from(io::stdout().as_fd().try_clone_to_owned()?);
    io::copy(&mut &server, &mut out).map(|_| ())
}

#[cfg(test)]
mod tests {
    use std::io::Write as _;

    use trellis_test_support::scratch::ScratchDir;

    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn server(script: &str, question: Option<&str>) -> ServerEntry {
        ServerEntry {
            name: "workshop",
            program: "/bin/sh".into(),
            args: vec!["-c".to_owned(), script.to_owned()],
            question: question.map(str::to_owned),
        }
    }

    fn own_group() -> i32 {
        rustix::process::getpgrp().as_raw_nonzero().get()
    }

    #[test]
    fn each_connection_gets_a_server_with_the_token() -> TestResult {
        let dir = ScratchDir::new("outside")?;
        let script = format!("echo \"$ {QUESTION_ENV}\"; cat").replace("$ ", "$");
        let outside = Outside::in_dir(server(&script, Some("token")), &dir)?;
        let entry = outside.entry("/usr/bin/trellis-ai".into());
        assert_eq!(entry.question, None, "not for the shielded program");
        assert!(!entry.args.concat().contains("token"));
        let serving = outside.serve(&dir, own_group())?;
        for words in ["one\n", "two\n"] {
            let mut client = UnixStream::connect(outside.socket())?;
            client.write_all(words.as_bytes())?;
            client.shutdown(Shutdown::Write)?;
            let mut said = String::new();
            client.read_to_string(&mut said)?;
            assert_eq!(said, format!("token\n{words}"));
        }
        drop(serving);
        let socket = outside.socket().to_path_buf();
        assert!(UnixStream::connect(&socket).is_err(), "nobody is there");
        drop(outside);
        assert!(!socket.exists());
        Ok(())
    }

    #[test]
    fn a_server_that_stays_is_ended() -> TestResult {
        let dir = ScratchDir::new("outside-stays")?;
        let script = "trap '' TERM; echo here; while :; do sleep 0.1; done";
        let outside = Outside::in_dir(server(script, None), &dir)?;
        let mut leader = Command::new("/bin/sleep")
            .arg("60")
            .process_group(0)
            .spawn()?;
        let serving = outside.serve(&dir, i32::try_from(leader.id())?)?;
        let mut client = UnixStream::connect(outside.socket())?;
        let mut first = [0; 5];
        client.read_exact(&mut first)?;
        let begun = Instant::now();
        drop(serving);
        assert!(begun.elapsed() < PATIENCE * 10);
        let mut rest = Vec::new();
        client.read_to_end(&mut rest)?;
        assert_eq!(rest, b"", "the connection is closed");
        assert!(!leader.wait()?.success(), "its group ends with it");
        Ok(())
    }

    #[test]
    fn a_program_that_was_not_started_here_gets_no_server() -> TestResult {
        let (mine, _other) = UnixStream::pair()?;
        assert!(is_ours(&mine));
        let own = i32::try_from(std::process::id())?;
        let mut child = Command::new("/bin/sleep").arg("60").spawn()?;
        assert_eq!(parent_of(i32::try_from(child.id())?), Some(own));
        child.kill()?;
        child.wait()?;
        assert_eq!(parent_of(1), Some(0), "the end of the line");
        Ok(())
    }

    #[test]
    fn sockets_left_behind_are_removed() -> TestResult {
        let dir = ScratchDir::new("outside-stale")?;
        // More than any process has.
        let old = dir.join("ai-999999999-0123456789abcdef.sock");
        let other = dir.join("supervisor.sock");
        for file in [&old, &other] {
            std::fs::write(file, "")?;
        }
        let mine = Outside::in_dir(server("true", None), &dir)?;
        let second = Outside::in_dir(server("true", None), &dir)?;
        assert!(!old.exists() && other.exists());
        assert!(mine.socket().exists() && second.socket().exists());
        Ok(())
    }
}
