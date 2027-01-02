//! Dialogs of native Wayland clients against an isolated headless compositor.
//!
//! A real `wayland-client` opens a main window and dialogs the way `GTK` 3 does: a dialog names
//! its parent before its first commit, a window that cannot be resized declares its only size
//! together with its first buffer. Dialogs must float at the size they drew, over the window they
//! belong to, and the main window must stay the only tile, at its full size.

use std::os::fd::AsFd as _;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use trellis_comp::HeadlessWaylandServer;
use trellis_proto::config::WindowRuleConfig;
use trellis_proto::window_place::{FloatPlace, Length, Spot};
use trellis_proto::{Rect, TrellisConfig, WindowSummary};
use wayland_client::protocol::{
    wl_buffer, wl_compositor, wl_registry, wl_shm, wl_shm_pool, wl_surface,
};
use wayland_client::{Connection, Dispatch, EventQueue, QueueHandle};
use wayland_protocols::xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

#[derive(Default)]
struct Client {
    compositor: Option<wl_compositor::WlCompositor>,
    shm: Option<wl_shm::WlShm>,
    wm_base: Option<xdg_wm_base::XdgWmBase>,
    /// Every size a toplevel was told, with the toplevel's number.
    told: Vec<(u32, i32, i32)>,
}

impl Dispatch<wl_registry::WlRegistry, ()> for Client {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        (): &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name, interface, ..
        } = event
        {
            match interface.as_str() {
                "wl_compositor" => state.compositor = Some(registry.bind(name, 4, qh, ())),
                "wl_shm" => state.shm = Some(registry.bind(name, 1, qh, ())),
                "xdg_wm_base" => state.wm_base = Some(registry.bind(name, 2, qh, ())),
                _ => {}
            }
        }
    }
}

macro_rules! ignore_events {
    ($($ty:ty),* $(,)?) => {$(
        impl Dispatch<$ty, ()> for Client {
            fn event(_: &mut Self, _: &$ty, _: <$ty as wayland_client::Proxy>::Event, (): &(),
                     _: &Connection, _: &QueueHandle<Self>) {}
        }
    )*};
}
ignore_events!(
    wl_compositor::WlCompositor,
    wl_surface::WlSurface,
    wl_shm::WlShm,
    wl_shm_pool::WlShmPool,
    wl_buffer::WlBuffer,
);

impl Dispatch<xdg_wm_base::XdgWmBase, ()> for Client {
    fn event(
        _: &mut Self,
        base: &xdg_wm_base::XdgWmBase,
        event: xdg_wm_base::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            base.pong(serial);
        }
    }
}

impl Dispatch<xdg_surface::XdgSurface, ()> for Client {
    fn event(
        _: &mut Self,
        surface: &xdg_surface::XdgSurface,
        event: xdg_surface::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            surface.ack_configure(serial);
        }
    }
}

impl Dispatch<xdg_toplevel::XdgToplevel, u32> for Client {
    fn event(
        state: &mut Self,
        _: &xdg_toplevel::XdgToplevel,
        event: xdg_toplevel::Event,
        number: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_toplevel::Event::Configure { width, height, .. } = event {
            state.told.push((*number, width, height));
        }
    }
}

struct Window {
    surface: wl_surface::WlSurface,
    _xdg: xdg_surface::XdgSurface,
    toplevel: xdg_toplevel::XdgToplevel,
}

/// A compositor, pumped by a thread until this is dropped, and one client.
struct Desk {
    srv: Arc<Mutex<HeadlessWaylandServer>>,
    stop: Arc<AtomicBool>,
    pump: Option<JoinHandle<()>>,
    dir: PathBuf,
    queue: EventQueue<Client>,
    client: Client,
    opened: u32,
}

