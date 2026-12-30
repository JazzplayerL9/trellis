//! Stay awake: client idle inhibitors (`zwp_idle_inhibit_manager_v1`), the manual
//! "caffeine" toggle, and the `systemd-logind` sleep block behind its `sleep` level.
//!
//! The vocabulary (levels, trigger words, the status file) lives in
//! [`trellis_proto::stay_awake`]. This module owns the files' I/O, the [`SleepBlocker`] that
//! holds the logind inhibitor, and the [`StayAwake`] controller the Wayland frontend drives.
//!
//! # What is held off, and when
//! | Source | Idle lock | Idle screen-off | `ext-idle-notify` "idled" | Suspend / lid close |
//! | :--- | :---: | :---: | :---: | :---: |
//! | An app's idle inhibitor or D-Bus request, on any workspace | held | held | held (except `ignore_inhibit` input-idle notifications) | **not** held |
//! | `trellis-awake on` (`idle` level) | held | after `screen_off_awake_secs`, wakes unlocked | held | not held |
//! | `trellis-awake sleep` (`sleep` level) | held | after `screen_off_awake_secs`, wakes unlocked | held | **held** (logind block inhibitor on `sleep:idle:handle-lid-switch`) |
//! | `trellis-awake screen` (`screen` level) | held | held | held | **held**, as `sleep` |
//!
//! When the displays go dark and how they wake is decided in [`crate::screen_power`]. On
//! battery, [`crate::awake_battery`] turns the `sleep` and `screen` levels off before the laptop runs flat.
//!
//! Only *automatic* actions are affected: `Super+Shift+L` and `trellis-shell --lock` still
//! lock, and the lock screen still powers the displays off after
//! `privacy.screen_off_locked_secs` (the lock screen covers every window, so no app inhibitor
//! counts then). Locking the session or engaging Privacy Blackout does not end
//! stay-awake; the logind inhibitor stays held through both.
//!
//! A level can have an end (`--for 1h`, the bar's menu). [`StayAwake`] keeps it and turns itself
//! off when the time has come, so it does not depend on the program that asked. A reload hands
//! it to the next compositor; after a crash nothing is taken over and the machine idles, locks
//! and sleeps as usual. A plain `on`, a toggle and the battery valve drop the end.
//!
//! When inhibition ends, the idle-lock countdown starts again from that moment, so the
//! desktop never locks the instant a video ends.
//!
//! # An app's inhibitor counts on every workspace
//! Until 2026-12-30 it counted only while its window was shown, as in sway. That fails with
//! browsers. Chromium (`ui/ozone/platform/wayland/host/zwp_idle_inhibit_manager.cc`,
//! BSD-3-Clause, behaviour only) keeps one inhibitor for the whole browser, on the window that
//! had the focus when the last video started. With a video in each of two windows on two
//! workspaces, the other window never asks, and its workspace locked in the middle of the video.
//! On KDE and GNOME browsers can ask over D-Bus instead (`org.freedesktop.ScreenSaver`,
//! `org.gnome.SessionManager`), which has no window and so holds everywhere. The price: a video
//! that plays out of sight keeps the screen on. The bar's cup says which app it is.
//!
//! The browser also gives that one inhibitor up when any of its videos ends, so Trellis serves
//! the D-Bus way too, where every video asks for itself ([`crate::screensaver_bus`]).
//!
//! # Research (Rule #5)
//! - **sway** (`sway/desktop/idle_inhibit_v1.c`, `sway_idle_inhibit_v1_is_active` /
//!   `_check_active`, MIT): an application inhibitor counts only while its view is visible
//!   (`view_is_visible`); with no view it is assumed invisible; a mapped layer surface on an
//!   enabled output counts; while the session is locked only inhibitors on the lock surface
//!   count. The result is "any active inhibitor" fed to `wlr_idle_notifier_v1_set_inhibited`,
//!   which re-arms idle timers when inhibition ends. Trellis follows them except for the first
//!   (see above), and without lock-surface inhibitors, which its lock screen never creates.
//! - **niri** (`src/niri.rs`, `refresh_idle_inhibit`, GPL-3.0-or-later, behaviour only): keeps
//!   a set of inhibiting surfaces, drops dead ones with `is_alive()` on every refresh (Smithay
//!   reports `uninhibit` only for an explicit `destroy`, not for a client that disconnects),
//!   and counts one only if it is shown on some output. Trellis refreshes the same way, every
//!   pump, but does not ask whether it is shown.
//! - **Hyprland** (`src/input/IdleInhibitor.cpp`, `recheckIdleInhibitorStatus`, BSD-3-Clause,
//!   behaviour only): an inhibitor counts if its view is mapped (and not fully transparent),
//!   searching each window's whole surface tree, so an inhibitor on a subsurface (a video
//!   plane) counts for its window. Trellis resolves subsurfaces to their root the same way.
//!   Hyprland's `idleinhibit` window rules are a per-window manual mode; Trellis's manual mode
//!   is global instead.
//! - **KDE Plasma** (battery applet "Manually block sleep and screen locking", `PowerDevil`) and
//!   **GNOME** (the Caffeine extension; `gnome-session` `Inhibit` flags `idle` vs `suspend`):
//!   both separate "keep the screen on" from "never suspend", which is where the two levels
//!   come from. Both can block for a while and show the time left (Plasma's `PowerDevil`
//!   "for 1 hour", Caffeine's "Activation duration"), which the end of a level follows.
//! - **systemd-logind** (`systemd.io/INHIBITOR_LOCKS`, `org.freedesktop.login1(5)`):
//!   `Manager.Inhibit(what, who, why, mode)` returns a file descriptor and the lock lasts until
//!   every copy of it is closed, so a crashed compositor can never leak one. `block` mode
//!   refuses the operation; `handle-lid-switch` (block only) stops logind's own lid handling,
//!   which a plain `sleep` lock does not do by default (`LidSwitchIgnoreInhibited=yes`). The
//!   polkit check is never interactive; if logind refuses, Trellis carries on without the
//!   lock and reports why. `trellis-supervisor` takes its `delay` lock the same way
//!   (`crates/trellis-supervisor/src/dbus.rs`).
//!
//! No code was copied from any of these projects.

use std::io;
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant};

use tracing::{info, warn};
use trellis_proto::config::PrivacyConfig;
use trellis_proto::runtime_paths::write_private_atomic;
use trellis_proto::stay_awake::{
    AwakeCommand, AwakeStatus, MAX_AWAKE_SECS, MAX_STATUS_BYTES, MAX_TRIGGER_BYTES, StayAwakeLevel,
    parse_span, status_path, trigger_path,
};

use crate::awake_battery::{BatteryEvent, BatteryGuard, BatteryRead, BatteryRule};

