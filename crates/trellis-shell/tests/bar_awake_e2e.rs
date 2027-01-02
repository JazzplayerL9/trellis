//! End-to-end tests of the stay-awake cup: the real bar loop on a headless `trellis-comp`, clicked
//! with a simulated pointer. The click travels through the trigger file, the compositor's
//! stay-awake state and the status file back into the bar's picture.
//!
//! Nothing here reaches the host: the runtime directory is a fresh one, logind is a function in
//! this file, the locker is a script that writes to a file, and the bar runs no D-Bus service.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use smithay::backend::input::{AxisSource, ButtonState};
use trellis_comp::HeadlessWaylandServer;
use trellis_comp::headless_render::Framebuffer;
use trellis_comp::scroll::{Scroll, ScrollStep};
use trellis_comp::stay_awake::{HeldInhibitor, InhibitGuard, ThreadedSleepBlocker};
use trellis_proto::config::{BarStyle, RgbaColor};
use trellis_proto::night_light::{NightCommand, NightMeans, NightMode};
use trellis_proto::stay_awake::{AwakeCommand, AwakeStatus, StayAwakeLevel};
use trellis_proto::{StateSnapshot, TrellisConfig};
use trellis_shell::bar_loop::{BarOptions, ServiceBus, run_bar};
use trellis_shell::ipc_client::LiveShellState;
use trellis_shell::layer_shell::{BarFrame, render_bar_bgra};
use trellis_shell::pam::Authenticator;
use trellis_shell::stay_awake::boot_secs;
use trellis_shell::text::TextRenderer;
use trellis_shell::theme::{LiveTheme, ResolvedTheme};
use trellis_shell::{SessionLockOptions, run_session_locker};
use trellis_test_support::install_executable;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const SIZE: (u32, u32) = (1280, 800);
/// Longest a step may take; only a broken one does.
const WAIT: Duration = Duration::from_secs(8);
const LEFT: u32 = 0x110;
const RIGHT: u32 = 0x111;
const ESC: u32 = 1;
const ENTER: u32 = 28;
const DOWN: u32 = 108;
const KEY_A: u32 = 30;
/// A row under the bar that a menu covers and a tooltip does not reach.
const IN_MENU: u32 = 150;

struct Desk {
    dir: PathBuf,
    comp: Arc<Mutex<HeadlessWaylandServer>>,
    stop: Arc<AtomicBool>,
    pump: Option<JoinHandle<()>>,
    bar: Option<JoinHandle<()>>,
    /// Middle of the cup, in logical pixels.
    cup: f64,
    /// Middle of the AI's name.
    ai: f64,
    span: (u32, u32),
}

impl Drop for Desk {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(pump) = self.pump.take() {
            let _ = pump.join();
        }
        // The bar ends when its compositor goes away.
        if let Ok(comp) = HeadlessWaylandServer::bind_in_dir(
            &self.dir,
            "wayland-trellis-gone-0",
            TrellisConfig::default(),
            64,
            64,
        ) && let Ok(mut old) = self.comp.lock()
        {
            *old = comp;
        }
        if let Some(bar) = self.bar.take() {
            let _ = bar.join();
        }
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// A stand-in for logind that grants every lock, or none.
fn logind(grants: bool) -> ThreadedSleepBlocker {
    struct Lock;
    impl HeldInhibitor for Lock {}
    ThreadedSleepBlocker::with_call(Arc::new(move || {
        if grants {
            Ok(Box::new(Lock) as InhibitGuard)
        } else {
            Err("Access denied".to_owned())
        }
    }))
}

fn test_text() -> TestResult<Arc<TextRenderer>> {
    let font = std::fs::read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fonts/NotoSans-TestSubset.ttf"
    ))?;
    let fonts = vec![(Arc::from(font), 0, "test".to_owned())];
    Ok(Arc::new(TextRenderer::from_font_data(fonts)?))
}

/// Where the bar draws the cup and the AI's name in the default config, in logical pixels.
fn spans(text: &TextRenderer) -> TestResult<[(u32, u32); 2]> {
    let snapshot = StateSnapshot::default();
    let bar = &snapshot.config.bar;
    let height = u32::from(bar.height_px);
    let mut pixels = vec![0_u8; usize::try_from(SIZE.0 * height * 4)?];
    let frame = BarFrame {
        width: SIZE.0,
        height,
        scale: 1,
        stay_awake: None,
        night: None,
        tray: &[],
        notify: None,
        hover: None,
    };
    let theme = ResolvedTheme::from_config(&snapshot.config.theme);
    let clock = trellis_proto::format_clock(&chrono::Local::now(), &bar.clock_format);
    let regions = render_bar_bgra(&mut pixels, frame, &snapshot, &theme, text, &clock);
    Ok([regions.awake.ok_or("no cup")?, regions.ai.ok_or("no AI")?])
}

