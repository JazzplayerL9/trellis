//! End-to-end tests of the bar's event loop ([`trellis_shell::bar_loop`]): the real loop, in a
//! thread of this test, on a headless `trellis-comp`, a real supervisor broker, a private D-Bus
//! and files in a temporary directory.
//!
//! They prove both halves of "event-driven": an idle bar stays asleep, and each thing it shows
//! still appears promptly, although nothing looks for it any more.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use trellis_comp::HeadlessWaylandServer;
use trellis_comp::headless_render::Framebuffer;
use trellis_proto::config::RgbaColor;
use trellis_proto::stay_awake::{AwakeStatus, StayAwakeLevel};
use trellis_proto::{AudioState, ClientRole, IpcRequest, TrellisConfig};
use trellis_shell::bar_loop::{BarOptions, ServiceBus, run_bar};
use trellis_shell::ipc_client::LiveShellState;
use trellis_shell::text::TextRenderer;
use trellis_supervisor::broker::SupervisorBroker;
use trellis_supervisor::role_verify::RoleVerifier;
use trellis_supervisor::server::{bind_socket, serve_with_verifier};
use trellis_test_support::PrivateBus;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// Longest a change may take to show. The bar needs a few milliseconds; the rest is for a busy
/// machine. It is well below the interval of anything that still looks by itself.
const PROMPT: Duration = Duration::from_millis(900);

/// A running bar with everything around it.
struct Desk {
    dir: PathBuf,
    comp: Arc<Mutex<HeadlessWaylandServer>>,
    stop: Arc<AtomicBool>,
    /// The compositor shows nothing, and so answers no frame callbacks.
    dark: Arc<AtomicBool>,
    pump: Option<JoinHandle<()>>,
    bar: Option<JoinHandle<()>>,
    /// Name of the bar's thread, to find it in `/proc`.
    thread: String,
    broker: SupervisorBroker,
    rt: tokio::runtime::Runtime,
    bus: PrivateBus,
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

impl Desk {
    /// Starts everything and waits until the bar has settled. `tag`: at most 8 characters.
    fn start(tag: &str, configure: impl FnOnce(&mut TrellisConfig)) -> TestResult<Self> {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.subsec_nanos());
        let unique = format!("trellis-bar-loop-{tag}-{}-{nanos}", std::process::id());
        let dir = std::env::temp_dir().join(unique);
        let panel = dir.join("backlight/panel");
        std::fs::create_dir_all(&panel)?;
        std::fs::create_dir_all(dir.join("trellis"))?;
        std::fs::write(panel.join("max_brightness"), "100\n")?;
        std::fs::write(panel.join("brightness"), "70\n")?;
        let bus = PrivateBus::start_in(dir.join("dbus"))?;

        let mut cfg = TrellisConfig::default();
        configure(&mut cfg);
        let mut comp = HeadlessWaylandServer::bind_in_dir(
            &dir,
            "wayland-trellis-loop-0",
            cfg.clone(),
            1280,
            800,
        )?;
        let wayland_socket = comp.socket_path().to_path_buf();
        comp.pump_once()?;
        let comp = Arc::new(Mutex::new(comp));
        let stop = Arc::new(AtomicBool::new(false));
        let dark = Arc::new(AtomicBool::new(false));
        let pump_dark = Arc::clone(&dark);
        let (pump_comp, pump_stop) = (Arc::clone(&comp), Arc::clone(&stop));
        let pump = std::thread::spawn(move || {
            while !pump_stop.load(Ordering::Acquire) {
                if let Ok(mut guard) = pump_comp.lock() {
                    let _ = guard.pump_once();
                    if !pump_dark.load(Ordering::Acquire) {
                        let _ = guard.send_frame_callbacks();
                    }
                }
                std::thread::sleep(Duration::from_millis(2));
            }
        });

        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()?;
        let supervisor_socket = dir.join("supervisor.sock");
        let broker = SupervisorBroker::new(cfg);
        let me = std::env::current_exe()?;
        {
            let _inside = rt.enter();
            rt.spawn(serve_with_verifier(
                bind_socket(&supervisor_socket)?,
                supervisor_socket.clone(),
                broker.clone(),
                RoleVerifier::with_exe_policy(move |_, exe| exe == me),
            ));
        }

