//! End-to-end tests of the layout menu: the real bar loop on a headless `trellis-comp`, used with
//! a simulated pointer and keyboard. A choice travels through the request file into the
//! compositor's core, and back into the bar as the desktop's state.
//!
//! Nothing here reaches the host: the runtime directory is a fresh one, logind is a function in
//! this file, and the bar runs no D-Bus service. Instead of a supervisor, a thread copies the
//! compositor's state into the bar's.

use std::ops::Range;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use smithay::backend::input::{AxisSource, ButtonState};
use trellis_comp::HeadlessWaylandServer;
use trellis_comp::headless_render::Framebuffer;
use trellis_comp::scroll::{Scroll, ScrollStep};
use trellis_comp::stay_awake::ThreadedSleepBlocker;
use trellis_comp::{KeyModifiers, KeySymbol};
use trellis_layout::Registry;
use trellis_proto::config::RgbaColor;
use trellis_proto::{StateSnapshot, TrellisConfig};
use trellis_shell::bar_loop::{BarOptions, ServiceBus, run_bar_from};
use trellis_shell::desktop_source::{Caps, DesktopSource, OnChange};
use trellis_shell::ipc_client::LiveShellState;
use trellis_shell::layer_shell::{BarFrame, render_bar_bgra};
use trellis_shell::pam::Authenticator;
use trellis_shell::text::TextRenderer;
use trellis_shell::theme::{LiveTheme, ResolvedTheme};
use trellis_shell::{SessionLockOptions, run_session_locker};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;
type Server = Arc<Mutex<HeadlessWaylandServer>>;

/// Longest a step may take; only a broken one does.
const WAIT: Duration = Duration::from_secs(12);
const LEFT: u32 = 0x110;
const RIGHT: u32 = 0x111;
const ESC: u32 = 1;
const ENTER: u32 = 28;
const KEY_A: u32 = 30;
const UP: u32 = 103;
const DOWN: u32 = 108;
/// Middle of the bar.
const BAR_Y: f64 = 14.0;
const BLACK: RgbaColor = RgbaColor {
    r: 0,
    g: 0,
    b: 0,
    a: 255,
};

/// Stands in for the supervisor.
struct Mirror {
    comp: Server,
    stop: Arc<AtomicBool>,
}

impl DesktopSource for Mirror {
    fn caps(&self) -> Caps {
        Caps::ALL
    }

    fn start(self: Box<Self>, shared: Arc<Mutex<LiveShellState>>, on_change: OnChange) {
        std::thread::spawn(move || {
            while !self.stop.load(Ordering::Acquire) {
                let wm = self.comp.lock().ok().map(|comp| comp.wm_state());
                let news = wm.is_some_and(|wm| {
                    shared.lock().is_ok_and(|mut state| {
                        let news = state.snapshot.wm != wm;
                        state.snapshot.wm = wm;
                        news
                    })
                });
                if news {
                    on_change();
                }
                std::thread::sleep(Duration::from_millis(3));
            }
        });
    }
}

struct Desk {
    dir: PathBuf,
    comp: Server,
    size: (u32, u32),
    stop: Arc<AtomicBool>,
    pump: Option<JoinHandle<()>>,
    bar: Option<JoinHandle<()>>,
    /// Where the bar's picture of the layout is, in logical pixels.
    span: (u32, u32),
    /// Its middle.
    x: f64,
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

fn test_text() -> TestResult<Arc<TextRenderer>> {
    let font = std::fs::read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fonts/NotoSans-TestSubset.ttf"
    ))?;
    let fonts = vec![(Arc::from(font), 0, "test".to_owned())];
    Ok(Arc::new(TextRenderer::from_font_data(fonts)?))
}

/// Where the bar draws the picture of the layout.
fn picture_span(text: &TextRenderer, width: u32) -> TestResult<(u32, u32)> {
    let snapshot = StateSnapshot::default();
    let height = u32::from(snapshot.config.bar.height_px);
    let mut pixels = vec![0_u8; usize::try_from(width * height * 4)?];
    let frame = BarFrame {
        width,
        height,
        scale: 1,
        stay_awake: None,
        night: None,
        tray: &[],
        notify: None,
        hover: None,
    };
    let theme = ResolvedTheme::from_config(&snapshot.config.theme);
    let regions = render_bar_bgra(&mut pixels, frame, &snapshot, &theme, text, "12:00");
    Ok(regions.layout.ok_or("no picture")?)
}