impl Drop for Desk {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(pump) = self.pump.take() {
            let _ = pump.join();
        }
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl Desk {
    fn start(name: &str, mut config: TrellisConfig) -> TestResult<Self> {
        config.theme.animations = false;
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "trellis-dialog-{name}-{}-{nanos}",
            std::process::id()
        ));
        let server = HeadlessWaylandServer::bind_in_dir(&dir, "wayland-dialog", config, 1280, 800)?;
        let socket = server.socket_path().to_path_buf();
        let srv = Arc::new(Mutex::new(server));
        let stop = Arc::new(AtomicBool::new(false));
        let (theirs, ends) = (Arc::clone(&srv), Arc::clone(&stop));
        let pump = std::thread::spawn(move || {
            while !ends.load(Ordering::Relaxed) {
                if let Ok(mut srv) = theirs.lock() {
                    let _ = srv.pump_once();
                }
                std::thread::sleep(Duration::from_millis(2));
            }
        });
        let conn = Connection::from_socket(UnixStream::connect(&socket)?)?;
        let queue = conn.new_event_queue();
        let _registry = conn.display().get_registry(&queue.handle(), ());
        let mut desk = Self {
            srv,
            stop,
            pump: Some(pump),
            dir,
            queue,
            client: Client::default(),
            opened: 0,
        };
        desk.sync()?;
        Ok(desk)
    }

    /// Lets both sides hear and answer everything sent so far.
    fn sync(&mut self) -> TestResult {
        for _ in 0..3 {
            self.queue.roundtrip(&mut self.client)?;
        }
        Ok(())
    }

    /// A toplevel after its initial commit, not drawn yet.
    fn open(&mut self, title: &str, parent: Option<&Window>) -> TestResult<Window> {
        let qh = self.queue.handle();
        let compositor = self.client.compositor.as_ref().ok_or("no wl_compositor")?;
        let base = self.client.wm_base.as_ref().ok_or("no xdg_wm_base")?;
        let surface = compositor.create_surface(&qh, ());
        let xdg = base.get_xdg_surface(&surface, &qh, ());
        self.opened += 1;
        let toplevel = xdg.get_toplevel(&qh, self.opened);
        toplevel.set_parent(parent.map(|parent| &parent.toplevel));
        toplevel.set_title(title.to_owned());
        toplevel.set_app_id("slicer".to_owned());
        surface.commit();
        self.sync()?;
        Ok(Window {
            surface,
            _xdg: xdg,
            toplevel,
        })
    }

    fn draw(&mut self, window: &Window, (width, height): (i32, i32)) -> TestResult {
        let file = std::fs::File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .open(self.dir.join("pixels"))?;
        file.set_len(u64::try_from(width * height * 4)?)?;
        let shm = self.client.shm.as_ref().ok_or("no wl_shm")?;
        let qh = self.queue.handle();
        let pool = shm.create_pool(file.as_fd(), width * height * 4, &qh, ());
        let format = wl_shm::Format::Xrgb8888;
        let buffer = pool.create_buffer(0, width, height, width * 4, format, &qh, ());
        pool.destroy();
        std::fs::remove_file(self.dir.join("pixels"))?;
        window.surface.attach(Some(&buffer), 0, 0);
        window.surface.commit();
        self.sync()
    }

    fn window(&self, title: &str) -> TestResult<WindowSummary> {
        let srv = self.srv.lock().map_err(|_| "server mutex poisoned")?;
        let found = srv
            .wm_state()
            .windows
            .into_iter()
            .find(|w| w.title == title);
        drop(srv);
        found.ok_or_else(|| format!("no window {title}").into())
    }

    fn last_told(&self, number: u32) -> Option<(i32, i32)> {
        let told = self.client.told.iter().rev();
        told.into_iter()
            .find(|told| told.0 == number)
            .map(|told| (told.1, told.2))
    }

    /// The main window, drawn at the size it was told, and its frame.
    fn main_window(&mut self) -> TestResult<(Window, Rect)> {
        let main = self.open("main", None)?;
        let size = self.last_told(1).ok_or("not configured")?;
        self.draw(&main, size)?;
        let shown = self.window("main")?;
        assert!(!shown.floating, "a main window is tiled");
        Ok((main, shown.geometry))
    }
}

/// Twice the middle of `rect`, so that it stays a whole number.
fn middle(rect: Rect) -> TestResult<(i32, i32)> {
    Ok((
        rect.x * 2 + i32::try_from(rect.width)?,
        rect.y * 2 + i32::try_from(rect.height)?,
    ))
}

fn assert_centred(inner: Rect, outer: Rect) -> TestResult {
    let (inner, outer) = (middle(inner)?, middle(outer)?);
    let close = (inner.0 - outer.0).abs() <= 2 && (inner.1 - outer.1).abs() <= 2;
    assert!(close, "{inner:?} is not in the middle of {outer:?}");
    Ok(())
}

/// The default border on both sides of the content.
const BORDERS: u32 = 4;