impl Desk {
    fn start(tag: &str, grants: bool) -> TestResult<Self> {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.subsec_nanos());
        let unique = format!("trellis-cup-{tag}-{}-{nanos}", std::process::id());
        let dir = std::env::temp_dir().join(unique);
        std::fs::create_dir_all(&dir)?;
        let locker = dir.join("locker");
        let note = dir.join("lock-asked");
        install_executable(
            &locker,
            format!("#!/bin/sh\necho x >> '{}'\n", note.display()).as_bytes(),
        )?;
        let cfg = TrellisConfig::default();
        assert_eq!(cfg.bar.style, BarStyle::Icons);
        let mut comp =
            HeadlessWaylandServer::bind_in_dir(&dir, "wayland-trellis-cup-0", cfg, SIZE.0, SIZE.1)?;
        comp.set_locker_program(locker);
        comp.enable_screen_power();
        comp.enable_stay_awake(&dir, Box::new(logind(grants)));
        let wayland_socket = comp.socket_path().to_path_buf();
        comp.pump_once()?;
        let comp = Arc::new(Mutex::new(comp));
        let stop = Arc::new(AtomicBool::new(false));
        let (pump_comp, pump_stop) = (Arc::clone(&comp), Arc::clone(&stop));
        let pump = std::thread::spawn(move || {
            while !pump_stop.load(Ordering::Acquire) {
                if let Ok(mut guard) = pump_comp.lock() {
                    let _ = guard.pump_once();
                    let _ = guard.send_frame_callbacks();
                }
                std::thread::sleep(Duration::from_millis(2));
            }
        });
        let text = test_text()?;
        let [span, ai] = spans(&text)?;
        let options = BarOptions {
            supervisor_socket: dir.join("no-supervisor.sock"),
            wayland_socket: Some(wayland_socket),
            stay_awake_status: Some(trellis_proto::stay_awake::status_path(&dir)),
            backlight_root: dir.join("backlight"),
            text: Some(text),
            bus: ServiceBus::Off,
            record: None,
        };
        let bar = std::thread::spawn(move || {
            let _ = run_bar(&options, &Arc::new(Mutex::new(LiveShellState::default())));
        });
        let desk = Self {
            dir,
            comp,
            stop,
            pump: Some(pump),
            bar: Some(bar),
            cup: f64::from(u32::midpoint(span.0, span.1)),
            ai: f64::from(u32::midpoint(ai.0, ai.1)),
            span,
        };
        // The highlight under the pointer is the proof that the bar hears it.
        desk.until("the bar", |d| Ok(d.cup_picture()?.is_some()))?;
        let quiet = desk.cup_picture()?;
        desk.until("the pointer to reach the bar", |d| {
            d.comp(|c| c.handle_pointer_absolute(600.0, 600.0))??;
            d.comp(|c| c.handle_pointer_absolute(d.cup, 14.0))??;
            std::thread::sleep(Duration::from_millis(30));
            Ok(d.cup_picture()? != quiet)
        })?;
        Ok(desk)
    }

    fn until(&self, what: &str, done: impl Fn(&Self) -> TestResult<bool>) -> TestResult {
        let deadline = Instant::now() + WAIT;
        while !done(self)? {
            if Instant::now() > deadline {
                return Err(format!("timed out waiting for {what}: {:?}", self.status()?).into());
            }
            std::thread::sleep(Duration::from_millis(3));
        }
        Ok(())
    }

    fn comp<T>(&self, f: impl FnOnce(&mut HeadlessWaylandServer) -> T) -> TestResult<T> {
        let mut guard = self.comp.lock().map_err(|_| "compositor poisoned")?;
        Ok(f(&mut guard))
    }

    fn status(&self) -> TestResult<AwakeStatus> {
        self.comp(|c| c.state().stay_awake_status())
    }

    fn until_level(&self, level: StayAwakeLevel) -> TestResult {
        self.until(level.as_str(), |d| Ok(d.status()?.level == level))
    }

    fn click(&self, button: u32) -> TestResult {
        self.comp(|c| {
            c.handle_pointer_button(button, ButtonState::Pressed)?;
            c.handle_pointer_button(button, ButtonState::Released)
        })??;
        Ok(())
    }

    fn tap(&self, code: u32) -> TestResult {
        self.comp(|c| {
            c.inject_evdev_key(code, true)?;
            c.inject_evdev_key(code, false)
        })??;
        Ok(())
    }

    /// The bar's pixels around the cup.
    fn cup_picture(&self) -> TestResult<Option<Vec<(u8, u8, u8)>>> {
        let span = self.span;
        self.comp(|c| {
            let buffer = c
                .state()
                .latest_layer_shm_buffer()
                .filter(|b| b.height == 28)?;
            let pixels = (0..buffer.height)
                .flat_map(|y| (span.0..span.1).map(move |x| (x, y)))
                .filter_map(|(x, y)| buffer.get_pixel(x, y))
                .map(|p| (p.r, p.g, p.b))
                .collect();
            Some(pixels)
        })
    }

    /// Waits until the bar's cup has solid ink in `color`.
    fn until_ink(&self, what: &str, color: egui::Color32) -> TestResult {
        self.until(what, |d| {
            let ink = (color.r(), color.g(), color.b());
            let picture = d.cup_picture()?.unwrap_or_default();
            Ok(picture.iter().filter(|p| **p == ink).count() > 4)
        })
    }

    fn menu_open(&self) -> TestResult<bool> {
        let black = RgbaColor {
            r: 0,
            g: 0,
            b: 0,
            a: 255,
        };
        self.comp(|c| {
            let mut frame = Framebuffer::new(SIZE.0, SIZE.1, black);
            c.state().composite_shm_overlays(&mut frame);
            (self.span.0..self.span.1)
                .any(|x| frame.get_pixel(x, IN_MENU).is_some_and(|p| p != black))
        })
    }

    fn open_menu(&self) -> TestResult {
        self.comp(|c| c.handle_pointer_absolute(self.cup, 14.0))??;
        self.click(RIGHT)?;
        self.until("the menu", Self::menu_open)
    }

    /// Opens the menu and picks the `nth` row that can be picked, with the keyboard.
    fn pick(&self, nth: usize) -> TestResult {
        self.open_menu()?;
        for _ in 0..nth {
            self.tap(DOWN)?;
        }
        self.tap(ENTER)?;
        self.until("the menu to close", |d| Ok(!d.menu_open()?))
    }
}