        let font = std::fs::read(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fonts/NotoSans-TestSubset.ttf"
        ))?;
        let text = TextRenderer::from_font_data(vec![(Arc::from(font), 0, "test".to_owned())])?;
        let options = BarOptions {
            supervisor_socket,
            wayland_socket: Some(wayland_socket),
            stay_awake_status: Some(trellis_proto::stay_awake::status_path(&dir)),
            backlight_root: dir.join("backlight"),
            text: Some(Arc::new(text)),
            bus: ServiceBus::Address(bus.address().to_owned()),
            record: None,
        };
        let thread = format!("bar-{tag}");
        let bar = std::thread::Builder::new()
            .name(thread.clone())
            .spawn(move || {
                let _ = run_bar(&options, &Arc::new(Mutex::new(LiveShellState::default())));
            })?;
        let desk = Self {
            dir,
            comp,
            stop,
            dark,
            pump: Some(pump),
            bar: Some(bar),
            thread,
            broker,
            rt,
            bus,
        };
        desk.within(Duration::from_secs(10), "the bar", |d| {
            Ok(d.pixels()?.is_some())
        })?;
        // Past the grace period for the services, so that nothing is left of the start.
        std::thread::sleep(Duration::from_millis(3500));
        Ok(desk)
    }

    fn within(
        &self,
        limit: Duration,
        what: &str,
        done: impl Fn(&Self) -> TestResult<bool>,
    ) -> TestResult<Duration> {
        let start = Instant::now();
        while !done(self)? {
            if start.elapsed() > limit {
                return Err(format!("{what}: nothing after {limit:?}").into());
            }
            std::thread::sleep(Duration::from_millis(3));
        }
        Ok(start.elapsed())
    }

    fn comp<T>(&self, f: impl FnOnce(&mut HeadlessWaylandServer) -> T) -> TestResult<T> {
        let mut guard = self.comp.lock().map_err(|_| "compositor poisoned")?;
        Ok(f(&mut guard))
    }

    /// The bar's pixels as the compositor last got them.
    fn pixels(&self) -> TestResult<Option<Vec<u8>>> {
        self.comp(|c| {
            let buffer = c.state().latest_layer_shm_buffer()?;
            let rgb = (0..buffer.height)
                .flat_map(|y| (0..buffer.width).map(move |x| (x, y)))
                .filter_map(|(x, y)| buffer.get_pixel(x, y))
                .flat_map(|p| [p.r, p.g, p.b])
                .collect();
            Some(rgb)
        })
    }

    fn layers(&self) -> TestResult<usize> {
        self.comp(|c| c.state().layer_surface_count())
    }

    /// Whether anything is drawn right under the bar.
    fn tooltip(&self) -> TestResult<bool> {
        self.comp(|c| {
            let black = RgbaColor {
                r: 0,
                g: 0,
                b: 0,
                a: 255,
            };
            let mut frame = Framebuffer::new(1280, 800, black);
            c.state().composite_shm_overlays(&mut frame);
            (0..1280).any(|x| frame.get_pixel(x, 34).is_some_and(|p| p != black))
        })
    }

    /// How often the bar's thread has gone to sleep so far.
    fn sleeps(&self) -> TestResult<u64> {
        for task in std::fs::read_dir("/proc/self/task")? {
            let task = task?.path();
            if std::fs::read_to_string(task.join("comm"))?.trim() != self.thread {
                continue;
            }
            let status = std::fs::read_to_string(task.join("status"))?;
            let count = status
                .lines()
                .find_map(|line| line.strip_prefix("voluntary_ctxt_switches:"))
                .ok_or("no switch count")?;
            return Ok(count.trim().parse()?);
        }
        Err("the bar's thread is gone".into())
    }

    /// Runs `change` and waits for the bar's picture to change.
    fn redraws_after(
        &self,
        what: &str,
        change: impl FnOnce(&Self) -> TestResult,
    ) -> TestResult<Duration> {
        let before = self.pixels()?;
        change(self)?;
        self.within(PROMPT, what, |d| Ok(d.pixels()? != before))
    }
}