#[test]
fn a_dialog_floats_at_its_own_size_and_the_main_window_keeps_its_tile() -> TestResult {
    let mut desk = Desk::start("parent", TrellisConfig::default())?;
    let (main, tile) = desk.main_window()?;
    let heard = desk.client.told.iter().filter(|told| told.0 == 1).count();
    let size_told = desk.last_told(1);

    let dialog = desk.open("settings", Some(&main))?;
    assert_eq!(desk.last_told(2), Some((0, 0)), "asked for its size");
    desk.draw(&dialog, (420, 260))?;
    let shown = desk.window("settings")?;
    assert!(shown.floating);
    let size = (shown.geometry.width, shown.geometry.height);
    assert_eq!(size, (420 + BORDERS, 260 + BORDERS));
    assert_centred(shown.geometry, tile)?;
    assert_eq!(desk.last_told(2), Some((420, 260)));

    // The next page of an assistant.
    desk.draw(&dialog, (500, 300))?;
    let next = desk.window("settings")?.geometry;
    assert_eq!((next.width, next.height), (500 + BORDERS, 300 + BORDERS));
    assert_eq!((next.x, next.y), (shown.geometry.x, shown.geometry.y));

    // One larger than the screen is told how much room there is.
    desk.draw(&dialog, (3000, 2000))?;
    let most = desk.window("settings")?.geometry;
    assert!(most.width <= 1280 && most.height <= 800, "{most:?}");
    let told = desk.last_told(2).ok_or("not configured")?;
    assert!(told.0 <= 1280 && told.1 <= 800, "{told:?}");

    assert_eq!(desk.window("main")?.geometry, tile);
    assert_eq!(desk.last_told(1), size_told, "never resized");
    let now = desk.client.told.iter().filter(|told| told.0 == 1).count();
    assert!(now <= heard + 1, "at most told that it lost the focus");
    Ok(())
}

/// `GTK` 3 declares the only size of such a window with its first buffer, after Trellis has
/// already told it the size of a tile.
#[test]
fn a_window_that_turns_out_to_have_one_size_floats_without_a_parent() -> TestResult {
    let mut desk = Desk::start("fixed", TrellisConfig::default())?;
    let (_main, tile) = desk.main_window()?;
    let notice = desk.open("notice", None)?;
    notice.toplevel.set_min_size(610, 185);
    notice.toplevel.set_max_size(610, 185);
    desk.draw(&notice, (610, 185))?;
    let shown = desk.window("notice")?;
    assert!(shown.floating);
    let size = (shown.geometry.width, shown.geometry.height);
    assert_eq!(size, (610 + BORDERS, 185 + BORDERS));
    assert_eq!(
        desk.window("main")?.geometry,
        tile,
        "the tile is whole again"
    );
    Ok(())
}

#[test]
fn an_ordinary_second_window_is_tiled_even_if_it_has_a_least_size() -> TestResult {
    let mut desk = Desk::start("tiled", TrellisConfig::default())?;
    let (_main, tile) = desk.main_window()?;
    let second = desk.open("second", None)?;
    second.toplevel.set_min_size(300, 200);
    let size = desk.last_told(2).ok_or("not configured")?;
    desk.draw(&second, size)?;
    assert!(!desk.window("second")?.floating);
    assert!(desk.window("main")?.geometry.width < tile.width);
    // Limits that come later change nothing: by now it is the user who decides.
    second.toplevel.set_min_size(size.0, size.1);
    second.toplevel.set_max_size(size.0, size.1);
    desk.draw(&second, size)?;
    assert!(!desk.window("second")?.floating);
    Ok(())
}

#[test]
fn a_tiled_window_gets_no_more_than_it_can_use_and_its_neighbour_the_rest() -> TestResult {
    let mut desk = Desk::start("greatest", TrellisConfig::default())?;
    let (_main, _) = desk.main_window()?;
    let second = desk.open("second", None)?;
    let tile = desk.last_told(2).ok_or("not configured")?;
    desk.draw(&second, tile)?;
    let before = desk.window("main")?.geometry;
    second.toplevel.set_max_size(300, 200);
    desk.draw(&second, tile)?;
    assert_eq!(desk.last_told(2), Some((300, 200)));
    let (main, small) = (desk.window("main")?, desk.window("second")?);
    assert!(!small.floating);
    assert_eq!(
        (small.geometry.width, small.geometry.height),
        (300 + BORDERS, 200 + BORDERS)
    );
    assert!(main.geometry.width > before.width, "{:?}", main.geometry);
    // Any size again: as it was.
    second.toplevel.set_max_size(0, 0);
    desk.draw(&second, (300, 200))?;
    assert_eq!(desk.last_told(2), Some(tile));
    assert_eq!(desk.window("main")?.geometry, before);
    Ok(())
}

