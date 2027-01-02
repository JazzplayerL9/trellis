//! What can wake the bar's loop, each behind a file descriptor.

use std::io;
use std::mem::MaybeUninit;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use chrono::{DateTime, TimeDelta, TimeZone, Timelike as _};
use rustix::event::{EventfdFlags, eventfd};
use rustix::fs::inotify::{self, ReadFlags, WatchFlags};
use rustix::io::Errno;
use rustix::time::{
    Itimerspec, TimerfdClockId, TimerfdFlags, TimerfdTimerFlags, Timespec, timerfd_create,
    timerfd_settime,
};

use super::is_file_name;
use crate::osd::MAX_BACKLIGHTS;

/// Lets other threads wake the loop.
#[derive(Debug)]
pub struct Waker {
    fd: OwnedFd,
    redraw: AtomicBool,
}

impl Waker {
    /// A waker that already asks for the first redraw.
    ///
    /// # Errors
    /// Returns the error if the process may open no more files.
    pub fn new() -> io::Result<Self> {
        Ok(Self {
            fd: eventfd(0, EventfdFlags::CLOEXEC | EventfdFlags::NONBLOCK)?,
            redraw: AtomicBool::new(true),
        })
    }

    /// Something the bar shows has changed.
    pub fn redraw(&self) {
        self.redraw.store(true, Ordering::Release);
        self.look();
    }

    /// Something else has changed that the loop looks at on every pass.
    pub fn look(&self) {
        // Can only fail when the counter is full, and then the loop is awake anyway.
        let _ = rustix::io::write(&self.fd, &1_u64.to_ne_bytes());
    }

    /// Forgets the wake-ups so far, but not a redraw that was asked for.
    pub fn clear(&self) {
        let _ = rustix::io::read(&self.fd, &mut [0_u8; 8]);
    }

    /// Whether a redraw was asked for since the last [`Self::take_redraw`].
    #[must_use]
    pub fn wants_redraw(&self) -> bool {
        self.redraw.load(Ordering::Acquire)
    }

    /// As [`Self::wants_redraw`], and takes the request.
    #[must_use]
    pub fn take_redraw(&self) -> bool {
        self.redraw.swap(false, Ordering::AcqRel)
    }
}

impl AsFd for Waker {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.fd.as_fd()
    }
}

/// When (Unix time) a clock with `format` can next change after `now`: the next full second if it
/// shows seconds, else the next full minute.
#[must_use]
pub fn next_clock_change<Tz>(now: &DateTime<Tz>, format: &str) -> i64
where
    Tz: TimeZone,
    Tz::Offset: std::fmt::Display,
{
    let text = |second| {
        let start = now.with_nanosecond(0)?.with_second(0)?;
        let time = start.checked_add_signed(TimeDelta::seconds(second))?;
        Some(trellis_proto::format_clock(&time, format))
    };
    let step = if text(0) == text(1) { 60 } else { 1 };
    now.timestamp()
        .div_euclid(step)
        .saturating_add(1)
        .saturating_mul(step)
}

/// A timer on the wall clock. It also fires when that clock is set, and after a sleep.
#[derive(Debug)]
pub struct ClockTimer {
    fd: OwnedFd,
    set_for: Option<i64>,
}

impl ClockTimer {
    /// A timer that is not set.
    ///
    /// # Errors
    /// Returns the error if the process may open no more files.
    pub fn new() -> io::Result<Self> {
        Ok(Self {
            fd: timerfd_create(
                TimerfdClockId::Realtime,
                TimerfdFlags::CLOEXEC | TimerfdFlags::NONBLOCK,
            )?,
            set_for: None,
        })
    }

    /// Fires at Unix time `at`; at once if that has passed. Also acknowledges the last firing.
    ///
    /// `false` if the clock was set in this very moment: work out `at` again.
    #[must_use]
    pub fn set(&mut self, at: i64) -> bool {
        // A timer cancelled by a clock change reports `ECANCELED` here.
        let waiting = rustix::io::read(&self.fd, &mut [0_u8; 8]) == Err(Errno::AGAIN);
        if waiting && self.set_for == Some(at) {
            return true;
        }
        let time = Itimerspec {
            it_interval: Timespec {
                tv_sec: 0,
                tv_nsec: 0,
            },
            it_value: Timespec {
                tv_sec: at,
                tv_nsec: 0,
            },
        };
        let flags = TimerfdTimerFlags::ABSTIME | TimerfdTimerFlags::CANCEL_ON_SET;
        self.set_for = None;
        match timerfd_settime(&self.fd, flags, &time) {
            Ok(_) => self.set_for = Some(at),
            Err(Errno::CANCELED) => return false,
            Err(err) => tracing::warn!(error = %err, "could not set the clock's timer"),
        }
        true
    }
}

impl AsFd for ClockTimer {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.fd.as_fd()
    }
}

