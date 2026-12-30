//! A child process in its own process group, ended together with everything it started.
//!
//! `trellis-ai` starts a provider, which starts MCP servers; a speech helper starts a player.
//! Killing only the first process would leave the rest running, so each is started as the leader
//! of a new process group and the *group* is signalled: SIGTERM first, SIGKILL after a grace
//! period (the sequence `systemd` uses for a unit's processes, `systemd.kill(5)`).
//!
//! A group id is safe to signal only while its leader has not been reaped; afterwards the
//! kernel may give the number to an unrelated process. [`Group`] therefore keeps the leader's
//! exit unreaped (`waitid` with `WNOWAIT`) until the group has been dealt with.

use std::io;
use std::os::unix::process::CommandExt as _;
use std::process::{Child, Command, ExitStatus};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use rustix::process::{
    Pid, Resource, Rlimit, Signal, WaitId, WaitIdOptions, getppid, kill_process_group,
    set_parent_process_death_signal, setrlimit, waitid,
};

/// How long processes get to end after SIGTERM.
pub const GRACE: Duration = Duration::from_secs(2);

/// Whether the group may still be signalled, and whether it was told to stop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Life {
    Running,
    Stopping,
    Reaped,
}

/// A process group that can be stopped from any thread.
#[derive(Debug, Clone)]
pub struct Group {
    id: Pid,
    life: Arc<Mutex<Life>>,
}

impl Group {
    /// Starts `command` as the leader of a new group.
    ///
    /// # Errors
    /// The I/O error if it cannot be started.
    pub fn spawn(command: &mut Command) -> io::Result<(Self, Child)> {
        let child = command.process_group(0).spawn()?;
        let id = i32::try_from(child.id())
            .ok()
            .and_then(Pid::from_raw)
            .ok_or_else(|| io::Error::other("the child has no usable process id"))?;
        Ok((
            Self {
                id,
                life: Arc::new(Mutex::new(Life::Running)),
            },
            child,
        ))
    }

    /// Like [`Self::spawn`], for a program that gets the user's voice: the kernel kills it when
    /// the calling thread ends, however that happens (so call it on one that lives on), and it
    /// leaves no core dump.
    ///
    /// # Errors
    /// The I/O error if it cannot be started.
    pub fn spawn_bound(command: &mut Command) -> io::Result<(Self, Child)> {
        let parent = rustix::process::getpid();
        let bind = move || {
            set_parent_process_death_signal(Some(Signal::KILL))?;
            // It may have ended before that.
            if getppid() != Some(parent) {
                return Err(io::Error::from(rustix::io::Errno::SRCH));
            }
            let none = Rlimit {
                current: Some(0),
                maximum: Some(0),
            };
            setrlimit(Resource::Core, none)?;
            Ok(())
        };
        // SAFETY: between `fork` and `exec` the closure makes three plain system calls and
        // builds errors from numbers; it takes no lock and allocates nothing.
        Self::spawn(unsafe { command.pre_exec(bind) })
    }

    fn signal(&self, signal: Signal) -> bool {
        let mut life = self.life.lock().unwrap_or_else(PoisonError::into_inner);
        if *life == Life::Reaped {
            return false;
        }
        *life = Life::Stopping;
        let sent = kill_process_group(self.id, signal).is_ok();
        drop(life);
        sent
    }

    /// Asks the whole group to end now, and kills what is left after `grace`. Returns at once.
    pub fn stop(&self, grace: Duration) {
        if self.signal(Signal::TERM) {
            let group = self.clone();
            std::thread::spawn(move || {
                std::thread::sleep(grace);
                group.signal(Signal::KILL);
            });
        }
    }

    /// Waits for the leader to exit, then reaps it. If the group was told to stop, whatever
    /// outlived the leader is killed first.
    ///
    /// # Errors
    /// The I/O error if waiting fails.
    pub fn wait(&self, child: &mut Child) -> io::Result<ExitStatus> {
        loop {
            match waitid(
                WaitId::Pid(self.id),
                WaitIdOptions::EXITED | WaitIdOptions::NOWAIT,
            ) {
                Ok(_) => break,
                Err(rustix::io::Errno::INTR) => {}
                Err(err) => return Err(err.into()),
            }
        }
        let mut life = self.life.lock().unwrap_or_else(PoisonError::into_inner);
        if *life == Life::Stopping {
            let _ = kill_process_group(self.id, Signal::KILL);
        }
        let status = child.wait();
        *life = Life::Reaped;
        status
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use std::process::Stdio;
    use std::time::Instant;

    /// Whether `pid` is a live process: neither a zombie (`Z`) nor being removed (`X`).
    pub fn running(pid: &str) -> bool {
        std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| {
            stat.rsplit_once(')')
                .is_some_and(|(_, rest)| !rest.trim_start().starts_with(['Z', 'X']))
        })
    }