/// The row of layout `id` in the menu.
fn row_of(id: &str) -> TestResult<u32> {
    let at = Registry::builtin().ids().position(|other| other == id);
    Ok(u32::try_from(at.ok_or("no such layout")?)?)
}

impl Desk {
    fn start(tag: &str, config: &str, size: (u32, u32)) -> TestResult<Self> {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.subsec_nanos());
        let unique = format!("trellis-layouts-{tag}-{}-{nanos}", std::process::id());
        let dir = std::env::temp_dir().join(unique);
        std::fs::create_dir_all(&dir)?;
        let config = TrellisConfig::parse_and_validate(config)?;
        let mut comp = HeadlessWaylandServer::bind_in_dir(
            &dir,
            "wayland-trellis-l-0",
            config,
            size.0,
            size.1,
        )?;
        let no_logind = ThreadedSleepBlocker::with_call(Arc::new(|| Err("none here".to_owned())));
        comp.enable_stay_awake(&dir, Box::new(no_logind));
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
        let span = picture_span(&text, size.0)?;
        let options = BarOptions {
            supervisor_socket: dir.join("no-supervisor.sock"),
            wayland_socket: Some(wayland_socket),
            stay_awake_status: Some(trellis_proto::stay_awake::status_path(&dir)),
            backlight_root: dir.join("backlight"),
            text: Some(text),
            bus: ServiceBus::Off,
            record: None,
        };
        let source = Box::new(Mirror {
            comp: Arc::clone(&comp),
            stop: Arc::clone(&stop),
        });
        let bar = std::thread::spawn(move || {
            let shared = Arc::new(Mutex::new(LiveShellState::default()));
            let _ = run_bar_from(source, &options, &shared);
        });
        let desk = Self {
            dir,
            comp,
            size,
            stop,
            pump: Some(pump),
            bar: Some(bar),
            span,
            x: f64::from(u32::midpoint(span.0, span.1)),
        };
        desk.until("the bar", |d| Ok(d.bar_picture()?.is_some()))?;
        // Until the bar hears the pointer and knows the compositor, a click does nothing. A second
        // click closes the menu again, so it has to be certain that the first did nothing.
        desk.until("the first menu", |d| {
            d.point(600.0, f64::from(d.size.1) - 5.0)?;
            d.point(d.x, BAR_Y)?;
            d.click(LEFT)?;
            let from = Instant::now();
            while from.elapsed() < Duration::from_secs(2) {
                if d.menu_open()? {
                    return Ok(true);
                }
                std::thread::sleep(Duration::from_millis(3));
            }
            Ok(false)
        })?;
        desk.tap(ESC)?;
        desk.until("it to close", |d| Ok(!d.menu_open()?))?;
        Ok(desk)
    }

    fn until(&self, what: &str, done: impl Fn(&Self) -> TestResult<bool>) -> TestResult {
        let deadline = Instant::now() + WAIT;
        while !done(self)? {
            if Instant::now() > deadline {
                return Err(format!("timed out waiting for {what}: {}", self.layout()?).into());
            }
            std::thread::sleep(Duration::from_millis(3));
        }
        Ok(())
    }

    fn comp<T>(&self, f: impl FnOnce(&mut HeadlessWaylandServer) -> T) -> TestResult<T> {
        let mut guard = self.comp.lock().map_err(|_| "compositor poisoned")?;
        Ok(f(&mut guard))
    }

    fn layout(&self) -> TestResult<String> {
        let wm = self.comp(|c| c.wm_state())?;
        Ok(wm.outputs.first().ok_or("no output")?.layout.to_string())
    }

    fn until_layout(&self, id: &str) -> TestResult {
        self.until(id, |d| Ok(d.layout()? == id))
    }

    fn point(&self, x: f64, y: f64) -> TestResult {
        self.comp(|c| c.handle_pointer_absolute(x, y))??;
        Ok(())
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

    /// Turns the wheel by one notch.
    fn wheel(&self, down: bool) -> TestResult {
        let sign = if down { 1.0 } else { -1.0 };
        let notch = Scroll {
            horizontal: ScrollStep {
                pixels: None,
                v120: None,
            },
            vertical: ScrollStep {
                pixels: Some(15.0 * sign),
                v120: Some(120.0 * sign),
            },
            source: AxisSource::Wheel,
        };
        self.comp(|c| c.handle_pointer_axis(&notch))??;
        Ok(())
    }

    /// The bar's pixels around the picture of the layout.
    fn bar_picture(&self) -> TestResult<Option<Vec<(u8, u8, u8)>>> {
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

    /// What the layer surfaces show in the columns `xs` and rows `ys`, over black.
    fn shown(&self, xs: Range<u32>, ys: Range<u32>) -> TestResult<Vec<RgbaColor>> {
        self.comp(|c| {
            let mut frame = Framebuffer::new(self.size.0, self.size.1, BLACK);
            c.state().composite_shm_overlays(&mut frame);
            ys.flat_map(|y| xs.clone().map(move |x| (x, y)))
                .filter_map(|(x, y)| frame.get_pixel(x, y))
                .collect()
        })
    }

    /// The part of the screen the menu is in.
    fn menu_picture(&self) -> TestResult<Vec<RgbaColor>> {
        self.shown(0..500, 28..300)
    }

    /// A tooltip does not reach as far down as row 3 of the menu.
    fn menu_open(&self) -> TestResult<bool> {
        let row = 38 + 26 * 3;
        let shown = self.shown(self.span.0..self.span.1, row..row + 1)?;
        Ok(shown.iter().any(|pixel| *pixel != BLACK))
    }

    fn open_menu(&self) -> TestResult {
        self.point(self.x, BAR_Y)?;
        self.click(LEFT)?;
        self.until("the menu", Self::menu_open)
    }

    fn until_closed(&self) -> TestResult {
        self.until("the menu to close", |d| Ok(!d.menu_open()?))
    }

    /// Opens the menu and clicks the row of layout `id`.
    fn choose(&self, id: &str) -> TestResult {
        self.open_menu()?;
        let y = 38 + 26 * row_of(id)? + 13;
        self.point(self.x, f64::from(y))?;
        self.click(LEFT)?;
        self.until_closed()
    }
}

#[test]
fn a_click_in_the_list_sets_the_layout_and_the_bar_shows_it() -> TestResult {
    // `fair` is not among the layouts the keys and the wheel go through.
    let config = "[tiling]\nlayout_cycle = [\"tile\", \"monocle\"]\n";
    let desk = Desk::start("click", config, (1280, 800))?;
    assert_eq!(desk.layout()?, "tile");
    let tile = desk.bar_picture()?;
    desk.choose("fair")?;
    desk.until_layout("fair")?;
    desk.until("the bar's picture", |d| Ok(d.bar_picture()? != tile))?;
    // With the keyboard: the second row from the top.
    desk.open_menu()?;
    desk.tap(DOWN)?;
    desk.tap(DOWN)?;
    desk.tap(ENTER)?;
    desk.until_layout("tile_left")?;
    desk.until_closed()
}

#[test]
fn escape_and_a_click_elsewhere_close_the_list_and_change_nothing() -> TestResult {
    let desk = Desk::start("close", "", (1280, 800))?;
    desk.open_menu()?;
    desk.tap(DOWN)?;
    desk.tap(DOWN)?;
    desk.tap(ESC)?;
    desk.until_closed()?;
    desk.open_menu()?;
    desk.point(1000.0, 600.0)?;
    desk.click(LEFT)?;
    desk.until_closed()?;
    // The right button on the picture does nothing.
    desk.point(desk.x, BAR_Y)?;
    desk.click(RIGHT)?;
    // The next choice proves that the bar has handled all of it.
    assert_eq!(desk.layout()?, "tile");
    desk.wheel(true)?;
    desk.until("a step", |d| Ok(d.layout()? != "tile"))?;
    assert_eq!(desk.layout()?, "tile_left", "one step only");
    // A menu would be on screen by then.
    std::thread::sleep(Duration::from_millis(200));
    assert!(!desk.menu_open()?);
    Ok(())
}

/// It would change the layout of a workspace the user did not open it on.
#[test]
fn the_list_closes_when_another_workspace_comes_into_view() -> TestResult {
    let desk = Desk::start("leave", "", (1280, 800))?;
    let tags = |desk: &Desk| -> TestResult<Option<u16>> {
        let wm = desk.comp(|c| c.wm_state())?;
        Ok(wm.outputs.first().map(|out| out.selected_tags))
    };
    desk.open_menu()?;
    desk.comp(|c| c.simulate_key(KeyModifiers::SUPER, KeySymbol::Digit(3)))??;
    assert_eq!(tags(&desk)?, Some(0b100));
    desk.until_closed()?;
    // It opens again there, and stays while the workspace does.
    desk.choose("fair")?;
    desk.until_layout("fair")?;
    desk.open_menu()?;
    std::thread::sleep(Duration::from_millis(200));
    assert!(desk.menu_open()?);
    desk.tap(ESC)?;
    desk.until_closed()
}

#[test]
fn the_wheel_goes_to_the_next_and_the_previous_layout() -> TestResult {
    let config = "[tiling]\nlayout_cycle = [\"tile\", \"monocle\", \"rows\"]\n";
    let desk = Desk::start("wheel", config, (1280, 800))?;
    desk.point(desk.x, BAR_Y)?;
    for (down, layout) in [
        (true, "monocle"),
        (true, "rows"),
        (true, "tile"),
        (false, "rows"),
        (false, "monocle"),
    ] {
        desk.wheel(down)?;
        desk.until_layout(layout)?;
    }
    Ok(())
}

#[test]
fn on_a_small_screen_the_last_layout_is_reached_by_scrolling() -> TestResult {
    let desk = Desk::start("small", "", (800, 300))?;
    desk.open_menu()?;
    // The last rows are the editor for zones and the shortcuts.
    desk.tap(UP)?;
    desk.tap(UP)?;
    desk.tap(UP)?;
    desk.tap(ENTER)?;
    desk.until_layout("floating")?;
    desk.until_closed()?;
    desk.open_menu()?;
    desk.point(desk.x, 150.0)?;
    let before = desk.menu_picture()?;
    for _ in 0..12 {
        desk.wheel(true)?;
    }
    desk.until("the list to scroll", |d| Ok(d.menu_picture()? != before))?;
    std::thread::sleep(Duration::from_millis(100));
    // Nine rows are in view: the last two open windows, above them are `floating` and `rows`.
    desk.point(desk.x, f64::from(38 + 26 * 5 + 13))?;
    desk.click(LEFT)?;
    desk.until_layout("rows")
}

#[test]
fn an_open_list_follows_the_shortcuts_in_the_settings() -> TestResult {
    let desk = Desk::start("keys", "", (1280, 800))?;
    desk.open_menu()?;
    let before = desk.menu_picture()?;
    let text = "[keys.layouts]\nfair = \"Super+Alt+F\"\n";
    let config = TrellisConfig::parse_and_validate(text)?;
    desk.comp(|c| c.state_mut().apply_config(config))??;
    let told = desk.comp(|c| c.wm_state())?.layout_keys;
    let fair = told.iter().find(|(id, _)| **id == "fair");
    assert_eq!(fair.map(|(_, chord)| chord.as_str()), Some("Super+Alt+F"));
    desk.until("the new shortcut", |d| Ok(d.menu_picture()? != before))?;
    assert!(desk.menu_open()?);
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
fn a_lock_closes_the_list_and_the_picture_is_out_of_reach() -> TestResult {
    let desk = Desk::start("lock", "", (1280, 800))?;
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
    // Where the picture and the menu were.
    for y in [BAR_Y, 60.0] {
        desk.point(desk.x, y)?;
        desk.click(LEFT)?;
        desk.wheel(true)?;
    }
    assert!(desk.comp(|c| c.state().is_session_locked())?);
    desk.tap(KEY_A)?;
    desk.tap(ENTER)?;
    locker.join().map_err(|_| "the locker panicked")??;
    desk.until("the unlock", |d| {
        Ok(!d.comp(|c| c.state().is_session_locked())?)
    })?;
    desk.until_closed()?;
    // The first step that counts is this one, so what was done before it did nothing.
    desk.point(desk.x, BAR_Y)?;
    desk.wheel(true)?;
    desk.until("a step", |d| Ok(d.layout()? != "tile"))?;
    assert_eq!(desk.layout()?, "tile_left");
    Ok(())
}
