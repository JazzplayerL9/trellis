//! A private `dbus-daemon` for tests, so nothing ever touches the host's session bus.
//!
//! The daemon never outlives the test: it is killed on drop (also when a test fails or
//! panics), and the kernel kills it when the thread that started it ends for any other reason,
//! such as an abort or a `SIGKILL` of the test process (`PR_SET_PDEATHSIG`, set through
//! util-linux's `setpriv` because `pre_exec` would need `unsafe`).

use std::io;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// A throwaway `dbus-daemon` listening on a socket in its own directory.
///
/// Its config is minimal and permissive. Killed, and its directory removed, on drop; also killed when the thread that
/// started it ends, so start it on the thread that keeps it.
#[derive(Debug)]
pub struct PrivateBus {
    child: Child,
    dir: PathBuf,
    address: String,
}

impl PrivateBus {
    /// Starts a daemon whose files live in a fresh temporary directory named after `tag`
    /// (use only characters that are safe in a D-Bus address: letters, digits, `-`).
    ///
    /// # Errors
    /// See [`Self::start_in`].
    pub fn start(tag: &str) -> io::Result<Self> {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.subsec_nanos());
        Self::start_in(
            std::env::temp_dir().join(format!("trellis-bus-{tag}-{}-{nanos}", std::process::id())),
        )
    }

    /// Starts a daemon whose files live in `dir` (created if missing, removed on drop).
    ///
    /// # Errors
    /// Returns an error if the config cannot be written, `setpriv` or `dbus-daemon` cannot
    /// run, or the socket does not appear within five seconds.
    pub fn start_in(dir: PathBuf) -> io::Result<Self> {
        std::fs::create_dir_all(&dir)?;
        let socket = dir.join("bus");
        let config = dir.join("bus.conf");
        std::fs::write(
            &config,
            format!(
                "<!DOCTYPE busconfig PUBLIC \"-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN\" \
                 \"http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd\">\n\
                 <busconfig><type>session</type><listen>unix:path={}</listen>\
                 <auth>EXTERNAL</auth><policy context=\"default\">\
                 <allow send_destination=\"*\" eavesdrop=\"true\"/><allow eavesdrop=\"true\"/>\
                 <allow own=\"*\"/></policy></busconfig>\n",
                socket.display()
            ),
        )?;
        let child = Command::new("setpriv")
            .args(["--pdeathsig", "KILL", "dbus-daemon"])
            .arg(format!("--config-file={}", config.display()))
            .arg("--nofork")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        let bus = Self {
            child,
            address: format!("unix:path={}", socket.display()),
            dir,
        };
        let deadline = Instant::now() + Duration::from_secs(5);
        while !socket.exists() {
            if Instant::now() > deadline {
                return Err(io::Error::other("dbus-daemon did not start"));
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        Ok(bus)
    }

    /// The address clients connect to (`unix:path=…`).
    #[must_use]
    pub fn address(&self) -> &str {
        &self.address
    }
}

impl Drop for PrivateBus {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CHILD_DIR: &str = "TRELLIS_TEST_ABORT_WITH_BUS_IN";

    /// Whether the daemon configured in `dir` runs as process `pid`.
    fn runs(pid: &str, dir: &std::path::Path) -> bool {
        std::fs::read(format!("/proc/{pid}/cmdline"))
            .is_ok_and(|raw| String::from_utf8_lossy(&raw).contains(&*dir.to_string_lossy()))
    }

    fn gone_soon(pid: &str, dir: &std::path::Path) -> bool {
        let deadline = Instant::now() + Duration::from_secs(5);
        while runs(pid, dir) {
            if Instant::now() > deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        true
    }

    #[test]
    fn dropping_the_bus_stops_the_daemon_and_removes_its_files() -> io::Result<()> {
        let bus = PrivateBus::start("drop")?;
        let (pid, dir) = (bus.child.id().to_string(), bus.dir.clone());
        assert!(runs(&pid, &dir));
        drop(bus);
        assert!(!runs(&pid, &dir) && !dir.exists());
        Ok(())
    }

    /// Runs itself in a second process that is killed while it holds a bus, so no destructor runs.
    #[test]
    fn an_aborted_test_process_leaves_no_daemon_behind() -> io::Result<()> {
        if let Some(dir) = std::env::var_os(CHILD_DIR).map(PathBuf::from) {
            let bus = PrivateBus::start_in(dir.join("bus"))?;
            std::fs::write(dir.join("pid"), bus.child.id().to_string())?;
            // Not `abort`, which would leave a core dump on the developer's computer.
            let me = std::process::id().to_string();
            let _ = Command::new("kill").args(["-KILL", &me]).status()?;
            std::process::abort();
        }
        let dir = std::env::temp_dir().join(format!("trellis-bus-abort-{}", std::process::id()));
        std::fs::create_dir_all(&dir)?;
        let status = Command::new(std::env::current_exe()?)
            .args([
                "--exact",
                "dbus::tests::an_aborted_test_process_leaves_no_daemon_behind",
            ])
            .env(CHILD_DIR, &dir)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()?;
        let pid = std::fs::read_to_string(dir.join("pid"))?;
        let gone = gone_soon(&pid, &dir);
        if !gone {
            let _ = Command::new("kill").args(["-KILL", &pid]).status();
        }
        std::fs::remove_dir_all(&dir)?;
        assert!(!status.success(), "the child was meant to be killed");
        assert!(gone, "dbus-daemon {pid} outlived the test process");
        Ok(())
    }
}