/// What the `sleep` level's logind inhibitor covers.
pub const LOGIND_INHIBIT_WHAT: &str = "sleep:idle:handle-lid-switch";
/// The inhibitor's `who`, shown by `systemd-inhibit --list`.
pub const LOGIND_INHIBIT_WHO: &str = "Trellis";
/// The inhibitor's `why`.
pub const LOGIND_INHIBIT_WHY: &str = "Stay awake is on";
/// How long to wait before asking logind again after it refused or failed.
pub const SLEEP_BLOCK_RETRY: Duration = Duration::from_secs(30);
/// A handed-over status file older than this belongs to a reload that never finished.
const HANDOVER_MAX_AGE: Duration = Duration::from_secs(120);

/// Reads the boot clock in whole seconds; tests inject a fake.
pub type BootClock = Arc<dyn Fn() -> u64 + Send + Sync>;

/// Seconds since the machine was started, with the time it slept (`CLOCK_BOOTTIME`).
#[must_use]
pub fn boot_secs() -> u64 {
    use smithay::reexports::rustix::time::{ClockId, clock_gettime};
    u64::try_from(clock_gettime(ClockId::Boottime).tv_sec).unwrap_or(0)
}

/// Something that keeps a sleep inhibitor alive while it exists (the logind file descriptor in
/// production). Dropping it releases the inhibitor.
pub type InhibitGuard = Box<dyn HeldInhibitor>;

/// A held sleep inhibitor; see [`InhibitGuard`].
pub trait HeldInhibitor: Send {
    /// A second descriptor for the same inhibitor, which then lasts until both are closed.
    /// `None` if this inhibitor cannot be shared.
    fn share(&self) -> Option<OwnedFd> {
        None
    }
}

impl HeldInhibitor for OwnedFd {
    fn share(&self) -> Option<OwnedFd> {
        self.try_clone().ok()
    }
}

/// One blocking request for a sleep inhibitor; runs on a worker thread.
pub type InhibitCall = Arc<dyn Fn() -> Result<InhibitGuard, String> + Send + Sync>;

/// Holds (or not) a block inhibitor on sleep. Must never block the compositor's thread.
pub trait SleepBlocker: Send {
    /// Says whether an inhibitor should be held from now on. Turning it off releases a held
    /// inhibitor at once.
    fn set_wanted(&mut self, wanted: bool, now: Instant);
    /// Collects the result of an in-flight request and retries a failed one when due.
    fn poll(&mut self, now: Instant);
    /// Whether an inhibitor is held right now.
    fn is_held(&self) -> bool;
    /// Why the last request failed, if it did.
    fn last_error(&self) -> Option<&str>;
    /// A second descriptor for the held inhibitor ([`HeldInhibitor::share`]).
    fn share_lock(&self) -> Option<OwnedFd> {
        None
    }
}

/// A [`SleepBlocker`] that never holds anything: headless tests and `--nested`, which must not
/// take a host-wide logind lock (Rule #7).
#[derive(Debug, Default)]
pub struct NoSleepBlocker {
    wanted: bool,
}

impl SleepBlocker for NoSleepBlocker {
    fn set_wanted(&mut self, wanted: bool, _now: Instant) {
        self.wanted = wanted;
    }

    fn poll(&mut self, _now: Instant) {}

    fn is_held(&self) -> bool {
        false
    }

    fn last_error(&self) -> Option<&str> {
        self.wanted
            .then_some("unavailable: this backend never takes a logind inhibitor")
    }
}

/// A [`SleepBlocker`] that runs each [`InhibitCall`] on its own short-lived thread and holds
/// the returned guard while wanted.
///
/// A result that arrives after the inhibitor stopped being wanted is dropped at once (the lock
/// is released). Dropping the blocker drops the guard and the pending result channel, so
/// nothing outlives it.
pub struct ThreadedSleepBlocker {
    call: InhibitCall,
    /// What the lock covers, for the log.
    what: &'static str,
    wanted: bool,
    held: Option<InhibitGuard>,
    in_flight: Option<Receiver<Result<InhibitGuard, String>>>,
    error: Option<String>,
    retry_at: Option<Instant>,
}

impl std::fmt::Debug for ThreadedSleepBlocker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ThreadedSleepBlocker")
            .field("wanted", &self.wanted)
            .field("held", &self.held.is_some())
            .field("in_flight", &self.in_flight.is_some())
            .field("error", &self.error)
            .finish_non_exhaustive()
    }
}

impl ThreadedSleepBlocker {
    /// A blocker that runs `call` for each request (tests inject a fake here).
    #[must_use]
    pub fn with_call(call: InhibitCall) -> Self {
        Self {
            call,
            what: LOGIND_INHIBIT_WHAT,
            wanted: false,
            held: None,
            in_flight: None,
            error: None,
            retry_at: None,
        }
    }

    /// Names something else than sleep in the log ([`crate::power_key_lock`]).
    #[must_use]
    pub const fn covering(mut self, what: &'static str) -> Self {
        self.what = what;
        self
    }

    /// The production blocker: `org.freedesktop.login1.Manager.Inhibit` on the system bus
    /// ([`logind_block_inhibit`]).
    #[must_use]
    pub fn logind() -> Self {
        Self::with_call(Arc::new(logind_block_inhibit))
    }

    fn start_request(&mut self) {
        let (tx, rx) = mpsc::channel();
        let call = Arc::clone(&self.call);
        let spawned = std::thread::Builder::new()
            .name("trellis-sleep-inhibit".to_owned())
            .spawn(move || {
                // If the receiver is gone the guard drops here, releasing the lock.
                let _ = tx.send(call());
            });
        match spawned {
            Ok(_) => self.in_flight = Some(rx),
            Err(err) => {
                self.error = Some(format!("could not start the request thread: {err}"));
                self.retry_at = Some(Instant::now() + SLEEP_BLOCK_RETRY);
            }
        }
    }
}

impl SleepBlocker for ThreadedSleepBlocker {
    fn set_wanted(&mut self, wanted: bool, now: Instant) {
        if self.wanted == wanted {
            return;
        }
        self.wanted = wanted;
        if wanted {
            self.error = None;
            self.retry_at = None;
            if self.held.is_none() && self.in_flight.is_none() {
                self.start_request();
            }
            self.poll(now);
        } else {
            if self.held.take().is_some() {
                info!(what = self.what, "released a logind inhibitor");
            }
            self.error = None;
            self.retry_at = None;
        }
    }

