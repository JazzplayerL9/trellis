//! Going on after a crash of the compositor, and never unlocked by it.
//!
//! `trellis-comp --session` outlives the compositor and holds its Wayland socket
//! ([`crate::session_wrapper`]), so it can start another one. What must not get lost is what
//! guards the user: a locked screen, Privacy Blackout, the mask on the clipboard. The compositor
//! tells the session's process about these ([`Guards`]) *before* any program hears of the
//! change, and is told them again when it takes over from another one ([`TakeOver`]).
//!
//! # Rules
//! - **What is not known counts as guarded.** No message, or one that makes no sense, means
//!   locked and in blackout. The screen counts as locked from the moment it is asked to lock.
//! - The messages go through a socket pair made for each compositor, which has no name and
//!   which no other program can open (a pipe could be, through `/proc`).
//! - A compositor that was never ready is not started again: something is wrong that a restart
//!   does not repair, and the login screen is the better place.
//! - The second crash within [`CRASH_WINDOW`] brings the default settings ("safe mode"), the
//!   third ends the session. A session that ends is not unlocked either: the login screen asks.
//! - A reload hands the guards over in the same way, besides its checkpoint, which may be missing
//!   or unreadable.
//! - A locked screen whose lock program is gone, as after a crash, may be taken over only by a
//!   lock program that the compositor has started itself. Any other program could lock it once
//!   more, and unlock it.
//! - Safe mode keeps the settings that protect the user: privacy, clipboard, AI.
//! - Being told to end (`SIGTERM`, `SIGINT`, `SIGHUP`) is not a crash.
//!
//! # Research
//! Hyprland's `start-hyprland` (BSD-3; read, no code taken) starts it again in a safe mode after
//! any crash, locked if it was locked, without a limit; it does not hold the socket. `KWin`'s
//! wrapper holds the socket and starts it again. Trellis takes both, and adds the limit.

use std::fmt;
use std::os::fd::{AsFd as _, OwnedFd};
use std::str::FromStr;
use std::time::{Duration, Instant};

use smithay::reexports::rustix::io::Errno;
use smithay::reexports::rustix::net::{
    AddressFamily, RecvFlags, SendFlags, SocketFlags, SocketType, recv, send, socketpair,
};
use tracing::warn;

use crate::hang_watch::SIGN_EVERY;

/// Crashes further apart than this have nothing to do with each other.
pub const CRASH_WINDOW: Duration = Duration::from_mins(10);

/// What guards the user and must outlive a crash.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools, reason = "three switches, not a state")]
pub struct Guards {
    /// The screen is locked, or was asked to lock.
    pub locked: bool,
    /// The user switched Privacy Blackout on.
    pub blackout: bool,
    /// The AI may not read what was copied before a blackout ended.
    pub clipboard_masked: bool,
}

impl Guards {
    /// All of them: what holds as long as nothing else is known.
    pub const ALL: Self = Self {
        locked: true,
        blackout: true,
        clipboard_masked: true,
    };

    /// None of them.
    pub const NONE: Self = Self {
        locked: false,
        blackout: false,
        clipboard_masked: false,
    };

    /// The upper half of every message, so that a stray byte is not taken for one.
    const MARK: u8 = 0b1010_0000;

    fn to_byte(self) -> u8 {
        Self::MARK
            | u8::from(self.locked)
            | (u8::from(self.blackout) << 1)
            | (u8::from(self.clipboard_masked) << 2)
    }

    const fn from_byte(byte: u8) -> Option<Self> {
        if byte & 0b1111_1000 != Self::MARK {
            return None;
        }
        Some(Self {
            locked: byte & 1 != 0,
            blackout: byte & 2 != 0,
            clipboard_masked: byte & 4 != 0,
        })
    }
}

/// A new channel: the compositor's end, and the end of the session's process.
///
/// # Errors
/// If no socket pair can be made.
pub fn guard_channel() -> std::io::Result<(OwnedFd, GuardWatch)> {
    let (compositors, sessions) = socketpair(
        AddressFamily::UNIX,
        SocketType::SEQPACKET,
        SocketFlags::CLOEXEC | SocketFlags::NONBLOCK,
        None,
    )?;
    let watch = GuardWatch {
        channel: sessions,
        last: Guards::ALL,
        heard: false,
    };
    Ok((compositors, watch))
}

/// The compositor's end.
#[derive(Debug)]
pub struct GuardReport {
    channel: OwnedFd,
    told: Option<Guards>,
    /// When something was said last.
    said: Option<Instant>,
}

impl GuardReport {
    /// Reports through `channel`, the inherited end of [`guard_channel`].
    #[must_use]
    pub const fn new(channel: OwnedFd) -> Self {
        Self {
            channel,
            told: None,
            said: None,
        }
    }