fn theme() -> ResolvedTheme {
    ResolvedTheme::from_config(&TrellisConfig::default().theme)
}

/// The chat takes `Super+Ctrl+Space` only from the process that started it, so a click must not
/// have the bar start it.
#[test]
fn a_click_on_the_ai_has_the_compositor_start_the_chat() -> TestResult {
    let desk = Desk::start("ai", true)?;
    let (panel, note) = (desk.dir.join("panel"), desk.dir.join("started"));
    // Here compositor and bar are threads of one process: which program runs tells them apart.
    install_executable(
        &panel,
        format!("#!/bin/sh\necho \"$PPID $*\" >> '{}'\n", note.display()).as_bytes(),
    )?;
    desk.comp(|c| c.set_chat_panel_program(&panel))?;
    desk.comp(|c| c.handle_pointer_absolute(desk.ai, 14.0))??;
    desk.click(LEFT)?;
    let expected = format!("{} --chat\n", std::process::id());
    desk.until("the chat to start", |_| {
        Ok(std::fs::read_to_string(&note).unwrap_or_default() == expected)
    })?;
    Ok(())
}

#[test]
fn clicks_go_round_and_the_cup_follows() -> TestResult {
    let desk = Desk::start("click", true)?;
    let theme = theme();
    desk.until_ink("a quiet cup", theme.muted)?;
    desk.click(LEFT)?;
    desk.until_level(StayAwakeLevel::Idle)?;
    desk.until_ink("the cup to light up", theme.accent)?;
    let idle = desk.cup_picture()?;
    desk.click(LEFT)?;
    desk.until_level(StayAwakeLevel::Sleep)?;
    desk.until("the full cup", |d| Ok(d.cup_picture()? != idle))?;
    assert!(desk.status()?.sleep_inhibitor_held);
    let full = desk.cup_picture()?;
    desk.click(LEFT)?;
    desk.until_level(StayAwakeLevel::Screen)?;
    desk.until("the cup under the sun", |d| {
        let picture = d.cup_picture()?;
        Ok(picture != full && picture != idle)
    })?;
    assert!(desk.status()?.sleep_inhibitor_held);
    desk.click(LEFT)?;
    desk.until_level(StayAwakeLevel::Off)?;
    desk.until_ink("the quiet cup again", theme.muted)?;

    // Two clicks at once are two steps, although the bar has not heard of the first yet.
    desk.click(LEFT)?;
    desk.click(LEFT)?;
    desk.until_level(StayAwakeLevel::Sleep)?;
    desk.until("the full cup again", |d| Ok(d.cup_picture()? == full))?;

    // The bar follows what others do: here the keyboard.
    desk.comp(|c| {
        c.state_mut()
            .apply_stay_awake(AwakeCommand::Toggle(StayAwakeLevel::Sleep))
    })?;
    desk.until_ink("the cup to follow the keyboard", theme.muted)?;

    // The wheel does nothing.
    let none = ScrollStep {
        pixels: None,
        v120: None,
    };
    let notch = Scroll {
        horizontal: none,
        vertical: ScrollStep {
            pixels: Some(15.0),
            v120: Some(120.0),
        },
        source: AxisSource::Wheel,
    };
    desk.comp(|c| c.handle_pointer_axis(&notch))??;
    // A click after it proves that the bar has handled the wheel.
    desk.click(LEFT)?;
    desk.until(
        "the click",
        |d| Ok(d.status()?.level != StayAwakeLevel::Off),
    )?;
    assert_eq!(desk.status()?.level, StayAwakeLevel::Idle, "one step only");
    Ok(())
}