/// Writes the status the way the compositor does: a new file in place of the old one.
fn write_status(dir: &Path, level: StayAwakeLevel) -> TestResult {
    let status = AwakeStatus {
        level,
        ..AwakeStatus::default()
    };
    let path = trellis_proto::stay_awake::status_path(dir);
    let new = path.with_extension("new");
    std::fs::write(&new, serde_json::to_string(&status)?)?;
    std::fs::rename(new, path)?;
    Ok(())
}

#[test]
fn an_idle_bar_sleeps() -> TestResult {
    let desk = Desk::start("idle", |cfg| cfg.bar.clock_format = "%H".to_owned())?;
    let before = desk.sleeps()?;
    let span = Duration::from_secs(4);
    std::thread::sleep(span);
    let sleeps = desk.sleeps()? - before;
    // Polling 20 times a second made this about 160. The few left are for a minute that ends
    // meanwhile, which wakes the clock, and for locks held by another thread.
    assert!(sleeps <= 8, "{sleeps} times in {span:?}");
    Ok(())
}

#[test]
fn everything_the_bar_shows_still_appears_at_once() -> TestResult {
    let desk = Desk::start("prompt", |cfg| cfg.bar.clock_format = "%H".to_owned())?;
    desk.redraws_after("stay-awake on", |d| {
        write_status(&d.dir, StayAwakeLevel::Idle)
    })?;
    desk.redraws_after("stay-awake off", |d| {
        write_status(&d.dir, StayAwakeLevel::Off)
    })?;
    desk.redraws_after("a new config", |d| {
        let toml = "[theme]\nbackground = \"#223344\"\n[bar]\nclock_format = \"%H\"\n";
        d.rt.block_on(d.broker.apply_config_toml(toml))?;
        Ok(())
    })?;

    // The volume overlay comes with the supervisor's message and goes by itself.
    assert_eq!(desk.layers()?, 1, "only the bar");
    for volume in [40, 41] {
        let audio = AudioState {
            default_sink_name: Some("speakers".to_owned()),
            sink_volume_pct: volume,
            ..AudioState::default()
        };
        let request = IpcRequest::PublishAudioState(audio);
        let _ = desk
            .rt
            .block_on(desk.broker.handle_request(ClientRole::Compositor, request));
        std::thread::sleep(Duration::from_millis(100));
    }
    desk.within(PROMPT, "the volume overlay", |d| Ok(d.layers()? == 2))?;
    desk.within(Duration::from_secs(3), "its end", |d| Ok(d.layers()? == 1))?;

    // As the kernel's sysfs files: written in place.
    let brightness = desk.dir.join("backlight/panel/brightness");
    let mut file = std::fs::File::options().write(true).open(brightness)?;
    std::io::Write::write_all(&mut file, b"60\n")?;
    drop(file);
    desk.within(PROMPT, "the brightness overlay", |d| Ok(d.layers()? == 2))?;
    desk.within(Duration::from_secs(3), "its end", |d| Ok(d.layers()? == 1))?;

    // A tooltip, half a second after the pointer has come to rest on one of the items.
    assert!(!desk.tooltip()?);
    let mut opened = false;
    for x in [1265.0, 1200.0, 1150.0, 1100.0] {
        desk.comp(|c| c.handle_pointer_absolute(x, 14.0))??;
        opened = desk.within(PROMPT, "a tooltip", Desk::tooltip).is_ok();
        if opened {
            break;
        }
    }
    assert!(opened, "no tooltip");
    desk.comp(|c| c.handle_pointer_absolute(600.0, 600.0))??;
    desk.within(PROMPT, "its end", |d| Ok(!d.tooltip()?))?;

    // A notification, from the D-Bus thread.
    desk.rt.block_on(async {
        let app = zbus::connection::Builder::address(desk.bus.address())?
            .build()
            .await?;
        let hints = std::collections::HashMap::<&str, zbus::zvariant::Value<'_>>::new();
        let actions: &[&str] = &[];
        let args = ("app", 0_u32, "", "Hello", "World", actions, hints, 1000_i32);
        let name = "org.freedesktop.Notifications";
        let path = "/org/freedesktop/Notifications";
        app.call_method(Some(name), path, Some(name), "Notify", &args)
            .await
    })?;
    desk.within(PROMPT, "the notification", |d| Ok(d.layers()? == 2))?;
    desk.within(Duration::from_secs(4), "its end", |d| Ok(d.layers()? == 1))?;
    Ok(())
}

