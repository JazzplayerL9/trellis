//! Keeps an eye on the pieces of the desktop, so that one that hangs is noticed without anybody
//! looking.
//!
//! [`record::Record`] counts what each piece of a program takes and how often it was late;
//! `trellis-pieces` shows it. [`Watchdog`] tells the service manager that a program's main loop still turns. A service with
//! `WatchdogSec=` that falls silent is ended and started again by systemd.
//!
//! # Rules
//! - **The sign comes from the loop it vouches for**, never from a thread or timer beside it: that
//!   one would go on while the loop hangs.
//! - **Without a service manager nothing happens.** A program started by hand, or under another
//!   one, works the same.
//! - **Sleep is no silence:** systemd measures with the clock that stands still meanwhile.
//!
//! # Standard
//! `sd_notify(3)` and `sd_watchdog_enabled(3)`: `WATCHDOG=1` sent to `$NOTIFY_SOCKET`, at half the
//! time in `$WATCHDOG_USEC`. Written out here, since it is one datagram and needs no library.

pub mod laps;
pub mod record;
pub mod table;

use std::ffi::{OsStr, OsString};
use std::os::linux::net::SocketAddrExt as _;
use std::os::unix::ffi::OsStrExt as _;
use std::os::unix::net::{SocketAddr, UnixDatagram};
use std::time::{Duration, Instant};

/// Tells the service manager that a loop still turns.
#[derive(Debug)]
pub struct Watchdog {
    duty: Option<Duty>,
}

/// What the service manager expects.
#[derive(Debug)]
struct Duty {
    socket: UnixDatagram,
    manager: SocketAddr,
    every: Duration,
    next: Option<Instant>,
}

impl Watchdog {
    /// The one that the service manager asked this process for in its environment, or one that
    /// does nothing.
    #[must_use]
    pub fn from_env() -> Self {
        let duty = Duty::new(&|name| std::env::var_os(name), std::process::id());
        Self { duty }
    }

    /// Call this in every round of the loop. Sends a sign of life if it is time for one, and
    /// returns when the loop has to come round again at the latest.
    pub fn alive(&mut self, now: Instant) -> Option<Instant> {
        let duty = self.duty.as_mut()?;
        if duty.next.is_none_or(|at| now >= at) {
            // Never wait for the manager, and try again next time if it has no room.
            let _ = duty.socket.send_to_addr(b"WATCHDOG=1", &duty.manager);
            duty.next = Some(now + duty.every);
        }
        duty.next
    }

    /// How often a sign of life is due; `None` if nobody waits for one.
    #[must_use]
    pub fn every(&self) -> Option<Duration> {
        self.duty.as_ref().map(|duty| duty.every)
    }
}

impl Duty {
    fn new(env: &dyn Fn(&str) -> Option<OsString>, own_pid: u32) -> Option<Self> {
        let number = |name| env(name)?.to_str()?.parse::<u64>().ok();
        // Meant for the program that started this one.
        if env("WATCHDOG_PID").is_some() && number("WATCHDOG_PID") != Some(u64::from(own_pid)) {
            return None;
        }
        let limit = number("WATCHDOG_USEC").filter(|limit| *limit > 0)?;
        let manager = address(&env("NOTIFY_SOCKET")?)?;
        let socket = UnixDatagram::unbound().ok()?;
        socket.set_nonblocking(true).ok()?;
        Some(Self {
            socket,
            manager,
            every: Duration::from_micros(limit / 2),
            next: None,
        })
    }
}

/// A path, or a name without a file if it begins with `@`.
fn address(socket: &OsStr) -> Option<SocketAddr> {
    match socket.as_bytes().split_first()? {
        (b'@', name) => SocketAddr::from_abstract_name(name).ok(),
        (b'/', _) => SocketAddr::from_pathname(socket).ok(),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// A stand-in for systemd, and the name it listens at.
    fn manager(test: &str) -> Result<(UnixDatagram, String), Box<dyn std::error::Error>> {
        let name = format!("trellis-watch-{test}-{}", std::process::id());
        let socket = UnixDatagram::bind_addr(&SocketAddr::from_abstract_name(&name)?)?;
        socket.set_nonblocking(true)?;
        Ok((socket, format!("@{name}")))
    }

    fn watchdog(vars: &[(&str, &str)]) -> Watchdog {
        let env = |name: &str| {
            let found = vars.iter().find(|(n, _)| *n == name);
            found.map(|(_, value)| OsString::from(value))
        };
        Watchdog {
            duty: Duty::new(&env, 7),
        }
    }

    fn signs(manager: &UnixDatagram) -> usize {
        let mut buffer = [0; 64];
        let mut signs = 0;
        while let Ok(length) = manager.recv(&mut buffer) {
            assert_eq!(buffer.get(..length), Some(b"WATCHDOG=1".as_slice()));
            signs += 1;
        }
        signs
    }

    #[test]
    fn a_sign_goes_out_at_half_the_time_however_often_the_loop_turns() -> TestResult {
        let (manager, name) = manager("half")?;
        let vars = [
            ("NOTIFY_SOCKET", name.as_str()),
            ("WATCHDOG_USEC", "30000000"),
            ("WATCHDOG_PID", "7"),
        ];
        let mut dog = watchdog(&vars);
        let start = Instant::now();
        let at = |secs| start + Duration::from_secs(secs);
        assert_eq!(dog.alive(at(0)), Some(at(15)));
        assert_eq!(signs(&manager), 1, "the first at once");
        assert_eq!(dog.alive(at(3)), Some(at(15)));
        assert_eq!(dog.alive(at(14)), Some(at(15)));
        assert_eq!(signs(&manager), 0);
        assert_eq!(dog.alive(at(16)), Some(at(31)));
        assert_eq!(signs(&manager), 1);
        Ok(())
    }

    #[test]
    fn nothing_is_sent_when_nobody_asked_this_program() -> TestResult {
        let (manager, name) = manager("nobody")?;
        let socket = ("NOTIFY_SOCKET", name.as_str());
        let usec = ("WATCHDOG_USEC", "30000000");
        for vars in [
            &[][..],
            &[socket],
            &[usec],
            &[socket, ("WATCHDOG_USEC", "0")],
            &[socket, ("WATCHDOG_USEC", "soon")],
            &[socket, usec, ("WATCHDOG_PID", "8")],
            &[usec, ("NOTIFY_SOCKET", "neither/kind")],
        ] {
            let mut dog = watchdog(vars);
            assert_eq!(dog.alive(Instant::now()), None, "{vars:?}");
            assert_eq!(dog.every(), None);
        }
        assert_eq!(signs(&manager), 0);
        Ok(())
    }

    /// The desktop must not stop because the service manager did.
    #[test]
    fn a_manager_that_is_gone_disturbs_nothing() {
        let vars = [
            ("NOTIFY_SOCKET", "/nonexistent/notify"),
            ("WATCHDOG_USEC", "2000000"),
        ];
        let mut dog = watchdog(&vars);
        let now = Instant::now();
        assert_eq!(dog.alive(now), Some(now + Duration::from_secs(1)));
    }
}