#[test]
fn the_moon_shows_the_night_light_and_a_click_switches_it() -> TestResult {
    let desk = Desk::start("moon", true)?;
    let mode = |d: &Desk| d.comp(|c| c.state().night_light_mode());
    let left_of_cup = |d: &Desk| -> TestResult<Vec<(u8, u8, u8)>> {
        let to = d.span.0;
        d.comp(|c| {
            let buffer = c.state().latest_layer_shm_buffer();
            let buffer = buffer.filter(|b| b.height == 28);
            let all = buffer.iter().flat_map(|b| {
                let places = (0..b.height).flat_map(|y| (to - 30..to).map(move |x| (x, y)));
                places.filter_map(|(x, y)| b.get_pixel(x, y))
            });
            all.map(|p| (p.r, p.g, p.b)).collect()
        })
    };
    let accent = theme().accent;
    let lit = |d: &Desk| {
        let ink = (accent.r(), accent.g(), accent.b());
        Ok(left_of_cup(d)?.iter().filter(|p| **p == ink).count() > 4)
    };
    // No moon while there is no screen to colour. It comes to the left of the cup.
    let unlit = left_of_cup(&desk)?;
    desk.comp(|c| c.enable_night_light(&desk.dir, NightMeans::Gamma))?;
    assert_eq!(mode(&desk)?, NightMode::Off);
    assert!(!unlit.is_empty(), "the bar is the newest picture");
    desk.until("the moon", |d| {
        // It is empty while a tooltip is the newest picture.
        let now = left_of_cup(d)?;
        Ok(!now.is_empty() && now != unlit)
    })?;
    desk.comp(|c| c.handle_pointer_absolute(f64::from(desk.span.0) - 10.0, 14.0))??;
    desk.click(LEFT)?;
    desk.until("the click to switch it on", |d| {
        Ok(mode(d)? == NightMode::Schedule)
    })?;

    // The bar follows the keyboard, and the next click goes on from there.
    desk.comp(|c| c.state_mut().apply_night_light(NightCommand::Warm))?;
    desk.until("the full moon", lit)?;
    desk.click(RIGHT)?;
    desk.click(LEFT)?;
    desk.until("the click to end it", |d| Ok(mode(d)? == NightMode::Off))?;
    desk.until("the moon to go dark", |d| Ok(!lit(d)?))
}

#[test]
fn a_refused_sleep_block_is_shown_as_such() -> TestResult {
    let desk = Desk::start("refused", false)?;
    desk.pick(3)?;
    desk.until_level(StayAwakeLevel::Sleep)?;
    desk.until_ink("the warning", theme().urgent)?;
    assert!(!desk.status()?.sleep_inhibitor_held);
    Ok(())
}