    fn poll(&mut self, now: Instant) {
        if let Some(rx) = &self.in_flight {
            match rx.try_recv() {
                Ok(result) => {
                    self.in_flight = None;
                    match result {
                        Ok(guard) if self.wanted => {
                            info!(what = self.what, "holding a logind inhibitor");
                            self.held = Some(guard);
                            self.error = None;
                        }
                        // Turned off while the request ran: release it right away.
                        Ok(guard) => drop(guard),
                        Err(err) => {
                            warn!(error = %err, what = self.what, "logind refused an inhibitor");
                            self.error = Some(err);
                            self.retry_at = Some(now + SLEEP_BLOCK_RETRY);
                        }
                    }
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => {
                    self.in_flight = None;
                    self.error = Some("the request thread ended without an answer".to_owned());
                    self.retry_at = Some(now + SLEEP_BLOCK_RETRY);
                }
            }
        }
        if self.wanted
            && self.held.is_none()
            && self.in_flight.is_none()
            && self.retry_at.is_some_and(|at| now >= at)
        {
            self.retry_at = None;
            self.start_request();
        }
    }

    fn is_held(&self) -> bool {
        self.held.is_some()
    }

    fn last_error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    fn share_lock(&self) -> Option<OwnedFd> {
        self.held.as_ref()?.share()
    }
}

/// Asks `systemd-logind` for a block inhibitor on [`LOGIND_INHIBIT_WHAT`] and returns its file
/// descriptor as the guard. Blocking; see [`crate::logind`].
///
/// # Errors
/// Returns logind's (or D-Bus's) error text, for example when polkit refuses the lock.
pub fn logind_block_inhibit() -> Result<InhibitGuard, String> {
    crate::logind::LogindBus::system().inhibit(LOGIND_INHIBIT_WHAT, LOGIND_INHIBIT_WHY)
}

/// The manual stay-awake level, its sleep blocker, and (once enabled) its files.
pub struct StayAwake {
    level: StayAwakeLevel,
    /// When the level ends by itself, on the boot clock. Always `None` while it is off.
    until: Option<u64>,
    boot_clock: BootClock,
    blocker: Box<dyn SleepBlocker>,
    runtime_dir: Option<PathBuf>,
    last_written: Option<AwakeStatus>,
    battery: BatteryGuard,
}

impl std::fmt::Debug for StayAwake {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StayAwake")
            .field("level", &self.level)
            .field("until", &self.until)
            .field("sleep_inhibitor_held", &self.blocker.is_held())
            .field("runtime_dir", &self.runtime_dir)
            .field("battery", &self.battery)
            .finish_non_exhaustive()
    }
}

impl Default for StayAwake {
    fn default() -> Self {
        Self::new(Box::new(NoSleepBlocker::default()))
    }
}

impl StayAwake {
    /// Off, with `blocker` for the `sleep` level and no files.
    #[must_use]
    pub fn new(blocker: Box<dyn SleepBlocker>) -> Self {
        Self {
            level: StayAwakeLevel::Off,
            until: None,
            boot_clock: Arc::new(boot_secs),
            blocker,
            runtime_dir: None,
            last_written: None,
            battery: BatteryGuard::default(),
        }
    }

    /// Reads the battery with `read` while the `sleep` level is on.
    pub fn set_battery_reader(&mut self, read: BatteryRead) {
        self.battery.set_reader(read);
    }

    /// Uses another boot clock (tests).
    pub fn set_boot_clock(&mut self, clock: BootClock) {
        self.boot_clock = clock;
    }

    /// The current level.
    #[must_use]
    pub const fn level(&self) -> StayAwakeLevel {
        self.level
    }

    /// Whether the logind inhibitor is held right now.
    #[must_use]
    pub fn sleep_inhibitor_held(&self) -> bool {
        self.blocker.is_held()
    }

    /// Replaces the sleep blocker (releasing any lock the old one held).
    pub fn set_blocker(&mut self, blocker: Box<dyn SleepBlocker>) {
        self.blocker = blocker;
        self.sync_blocker(Instant::now());
    }

    /// Starts serving `trellis-awake` from `runtime_dir/trellis/`. A level (and its end) handed
    /// over by the
    /// previous compositor of this session ([`Self::hand_over`]) wins over `default_level`. A
    /// file left by a crash or a kill is ignored: the runtime directory can outlive a login.
    pub fn enable_files(&mut self, runtime_dir: &Path, default_level: StayAwakeLevel) {
        let carried = handed_over(runtime_dir);
        self.runtime_dir = Some(runtime_dir.to_path_buf());
        self.last_written = None;
        // A command left over from before this compositor started is stale.
        let _ = consume_trigger(runtime_dir);
        let (level, until) = carried.unwrap_or((default_level, None));
        self.set_level(level);
        self.set_end(until);
    }

    /// Lets the level end at `until` on the boot clock, at most [`MAX_AWAKE_SECS`] from now.
    fn set_end(&mut self, until: Option<u64>) {
        let latest = (self.boot_clock)().saturating_add(MAX_AWAKE_SECS);
        self.until = until
            .filter(|_| self.level != StayAwakeLevel::Off)
            .map(|end| end.min(latest));
    }

    /// Switches to `level`, without an end, and asks the blocker to match.
    pub fn set_level(&mut self, level: StayAwakeLevel) {
        if self.level != level {
            info!(
                from = self.level.as_str(),
                to = level.as_str(),
                "stay awake"
            );
        }
        self.level = level;
        self.until = None;
        self.sync_blocker(Instant::now());
    }

    /// Applies `cmd` and returns the new level. [`AwakeCommand::Blank`] and
    /// [`AwakeCommand::Lock`] change nothing here; the caller acts on the screen.
    pub fn apply(&mut self, cmd: AwakeCommand) -> StayAwakeLevel {
        if cmd.sets_level() {
            // Set by hand: the battery rule starts over (see `awake_battery`).
            self.battery.reset();
            self.set_level(cmd.apply(self.level));
            self.set_end(cmd.ends_at());
        }
        self.level
    }

    fn sync_blocker(&mut self, now: Instant) {
        self.blocker.set_wanted(self.level.blocks_sleep(), now);
    }

    /// Consumes a pending trigger file and applies it; call every pump. Returns the command
    /// applied, if any.
    ///
    /// The bar writes the file and then commits its surface. That commit wakes the compositor,
    /// so a click on the cup acts at once, without the file being watched.
    pub fn poll_trigger(&mut self) -> Option<AwakeCommand> {
        let cmd = consume_trigger(self.runtime_dir.as_deref()?)?;
        self.apply(cmd);
        Some(cmd)
    }

    /// Ends a level whose time is up and collects blocker results; call every pump. Returns
    /// whether the level just ended.
    pub fn tick(&mut self, now: Instant) -> bool {
        let over = self.until.is_some_and(|end| (self.boot_clock)() >= end);
        if over {
            info!("the time asked for is up");
            self.set_level(StayAwakeLevel::Off);
        }
        self.sync_blocker(now);
        self.blocker.poll(now);
        over
    }

    /// Runs the battery valve with the thresholds from `privacy`; call every pump. When it
    /// returns [`BatteryEvent::Released`], the level is already off and the inhibitor released.
    pub fn tick_battery(&mut self, privacy: &PrivacyConfig, now: Instant) -> Option<BatteryEvent> {
        self.battery.set_rule(BatteryRule::from_config(privacy));
        let event = self.battery.tick(self.level.blocks_sleep(), now);
        if let Some(BatteryEvent::Released { .. }) = event {
            self.set_level(StayAwakeLevel::Off);
        }
        event
    }

