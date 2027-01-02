//! The event loop of the `--layer-shell` bar: it sleeps until something has to change on screen.
//!
//! The loop used to look at everything 20 times a second and ask the compositor for a round trip
//! each time, which woke two processes 20 times a second on an idle desktop. Now one `poll(2)`
//! waits for all of it:
//!
//! | Source | How it wakes the loop |
//! | :-- | :-- |
//! | Pointer, keyboard, configures | the Wayland connection |
//! | Supervisor state, tray, notifications | their threads call a [`Waker`] (an `eventfd`) |
//! | Clock | a `timerfd` on the wall clock, at the next second or minute the format shows |
//! | Stay-awake status, screen brightness | `inotify` ([`FileWatch`]) |
//! | Tooltip delay, end of the volume overlay, day and night | the timeout of the `poll` |
//!
//! If a file cannot be watched, that file alone is read at intervals, as before.
//!
//! Redraws are at least [`REDRAW_GAP`] apart, so a program that changes its title all the time
//! costs no more than it did. The first change after a pause is drawn at once. While nobody can
//! see the bar (a dark screen, a fullscreen window) it is not drawn at all ([`crate::seen`]).
//!
//! # Research (Rule #5)
//! - **`timerfd_create(2)`**: an absolute `CLOCK_REALTIME` timer with `TFD_TIMER_CANCEL_ON_SET`
//!   also fires when the clock is set. A relative timeout would show the wrong minute after a
//!   sleep, because the monotonic clock stands still meanwhile.
//! - **`sysfs-class-backlight`** and the kernel's `backlight.c` (GPL-2.0, behaviour only): the
//!   core calls `sysfs_notify` on `actual_brightness` for firmware hotkeys and for writes, and
//!   kernfs passes that on to `inotify`. Writes by other programs also show up on `brightness`.
//! - **waybar** (MIT, behaviour only) sleeps to the next multiple of the clock's interval and
//!   watches backlights through `udev`; **swaybar** (MIT, behaviour only) waits in one `poll` loop.
//!
//! No code was copied.

use std::os::fd::AsFd as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::Local;
use trellis_proto::config::{BarModule, ThemeConfig};
use trellis_watch::Watchdog;
use trellis_watch::record::Record;

use crate::desktop_source::{DesktopSource, TrellisSource};
use crate::ipc_client::LiveShellState;
use crate::layer_shell::{LayerShellClient, LayerShellError, stay_awake_from_file};
use crate::night_light::NightMark;
use crate::notify::{self, monotonic_clock};
use crate::osd::{BACKLIGHT_POLL, BACKLIGHT_ROOT};
use crate::text::TextRenderer;
use crate::theme::LiveTheme;
use crate::tray;
use crate::tray::icon::IconSearch;

mod wake;

pub use wake::{Changes, ClockTimer, FileWatch, Waker, next_clock_change};

/// Least time between two redraws of the bar.
pub const REDRAW_GAP: Duration = Duration::from_millis(50);

/// Drawing the bar should take no longer, or it is behind by a picture.
const MAX_DRAW_TIME: Duration = Duration::from_millis(16);

/// A round that takes longer makes the bar feel slow.
const MAX_ROUND_TIME: Duration = Duration::from_millis(50);

/// How long the bar waits for the supervisor's config before deciding on the tray and the
/// notification service anyway.
const SERVICE_START_GRACE: Duration = Duration::from_secs(3);

/// How often a status file that cannot be watched is read.
const STATUS_POLL: Duration = Duration::from_secs(1);

/// How often the watched files are looked up again, for a backlight that appeared later.
const RESCAN: Duration = Duration::from_secs(60);

/// Where the tray and the notification service find their D-Bus.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServiceBus {
    /// The user's session bus.
    Session,
    /// The bus at this address, without any icon themes (tests).
    Address(String),
    /// Neither service runs (tests).
    Off,
}

