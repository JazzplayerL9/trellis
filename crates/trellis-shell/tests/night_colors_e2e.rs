//! The bar and the lock screen on a headless compositor, at a time the config calls night:
//! both are drawn in `accent_night`, and in `accent` by day.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use chrono::{Local, TimeDelta};
use trellis_comp::HeadlessWaylandServer;
use trellis_comp::headless_render::Framebuffer;
use trellis_proto::TrellisConfig;
use trellis_proto::config::{RgbaColor, ThemeConfig};
use trellis_shell::ipc_client::LiveShellState;
use trellis_shell::pam::Authenticator;
use trellis_shell::text::TextRenderer;
use trellis_shell::{LayerShellClient, LiveTheme, SessionLockOptions, run_session_locker};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const DAY: RgbaColor = rgb(0x7e, 0xa8, 0x7b);
const NIGHT: RgbaColor = rgb(0xf0, 0xb0, 0x67);

const fn rgb(r: u8, g: u8, b: u8) -> RgbaColor {
    RgbaColor { r, g, b, a: 255 }
}

/// A theme for which it is now night, or day, for two more hours.
fn theme(night: bool) -> ThemeConfig {
    let at = |hours| {
        let (time, _) = Local::now()
            .time()
            .overflowing_add_signed(TimeDelta::hours(hours));
        Some(time.format("%H:%M").to_string())
    };
    let mut theme = ThemeConfig {
        accent_night: Some("#f0b067".to_owned()),
        ..ThemeConfig::default()
    };
    let (began, ends) = (at(-2), at(2));
    (theme.daylight.night_starts, theme.daylight.day_starts) =
        if night { (began, ends) } else { (ends, began) };
    theme
}

fn font() -> Result<Arc<TextRenderer>, Box<dyn std::error::Error>> {
    let font = std::fs::read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fonts/NotoSans-TestSubset.ttf"
    ))?;
    let faces = vec![(Arc::from(font), 0, "test".to_owned())];
    Ok(Arc::new(TextRenderer::from_font_data(faces)?))
}

/// A pumped compositor in a directory of its own.
struct Desk {
    dir: PathBuf,
    srv: Arc<Mutex<HeadlessWaylandServer>>,
    stop: Arc<AtomicBool>,
    pump: Option<JoinHandle<()>>,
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

impl Desk {
    fn start(name: &str) -> Result<Self, Box<dyn std::error::Error>> {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "trellis-night-{name}-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir)?;
        let server = HeadlessWaylandServer::bind_in_dir(
            &dir,
            "wayland-trellis-night-0",
            TrellisConfig::default(),
            800,
            600,
        )?;
        let srv = Arc::new(Mutex::new(server));
        let stop = Arc::new(AtomicBool::new(false));
        let (pump_srv, pump_stop) = (Arc::clone(&srv), Arc::clone(&stop));
        let pump = thread::spawn(move || {
            while !pump_stop.load(Ordering::Acquire) {
                if let Ok(mut guard) = pump_srv.lock() {
                    let _ = guard.pump_once();
                    let _ = guard.send_frame_callbacks();
                }
                thread::sleep(Duration::from_millis(2));
            }
        });
        Ok(Self {
            dir,
            srv,
            stop,
            pump: Some(pump),
        })
    }

    fn socket(&self) -> Result<PathBuf, String> {
        let guard = self.srv.lock().map_err(|e| e.to_string())?;
        Ok(guard.socket_path().to_path_buf())
    }

    /// Pixels in the day's and in the night's accent on the whole screen.
    fn accents(&self) -> Result<(usize, usize), String> {
        let mut fb = Framebuffer::new(800, 600, rgb(0, 0, 0));
        self.srv
            .lock()
            .map_err(|e| e.to_string())?
            .state()
            .composite_shm_windows_only(&mut fb);
        let count = |c: RgbaColor| {
            let wanted = [c.r, c.g, c.b];
            fb.as_rgba()
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|px| px.starts_with(&wanted))
                .count()
        };
        Ok((count(DAY), count(NIGHT)))
    }

    fn wait_for_accent(&self, night: bool, mut turn: impl FnMut() -> TestResult) -> TestResult {
        let end = Instant::now() + Duration::from_secs(10);
        loop {
            turn()?;
            let (day_px, night_px) = self.accents()?;
            let (wanted, other) = if night {
                (night_px, day_px)
            } else {
                (day_px, night_px)
            };
            if wanted > 20 && other == 0 {
                return Ok(());
            }
            if Instant::now() > end {
                return Err(format!("night: {night}, day {day_px} px, night {night_px} px").into());
            }
            thread::sleep(Duration::from_millis(10));
        }
    }
}

#[test]
fn the_bar_uses_the_accent_of_the_time_of_day() -> TestResult {
    let desk = Desk::start("bar")?;
    let mut state = LiveShellState::default();
    state.snapshot.config.theme = theme(true);
    let shared = Arc::new(Mutex::new(state));
    let socket = desk.socket()?;
    let mut bar =
        LayerShellClient::connect_with_text(Some(&socket), Arc::clone(&shared), Some(font()?))?;
    desk.wait_for_accent(true, || Ok(bar.roundtrip()?))?;
    shared
        .lock()
        .map_err(|e| e.to_string())?
        .snapshot
        .config
        .theme = theme(false);
    bar.redraw_and_flush()?;
    desk.wait_for_accent(false, || Ok(bar.roundtrip()?))
}

struct OneLetter;

impl Authenticator for OneLetter {
    fn authenticate(&self, _: &str, password: &str) -> Result<(), String> {
        if password == "a" {
            Ok(())
        } else {
            Err("no".to_owned())
        }
    }
}

#[test]
fn the_lock_screen_uses_the_accent_of_the_time_of_day() -> TestResult {
    let desk = Desk::start("lock")?;
    let (ready_tx, ready_rx) = mpsc::channel();
    let options = SessionLockOptions {
        wayland_socket: Some(desk.socket()?.to_string_lossy().into_owned()),
        username: "tester".into(),
        theme: LiveTheme::new(theme(true)),
        text: font()?,
        font_loader: None,
        authenticator: Arc::new(OneLetter),
        enable_fprintd: false,
        fingerprint_finger: None,
        ready_tx: Some(ready_tx),
        status_tx: None,
    };
    let locker = thread::spawn(move || run_session_locker(options).map_err(|e| e.to_string()));
    ready_rx.recv_timeout(Duration::from_secs(8))?;
    let seen = desk.wait_for_accent(true, || Ok(()));
    {
        let mut guard = desk.srv.lock().map_err(|e| e.to_string())?;
        for code in [30, 28] {
            guard.inject_evdev_key(code, true)?;
            guard.inject_evdev_key(code, false)?;
        }
    }
    locker.join().map_err(|_| "the locker panicked")??;
    seen
}