    /// Builds the status for the given app-inhibitor facts. [`AwakeStatus::screen`] is
    /// left at its default for the frontend, which owns the displays, to fill in.
    #[must_use]
    pub fn status(&self, client_app_ids: Option<Vec<String>>, apps_hidden: bool) -> AwakeStatus {
        let held = self.blocker.is_held();
        AwakeStatus {
            level: self.level,
            until_boot_secs: self.until,
            sleep_inhibitor_held: held,
            sleep_inhibitor_error: if self.level.blocks_sleep() && !held {
                self.blocker.last_error().map(str::to_owned)
            } else {
                None
            },
            client_inhibitor_active: client_app_ids.is_some(),
            client_app_ids: if apps_hidden {
                Vec::new()
            } else {
                client_app_ids.unwrap_or_default()
            },
            client_app_ids_hidden: apps_hidden,
            battery: self.battery.status(),
            ..AwakeStatus::default()
        }
    }

    /// Writes `status` to the status file if files are enabled and it changed.
    pub fn publish(&mut self, status: AwakeStatus) {
        let Some(dir) = &self.runtime_dir else {
            return;
        };
        let status = AwakeStatus {
            compositor_pid: Some(std::process::id()),
            ..status
        };
        if self.last_written.as_ref() == Some(&status) {
            return;
        }
        match write_status(dir, &status) {
            Ok(()) => self.last_written = Some(status),
            Err(err) => warn!(error = %err, "could not write the stay-awake status file"),
        }
    }

    /// Leaves the level to the next compositor of this session, right before a reload exit, and
    /// returns a second descriptor for the held inhibitor (for
    /// [`crate::awake_reload::spawn_holder`]). Nothing is written after this.
    pub fn hand_over(&mut self) -> Option<OwnedFd> {
        if let Some(dir) = self.runtime_dir.take()
            && let Err(err) = write_status(&dir, &self.status(None, false))
        {
            warn!(error = %err, "could not hand the stay-awake level to the next compositor");
        }
        self.blocker.share_lock()
    }

    /// Ends stay-awake for a logout: releases the inhibitor and removes the status file, so the
    /// next login starts from `privacy.stay_awake_default`.
    pub fn end_session(&mut self) {
        self.level = StayAwakeLevel::Off;
        self.until = None;
        self.sync_blocker(Instant::now());
        if let Some(dir) = self.runtime_dir.take() {
            let _ = std::fs::remove_file(status_path(&dir));
        }
        self.last_written = None;
    }
}

/// Reads at most `limit` bytes of `path`; longer files are an error.
pub(crate) fn read_capped(path: &Path, limit: u64) -> io::Result<String> {
    use std::io::Read as _;
    let file = std::fs::File::open(path)?;
    let mut text = String::new();
    file.take(limit.saturating_add(1))
        .read_to_string(&mut text)?;
    if u64::try_from(text.len()).map_or(true, |len| len > limit) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{} is longer than {limit} bytes", path.display()),
        ));
    }
    Ok(text)
}

/// Writes `cmd` to the trigger file (what `trellis-awake on|sleep|off|toggle` does).
///
/// # Errors
/// Returns an I/O error if the private directory cannot be created or verified, or the write
/// fails.
pub fn write_trigger(runtime_dir: &Path, cmd: AwakeCommand) -> io::Result<()> {
    write_private_atomic(
        &trigger_path(runtime_dir),
        format!("{}\n", cmd.to_text()).as_bytes(),
    )
}

/// Takes the trigger file if present: removes it and returns its command. A file in a
/// non-private directory, an oversized file, or an unknown word is removed (where allowed)
/// and ignored.
#[must_use]
pub fn consume_trigger(runtime_dir: &Path) -> Option<AwakeCommand> {
    let path = trigger_path(runtime_dir);
    if !path.exists() {
        return None;
    }
    if let Some(parent) = path.parent()
        && let Err(err) = trellis_proto::runtime_paths::verify_private_dir(parent)
    {
        warn!(error = %err, "ignoring a stay-awake trigger in a non-private directory");
        return None;
    }
    let text = read_capped(&path, MAX_TRIGGER_BYTES);
    let _ = std::fs::remove_file(&path);
    match text {
        Ok(text) => {
            let cmd = AwakeCommand::parse(&text);
            if cmd.is_none() {
                warn!("ignoring an unknown stay-awake trigger word");
            }
            cmd
        }
        Err(err) => {
            warn!(error = %err, "ignoring an unreadable stay-awake trigger");
            None
        }
    }
}

/// Writes the status file.
///
/// # Errors
/// Returns an I/O error if serializing or writing fails.
pub fn write_status(runtime_dir: &Path, status: &AwakeStatus) -> io::Result<()> {
    let json = status.to_json().map_err(io::Error::other)?;
    write_private_atomic(&status_path(runtime_dir), json.as_bytes())
}

/// Reads the status file: `Ok(None)` if there is none.
///
/// # Errors
/// Returns an I/O error if the directory is not private, or the file is unreadable, too long
/// or not valid status JSON.
pub fn read_status(runtime_dir: &Path) -> io::Result<Option<AwakeStatus>> {
    let path = status_path(runtime_dir);
    if !path.exists() {
        return Ok(None);
    }
    if let Some(parent) = path.parent() {
        trellis_proto::runtime_paths::verify_private_dir(parent)?;
    }
    let text = read_capped(&path, MAX_STATUS_BYTES)?;
    AwakeStatus::from_json(&text)
        .map(Some)
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))
}

/// The level a reloading compositor left for its successor, and its end, if it did so just now.
fn handed_over(runtime_dir: &Path) -> Option<(StayAwakeLevel, Option<u64>)> {
    let status = read_status(runtime_dir).ok().flatten()?;
    if status.compositor_pid.is_some() {
        return None;
    }
    let written = std::fs::metadata(status_path(runtime_dir))
        .and_then(|meta| meta.modified())
        .ok()?;
    // A clock set back in between makes the age negative; that is still recent.
    let age = written.elapsed().unwrap_or(Duration::ZERO);
    (age <= HANDOVER_MAX_AGE).then_some((status.level, status.until_boot_secs))
}

/// `trellis-awake --help` text.
pub const CLI_USAGE: &str = "\
Usage: trellis-awake [on | sleep | screen] [--for TIME]
       trellis-awake [off | toggle | toggle-sleep | toggle-screen | blank | lock
                      | status]