    /// Waits up to five seconds for `done`.
    pub fn eventually(mut done: impl FnMut() -> bool) -> bool {
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if done() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        done()
    }

    /// Whether `pid` ends soon: before a recording that nobody watches would end by itself,
    /// which must not pass for what the test is about.
    pub fn ends_soon(pid: &str) -> bool {
        let deadline = Instant::now() + Duration::from_millis(1500);
        while running(pid) {
            if Instant::now() > deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        true
    }

    fn sh(script: &str) -> Command {
        let mut command = Command::new("/bin/sh");
        command
            .args(["-c", script])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        command
    }

    fn scratch(name: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!("trellis-group-{name}-{}", std::process::id()))
    }

    /// Runs `script` (which writes a grandchild's pid to `$F` once ready), stops it, and
    /// returns the grandchild's pid and how long the leader took to go.
    fn stopped(name: &str, script: &str, grace: Duration) -> io::Result<(String, Duration)> {
        let file = scratch(name);
        let _ = std::fs::remove_file(&file);
        let (group, mut child) = Group::spawn(sh(script).env("F", &file))?;
        let mut pid = String::new();
        eventually(|| {
            pid = std::fs::read_to_string(&file).unwrap_or_default();
            pid.ends_with('\n')
        });
        let started = Instant::now();
        group.stop(grace);
        // A group that cannot be signalled must fail the test, not hang it.
        let (done, waited) = std::sync::mpsc::channel();
        let waiting = group.clone();
        std::thread::spawn(move || done.send(waiting.wait(&mut child)));
        let result = waited.recv_timeout(Duration::from_secs(10));
        let took = started.elapsed();
        if result.is_err() {
            let _ = rustix::process::kill_process(group.id, Signal::KILL);
        }
        let _ = std::fs::remove_file(&file);
        result.map_err(io::Error::other)??;
        Ok((pid.trim().to_owned(), took))
    }

    #[test]
    fn stopping_ends_grandchildren_too() -> io::Result<()> {
        let (pid, _) = stopped("tree", "sleep 60 & echo $! > \"$F\"; wait", GRACE)?;
        assert_ne!(pid, "");
        assert!(eventually(|| !running(&pid)), "grandchild {pid} is gone");
        Ok(())
    }

    #[test]
    fn a_group_that_ignores_sigterm_is_killed_after_the_grace_period() -> io::Result<()> {
        let grace = Duration::from_millis(200);
        let (pid, took) = stopped(
            "stubborn",
            "trap '' TERM; sleep 60 & echo $! > \"$F\"; while :; do sleep 0.05; done",
            grace,
        )?;
        assert!(took >= grace, "it had its grace period: {took:?}");
        assert!(eventually(|| !running(&pid)));
        Ok(())
    }

    #[test]
    fn a_grandchild_outliving_the_stopped_leader_is_killed_at_once() -> io::Result<()> {
        // The leader exits on TERM; the grandchild ignores it.
        let (pid, took) = stopped(
            "left",
            "(trap '' TERM; exec sleep 60) & echo $! > \"$F\"; trap 'exit 0' TERM; while :; do sleep 0.01; done",
            Duration::from_secs(60),
        )?;
        assert!(took < Duration::from_secs(5));
        assert!(eventually(|| !running(&pid)), "{pid}");
        Ok(())
    }

    #[test]
    fn a_bound_child_ends_with_the_thread_that_started_it() -> io::Result<()> {
        let file = scratch("bound");
        let _ = std::fs::remove_file(&file);
        let path = file.clone();
        let started = std::thread::spawn(move || {
            let script = "echo $$ $(ulimit -c) > \"$F\"; exec sleep 60";
            let child = Group::spawn_bound(sh(script).env("F", &path));
            let mut said = String::new();
            eventually(|| {
                said = std::fs::read_to_string(&path).unwrap_or_default();
                said.ends_with('\n')
            });
            let alive = said.split(' ').next().is_some_and(running);
            child.map(|child| (child, said, alive))
        });
        let ended = started.join().map_err(|_| io::Error::other("panicked"))??;
        let ((_, mut child), said, alive) = ended;
        let _ = std::fs::remove_file(&file);
        assert!(alive && said.ends_with(" 0\n"), "no core dump: {said}");
        let pid = child.id().to_string();
        assert!(eventually(|| !running(&pid)));
        child.wait()?;
        Ok(())
    }

    #[test]
    fn a_reaped_group_is_never_signalled() -> io::Result<()> {
        let (group, mut child) = Group::spawn(&mut sh("exit 7"))?;
        assert_eq!(group.wait(&mut child)?.code(), Some(7));
        assert!(!group.signal(Signal::TERM));
        assert!(Group::spawn(&mut Command::new("/nonexistent/x")).is_err());
        Ok(())
    }
}