    /// Says how things are now, if that is new or nothing was said for a while: it is the sign
    /// of life too ([`crate::hang_watch`]). What could not be said is tried again with the next
    /// call. Call it from the main loop only.
    pub fn tell(&mut self, now: Guards) {
        self.tell_at(now, Instant::now());
    }

    fn tell_at(&mut self, now: Guards, at: Instant) {
        let lately = |said| at.saturating_duration_since(said) < SIGN_EVERY;
        if self.told == Some(now) && self.said.is_some_and(lately) {
            return;
        }
        let flags = SendFlags::NOSIGNAL | SendFlags::DONTWAIT;
        match send(self.channel.as_fd(), &[now.to_byte()], flags) {
            // An error of this kind: the session's process is gone, and with it whoever would
            // start another compositor.
            Ok(_) | Err(Errno::PIPE | Errno::CONNRESET) => {
                self.told = Some(now);
                self.said = Some(at);
            }
            Err(err) => warn!(error = %err, "could not tell the session what guards it"),
        }
    }
}

/// The end of the session's process.
#[derive(Debug)]
pub struct GuardWatch {
    channel: OwnedFd,
    last: Guards,
    heard: bool,
}

impl GuardWatch {
    /// Reads what was said since the last call, and returns how things were at last. Call it all
    /// the time, not only at the end: a channel that nobody reads fills up, and what is said
    /// then is lost.
    pub fn latest(&mut self) -> Guards {
        loop {
            // Longer than any message, or a cut one would look right.
            let mut message = [0_u8; 8];
            match recv(self.channel.as_fd(), &mut message[..], RecvFlags::DONTWAIT) {
                Ok((0, _)) | Err(Errno::AGAIN) => return self.last,
                Ok((1, _)) => {
                    self.heard = true;
                    let [byte, ..] = message;
                    self.last = Guards::from_byte(byte).unwrap_or(Guards::ALL);
                }
                Err(Errno::INTR) => {}
                Ok(_) => self.last = Guards::ALL,
                Err(err) => {
                    warn!(error = %err, "cannot read what guards the session");
                    self.last = Guards::ALL;
                    return self.last;
                }
            }
        }
    }

    /// Whether [`Self::latest`] found a message since the last call of this.
    pub const fn take_heard(&mut self) -> bool {
        std::mem::replace(&mut self.heard, false)
    }
}

/// Why there is another compositor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    /// A reload that was asked for.
    Reload,
    /// The one before crashed.
    Crash,
    /// It crashed again soon: this one starts with the default settings.
    SafeMode,
}

/// What a compositor takes over from the one before; the value of `--take-over`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TakeOver {
    /// Why it starts.
    pub reason: Reason,
    /// What to put back before anything else.
    pub guards: Guards,
}

impl TakeOver {
    /// Whether to start with the default settings.
    #[must_use]
    pub const fn safe_mode(self) -> bool {
        matches!(self.reason, Reason::SafeMode)
    }

    /// The guards and their names.
    const fn words(self) -> [(&'static str, bool); 3] {
        [
            ("locked", self.guards.locked),
            ("blackout", self.guards.blackout),
            ("masked", self.guards.clipboard_masked),
        ]
    }

    /// What to tell the user, if anything: a summary and a sentence.
    #[must_use]
    pub const fn notice(self) -> Option<(&'static str, &'static str)> {
        match self.reason {
            Reason::Reload => None,
            Reason::Crash => Some((
                "Trellis crashed and started again",
                "Terminals are back. Other programs may have to be opened again.",
            )),
            Reason::SafeMode => Some((
                "Trellis crashed twice and runs with its default settings",
                "Your settings are unchanged. Super+Ctrl+R loads them again.",
            )),
        }
    }
}

impl fmt::Display for TakeOver {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self.reason {
            Reason::Reload => "reload",
            Reason::Crash => "crash",
            Reason::SafeMode => "safe",
        })?;
        for (word, _) in self.words().into_iter().filter(|(_, on)| *on) {
            write!(f, ",{word}")?;
        }
        Ok(())
    }
}

impl FromStr for TakeOver {
    type Err = String;

    /// Reads what [`Display`](fmt::Display) writes. An unknown word is an error: it could be a
    /// guard that this version does not know.
    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let mut words = text.split(',');
        let reason = match words.next() {
            Some("reload") => Reason::Reload,
            Some("crash") => Reason::Crash,
            Some("safe") => Reason::SafeMode,
            other => return Err(format!("unknown reason {other:?}")),
        };
        let mut guards = Guards::NONE;
        for word in words {
            match word {
                "locked" => guards.locked = true,
                "blackout" => guards.blackout = true,
                "masked" => guards.clipboard_masked = true,
                other => return Err(format!("unknown word {other:?}")),
            }
        }
        Ok(Self { reason, guards })
    }
}