Keep Trellis Desktop awake on demand. The cup on the bar does the same: click
it, or right-click it for times.

  on            No automatic idle lock (Super+Shift+A). The screen may still go
                dark after [privacy] screen_off_awake_secs; it wakes unlocked.
  sleep         Also block suspend and lid-close sleep with a logind inhibitor
                (Super+Ctrl+A). On battery it turns itself off when the charge
                falls to [privacy] awake_battery_release_pct.
  screen        As sleep, and the screen stays on too.
  --for TIME    Turn off by itself after TIME: 45m, 1h, 1h30m (at most 168h).
  off           Back to normal idle and sleep behaviour.
  toggle        off -> on; anything else -> off.
  toggle-sleep  off -> sleep; anything else -> off.
  toggle-screen off -> screen; anything else -> off.
  blank         Turn the screen off now (Super+Shift+B). Any input wakes it:
                unlocked while stay-awake is on, otherwise locked.
  lock          Lock the screen now (Super+Shift+L).
  status        Show the level, the logind inhibitor, any app (by app_id)
                holding idle off, the screen, and the battery rule. This is
                the default.

Manual locking (Super+Shift+L) still works while stay-awake is on.
";

/// What `trellis-awake` prints and exits with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliOutcome {
    /// Text for stdout (exit `0`) or stderr (otherwise).
    pub text: String,
    /// Process exit code: `0` success, `1` the compositor did not answer or the status is
    /// unreadable, `2` usage error.
    pub exit_code: u8,
}

impl CliOutcome {
    const fn ok(text: String) -> Self {
        Self { text, exit_code: 0 }
    }

    const fn fail(text: String) -> Self {
        Self { text, exit_code: 1 }
    }
}