/// The night light's status file beside the stay-awake status file at `awake`.
#[must_use]
pub fn night_status_beside(awake: &Path) -> PathBuf {
    awake.with_file_name(trellis_proto::night_light::STATUS_FILE)
}

/// What [`FileWatch`] saw.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Changes {
    /// A status file was written, replaced or removed: the one for stay awake, or the night light's.
    pub status: bool,
    /// The brightness of a screen was set.
    pub brightness: bool,
}

/// Watches the status files of stay awake and the night light, and the screen backlights.
#[derive(Debug)]
pub struct FileWatch {
    /// `None` if the user's inotify instances are used up.
    inotify: Option<OwnedFd>,
    status: Option<PathBuf>,
    /// Watch on the status file's directory: the file itself is replaced on every change.
    status_watch: Option<i32>,
    backlights: PathBuf,
    backlight_watches: Vec<i32>,
    lost_brightness: bool,
}

impl FileWatch {
    /// Prepares to watch `status` (`None`: no such file) and the devices in the directory
    /// `backlights`. Nothing is watched before [`Self::arm`].
    #[must_use]
    pub fn new(status: Option<&Path>, backlights: &Path) -> Self {
        let inotify = inotify::init(inotify::CreateFlags::CLOEXEC | inotify::CreateFlags::NONBLOCK);
        if let Err(err) = &inotify {
            tracing::warn!(error = %err, "no file watches; the bar reads its files at intervals");
        }
        Self {
            inotify: inotify.ok(),
            status: status.map(Path::to_path_buf),
            status_watch: None,
            backlights: backlights.to_path_buf(),
            backlight_watches: Vec::new(),
            lost_brightness: false,
        }
    }