/// What the bar connects to and reads. [`Self::live`] is the real desktop; tests point every
/// part somewhere private.
#[derive(Clone)]
pub struct BarOptions {
    /// The supervisor's socket.
    pub supervisor_socket: PathBuf,
    /// The Wayland socket; `None` for `$WAYLAND_DISPLAY`.
    pub wayland_socket: Option<PathBuf>,
    /// The compositor's stay-awake status file; clicks on the cup go into the trigger file
    /// beside it. `None`: the cup says it knows nothing and does nothing.
    pub stay_awake_status: Option<PathBuf>,
    /// The directory with the screen backlights.
    pub backlight_root: PathBuf,
    /// Text renderer to use instead of the configured font.
    pub text: Option<Arc<TextRenderer>>,
    /// The D-Bus of the tray and the notifications.
    pub bus: ServiceBus,
    /// Where to write what the bar's pieces take.
    pub record: Option<PathBuf>,
}

impl BarOptions {
    /// The options of the real bar.
    #[must_use]
    pub fn live(supervisor_socket: PathBuf, wayland_socket: Option<PathBuf>) -> Self {
        Self {
            supervisor_socket,
            wayland_socket,
            stay_awake_status: trellis_proto::runtime_paths::runtime_base_dir()
                .ok()
                .map(|dir| trellis_proto::stay_awake::status_path(&dir)),
            backlight_root: PathBuf::from(BACKLIGHT_ROOT),
            text: None,
            bus: ServiceBus::Session,
            record: trellis_proto::runtime_paths::pieces_file("bar"),
        }
    }
}

/// The earlier of two optional times.
fn earlier(a: Option<Instant>, b: Option<Instant>) -> Option<Instant> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }
}

fn connect_with_retry(
    options: &BarOptions,
    shared: &Arc<Mutex<LiveShellState>>,
) -> Result<LayerShellClient, LayerShellError> {
    let mut last_err = None;
    for _ in 0..50 {
        match LayerShellClient::connect_with_text(
            options.wayland_socket.as_deref(),
            Arc::clone(shared),
            options.text.clone(),
        ) {
            Ok(client) => return Ok(client),
            Err(err) => {
                last_err = Some(err);
                std::thread::sleep(Duration::from_millis(150));
            }
        }
    }
    Err(last_err.unwrap_or_else(|| {
        LayerShellError::Connect("timed out waiting for Wayland display".to_owned())
    }))
}

/// Starts the tray and the notification service as the config wants them.
///
/// Both wait for the first supervisor snapshot, or [`SERVICE_START_GRACE`], before acting on the
/// default config. The tray is started once: turning its module off later only hides the icons,
/// and not starting it at all leaves the `StatusNotifierWatcher` name free for another bar. The
/// notification service also stops, which releases its D-Bus name for another daemon.
struct Services {
    bus: ServiceBus,
    started_at: Instant,
    tray_decided: bool,
}

impl Services {
    /// Acts on the config. Returns when to look again although nothing changed.
    fn sync(
        &mut self,
        client: &mut LayerShellClient,
        shared: &Mutex<LiveShellState>,
        waker: &Arc<Waker>,
        now: Instant,
    ) -> Option<Instant> {
        if self.bus == ServiceBus::Off {
            return None;
        }
        let grace_ends = self.started_at + SERVICE_START_GRACE;
        let waiting = now < grace_ends;
        let (connected, synced, tray, notifications) =
            shared.lock().map_or((false, false, false, false), |g| {
                let config = &g.snapshot.config;
                (
                    g.connected,
                    g.synced,
                    config.bar.has_module(BarModule::Tray),
                    config.notifications.enabled,
                )
            });
        if !self.tray_decided && (connected || !waiting) {
            self.tray_decided = true;
            if tray {
                client.set_tray(self.spawn_tray(waker));
            }
        }
        if notifications != client.has_notifications() && (synced || !waiting) {
            client.set_notifications(notifications.then(|| self.spawn_notifications(waker)));
        }
        waiting.then_some(grace_ends)
    }

    fn address_and_icons(&self) -> (Option<String>, IconSearch) {
        match &self.bus {
            ServiceBus::Address(address) => (
                Some(address.clone()),
                IconSearch::new(Vec::new(), Vec::new(), None),
            ),
            ServiceBus::Session | ServiceBus::Off => (None, IconSearch::from_env()),
        }
    }