/// Counts crashes.
#[derive(Debug, Default)]
pub struct Crashes(Vec<Instant>);

impl Crashes {
    /// Notes a crash at `now`. Returns how to start again, or `None` if that shall not be.
    pub fn note(&mut self, now: Instant) -> Option<Reason> {
        self.0
            .retain(|then| now.duration_since(*then) < CRASH_WINDOW);
        self.0.push(now);
        match self.0.len() {
            0 | 1 => Some(Reason::Crash),
            2 => Some(Reason::SafeMode),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn every_guard() -> impl Iterator<Item = Guards> {
        (0..8_u8).filter_map(|bits| Guards::from_byte(Guards::MARK | bits))
    }

    #[test]
    fn what_was_said_last_counts_and_silence_means_guarded() -> TestResult {
        let (end, mut watch) = guard_channel()?;
        assert_eq!(watch.latest(), Guards::ALL, "nothing was said yet");
        let mut report = GuardReport::new(end);
        assert_eq!(every_guard().count(), 8);
        for guards in every_guard() {
            report.tell(guards);
            assert_eq!(watch.latest(), guards);
        }
        // Several at once, and what was said last is still there after the end.
        report.tell(Guards::NONE);
        let locked = Guards {
            locked: true,
            ..Guards::NONE
        };
        report.tell(locked);
        drop(report);
        assert_eq!(watch.latest(), locked);
        assert_eq!(watch.latest(), locked);
        Ok(())
    }

    #[test]
    fn the_same_is_said_again_now_and_then_as_a_sign_of_life() -> TestResult {
        let (end, mut watch) = guard_channel()?;
        let mut report = GuardReport::new(end);
        let start = Instant::now();
        let mut heard_at = |report: &mut GuardReport, secs: u64| {
            report.tell_at(Guards::NONE, start + Duration::from_secs(secs));
            assert_eq!(watch.latest(), Guards::NONE);
            watch.take_heard()
        };
        let signs: Vec<u64> = (0..13).filter(|s| heard_at(&mut report, *s)).collect();
        assert_eq!(signs, [0, 5, 10]);
        Ok(())
    }

    #[test]
    fn nonsense_means_guarded() -> TestResult {
        for nonsense in [
            &[0_u8][..],
            &[0xff],
            &[0b1010_1000],
            &[0b1010_0000; 2],
            &[0; 20],
        ] {
            let (end, mut watch) = guard_channel()?;
            send(end.as_fd(), &[Guards::NONE.to_byte()], SendFlags::NOSIGNAL)?;
            assert_eq!(watch.latest(), Guards::NONE);
            send(end.as_fd(), nonsense, SendFlags::NOSIGNAL)?;
            assert_eq!(watch.latest(), Guards::ALL, "{nonsense:?}");
        }
        Ok(())
    }

    #[test]
    fn a_full_channel_is_tried_again() -> TestResult {
        let (end, mut watch) = guard_channel()?;
        while send(end.as_fd(), &[Guards::NONE.to_byte()], SendFlags::DONTWAIT).is_ok() {}
        let mut report = GuardReport::new(end);
        report.tell(Guards::ALL);
        assert_eq!(report.told, None);
        assert_eq!(watch.latest(), Guards::NONE);
        report.tell(Guards::ALL);
        assert_eq!(watch.latest(), Guards::ALL);
        Ok(())
    }

    #[test]
    fn the_argument_reads_back_and_unknown_words_are_refused() {
        for guards in every_guard() {
            for reason in [Reason::Reload, Reason::Crash, Reason::SafeMode] {
                let over = TakeOver { reason, guards };
                assert_eq!(over.to_string().parse(), Ok(over));
            }
        }
        for wrong in ["", "locked", "crash,", "crash,Locked", "crash,frozen"] {
            assert!(wrong.parse::<TakeOver>().is_err(), "{wrong:?}");
        }
    }

    #[test]
    fn the_second_crash_brings_safe_mode_and_the_third_the_end() {
        let start = Instant::now();
        let at = |minutes: u64| start + Duration::from_secs(minutes * 60);
        let mut crashes = Crashes::default();
        assert_eq!(crashes.note(at(0)), Some(Reason::Crash));
        assert_eq!(crashes.note(at(1)), Some(Reason::SafeMode));
        assert_eq!(crashes.note(at(2)), None);
        let mut rare = Crashes::default();
        for hour in 0..5 {
            assert_eq!(rare.note(at(hour * 60)), Some(Reason::Crash));
        }
    }
}
