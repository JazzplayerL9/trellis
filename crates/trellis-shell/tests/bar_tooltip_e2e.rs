//! Isolated end-to-end test of the bar's hover tooltips: the real layer-shell bar in an
//! in-process headless `trellis-comp`, with a simulated pointer.
//!
//! Nothing is clicked with the left button here: on the AI, volume, power or tools widget that
//! would run a program of the host.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use smithay::backend::input::ButtonState;
use trellis_comp::HeadlessWaylandServer;
use trellis_comp::headless_render::Framebuffer;
use trellis_proto::config::{BarStyle, RgbaColor};
use trellis_proto::{BatteryStatus, TrellisConfig};
use trellis_shell::ipc_client::LiveShellState;
use trellis_shell::pam::Authenticator;
use trellis_shell::text::TextRenderer;
use trellis_shell::theme::{LiveTheme, ResolvedTheme};
use trellis_shell::{LayerShellClient, SessionLockOptions, run_session_locker};

type TestResult = Result<(), Box<dyn std::error::Error>>;
type Server = Arc<Mutex<HeadlessWaylandServer>>;

/// The bar and its compositor; the compositor's thread stops on drop.
struct Desk {
    bar: LayerShellClient,
    srv: Server,
    shared: Arc<Mutex<LiveShellState>>,
    text: Arc<TextRenderer>,
    stop: Arc<AtomicBool>,
    pump: Option<JoinHandle<()>>,
    dir: std::path::PathBuf,
}

impl Desk {
    fn start(name: &str, style: BarStyle) -> Result<Self, Box<dyn std::error::Error>> {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.subsec_nanos());
        let dir = std::env::temp_dir().join(format!(
            "trellis-bar-tooltip-{name}-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir)?;
        let mut cfg = TrellisConfig::default();
        cfg.bar.style = style;
        let server = HeadlessWaylandServer::bind_in_dir(
            &dir,
            &format!("wayland-trellis-tooltip-{name}"),
            cfg.clone(),
            1280,
            800,
        )?;
        let socket = server.socket_path().to_path_buf();
        let srv = Arc::new(Mutex::new(server));
        let stop = Arc::new(AtomicBool::new(false));
        let (pump_srv, pump_stop) = (Arc::clone(&srv), Arc::clone(&stop));
        let pump = std::thread::spawn(move || {
            while !pump_stop.load(Ordering::Acquire) {
                if let Ok(mut guard) = pump_srv.lock() {
                    let _ = guard.pump_once();
                    let _ = guard.send_frame_callbacks();
                }
                std::thread::sleep(Duration::from_millis(2));
            }
        });
        let mut state = LiveShellState::default();
        state.snapshot.config = cfg;
        state.snapshot.power.battery_pct = Some(83);
        state.snapshot.power.battery_status = BatteryStatus::Discharging;
        state.snapshot.audio.default_sink_name = Some("speakers".to_owned());
        state.snapshot.audio.sink_volume_pct = 80;
        let shared = Arc::new(Mutex::new(state));
        let font = std::fs::read(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fonts/NotoSans-TestSubset.ttf"
        ))?;
        let text = Arc::new(TextRenderer::from_font_data(vec![(
            Arc::from(font),
            0,
            "test".to_owned(),
        )])?);
        let bar = LayerShellClient::connect_with_text(
            Some(&socket),
            Arc::clone(&shared),
            Some(Arc::clone(&text)),
        )?;
        let mut desk = Self {
            bar,
            srv,
            shared,
            text,
            stop,
            pump: Some(pump),
            dir,
        };
        desk.until("the first frame", |d| d.bar.hit_regions().tools.is_some())?;
        // The pointer is requested in the same pass as that frame; let the compositor see the
        // request, or the first simulated motion would reach nobody.
        desk.opened_within(100)?;
        Ok(desk)
    }