#[test]
fn a_rule_can_tile_a_dialog() -> TestResult {
    let mut config = TrellisConfig::default();
    config.rules.push(WindowRuleConfig {
        name: "tile-it".to_owned(),
        app_id_regex: Some("^slicer$".to_owned()),
        title_regex: Some("^settings$".to_owned()),
        floating: Some(false),
        ..WindowRuleConfig::default()
    });
    let mut desk = Desk::start("rule", config)?;
    let (main, tile) = desk.main_window()?;
    let dialog = desk.open("settings", Some(&main))?;
    let size = desk.last_told(2).ok_or("not configured")?;
    assert!(size.0 > 0 && size.1 > 0, "told the size of its tile");
    desk.draw(&dialog, (420, 260))?;
    assert!(!desk.window("settings")?.floating);
    assert!(desk.window("main")?.geometry.width < tile.width);
    Ok(())
}

#[test]
fn a_new_window_moves_its_neighbour_when_it_draws() -> TestResult {
    let mut desk = Desk::start("newcomer", TrellisConfig::default())?;
    let (_main, _) = desk.main_window()?;
    let whole = desk.last_told(1).ok_or("not configured")?;
    let started = Instant::now();
    let second = desk.open("second", None)?;
    let size = desk.last_told(2).ok_or("it is told its size at once")?;
    let told = desk.last_told(1);
    // On a machine too busy to get here in time the wait is over, rightly.
    if started.elapsed() < Duration::from_millis(900) {
        assert_eq!(told, Some(whole), "nothing to see yet");
    }
    desk.draw(&second, size)?;
    let beside = desk.last_told(1).ok_or("not configured")?;
    assert!(beside.0 < whole.0, "{beside:?} beside a new window");
    Ok(())
}

#[test]
fn a_window_that_does_not_draw_is_waited_for_a_second() -> TestResult {
    let mut desk = Desk::start("slow", TrellisConfig::default())?;
    let (_main, _) = desk.main_window()?;
    let whole = desk.last_told(1).ok_or("not configured")?;
    let _slow = desk.open("slow", None)?;
    std::thread::sleep(Duration::from_millis(1100));
    desk.sync()?;
    let beside = desk.last_told(1).ok_or("not configured")?;
    assert!(beside.0 < whole.0, "{beside:?}");
    Ok(())
}

/// A program for the lower right corner: one that is told its size, one that has only one, and
/// a dialog, which belongs over its parent.
#[test]
fn a_rule_gives_a_program_its_size_and_corner_but_not_its_dialogs() -> TestResult {
    let mut config = TrellisConfig::default();
    config.rules.push(WindowRuleConfig {
        name: "corner".to_owned(),
        app_id_regex: Some("^slicer$".to_owned()),
        floating: Some(true),
        size: Some([Length::Pixels(400), Length::Pixels(300)]),
        place: Some(FloatPlace::Spot(Spot::BottomRight)),
        ..WindowRuleConfig::default()
    });
    let gap = i32::from(config.tiling.outer_gap_px);
    let mut desk = Desk::start("corner", config)?;
    let end = |rect: Rect| -> TestResult<(i32, i32)> {
        Ok((
            rect.x + i32::try_from(rect.width)?,
            rect.y + i32::try_from(rect.height)?,
        ))
    };
    let main = desk.open("main", None)?;
    let size = desk.last_told(1).ok_or("not configured")?;
    assert_eq!(size, (396, 296), "told at once, without the borders");
    desk.draw(&main, size)?;
    let shown = desk.window("main")?;
    assert!(shown.floating);
    assert_eq!(end(shown.geometry)?, (1280 - gap, 800 - gap));

    let dialog = desk.open("settings", Some(&main))?;
    assert_eq!(desk.last_told(2), Some((0, 0)), "asked for its size");
    desk.draw(&dialog, (200, 100))?;
    assert_centred(desk.window("settings")?.geometry, shown.geometry)?;

    let fixed = desk.open("fixed", None)?;
    fixed.toplevel.set_min_size(250, 150);
    fixed.toplevel.set_max_size(250, 150);
    desk.draw(&fixed, (250, 150))?;
    let fixed = desk.window("fixed")?.geometry;
    assert_eq!(end(fixed)?, (1280 - gap, 800 - gap));
    Ok(())
}