#[test]
fn the_menu_sets_times_and_closes_with_esc_or_a_click_elsewhere() -> TestResult {
    let desk = Desk::start("menu", true)?;
    desk.open_menu()?;
    desk.tap(ESC)?;
    desk.until("Esc to close it", |d| Ok(!d.menu_open()?))?;
    desk.open_menu()?;
    desk.comp(|c| c.handle_pointer_absolute(200.0, 600.0))??;
    desk.click(LEFT)?;
    desk.until("the click elsewhere to close it", |d| Ok(!d.menu_open()?))?;
    assert_eq!(desk.status()?.level, StayAwakeLevel::Off, "nothing chosen");

    // "For 1 hour" is the sixth row that can be picked.
    let before = boot_secs();
    desk.pick(6)?;
    desk.until_level(StayAwakeLevel::Idle)?;
    let end = desk.status()?.until_boot_secs.ok_or("no end")?;
    assert!((before + 3600..=boot_secs() + 3600).contains(&end));
    // "Don't lock or sleep" keeps the time that is running.
    desk.pick(3)?;
    desk.until_level(StayAwakeLevel::Sleep)?;
    assert_eq!(desk.status()?.until_boot_secs, Some(end));
    // "Until I turn it off".
    desk.pick(8)?;
    desk.until("no end", |d| Ok(d.status()?.until_boot_secs.is_none()))?;
    assert_eq!(desk.status()?.level, StayAwakeLevel::Sleep);

    // When the time is up the compositor turns it off and the cup goes quiet.
    let soon = AwakeCommand::Until(StayAwakeLevel::Sleep, boot_secs() + 2);
    desk.comp(|c| c.state_mut().apply_stay_awake(soon))?;
    desk.until_level(StayAwakeLevel::Off)?;
    desk.until_ink("the quiet cup", theme().muted)?;
    assert!(!desk.status()?.sleep_inhibitor_held);
    Ok(())
}

#[test]
fn screen_off_and_lock_from_the_menu() -> TestResult {
    let desk = Desk::start("screen", true)?;
    desk.click(LEFT)?;
    desk.until_level(StayAwakeLevel::Idle)?;
    desk.pick(9)?;
    desk.until("the dark screen", |d| d.comp(|c| c.state().screens_dark()))?;
    assert_eq!(desk.status()?.level, StayAwakeLevel::Idle);
    assert!(!desk.dir.join("lock-asked").exists());
    // Any key wakes it, and does nothing else.
    desk.tap(ESC)?;
    desk.until("the light", |d| Ok(!d.comp(|c| c.state().screens_dark())?))?;
    // A click so soon after would still count as waking the screen.
    std::thread::sleep(Duration::from_millis(400));
    desk.pick(10)?;
    desk.until("the locker", |d| Ok(d.dir.join("lock-asked").exists()))?;
    Ok(())
}

/// Accepts "a".
struct OneLetter;

impl Authenticator for OneLetter {
    fn authenticate(&self, _: &str, password: &str) -> Result<(), String> {
        (password == "a").then_some(()).ok_or_else(|| "no".into())
    }
}

#[test]
fn a_lock_closes_the_menu_and_the_cup_is_out_of_reach() -> TestResult {
    let desk = Desk::start("lock", true)?;
    desk.open_menu()?;
    let socket = desk.comp(|c| c.socket_path().to_string_lossy().into_owned())?;
    let (ready_tx, ready) = mpsc::channel();
    let text = test_text()?;
    let locker = std::thread::spawn(move || {
        run_session_locker(SessionLockOptions {
            wayland_socket: Some(socket),
            username: "tester".into(),
            theme: LiveTheme::new(TrellisConfig::default().theme),
            text,
            font_loader: None,
            authenticator: Arc::new(OneLetter),
            enable_fprintd: false,
            fingerprint_finger: None,
            ready_tx: Some(ready_tx),
            status_tx: None,
        })
        .map_err(|err| err.to_string())
    });
    ready.recv_timeout(WAIT)?;
    // Where the cup and the menu were.
    for y in [14.0, 60.0] {
        desk.comp(|c| c.handle_pointer_absolute(desk.cup, y))??;
        desk.click(LEFT)?;
        desk.click(RIGHT)?;
    }
    assert!(desk.comp(|c| c.state().is_session_locked())?);
    desk.tap(KEY_A)?;
    desk.tap(ENTER)?;
    locker.join().map_err(|_| "the locker panicked")??;
    desk.until("the unlock", |d| {
        Ok(!d.comp(|c| c.state().is_session_locked())?)
    })?;
    desk.until("the menu to be gone", |d| Ok(!d.menu_open()?))?;
    // The first click that counts is this one, so the ones before it did nothing.
    desk.comp(|c| c.handle_pointer_absolute(desk.cup, 14.0))??;
    desk.click(LEFT)?;
    desk.until("a click", |d| Ok(d.status()?.level != StayAwakeLevel::Off))?;
    assert_eq!(desk.status()?.level, StayAwakeLevel::Idle);
    Ok(())
}