    /// Runs the bar's event loop until `cond` holds.
    fn until(&mut self, what: &str, cond: impl Fn(&Self) -> bool) -> TestResult {
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            self.bar.roundtrip()?;
            if cond(self) {
                return Ok(());
            }
            if Instant::now() > deadline {
                return Err(format!("timed out waiting for {what}").into());
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Runs the event loop for `ms`, returning whether a tooltip was open at any point.
    fn opened_within(&mut self, ms: u64) -> Result<bool, Box<dyn std::error::Error>> {
        let end = Instant::now() + Duration::from_millis(ms);
        let mut seen = false;
        while Instant::now() < end {
            self.bar.roundtrip()?;
            seen |= self.bar.tooltip_open();
            std::thread::sleep(Duration::from_millis(5));
        }
        Ok(seen)
    }

    fn point(&self, x: f64, y: f64) -> TestResult {
        self.srv
            .lock()
            .map_err(|_| "compositor mutex poisoned")?
            .handle_pointer_absolute(x, y)?;
        Ok(())
    }

    /// What is on screen: columns of the tooltip box colour in the rows
    /// just under the bar.
    fn tooltip_columns(&self) -> Result<Vec<u32>, Box<dyn std::error::Error>> {
        let guard = self.srv.lock().map_err(|_| "compositor mutex poisoned")?;
        let mut fb = Framebuffer::new(
            1280,
            800,
            RgbaColor {
                r: 0,
                g: 0,
                b: 0,
                a: 255,
            },
        );
        guard.state().composite_shm_overlays(&mut fb);
        drop(guard);
        let theme = ResolvedTheme::from_config(&TrellisConfig::default().theme);
        let c = theme.panel_surface();
        let want = Some(RgbaColor {
            r: c.r(),
            g: c.g(),
            b: c.b(),
            a: 255,
        });
        // Bar 28 + margin 4 + border 1 + 1.
        Ok((0..1280).filter(|x| fb.get_pixel(*x, 34) == want).collect())
    }
}

impl Drop for Desk {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(pump) = self.pump.take() {
            let _ = pump.join();
        }
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn middle(span: Option<(u32, u32)>) -> Result<f64, Box<dyn std::error::Error>> {
    let (a, b) = span.ok_or("missing widget")?;
    Ok(f64::from(u32::midpoint(a, b)))
}

#[test]
fn a_tooltip_opens_under_the_item_follows_the_pointer_and_closes() -> TestResult {
    let mut d = Desk::start("hover", BarStyle::Icons)?;
    let audio = middle(d.bar.hit_regions().audio)?;
    let ai = middle(d.bar.hit_regions().ai)?;
    let started = Instant::now();
    d.point(audio, 14.0)?;
    d.until("the tooltip", |d| d.bar.tooltip_open())?;
    assert!(
        started.elapsed() >= Duration::from_millis(450),
        "not at once"
    );
    d.until("the tooltip on screen", |d| {
        d.tooltip_columns().is_ok_and(|c| c.len() > 20)
    })?;
    let cols = d.tooltip_columns()?;
    let (first, last) = (
        *cols.first().ok_or("no tooltip")?,
        *cols.last().ok_or("no tooltip")?,
    );
    let centre = f64::from(first + last) / 2.0;
    assert!((centre - audio).abs() <= 2.0, "{centre} under {audio}");
    {
        let guard = d.srv.lock().map_err(|_| "compositor mutex poisoned")?;
        assert_eq!(guard.state().layer_surface_count(), 2, "bar and tooltip");
    }

    // The words follow the state (one more digit is wider).
    if let Ok(mut s) = d.shared.lock() {
        s.snapshot.audio.sink_volume_pct = 100;
    }
    d.until("the new words", |d| {
        d.tooltip_columns().is_ok_and(|c| c.len() > cols.len())
    })?;

    // Moving along the bar takes it to the next item without a new delay.
    d.point(ai, 14.0)?;
    d.until("the tooltip to move", |d| {
        d.tooltip_columns()
            .is_ok_and(|c| c.first().is_some_and(|x| *x < first))
    })?;
    assert!(d.bar.tooltip_open());

    // Leaving the bar closes it.
    d.point(ai, 400.0)?;
    d.until("the tooltip to close", |d| !d.bar.tooltip_open())?;
    d.until("the tooltip to leave the screen", |d| {
        d.tooltip_columns().is_ok_and(|c| c.is_empty())
    })?;
    assert!(!d.opened_within(700)?);
    assert!(!d.bar.is_closed());
    Ok(())
}

#[test]
fn a_click_hides_the_tooltip_until_another_item() -> TestResult {
    let mut d = Desk::start("click", BarStyle::Icons)?;
    let ai = middle(d.bar.hit_regions().ai)?;
    let tools = middle(d.bar.hit_regions().tools)?;
    d.point(ai, 14.0)?;
    d.until("the tooltip", |d| d.bar.tooltip_open())?;
    {
        let mut guard = d.srv.lock().map_err(|_| "compositor mutex poisoned")?;
        // The middle button: the left one would start the chat.
        guard.handle_pointer_button(0x112, ButtonState::Pressed)?;
        guard.handle_pointer_button(0x112, ButtonState::Released)?;
    }
    d.until("the click to close it", |d| !d.bar.tooltip_open())?;
    d.point(ai + 2.0, 14.0)?;
    assert!(!d.opened_within(700)?, "same item: stays away");
    d.point(tools, 14.0)?;
    d.until("the next item's tooltip", |d| d.bar.tooltip_open())?;
    Ok(())
}

#[test]
fn the_text_style_has_no_tooltips() -> TestResult {
    let mut d = Desk::start("text", BarStyle::Text)?;
    d.point(middle(d.bar.hit_regions().audio)?, 14.0)?;
    assert!(!d.opened_within(800)?);
    Ok(())
}

/// Accepts "a".
struct OneLetter;

impl Authenticator for OneLetter {
    fn authenticate(&self, _: &str, password: &str) -> Result<(), String> {
        if password == "a" {
            Ok(())
        } else {
            Err("no".into())
        }
    }
}

#[test]
fn locking_closes_the_tooltip() -> TestResult {
    let mut d = Desk::start("lock", BarStyle::Icons)?;
    d.point(middle(d.bar.hit_regions().audio)?, 14.0)?;
    d.until("the tooltip on screen", |d| {
        d.tooltip_columns().is_ok_and(|c| c.len() > 20)
    })?;
    let socket = d
        .srv
        .lock()
        .map_err(|_| "compositor mutex poisoned")?
        .socket_path()
        .to_string_lossy()
        .into_owned();
    let (ready_tx, ready_rx) = mpsc::channel();
    let text = Arc::clone(&d.text);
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
        .map_err(|e| e.to_string())
    });
    ready_rx.recv_timeout(Duration::from_secs(8))?;
    let closed = d.until("the lock to close it", |d| !d.bar.tooltip_open());
    let again = d.opened_within(700)?;
    {
        let mut guard = d.srv.lock().map_err(|_| "compositor mutex poisoned")?;
        for code in [30, 28] {
            guard.inject_evdev_key(code, true)?;
            guard.inject_evdev_key(code, false)?;
        }
    }
    locker.join().map_err(|_| "the locker panicked")??;
    closed?;
    assert!(!again, "and it stays closed while locked");
    Ok(())
}