    fn spawn_tray(&self, waker: &Arc<Waker>) -> tray::TrayHandle {
        let (address, icons) = self.address_and_icons();
        let waker = Arc::clone(waker);
        tray::spawn_tray_on(address, icons, move || waker.redraw())
    }

    fn spawn_notifications(&self, waker: &Arc<Waker>) -> notify::NotifyHandle {
        let (address, icons) = self.address_and_icons();
        let waker = Arc::clone(waker);
        notify::spawn_on(address, icons, monotonic_clock(), move || waker.look())
    }
}

/// The files the bar shows something from.
struct Files {
    status: Option<PathBuf>,
    watch: FileWatch,
    scan_at: Instant,
    /// Next reading of a status file that cannot be watched.
    read_status_at: Option<Instant>,
}

impl Files {
    fn new(options: &BarOptions, now: Instant) -> Self {
        Self {
            status: options.stay_awake_status.clone(),
            watch: FileWatch::new(
                options.stay_awake_status.as_deref(),
                &options.backlight_root,
            ),
            scan_at: now,
            read_status_at: Some(now),
        }
    }

    /// Reads what changed. Returns when to look again although nothing was reported.
    fn sync(
        &mut self,
        client: &mut LayerShellClient,
        shared: &Mutex<LiveShellState>,
        waker: &Waker,
        now: Instant,
    ) -> Option<Instant> {
        let mut changes = self.watch.take_changes();
        if now >= self.scan_at || (self.watch.lost_status() && self.read_status_at.is_none()) {
            self.scan_at = now + RESCAN;
            // What happened before the watch began was not reported.
            changes.status |= self.watch.arm();
        }
        if changes.brightness {
            client.brightness_changed();
        }
        if changes.status || self.read_status_at.is_some_and(|at| now >= at) {
            self.read_status(shared, waker);
        }
        self.read_status_at = if !self.watch.lost_status() {
            None
        } else if let Some(at) = self.read_status_at.filter(|at| now < *at) {
            Some(at)
        } else {
            // Perhaps it can be watched by then.
            self.scan_at = now + STATUS_POLL;
            Some(now + STATUS_POLL)
        };
        let brightness = self.watch.lost_brightness().then_some(now + BACKLIGHT_POLL);
        earlier(self.read_status_at, brightness)
    }

    fn read_status(&self, shared: &Mutex<LiveShellState>, waker: &Waker) {
        let Some(path) = &self.status else {
            return;
        };
        let status = stay_awake_from_file(path);
        let night = NightMark::from_file(&wake::night_status_beside(path));
        if let Ok(mut guard) = shared.lock()
            && (guard.stay_awake != status || guard.night != night)
        {
            guard.stay_awake = status;
            guard.night = night;
            waker.redraw();
        }
    }
}

/// When the bar was last drawn, and what the clock said.
struct Drawn {
    at: Option<Instant>,
    /// Whether a blackout hid what is private then.
    private: bool,
    clock: String,
}

/// Runs the bar until the compositor closes it: redraws when the supervisor's state, the clock,
/// the stay-awake status, the tray or the time of day's colors change.
///
/// `shared` is the state the supervisor's messages are merged into.
///
/// # Errors
/// Returns [`LayerShellError`] if the compositor cannot be reached or the connection breaks.
pub fn run_bar(
    options: &BarOptions,
    shared: &Arc<Mutex<LiveShellState>>,
) -> Result<(), LayerShellError> {
    let socket = options.supervisor_socket.clone();
    run_bar_from(Box::new(TrellisSource { socket }), options, shared)
}