    /// The descriptor that becomes readable on a change.
    #[must_use]
    pub fn fd(&self) -> Option<BorrowedFd<'_>> {
        self.inotify.as_ref().map(AsFd::as_fd)
    }

    /// Starts or renews every watch; harmless if they all exist. `true` if the status file was
    /// not watched before, so that changes may have been missed.
    pub fn arm(&mut self) -> bool {
        let was_lost = self.lost_status();
        self.status_watch = self
            .status
            .as_deref()
            .and_then(Path::parent)
            .and_then(|dir| {
                let flags = WatchFlags::CLOSE_WRITE
                    | WatchFlags::MOVED_TO
                    | WatchFlags::MOVED_FROM
                    | WatchFlags::DELETE
                    | WatchFlags::ONLYDIR;
                inotify::add_watch(self.inotify.as_ref()?, dir, flags).ok()
            });
        let devices = std::fs::read_dir(&self.backlights)
            .into_iter()
            .flatten()
            .flatten()
            .take(MAX_BACKLIGHTS);
        self.backlight_watches.clear();
        self.lost_brightness = false;
        for device in devices {
            let watch = |name| {
                let file = device.path().join(name);
                inotify::add_watch(self.inotify.as_ref()?, file, WatchFlags::MODIFY).ok()
            };
            // Written by programs; and set by the firmware, which some drivers do not have.
            let (set, actual) = (watch("brightness"), watch("actual_brightness"));
            self.lost_brightness |= set.is_none();
            self.backlight_watches.extend(set.into_iter().chain(actual));
        }
        was_lost && !self.lost_status()
    }

    /// Whether there is a status file to watch but no watch on it.
    #[must_use]
    pub const fn lost_status(&self) -> bool {
        self.status.is_some() && self.status_watch.is_none()
    }

    /// Whether there is a backlight that could not be watched.
    #[must_use]
    pub const fn lost_brightness(&self) -> bool {
        self.lost_brightness
    }

    /// What changed since the last call.
    pub fn take_changes(&mut self) -> Changes {
        let mut changes = Changes::default();
        let Some(inotify) = &self.inotify else {
            return changes;
        };
        let mut buffer = [MaybeUninit::uninit(); 4096];
        let mut events = inotify::Reader::new(inotify, &mut buffer);
        while let Ok(event) = events.next() {
            if event.events().contains(ReadFlags::QUEUE_OVERFLOW) {
                changes = Changes {
                    status: true,
                    brightness: true,
                };
            } else if self.status_watch == Some(event.wd()) {
                if event.events().contains(ReadFlags::IGNORED) {
                    // The directory is gone.
                    self.status_watch = None;
                    changes.status = true;
                } else if let (Some(path), Some(name)) = (&self.status, event.file_name()) {
                    changes.status |=
                        is_file_name(path, name) || is_file_name(&night_status_beside(path), name);
                }
            } else {
                changes.brightness |= self.backlight_watches.contains(&event.wd());
            }
        }
        changes
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use chrono::{FixedOffset, Utc};
    use rustix::event::{PollFd, PollFlags, poll};

    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn readable(fd: BorrowedFd<'_>, within: Duration) -> Result<bool, Box<dyn std::error::Error>> {
        let mut fds = [PollFd::from_borrowed_fd(fd, PollFlags::IN)];
        Ok(poll(&mut fds, Some(&Timespec::try_from(within)?))? == 1)
    }

    #[test]
    fn a_waker_keeps_the_redraw_until_it_is_taken() -> TestResult {
        let waker = Waker::new()?;
        assert!(waker.take_redraw(), "the first frame");
        assert!(!readable(waker.as_fd(), Duration::ZERO)?);
        waker.look();
        assert!(readable(waker.as_fd(), Duration::ZERO)?);
        assert!(!waker.wants_redraw());
        waker.redraw();
        waker.clear();
        assert!(!readable(waker.as_fd(), Duration::ZERO)?);
        assert!(waker.wants_redraw(), "clearing does not lose it");
        assert!(waker.take_redraw() && !waker.take_redraw());
        Ok(())
    }

    #[test]
    fn the_clock_changes_at_the_next_minute_or_second() -> TestResult {
        // 14:05:07.25, in a zone that is not a whole number of hours away.
        let zone = FixedOffset::east_opt(5 * 3600 + 45 * 60).ok_or("zone")?;
        let minute = 1_700_000_100;
        assert_eq!(minute % 60, 0);
        let now = DateTime::from_timestamp(minute + 7, 250_000_000)
            .ok_or("time")?
            .with_timezone(&zone);
        for format in ["%H:%M", "%a %b %d  %H:%M", "", "no clock at all"] {
            assert_eq!(next_clock_change(&now, format), minute + 60, "{format}");
        }
        for format in ["%H:%M:%S", "%T", "%s", "%c"] {
            assert_eq!(next_clock_change(&now, format), minute + 8, "{format}");
        }
        let full = DateTime::<Utc>::from_timestamp(minute, 0).ok_or("time")?;
        assert_eq!(next_clock_change(&full, "%H:%M"), minute + 60, "not now");
        Ok(())
    }

    #[test]
    fn the_timer_fires_at_a_wall_clock_time_and_is_acknowledged_by_the_next() -> TestResult {
        let mut timer = ClockTimer::new()?;
        let now = Utc::now().timestamp();
        assert!(timer.set(now - 5));
        assert!(readable(timer.as_fd(), Duration::from_secs(1))?, "long due");
        assert!(timer.set(now + 3600));
        assert!(!readable(timer.as_fd(), Duration::from_millis(50))?);
        // Setting the same time again keeps it; a passed one still fires again.
        assert!(timer.set(now + 3600));
        assert!(!readable(timer.as_fd(), Duration::ZERO)?);
        assert!(timer.set(now - 5) && readable(timer.as_fd(), Duration::from_secs(1))?);
        assert!(timer.set(now - 5) && readable(timer.as_fd(), Duration::from_secs(1))?);
        Ok(())
    }

    #[test]
    fn file_watch_reports_what_changed_and_nothing_else() -> TestResult {
        const NOTHING: Changes = Changes {
            status: false,
            brightness: false,
        };
        const STATUS: Changes = Changes {
            status: true,
            brightness: false,
        };
        let dir = std::env::temp_dir().join(format!("trellis-file-watch-{}", std::process::id()));
        let (run, lights) = (dir.join("run"), dir.join("backlight"));
        let panel = lights.join("panel");
        std::fs::create_dir_all(&panel)?;
        std::fs::write(panel.join("brightness"), "5\n")?;
        let status = run.join("awake.json");
        let mut watch = FileWatch::new(Some(&status), &lights);
        assert!(!watch.arm() && watch.lost_status(), "no directory yet");
        assert!(!watch.lost_brightness());
        std::fs::create_dir_all(&run)?;
        assert!(watch.arm() && !watch.lost_status());
        assert!(!watch.arm(), "already watched");

        std::fs::write(run.join("other.json"), "x")?;
        assert_eq!(watch.take_changes(), NOTHING, "a neighbour");
        std::fs::write(run.join("night.json"), "x")?;
        assert_eq!(watch.take_changes(), STATUS, "the night light");
        std::fs::write(run.join(".tmp"), "x")?;
        std::fs::rename(run.join(".tmp"), &status)?;
        assert_eq!(watch.take_changes(), STATUS, "replaced");
        let _ = std::fs::read(&status)?;
        assert_eq!(watch.take_changes(), NOTHING, "reading is no change");
        std::fs::remove_file(&status)?;
        assert_eq!(watch.take_changes(), STATUS, "removed");
        std::fs::write(panel.join("brightness"), "6\n")?;
        assert!(watch.take_changes().brightness);
        assert_eq!(watch.take_changes(), NOTHING);

        std::fs::remove_dir_all(&run)?;
        assert_eq!(watch.take_changes(), STATUS);
        assert!(watch.lost_status(), "the directory went away");
        std::fs::remove_dir_all(&dir)?;
        Ok(())
    }
}