#[test]
fn a_clock_with_seconds_ticks_every_second() -> TestResult {
    let desk = Desk::start("clock", |cfg| cfg.bar.clock_format = "%H:%M:%S".to_owned())?;
    let mut last = desk.pixels()?;
    let start = Instant::now();
    let mut ticks = Vec::new();
    while start.elapsed() < Duration::from_millis(4500) {
        let now = desk.pixels()?;
        if now != last {
            last = now;
            ticks.push(chrono::Local::now().timestamp_subsec_millis());
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!((4..=5).contains(&ticks.len()), "changed at ms {ticks:?}");
    // Right after the second began, not at some time during it.
    assert!(ticks.iter().all(|ms| *ms < 500), "changed at ms {ticks:?}");
    Ok(())
}

/// On a dark screen or behind a fullscreen window the bar rests, and it shows the right time
/// the moment it can be seen again.
#[test]
fn a_bar_nobody_sees_rests_and_is_right_at_once_when_it_is_seen() -> TestResult {
    let desk = Desk::start("dark", |cfg| cfg.bar.clock_format = "%H:%M:%S".to_owned())?;
    desk.dark.store(true, Ordering::Release);
    // The one picture that gets no answer.
    std::thread::sleep(Duration::from_millis(1700));
    let (before, slept) = (desk.pixels()?, desk.sleeps()?);
    std::thread::sleep(Duration::from_millis(3100));
    assert!(desk.pixels()? == before, "drawn for nobody");
    let woken = desk.sleeps()? - slept;
    assert!(woken <= 12, "{woken} wake-ups in 3 s");

    desk.dark.store(false, Ordering::Release);
    let back = desk.within(PROMPT, "the bar", |d| Ok(d.pixels()? != before))?;
    assert!(back < Duration::from_millis(300), "{back:?}");
    Ok(())
}

#[test]
fn the_bar_goes_and_comes_back_with_the_settings() -> TestResult {
    let desk = Desk::start("enabled", |cfg| cfg.bar.clock_format = "%H".to_owned())?;
    let drawn = |d: &Desk| d.comp(|c| c.state().latest_layer_shm_buffer().map(|b| b.height));
    let free = |d: &Desk| d.comp(|c| c.state().core.focused_work_area().map(|r| (r.y, r.height)));
    assert_eq!((drawn(&desk)?, free(&desk)?), (Some(28), Some((28, 772))));
    for (bar, height, area) in [
        ("enabled = false", None, (0, 800)),
        ("enabled = true", Some(28), (28, 772)),
        ("edge = \"bottom\"\nheight_px = 40", Some(40), (0, 760)),
        ("enabled = false\nedge = \"bottom\"", None, (0, 800)),
        ("height_px = 32", Some(32), (32, 768)),
    ] {
        let toml = format!("[bar]\nclock_format = \"%H\"\n{bar}\n");
        desk.rt.block_on(desk.broker.apply_config_toml(&toml))?;
        let config = trellis_proto::TrellisConfig::parse_and_validate(&toml)?;
        desk.comp(|c| c.state_mut().apply_config(config))??;
        desk.within(PROMPT, bar, |d| {
            Ok(drawn(d)? == height && free(d)? == Some(area))
        })?;
    }
    Ok(())
}