/// [`run_bar`] with another source of the desktop's state than the supervisor.
///
/// # Errors
/// As [`run_bar`].
pub fn run_bar_from(
    source: Box<dyn DesktopSource>,
    options: &BarOptions,
    shared: &Arc<Mutex<LiveShellState>>,
) -> Result<(), LayerShellError> {
    let waker = Arc::new(Waker::new().map_err(LayerShellError::Wait)?);
    let on_change = Arc::clone(&waker);
    if let Ok(mut state) = shared.lock() {
        state.caps = source.caps();
    }
    source.start(Arc::clone(shared), Box::new(move || on_change.redraw()));
    let mut client = connect_with_retry(options, shared)?;
    client.set_osd_sources(monotonic_clock(), options.backlight_root.clone());
    if let Some(status) = &options.stay_awake_status {
        client.set_stay_awake_status(status);
    }
    client.roundtrip()?;
    let started_at = Instant::now();
    let mut timer = ClockTimer::new().map_err(LayerShellError::Wait)?;
    let mut files = Files::new(options, started_at);
    let mut colors = LiveTheme::new(ThemeConfig::default());
    let mut services = Services {
        bus: options.bus.clone(),
        started_at,
        tray_decided: false,
    };
    let mut drawn = Drawn {
        at: None,
        private: false,
        clock: String::new(),
    };
    let mut watchdog = Watchdog::from_env();
    let mut record = Record::new(options.record.clone());
    while !client.is_closed() {
        // Before looking at anything, so that a change made from here on wakes the next wait.
        waker.clear();
        let now = Instant::now();
        let mut until = files.sync(&mut client, shared, &waker, now);
        until = earlier(until, watchdog.alive(now));
        until = earlier(until, services.sync(&mut client, shared, &waker, now));
        until = earlier(until, sync_colors(&mut colors, shared, &waker, now));
        sync_clock(&mut timer, &mut drawn.clock, shared, &waker);
        let next_redraw = drawn.at.map(|at| at + REDRAW_GAP).filter(|at| now < *at);
        let (seen, draw_anyway_at) = client.seen(now);
        let private = shared
            .lock()
            .is_ok_and(|g| g.snapshot.privacy.hides_content());
        // A blackout that began in the dark must not show titles for one frame afterwards.
        if !seen && private == drawn.private {
            // The compositor's answer wakes the loop when the bar is on view again.
            until = earlier(until, draw_anyway_at);
        } else if next_redraw.is_none() && waker.take_redraw() {
            drawn.at = Some(now);
            drawn.private = private;
            client.redraw_and_flush()?;
            record.note("drawing the bar", now.elapsed(), MAX_DRAW_TIME);
            // A compositor that does not keep up slows the bar down instead of filling memory.
            client.roundtrip()?;
        } else if waker.wants_redraw() {
            until = earlier(until, next_redraw);
        }
        client.sync_popups()?;
        record.note("one round of everything", now.elapsed(), MAX_ROUND_TIME);
        record.tend(now);
        let mut sources = vec![waker.as_fd(), timer.as_fd()];
        sources.extend(files.watch.fd());
        client.wait(&sources, until)?;
    }
    Ok(())
}

/// Asks for a redraw if the clock's text changed, and sets the timer for the next change.
fn sync_clock(
    timer: &mut ClockTimer,
    shown: &mut String,
    shared: &Mutex<LiveShellState>,
    waker: &Waker,
) {
    let format = shared.lock().map_or_else(
        |_| "%H:%M".to_owned(),
        |g| g.snapshot.config.bar.clock_format.clone(),
    );
    // Again only if the clock is being set right now.
    for _ in 0..3 {
        let now = Local::now();
        let text = trellis_proto::format_clock(&now, &format);
        if text != *shown {
            *shown = text;
            waker.redraw();
        }
        if timer.set(next_clock_change(&now, &format)) {
            return;
        }
    }
}

/// Asks for a redraw when the colors change with day and night. Returns when to look again.
fn sync_colors(
    colors: &mut LiveTheme,
    shared: &Mutex<LiveShellState>,
    waker: &Waker,
    now: Instant,
) -> Option<Instant> {
    if let Ok(guard) = shared.lock() {
        colors.set_config(&guard.snapshot.config.theme);
    }
    if colors.poll(now) {
        waker.redraw();
    }
    colors.longest_sleep().map(|sleep| now + sleep)
}

/// Whether `path` names a file in `dir` (used to tell the watched file from its neighbours).
fn is_file_name(path: &Path, name: &std::ffi::CStr) -> bool {
    use std::os::unix::ffi::OsStrExt as _;
    path.file_name()
        .is_some_and(|own| own.as_bytes() == name.to_bytes())
}