/// Runs `trellis-awake` with `args` (without the program name) against `runtime_dir`,
/// waiting up to `wait` for the compositor to pick up a command.
#[must_use]
pub fn run_cli(args: &[String], runtime_dir: &Path, wait: Duration) -> CliOutcome {
    let word = args.first().map_or("status", String::as_str);
    match word {
        _ if args.len() > 1 => {}
        "-h" | "--help" | "help" => return CliOutcome::ok(CLI_USAGE.to_owned()),
        "status" => return cli_status(runtime_dir),
        crate::awake_reload::HOLD_COMMAND => {
            // The inhibitor is our stdin; exiting releases it.
            crate::awake_reload::hold_until_over(runtime_dir, crate::awake_reload::HOLD_TIMEOUT);
            return CliOutcome::ok(String::new());
        }
        crate::power_key_lock::HOLD_COMMAND => {
            crate::power_key_lock::hold_until_over(runtime_dir);
            return CliOutcome::ok(String::new());
        }
        _ => {}
    }
    let cmd = match cli_command(args) {
        Ok(cmd) => cmd,
        Err(problem) => {
            return CliOutcome {
                text: format!("error: {problem}\n{CLI_USAGE}"),
                exit_code: 2,
            };
        }
    };
    let before = read_status(runtime_dir).ok().flatten();
    // Which level and end the compositor should report once it applied `cmd` (unknown if
    // Trellis never wrote a status: then any status will do).
    let expected = before
        .filter(|_| cmd.sets_level())
        .map(|s| (cmd.apply(s.level), cmd.ends_at()));
    if let Err(err) = write_trigger(runtime_dir, cmd) {
        return CliOutcome::fail(format!("error: could not write the request: {err}\n"));
    }
    let trigger = trigger_path(runtime_dir);
    let deadline = Instant::now() + wait;
    loop {
        let current = read_status(runtime_dir).ok().flatten();
        let applied = !trigger.exists()
            && current
                .as_ref()
                .is_some_and(|s| expected.is_none_or(|want| (s.level, s.until_boot_secs) == want))
            && (cmd != AwakeCommand::Blank || current.as_ref().is_some_and(|s| s.screen.dark));
        if applied {
            return cli_status(runtime_dir);
        }
        if Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    if trigger.exists() {
        let _ = std::fs::remove_file(&trigger);
        return CliOutcome::fail(
            "error: the compositor did not pick up the request (is Trellis running?)\n".to_owned(),
        );
    }
    cli_status(runtime_dir)
}

/// The command `args` ask for, or what is wrong with them.
fn cli_command(args: &[String]) -> Result<AwakeCommand, String> {
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let (word, span) = match args.as_slice() {
        [word] => (*word, None),
        [word, "--for", span] | ["--for", span, word] => (*word, Some(*span)),
        [word, option] => match option.strip_prefix("--for=") {
            Some(span) => (*word, Some(span)),
            None if *option == "--for" => return Err("--for needs a time, such as 1h".to_owned()),
            None => return Err(format!("unexpected argument {option:?}")),
        },
        _ => return Err("too many arguments".to_owned()),
    };
    let cmd = AwakeCommand::parse(word).ok_or_else(|| format!("unknown command {word:?}"))?;
    let Some(span) = span else {
        return Ok(cmd);
    };
    let secs = parse_span(span)
        .ok_or_else(|| format!("{span:?} is not a time such as 45m, 1h or 1h30m (at most 168h)"))?;
    match cmd {
        AwakeCommand::Set(level) if level != StayAwakeLevel::Off => {
            Ok(AwakeCommand::Until(level, boot_secs().saturating_add(secs)))
        }
        _ => Err("--for goes with `on` or `sleep`".to_owned()),
    }
}

fn cli_status(runtime_dir: &Path) -> CliOutcome {
    match read_status(runtime_dir) {
        Ok(Some(status)) => CliOutcome::ok(status.describe(boot_secs())),
        Ok(None) => CliOutcome::fail(
            "stay awake: unknown (no status file; is Trellis running on this seat?)\n".to_owned(),
        ),
        Err(err) => CliOutcome::fail(format!("error: could not read the status: {err}\n")),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn temp_runtime(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        std::env::temp_dir().join(format!(
            "trellis-awake-{tag}-{}-{nanos}",
            std::process::id()
        ))
    }

    /// Counts live guards: `+1` when the fake grants one, `-1` when it drops.
    struct CountedGuard(Arc<AtomicUsize>);

    impl HeldInhibitor for CountedGuard {}

    impl Drop for CountedGuard {
        fn drop(&mut self) {
            self.0.fetch_sub(1, Ordering::SeqCst);
        }
    }

    /// A fake logind: grants guards (counted in `live`) and counts requests in `calls`.
    fn fake_logind(
        live: &Arc<AtomicUsize>,
        calls: &Arc<AtomicUsize>,
        fail: bool,
        delay: Duration,
    ) -> InhibitCall {
        let (live, calls) = (Arc::clone(live), Arc::clone(calls));
        Arc::new(move || {
            calls.fetch_add(1, Ordering::SeqCst);
            std::thread::sleep(delay);
            if fail {
                return Err("Access denied".to_owned());
            }
            live.fetch_add(1, Ordering::SeqCst);
            Ok(Box::new(CountedGuard(Arc::clone(&live))) as InhibitGuard)
        })
    }

    fn poll_until(blocker: &mut dyn SleepBlocker, done: impl Fn(&dyn SleepBlocker) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !done(blocker) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(2));
            blocker.poll(Instant::now());
        }
    }

    #[test]
    fn sleep_level_acquires_and_off_or_drop_releases_the_inhibitor() {
        let (live, calls) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
        let blocker =
            ThreadedSleepBlocker::with_call(fake_logind(&live, &calls, false, Duration::ZERO));
        let mut awake = StayAwake::new(Box::new(blocker));

        awake.set_level(StayAwakeLevel::Idle);
        awake.tick(Instant::now());
        assert_eq!(calls.load(Ordering::SeqCst), 0, "idle never asks logind");

        awake.set_level(StayAwakeLevel::Sleep);
        let deadline = Instant::now() + Duration::from_secs(5);
        while !awake.sleep_inhibitor_held() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(2));
            awake.tick(Instant::now());
        }
        assert!(awake.sleep_inhibitor_held());
        assert_eq!(live.load(Ordering::SeqCst), 1);
        awake.tick(Instant::now());
        assert_eq!(calls.load(Ordering::SeqCst), 1, "one request while held");

        awake.apply(AwakeCommand::Set(StayAwakeLevel::Off));
        assert!(!awake.sleep_inhibitor_held());
        assert_eq!(live.load(Ordering::SeqCst), 0, "off releases at once");

        awake.apply(AwakeCommand::Toggle(StayAwakeLevel::Sleep));
        let deadline = Instant::now() + Duration::from_secs(5);
        while !awake.sleep_inhibitor_held() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(2));
            awake.tick(Instant::now());
        }
        assert_eq!(live.load(Ordering::SeqCst), 1);
        drop(awake);
        assert_eq!(live.load(Ordering::SeqCst), 0, "exit releases");
    }

    #[test]
    fn a_grant_that_arrives_after_off_is_released_immediately() {
        let (live, calls) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
        let mut blocker = ThreadedSleepBlocker::with_call(fake_logind(
            &live,
            &calls,
            false,
            Duration::from_millis(50),
        ));
        blocker.set_wanted(true, Instant::now());
        blocker.set_wanted(false, Instant::now());
        poll_until(&mut blocker, |_| calls.load(Ordering::SeqCst) == 1);
        // The fake grants after 50 ms; give it time to answer, then collect the answer.
        std::thread::sleep(Duration::from_millis(150));
        blocker.poll(Instant::now());
        assert!(!blocker.is_held());
        assert_eq!(live.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn a_refusal_is_reported_and_retried_only_after_the_back_off() {
        let (live, calls) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
        let mut blocker =
            ThreadedSleepBlocker::with_call(fake_logind(&live, &calls, true, Duration::ZERO));
        let t0 = Instant::now();
        blocker.set_wanted(true, t0);
        poll_until(&mut blocker, |b| b.last_error().is_some());
        assert_eq!(blocker.last_error(), Some("Access denied"));
        assert!(!blocker.is_held());
        let failed_at = Instant::now();
        blocker.poll(failed_at + SLEEP_BLOCK_RETRY.saturating_sub(Duration::from_secs(1)));
        std::thread::sleep(Duration::from_millis(20));
        assert_eq!(
            calls.load(Ordering::SeqCst),
            1,
            "no retry before the back-off"
        );
        blocker.poll(failed_at + SLEEP_BLOCK_RETRY + Duration::from_secs(1));
        poll_until(&mut blocker, |_| calls.load(Ordering::SeqCst) == 2);
        assert_eq!(
            calls.load(Ordering::SeqCst),
            2,
            "retried after the back-off"
        );
        blocker.set_wanted(false, Instant::now());
        assert_eq!(blocker.last_error(), None, "off clears the error");
    }

    #[test]
    fn status_reports_inhibitor_errors_only_when_sleep_wants_one() {
        let mut awake = StayAwake::default();
        let s = awake.status(None, false);
        assert_eq!(s, AwakeStatus::default());
        awake.set_level(StayAwakeLevel::Sleep);
        let s = awake.status(Some(vec!["mpv".to_owned()]), false);
        assert!(!s.sleep_inhibitor_held);
        assert!(
            s.sleep_inhibitor_error
                .as_deref()
                .is_some_and(|e| e.starts_with("unavailable"))
        );
        assert!(s.client_inhibitor_active);
        assert_eq!(s.client_app_ids, vec!["mpv".to_owned()]);
        let s = awake.status(Some(vec!["mpv".to_owned()]), true);
        assert!(s.client_app_ids.is_empty() && s.client_app_ids_hidden);
        awake.set_level(StayAwakeLevel::Idle);
        assert_eq!(awake.status(None, false).sleep_inhibitor_error, None);
    }

    #[test]
    fn trigger_file_round_trips_once_and_rejects_junk() -> TestResult {
        let dir = temp_runtime("trigger");
        assert_eq!(consume_trigger(&dir), None, "no file yet");
        write_trigger(&dir, AwakeCommand::Set(StayAwakeLevel::Sleep))?;
        assert_eq!(
            consume_trigger(&dir),
            Some(AwakeCommand::Set(StayAwakeLevel::Sleep))
        );
        assert_eq!(consume_trigger(&dir), None, "consumed exactly once");

        std::fs::write(trigger_path(&dir), "coffee\n")?;
        assert_eq!(consume_trigger(&dir), None);
        assert!(!trigger_path(&dir).exists(), "junk is removed");

        let limit = usize::try_from(MAX_TRIGGER_BYTES)?;
        std::fs::write(trigger_path(&dir), format!("on{}", " ".repeat(limit - 2)))?;
        assert_eq!(
            consume_trigger(&dir),
            Some(AwakeCommand::Set(StayAwakeLevel::Idle))
        );
        std::fs::write(trigger_path(&dir), format!("on{}", " ".repeat(limit - 1)))?;
        assert_eq!(consume_trigger(&dir), None, "oversized trigger ignored");
        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    }

    #[test]
    fn trigger_in_a_shared_directory_is_ignored() -> TestResult {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = temp_runtime("shared");
        write_trigger(&dir, AwakeCommand::Set(StayAwakeLevel::Sleep))?;
        let trellis = dir.join("trellis");
        std::fs::set_permissions(&trellis, std::fs::Permissions::from_mode(0o777))?;
        assert_eq!(consume_trigger(&dir), None);
        assert!(read_status(&dir).is_ok(), "no status file is fine");
        write_status_raw(&dir, "{}")?;
        assert!(read_status(&dir).is_err(), "status in a shared dir refused");
        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    }

    fn write_status_raw(dir: &Path, text: &str) -> io::Result<()> {
        std::fs::write(status_path(dir), text)
    }

    #[test]
    fn status_is_written_only_on_change_and_survives_a_reload_but_not_a_logout() -> TestResult {
        let dir = temp_runtime("status");
        let mut awake = StayAwake::default();
        awake.enable_files(&dir, StayAwakeLevel::Off);
        awake.publish(awake.status(None, false));
        assert_eq!(
            read_status(&dir)?,
            Some(AwakeStatus {
                compositor_pid: Some(std::process::id()),
                ..AwakeStatus::default()
            })
        );

        awake.apply(AwakeCommand::Toggle(StayAwakeLevel::Idle));
        awake.publish(awake.status(None, false));
        assert_eq!(
            read_status(&dir)?.map(|s| s.level),
            Some(StayAwakeLevel::Idle)
        );
        // Unchanged status: no rewrite (an external edit stays).
        write_status_raw(&dir, r#"{"level":"sleep"}"#)?;
        awake.publish(awake.status(None, false));
        assert_eq!(
            read_status(&dir)?.map(|s| s.level),
            Some(StayAwakeLevel::Sleep)
        );
        assert!(awake.hand_over().is_none(), "nothing held to share");
        awake.publish(awake.status(None, false));
        assert_eq!(
            read_status(&dir)?.map(|s| (s.level, s.compositor_pid)),
            Some((StayAwakeLevel::Idle, None)),
            "handed over, and not overwritten afterwards"
        );

        // An in-session reload: the next compositor carries the level over the default,
        // and drops a trigger left from before it started.
        write_trigger(&dir, AwakeCommand::Set(StayAwakeLevel::Off))?;
        let mut next = StayAwake::default();
        next.enable_files(&dir, StayAwakeLevel::Sleep);
        assert_eq!(next.level(), StayAwakeLevel::Idle);
        assert!(!trigger_path(&dir).exists());

        // Commands are applied as soon as they are there: a click must not wait.
        for level in [StayAwakeLevel::Off, StayAwakeLevel::Sleep] {
            write_trigger(&dir, AwakeCommand::Set(level))?;
            assert_eq!(next.poll_trigger(), Some(AwakeCommand::Set(level)));
            assert_eq!(next.poll_trigger(), None, "once");
        }
        assert_eq!(next.level(), StayAwakeLevel::Sleep);

        next.end_session();
        assert_eq!(next.level(), StayAwakeLevel::Off);
        assert!(
            !status_path(&dir).exists(),
            "logout removes the status file"
        );
        let mut fresh = StayAwake::default();
        fresh.enable_files(&dir, StayAwakeLevel::Idle);
        assert_eq!(
            fresh.level(),
            StayAwakeLevel::Idle,
            "config default applies"
        );
        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    }

    #[test]
    fn a_low_battery_releases_the_sleep_level_only_and_the_status_says_so() {
        use crate::awake_battery::{BatteryReading, CONFIRM_INTERVAL};
        let (live, calls) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
        let blocker =
            ThreadedSleepBlocker::with_call(fake_logind(&live, &calls, false, Duration::ZERO));
        let mut awake = StayAwake::new(Box::new(blocker));
        awake.set_battery_reader(Arc::new(|| {
            Some(BatteryReading {
                pct: 8,
                discharging: true,
            })
        }));
        let privacy = PrivacyConfig::default();
        let t0 = Instant::now();
        // Ticks as a compositor would, `offset` later than `t0`, until something happens.
        let next_event = |awake: &mut StayAwake, offset: Duration| {
            let deadline = Instant::now() + Duration::from_millis(300);
            while Instant::now() < deadline {
                awake.tick(t0 + offset);
                if let Some(event) = awake.tick_battery(&privacy, t0 + offset) {
                    return Some(event);
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            None
        };
        awake.apply(AwakeCommand::Set(StayAwakeLevel::Idle));
        assert_eq!(next_event(&mut awake, Duration::ZERO), None);
        assert_eq!(awake.level(), StayAwakeLevel::Idle, "`on` is never touched");

        awake.apply(AwakeCommand::Set(StayAwakeLevel::Sleep));
        assert_eq!(
            next_event(&mut awake, Duration::ZERO),
            Some(BatteryEvent::Low { pct: 8 })
        );
        assert_eq!(next_event(&mut awake, Duration::ZERO), None);
        assert!(awake.sleep_inhibitor_held() && awake.status(None, false).battery.warning);
        assert_eq!(
            next_event(&mut awake, CONFIRM_INTERVAL),
            Some(BatteryEvent::Released { pct: 8 })
        );
        assert_eq!(awake.level(), StayAwakeLevel::Off);
        assert_eq!(live.load(Ordering::SeqCst), 0, "the inhibitor is released");
        let battery = awake.status(None, false).battery;
        assert_eq!((battery.warn_pct, battery.release_pct), (15, 10));
        assert_eq!(battery.released_at_pct, Some(8));
        // `blank` keeps the note; setting the level by hand clears it.
        awake.apply(AwakeCommand::Blank);
        assert_eq!(awake.status(None, false).battery.released_at_pct, Some(8));
        awake.apply(AwakeCommand::Set(StayAwakeLevel::Off));
        assert_eq!(awake.status(None, false).battery.released_at_pct, None);
    }

    /// A [`StayAwake`] on a clock the test moves.
    fn timed(start: u64) -> (StayAwake, Arc<std::sync::atomic::AtomicU64>) {
        let clock = Arc::new(std::sync::atomic::AtomicU64::new(start));
        let mut awake = StayAwake::default();
        let read = Arc::clone(&clock);
        awake.set_boot_clock(Arc::new(move || read.load(Ordering::SeqCst)));
        (awake, clock)
    }

    #[test]
    fn a_timed_level_ends_by_itself_and_every_other_change_drops_the_end() {
        use StayAwakeLevel::{Idle, Off, Sleep};
        let (mut awake, clock) = timed(1000);
        let end = |awake: &StayAwake| awake.status(None, false).until_boot_secs;
        awake.apply(AwakeCommand::Until(Sleep, 1060));
        assert_eq!((awake.level(), end(&awake)), (Sleep, Some(1060)));
        clock.store(1059, Ordering::SeqCst);
        assert!(!awake.tick(Instant::now()));
        assert_eq!(awake.level(), Sleep, "one second left");
        awake.apply(AwakeCommand::Blank);
        awake.apply(AwakeCommand::Lock);
        assert_eq!(
            end(&awake),
            Some(1060),
            "the screen has nothing to do with it"
        );
        clock.store(1060, Ordering::SeqCst);
        assert!(awake.tick(Instant::now()));
        assert_eq!((awake.level(), end(&awake)), (Off, None));
        assert!(!awake.tick(Instant::now()), "told once");

        for (change, level) in [
            (AwakeCommand::Set(Idle), Idle),
            (AwakeCommand::Set(Off), Off),
            (AwakeCommand::Toggle(Sleep), Off),
        ] {
            awake.apply(AwakeCommand::Until(Idle, 2000));
            assert_eq!(end(&awake), Some(2000));
            awake.apply(change);
            assert_eq!((awake.level(), end(&awake)), (level, None), "{change:?}");
        }
        awake.apply(AwakeCommand::Until(Idle, u64::MAX));
        assert_eq!(end(&awake), Some(1060 + MAX_AWAKE_SECS), "never for ever");
        awake.apply(AwakeCommand::Until(Idle, 5));
        assert!(awake.tick(Instant::now()), "an end in the past is over");
    }

    #[test]
    fn the_end_survives_a_reload_but_not_a_crash() {
        let dir = temp_runtime("until");
        let (mut old, _) = timed(1000);
        old.enable_files(&dir, StayAwakeLevel::Off);
        old.apply(AwakeCommand::Until(StayAwakeLevel::Idle, 1600));
        old.publish(old.status(None, false));
        let _ = old.hand_over();
        for (now, level) in [(1599, StayAwakeLevel::Idle), (1600, StayAwakeLevel::Off)] {
            let (mut next, _) = timed(now);
            next.enable_files(&dir, StayAwakeLevel::Off);
            next.tick(Instant::now());
            assert_eq!(next.level(), level, "at {now}");
        }
        let (mut crashed, _) = timed(1000);
        crashed.enable_files(&dir, StayAwakeLevel::Off);
        crashed.publish(crashed.status(None, false));
        drop(crashed);
        let (mut login, _) = timed(1001);
        login.enable_files(&dir, StayAwakeLevel::Off);
        assert_eq!(login.level(), StayAwakeLevel::Off);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_level_left_by_a_crash_or_an_unfinished_reload_is_not_inherited() -> TestResult {
        let dir = temp_runtime("stale");
        let mut crashed = StayAwake::default();
        crashed.enable_files(&dir, StayAwakeLevel::Off);
        crashed.apply(AwakeCommand::Set(StayAwakeLevel::Sleep));
        crashed.publish(crashed.status(None, false));
        drop(crashed);
        let mut login = StayAwake::default();
        login.enable_files(&dir, StayAwakeLevel::Off);
        assert_eq!(login.level(), StayAwakeLevel::Off, "after a crash");

        login.apply(AwakeCommand::Set(StayAwakeLevel::Sleep));
        let _ = login.hand_over();
        let status = std::fs::File::options()
            .write(true)
            .open(status_path(&dir))?;
        let now = std::time::SystemTime::now();
        for (age, want) in [
            (HANDOVER_MAX_AGE / 2, StayAwakeLevel::Sleep),
            (HANDOVER_MAX_AGE * 2, StayAwakeLevel::Off),
        ] {
            status.set_modified(now - age)?;
            assert_eq!(handed_over(&dir).unwrap_or_default().0, want, "{age:?}");
        }
        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    }

    #[test]
    fn a_corrupt_status_file_falls_back_to_the_default() -> TestResult {
        let dir = temp_runtime("corrupt");
        write_status(&dir, &AwakeStatus::default())?;
        write_status_raw(&dir, "{not json")?;
        assert!(read_status(&dir).is_err());
        let mut awake = StayAwake::default();
        awake.enable_files(&dir, StayAwakeLevel::Sleep);
        assert_eq!(awake.level(), StayAwakeLevel::Sleep);
        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    }

    fn args(words: &[&str]) -> Vec<String> {
        words.iter().map(|w| (*w).to_owned()).collect()
    }

    #[test]
    fn cli_usage_errors_exit_2_and_status_needs_a_running_compositor() {
        let dir = temp_runtime("cli-usage");
        let wait = Duration::from_millis(50);
        assert_eq!(run_cli(&args(&["coffee"]), &dir, wait).exit_code, 2);
        for (bad, why) in [
            (&["on", "off"][..], "unexpected argument"),
            (&["on", "--for"], "needs a time"),
            (&["on", "--for", "soon"], "is not a time"),
            (&["on", "--for=200h"], "is not a time"),
            (&["off", "--for", "1h"], "goes with"),
            (&["toggle", "--for", "1h"], "goes with"),
            (&["status", "--for", "1h"], "unknown command"),
            (&["on", "--for", "1h", "now"], "too many"),
        ] {
            let out = run_cli(&args(bad), &dir, wait);
            assert_eq!(out.exit_code, 2, "{bad:?}");
            assert!(out.text.contains(why), "{bad:?}: {}", out.text);
        }
        let help = run_cli(&args(&["--help"]), &dir, wait);
        assert_eq!(help.exit_code, 0);
        assert!(help.text.contains("Super+Ctrl+A") && help.text.contains("Super+Shift+B"));
        let status = run_cli(&args(&[]), &dir, wait);
        assert_eq!(status.exit_code, 1);
        assert!(status.text.contains("no status file"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cli_without_a_compositor_fails_and_leaves_no_stale_trigger() {
        let dir = temp_runtime("cli-dead");
        let out = run_cli(&args(&["sleep"]), &dir, Duration::from_millis(60));
        assert_eq!(out.exit_code, 1);
        assert!(out.text.contains("did not pick up"), "{}", out.text);
        assert!(!trigger_path(&dir).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cli_commands_reach_the_compositor_and_report_the_new_state() -> TestResult {
        use std::sync::atomic::AtomicBool;
        let dir = temp_runtime("cli-live");
        let mut awake = StayAwake::default();
        awake.enable_files(&dir, StayAwakeLevel::Off);
        awake.publish(awake.status(None, false));
        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop);
        let compositor = std::thread::spawn(move || {
            while !stop_bg.load(Ordering::SeqCst) {
                awake.poll_trigger();
                awake.tick(Instant::now());
                awake.publish(awake.status(Some(vec!["mpv".to_owned()]), false));
                std::thread::sleep(Duration::from_millis(5));
            }
        });
        let wait = Duration::from_secs(5);
        let steps = [
            ("on", "stay awake: on"),
            ("toggle", "stay awake: off"),
            ("toggle-sleep", "stay awake: sleep"),
            ("off", "stay awake: off"),
            ("sleep", "stay awake: sleep"),
            ("screen", "stay awake: screen"),
        ];
        for (word, want) in steps {
            let out = run_cli(&args(&[word]), &dir, wait);
            assert_eq!(out.exit_code, 0, "{word}: {}", out.text);
            assert!(out.text.starts_with(want), "{word}: {}", out.text);
            assert!(out.text.contains("app inhibitor: active (mpv)"));
        }
        for words in [&["on", "--for", "2h"][..], &["on", "--for=1h30m"]] {
            let out = run_cli(&args(words), &dir, wait);
            assert_eq!(out.exit_code, 0, "{words:?}: {}", out.text);
            let time = if words.len() == 3 {
                "2 h"
            } else {
                "1 h 30 min"
            };
            let told = out.text.contains(&format!("turns itself off: in {time}\n"));
            assert!(told, "{words:?}: {}", out.text);
        }
        let out = run_cli(&args(&["sleep"]), &dir, wait);
        assert!(!out.text.contains("turns itself off"), "{}", out.text);
        let status = run_cli(&args(&["status"]), &dir, wait);
        assert!(
            status
                .text
                .contains("sleep inhibitor: NOT held (unavailable")
        );
        stop.store(true, Ordering::SeqCst);
        compositor
            .join()
            .map_err(|_| "compositor thread panicked")?;
        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    }
}
