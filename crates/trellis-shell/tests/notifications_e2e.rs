//! Isolated end-to-end tests of notification popups and the on-screen display: a private
//! `dbus-daemon`, an in-process headless `trellis-comp`, the real layer-shell bar with the
//! notification service attached, a client window underneath, and a notifying app.
//!
//! Time is a counter the tests move, brightness is a file in a temporary directory, and nothing
//! touches the host session bus, `/sys` or the live desktop.

use std::collections::HashMap;
use std::os::fd::AsFd as _;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use smithay::backend::input::ButtonState;
use smithay_client_toolkit::reexports::protocols::xdg::shell::client::{
    xdg_surface, xdg_toplevel, xdg_wm_base,
};
use trellis_comp::headless_render::Framebuffer;
use trellis_comp::{HeadlessWaylandServer, KeyModifiers, KeySymbol};
use trellis_proto::config::{BarStyle, NotificationPosition, RgbaColor};
use trellis_proto::{AudioState, TrellisConfig};
use trellis_shell::LayerShellClient;
use trellis_shell::ipc_client::LiveShellState;
use trellis_shell::notify::center::{AWAY_AFTER, CLICK_GUARD};
use trellis_shell::notify::{Clock, NotifyHandle, spawn_on};
use trellis_shell::text::TextRenderer;
use trellis_shell::tray::icon::IconSearch;
use trellis_test_support::PrivateBus;
use wayland_client::protocol::{
    wl_buffer, wl_compositor, wl_pointer, wl_registry, wl_seat, wl_shm, wl_shm_pool, wl_surface,
};
use wayland_client::{Connection, Dispatch, EventQueue, QueueHandle};
use zbus::zvariant::{StructureBuilder, Value};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const OUT_W: u32 = 1280;
const OUT_H: u32 = 800;
const LEFT: u32 = 0x110;
const RIGHT: u32 = 0x111;
const MIDDLE: u32 = 0x112;
/// The colour of the test notification's picture.
const PINK: RgbaColor = RgbaColor {
    r: 255,
    g: 0,
    b: 200,
    a: 255,
};

/// A client that maps one plain window and notes whether the pointer is on it.
#[derive(Default)]
struct WindowClient {
    compositor: Option<wl_compositor::WlCompositor>,
    shm: Option<wl_shm::WlShm>,
    wm_base: Option<xdg_wm_base::XdgWmBase>,
    seat: Option<wl_seat::WlSeat>,
    has_pointer: bool,
}

impl Dispatch<wl_registry::WlRegistry, ()> for WindowClient {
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
                "wl_seat" => state.seat = Some(registry.bind(name, 5, qh, ())),
                "xdg_wm_base" => state.wm_base = Some(registry.bind(name, 2, qh, ())),
                _ => {}
            }
        }
    }
}

impl Dispatch<xdg_surface::XdgSurface, ()> for WindowClient {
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

impl Dispatch<wl_pointer::WlPointer, ()> for WindowClient {
    fn event(
        state: &mut Self,
        _: &wl_pointer::WlPointer,
        event: wl_pointer::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_pointer::Event::Enter { .. } => state.has_pointer = true,
            wl_pointer::Event::Leave { .. } => state.has_pointer = false,
            _ => {}
        }
    }
}

macro_rules! ignore_events {
    ($($ty:ty),* $(,)?) => {$(
        impl Dispatch<$ty, ()> for WindowClient {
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
    wl_seat::WlSeat,
    xdg_wm_base::XdgWmBase,
    xdg_toplevel::XdgToplevel,
);

/// The window's client and its event queue; the window lives as long as they do.
type Window = (WindowClient, EventQueue<WindowClient>);

/// Maps a window (tiled, so it is given the whole screen below the bar).
fn map_window(socket: &Path, dir: &Path) -> Result<Window, Box<dyn std::error::Error>> {
    let conn = Connection::from_socket(UnixStream::connect(socket)?)?;
    let mut queue = conn.new_event_queue();
    let qh = queue.handle();
    let mut client = WindowClient::default();
    let _registry = conn.display().get_registry(&qh, ());
    queue.roundtrip(&mut client)?;
    let seat = client.seat.as_ref().ok_or("no wl_seat")?;
    let _pointer = seat.get_pointer(&qh, ());
    let surface = client
        .compositor
        .as_ref()
        .ok_or("no wl_compositor")?
        .create_surface(&qh, ());
    let xdg = client
        .wm_base
        .as_ref()
        .ok_or("no xdg_wm_base")?
        .get_xdg_surface(&surface, &qh, ());
    let _toplevel = xdg.get_toplevel(&qh, ());
    surface.commit();
    queue.roundtrip(&mut client)?;
    let file = std::fs::File::options()
        .read(true)
        .write(true)
        .create_new(true)
        .open(dir.join("window-buffer"))?;
    file.set_len(64 * 64 * 4)?;
    let shm = client.shm.as_ref().ok_or("no wl_shm")?;
    let pool = shm.create_pool(file.as_fd(), 64 * 64 * 4, &qh, ());
    let buffer = pool.create_buffer(0, 64, 64, 64 * 4, wl_shm::Format::Xrgb8888, &qh, ());
    surface.attach(Some(&buffer), 0, 0);
    surface.commit();
    queue.roundtrip(&mut client)?;
    Ok((client, queue))
}

/// Everything one test needs, torn down on drop.
struct Desk {
    dir: PathBuf,
    comp: Arc<Mutex<HeadlessWaylandServer>>,
    stop: Arc<AtomicBool>,
    pump: Option<JoinHandle<()>>,
    shared: Arc<Mutex<LiveShellState>>,
    bar: LayerShellClient,
    millis: Arc<AtomicU64>,
    notify: NotifyHandle,
    rt: tokio::runtime::Runtime,
    app: zbus::Connection,
    /// `Some` until dropped, which needs the runtime.
    signals: Option<zbus::MessageStream>,
    window: Window,
    _bus: PrivateBus,
}

impl Drop for Desk {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(pump) = self.pump.take() {
            let _ = pump.join();
        }
        let runtime = self.rt.enter();
        drop(self.signals.take());
        drop(runtime);
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl Desk {
    fn start(tag: &str) -> Result<Self, Box<dyn std::error::Error>> {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.subsec_nanos());
        let unique = format!("trellis-notify-e2e-{tag}-{}-{nanos}", std::process::id());
        let dir = std::env::temp_dir().join(unique);
        std::fs::create_dir_all(dir.join("backlight/panel"))?;
        std::fs::write(dir.join("backlight/panel/max_brightness"), "100")?;
        std::fs::write(dir.join("backlight/panel/brightness"), "70")?;
        let bus = PrivateBus::start_in(dir.join("dbus"))?;

        let mut cfg = TrellisConfig::default();
        // The window reaches every edge, so whatever a popup leaves free is the window's.
        cfg.tiling.outer_gap_px = 0;
        let comp = HeadlessWaylandServer::bind_in_dir(
            &dir,
            "wayland-trellis-notify-0",
            cfg.clone(),
            OUT_W,
            OUT_H,
        )?;
        let socket = comp.socket_path().to_path_buf();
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

        let mut state = LiveShellState::default();
        state.snapshot.config = cfg;
        let shared = Arc::new(Mutex::new(state));
        let font = std::fs::read(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fonts/NotoSans-TestSubset.ttf"
        ))?;
        let text = TextRenderer::from_font_data(vec![(Arc::from(font), 0, "test".to_owned())])?;
        let mut bar = LayerShellClient::connect_with_text(
            Some(&socket),
            Arc::clone(&shared),
            Some(Arc::new(text)),
        )?;
        let millis = Arc::new(AtomicU64::new(1000));
        let ticks = Arc::clone(&millis);
        let clock: Clock = Arc::new(move || Duration::from_millis(ticks.load(Ordering::Acquire)));
        bar.set_osd_sources(Arc::clone(&clock), dir.join("backlight"));
        let icons = IconSearch::new(Vec::new(), Vec::new(), None);
        let notify = spawn_on(Some(bus.address().to_owned()), icons, clock, || {});
        bar.set_notifications(Some(notify.clone()));
        let window = map_window(&socket, &dir)?;

        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()?;
        let (app, signals) = rt.block_on(async {
            let app = zbus::connection::Builder::address(bus.address())?
                .build()
                .await?;
            let rule = zbus::MatchRule::builder()
                .msg_type(zbus::message::Type::Signal)
                .interface("org.freedesktop.Notifications")?
                .build();
            let signals = zbus::MessageStream::for_match_rule(rule, &app, None).await?;
            Ok::<_, zbus::Error>((app, signals))
        })?;
        let mut desk = Self {
            dir,
            comp,
            stop,
            pump: Some(pump),
            shared,
            bar,
            millis,
            notify,
            rt,
            app,
            signals: Some(signals),
            window,
            _bus: bus,
        };
        desk.until("the service", |d| Ok(d.notify.is_serving()))?;
        // The bar binds its pointer a round trip or two after connecting. A pointer that is on
        // the bar before that gets no `enter`, and its clicks go nowhere.
        desk.settle()?;
        Ok(desk)
    }

    /// Runs the shell loop's body once.
    fn turn(&mut self) -> TestResult {
        self.bar.sync_popups()?;
        self.bar.roundtrip()?;
        Ok(())
    }

    /// Runs the shell until `done` (8 s timeout).
    fn until(
        &mut self,
        what: &str,
        mut done: impl FnMut(&mut Self) -> Result<bool, Box<dyn std::error::Error>>,
    ) -> TestResult {
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            self.turn()?;
            if done(self)? {
                return Ok(());
            }
            if Instant::now() > deadline {
                return Err(format!("timed out waiting for {what}").into());
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Runs the shell long enough that anything wrongly drawn would have shown up.
    fn settle(&mut self) -> TestResult {
        for _ in 0..12 {
            self.turn()?;
            std::thread::sleep(Duration::from_millis(5));
        }
        Ok(())
    }

    fn advance(&self, by: Duration) {
        let millis = u64::try_from(by.as_millis()).unwrap_or(u64::MAX);
        self.millis.fetch_add(millis, Ordering::AcqRel);
        let _ = self.notify.with(|_, _| ());
    }

    fn with_state(&self, f: impl FnOnce(&mut LiveShellState)) -> TestResult {
        let mut guard = self.shared.lock().map_err(|_| "shell state poisoned")?;
        f(&mut guard);
        drop(guard);
        Ok(())
    }

    fn comp<T>(
        &self,
        f: impl FnOnce(&mut HeadlessWaylandServer) -> T,
    ) -> Result<T, Box<dyn std::error::Error>> {
        let mut guard = self.comp.lock().map_err(|_| "compositor poisoned")?;
        Ok(f(&mut guard))
    }

    fn frame(&self) -> Result<Framebuffer, Box<dyn std::error::Error>> {
        self.comp(|c| {
            let black = RgbaColor {
                r: 0,
                g: 0,
                b: 0,
                a: 255,
            };
            let mut fb = Framebuffer::new(OUT_W, OUT_H, black);
            c.state().composite_shm_overlays(&mut fb);
            fb
        })
    }

    /// Top-left corner and size of the bounding box of `color` on the screen.
    fn find(&self, color: RgbaColor) -> Result<Option<Spot>, Box<dyn std::error::Error>> {
        let fb = self.frame()?;
        let mut found: Option<Spot> = None;
        for y in 0..OUT_H {
            for x in (0..OUT_W).filter(|x| fb.get_pixel(*x, y) == Some(color)) {
                let s = found.get_or_insert(Spot { x, y, x1: x, y1: y });
                *s = Spot {
                    x: s.x.min(x),
                    y: s.y.min(y),
                    x1: s.x1.max(x),
                    y1: s.y1.max(y),
                };
            }
        }
        Ok(found)
    }

    /// Posts a notification with a pink picture; returns its id.
    fn post(&self, actions: &[&str], timeout: i32) -> Result<u32, Box<dyn std::error::Error>> {
        let picture = StructureBuilder::new()
            .add_field(1_i32)
            .add_field(1_i32)
            .add_field(3_i32)
            .add_field(false)
            .add_field(8_i32)
            .add_field(3_i32)
            .add_field(vec![PINK.r, PINK.g, PINK.b])
            .build()?;
        let hints = HashMap::from([("image-data", Value::Structure(picture))]);
        let args = ("app", 0_u32, "", "Hello", "World", actions, hints, timeout);
        let name = Some("org.freedesktop.Notifications");
        let path = "/org/freedesktop/Notifications";
        let reply = self
            .rt
            .block_on(self.app.call_method(name, path, name, "Notify", &args))?;
        Ok(reply.body().deserialize()?)
    }

    /// The next signal as `(member, id)`.
    fn signal(&mut self) -> Result<(String, u32), Box<dyn std::error::Error>> {
        use futures_util::StreamExt as _;
        let next = self.signals.as_mut().ok_or("no signal stream")?.next();
        let msg = self
            .rt
            .block_on(async { tokio::time::timeout(Duration::from_secs(5), next).await })?
            .ok_or("signal stream ended")??;
        let member = msg.header().member().map(ToString::to_string);
        let body = msg.body();
        let id = body
            .deserialize::<(u32, u32)>()
            .map(|b| b.0)
            .or_else(|_| body.deserialize::<(u32, String)>().map(|b| b.0))?;
        Ok((member.unwrap_or_default(), id))
    }

    /// Moves the pointer; returns whether the window (and not a popup) got it.
    fn point(&mut self, x: u32, y: u32) -> Result<bool, Box<dyn std::error::Error>> {
        self.comp(|c| c.handle_pointer_absolute(f64::from(x) + 0.5, f64::from(y) + 0.5))??;
        let (client, queue) = &mut self.window;
        queue.roundtrip(client)?;
        Ok(client.has_pointer)
    }

    fn click(&mut self, x: u32, y: u32, button: u32) -> TestResult {
        self.point(x, y)?;
        self.comp(|c| {
            c.handle_pointer_button(button, ButtonState::Pressed)?;
            c.handle_pointer_button(button, ButtonState::Released)
        })??;
        self.settle()
    }
}

/// An inclusive bounding box in screen pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Spot {
    x: u32,
    y: u32,
    x1: u32,
    y1: u32,
}

/// Where the 40 px picture of the newest card belongs: 12 px into a 360 px card that is 8 px
/// from the right edge and from the 28 px bar.
const PICTURE: Spot = Spot {
    x: OUT_W - 8 - 360 + 12,
    y: 28 + 8 + 12,
    x1: OUT_W - 8 - 360 + 12 + 39,
    y1: 28 + 8 + 12 + 39,
};

#[test]
fn a_card_appears_under_the_bar_and_only_the_card_takes_clicks() -> TestResult {
    let mut desk = Desk::start("card")?;
    let focused = desk.comp(|c| c.wm_state().focused_window_id)?;
    assert!(focused.is_some());
    let first = desk.post(&["default", "Open"], 0)?;
    desk.until("the card", |d| Ok(d.find(PINK)? == Some(PICTURE)))?;
    let second = desk.post(&[], 0)?;
    desk.until("the second card", |d| {
        Ok(d.find(PINK)?
            .is_some_and(|s| s.y == PICTURE.y && s.y1 > PICTURE.y1 + 40))
    })?;
    let older = desk.find(PINK)?.ok_or("cards")?.y1;
    // The 8 px gap between the cards ends 12 px of padding above the older card's picture.
    let gap = older - 39 - 12 - 4;
    let card_x = PICTURE.x + 100;

    assert!(!desk.point(card_x, PICTURE.y)?, "on the newer card");
    assert!(!desk.point(card_x, older)?, "on the older card");
    assert!(desk.point(card_x, gap)?, "between the cards");
    assert!(desk.point(PICTURE.x - 14, PICTURE.y)?, "left of the stack");
    assert!(desk.point(OUT_W - 4, PICTURE.y)?, "right of the stack");
    assert!(desk.point(card_x, older + 60)?, "below the stack");
    let now_focused = desk.comp(|c| c.wm_state().focused_window_id)?;
    assert_eq!(now_focused, focused, "focus stays with the window");

    // Too early, then for real: right click dismisses, left click runs the default action.
    desk.click(card_x, PICTURE.y, RIGHT)?;
    assert_eq!(desk.notify.read(|c| c.view().cards.len()), Some(2));
    desk.advance(CLICK_GUARD);
    desk.click(card_x, PICTURE.y, RIGHT)?;
    assert_eq!(desk.signal()?, ("NotificationClosed".to_owned(), second));
    desk.until("the older card to move up", |d| {
        Ok(d.find(PINK)? == Some(PICTURE))
    })?;
    desk.click(card_x, PICTURE.y, LEFT)?;
    assert_eq!(desk.signal()?, ("ActionInvoked".to_owned(), first));
    assert_eq!(desk.signal()?, ("NotificationClosed".to_owned(), first));
    desk.until("an empty screen", |d| Ok(d.find(PINK)?.is_none()))?;
    assert!(desk.point(card_x, PICTURE.y)?, "nothing is left in the way");
    assert!(!desk.bar.is_closed());
    Ok(())
}

#[test]
fn a_card_appears_and_works_over_a_fullscreen_window() -> TestResult {
    let mut desk = Desk::start("fullscreen")?;
    let bar = |d: &Desk| -> Result<bool, Box<dyn std::error::Error>> {
        let frame = d.frame()?;
        let black = frame.get_pixel(0, OUT_H / 2);
        Ok((0..OUT_W).any(|x| frame.get_pixel(x, 10) != black))
    };
    assert!(bar(&desk)?, "no bar to cover");
    desk.comp(|c| c.simulate_key(KeyModifiers::SUPER_SHIFT, KeySymbol::Letter('f')))??;
    // The window never draws again, so the change waits for the layout timeout.
    desk.until("the window to cover the bar", |d| Ok(!bar(d)?))?;
    let id = desk.post(&[], 0)?;
    desk.until("the card", |d| Ok(d.find(PINK)? == Some(PICTURE)))?;
    assert!(!bar(&desk)?, "the bar came with it");
    desk.advance(CLICK_GUARD);
    desk.click(PICTURE.x, PICTURE.y, RIGHT)?;
    assert_eq!(desk.signal()?, ("NotificationClosed".to_owned(), id));
    Ok(())
}

#[test]
fn hovering_holds_a_card_and_leaving_lets_it_expire() -> TestResult {
    let mut desk = Desk::start("hover")?;
    let id = desk.post(&[], 2000)?;
    desk.until("the card", |d| Ok(d.find(PINK)?.is_some()))?;
    desk.point(PICTURE.x, PICTURE.y)?;
    desk.settle()?;
    desk.advance(Duration::from_secs(60));
    desk.settle()?;
    assert_eq!(desk.find(PINK)?, Some(PICTURE), "held while hovered");
    desk.point(100, 400)?;
    desk.settle()?;
    desk.advance(Duration::from_secs(2));
    assert_eq!(desk.signal()?, ("NotificationClosed".to_owned(), id));
    desk.until("the card to go", |d| Ok(d.find(PINK)?.is_none()))
}

#[test]
fn a_card_waits_for_somebody_to_see_it() -> TestResult {
    let mut desk = Desk::start("away")?;
    // Real time: the compositor says when nothing was touched for a while.
    let pause = Instant::now();
    desk.until("the pause", |_| {
        Ok(pause.elapsed() > AWAY_AFTER + Duration::from_millis(500))
    })?;
    let id = desk.post(&[], 2000)?;
    desk.until("the card", |d| Ok(d.find(PINK)?.is_some()))?;
    desk.advance(Duration::from_secs(3600));
    desk.settle()?;
    assert_eq!(desk.find(PINK)?, Some(PICTURE), "nobody has seen it");
    desk.point(100, 400)?;
    desk.settle()?;
    assert_eq!(desk.find(PINK)?, Some(PICTURE), "it has its whole time");
    desk.advance(Duration::from_secs(2));
    assert_eq!(desk.signal()?, ("NotificationClosed".to_owned(), id));
    desk.until("the card to go", |d| Ok(d.find(PINK)?.is_none()))
}

#[test]
fn a_locked_session_shows_no_content_until_unlocked_but_a_blackout_does() -> TestResult {
    let mut desk = Desk::start("lock")?;
    let up = desk.post(&[], -1)?;
    desk.until("the card", |d| Ok(d.find(PINK)?.is_some()))?;
    desk.with_state(|s| s.snapshot.privacy.session_locked = true)?;
    desk.until("the card to hide", |d| Ok(d.find(PINK)?.is_none()))?;
    let held = desk.post(&[], -1)?;
    desk.with_state(|s| s.snapshot.audio.sink_volume_pct = 10)?;
    desk.advance(Duration::from_secs(3600));
    desk.settle()?;
    assert_eq!(desk.find(PINK)?, None, "nothing while locked");
    assert!(desk.point(PICTURE.x, PICTURE.y)?);
    desk.with_state(|s| {
        s.snapshot.privacy.session_locked = false;
        // A user blackout: the compositor refuses captures, the user still sees the card.
        s.snapshot.privacy.active = true;
    })?;
    desk.until("both cards", |d| {
        Ok(d.find(PINK)?.is_some_and(|s| s.y1 > PICTURE.y1))
    })?;
    let ids = desk.notify.read(|c| {
        let cards = c.view().cards;
        cards.iter().map(|card| card.id).collect::<Vec<_>>()
    });
    assert_eq!(ids, Some(vec![held, up]));
    Ok(())
}

#[test]
fn the_configured_corner_and_count_apply_live() -> TestResult {
    let mut desk = Desk::start("corner")?;
    for _ in 0..3 {
        desk.post(&[], 0)?;
    }
    desk.until("three cards", |d| {
        Ok(d.find(PINK)?.is_some_and(|s| s.y1 > PICTURE.y1 + 100))
    })?;
    desk.with_state(|s| {
        s.snapshot.config.notifications.position = NotificationPosition::BottomLeft;
        s.snapshot.config.notifications.max_visible = 1;
    })?;
    desk.until("one card at the bottom left", |d| {
        Ok(d.find(PINK)?
            .is_some_and(|s| s.x == 8 + 12 && s.y1 == s.y + 39 && s.y1 > OUT_H - 100))
    })
}

/// Clicks the middle of the bell, wherever the last frame put it.
fn click_bell(desk: &mut Desk, button: u32) -> TestResult {
    let (x0, x1) = desk.bar.hit_regions().notify.ok_or("no bell in the bar")?;
    desk.click(u32::midpoint(x0, x1), 14, button)
}

#[test]
fn the_bell_opens_the_history_and_toggles_do_not_disturb() -> TestResult {
    let mut desk = Desk::start("bell")?;
    click_bell(&mut desk, RIGHT)?;
    assert_eq!(desk.notify.read(|c| c.badge().dnd), Some(true));
    let id = desk.post(&[], -1)?;
    desk.settle()?;
    assert_eq!(desk.find(PINK)?, None, "do not disturb");
    desk.advance(Duration::from_millis(100));
    assert_eq!(desk.signal()?, ("NotificationClosed".to_owned(), id));
    desk.settle()?;
    assert_eq!(desk.notify.read(|c| c.badge().unread), Some(1));
    click_bell(&mut desk, LEFT)?;
    desk.until("the history", |d| Ok(d.find(PINK)? == Some(PICTURE)))?;
    assert_eq!(desk.notify.read(|c| c.badge().unread), Some(0));

    // Loud again, then a middle click clears the lot.
    click_bell(&mut desk, RIGHT)?;
    assert_eq!(desk.notify.read(|c| c.badge().dnd), Some(false));
    let open = [desk.post(&[], 0)?, desk.post(&[], 0)?];
    desk.settle()?;
    click_bell(&mut desk, MIDDLE)?;
    for id in open {
        assert_eq!(desk.signal()?, ("NotificationClosed".to_owned(), id));
    }
    desk.until("an empty screen", |d| Ok(d.find(PINK)?.is_none()))
}

#[test]
fn do_not_disturb_stays_on_over_a_reload() -> TestResult {
    let mut desk = Desk::start("dnd-reload")?;
    let status = trellis_proto::stay_awake::status_path(&desk.dir);
    desk.bar.set_stay_awake_status(&status);
    let is_on = |d: &Desk| d.notify.read(|c| c.badge().dnd);
    // What a shell that starts again does: a center that knows nothing of it.
    let restart = |d: &mut Desk| -> TestResult {
        let _ = d.notify.with(|c, now| c.set_dnd(now, false));
        d.bar.set_notifications(Some(d.notify.clone()));
        d.settle()
    };
    restart(&mut desk)?;
    assert_eq!(is_on(&desk), Some(false));
    click_bell(&mut desk, RIGHT)?;
    restart(&mut desk)?;
    assert_eq!(is_on(&desk), Some(true));
    click_bell(&mut desk, RIGHT)?;
    restart(&mut desk)?;
    assert_eq!(is_on(&desk), Some(false));
    Ok(())
}

#[test]
fn a_scene_has_do_not_disturb_only_while_it_is_on() -> TestResult {
    let mut desk = Desk::start("dnd-scene")?;
    let status = trellis_proto::stay_awake::status_path(&desk.dir);
    desk.bar.set_stay_awake_status(&status);
    desk.settle()?;
    let mut number = 0;
    let mut scene = |d: &mut Desk, quiet: bool| -> TestResult {
        number += 1;
        d.with_state(|s| {
            s.snapshot.wm.focused_output = Some("one".to_owned());
            s.snapshot.wm.scene_quiet = quiet.then_some(number);
        })?;
        d.settle()
    };
    let is_on = |d: &Desk| d.notify.read(|c| c.badge().dnd) == Some(true);
    scene(&mut desk, false)?;
    scene(&mut desk, true)?;
    assert!(is_on(&desk));
    // The shell starts again while it is on.
    let _ = desk.notify.with(|c, now| c.set_dnd(now, false));
    desk.bar.set_notifications(Some(desk.notify.clone()));
    desk.settle()?;
    assert!(is_on(&desk));
    scene(&mut desk, false)?;
    assert!(!is_on(&desk), "it ends with the scene");

    // The user had it on before.
    click_bell(&mut desk, RIGHT)?;
    scene(&mut desk, true)?;
    scene(&mut desk, false)?;
    assert!(is_on(&desk));
    click_bell(&mut desk, RIGHT)?;
    // Or switches it while the scene is on.
    scene(&mut desk, true)?;
    click_bell(&mut desk, RIGHT)?;
    desk.settle()?;
    assert!(!is_on(&desk));
    // That stays over a start of the shell, which hears of the scene a moment later.
    let wm = desk.shared.lock().map_err(|_| "state")?.snapshot.wm.clone();
    desk.with_state(|s| s.snapshot.wm = trellis_proto::WmState::default())?;
    desk.bar.set_notifications(Some(desk.notify.clone()));
    desk.settle()?;
    desk.with_state(|s| s.snapshot.wm = wm)?;
    desk.settle()?;
    assert!(!is_on(&desk));
    // Started once more, or another one in its place, it has it again.
    scene(&mut desk, true)?;
    assert!(is_on(&desk));
    // It ends while the shell is away.
    desk.with_state(|s| s.snapshot.wm.scene_quiet = None)?;
    desk.bar.set_notifications(Some(desk.notify.clone()));
    desk.settle()?;
    assert!(!is_on(&desk));
    // The next scene has it again.
    scene(&mut desk, true)?;
    assert!(is_on(&desk));
    click_bell(&mut desk, RIGHT)?;
    click_bell(&mut desk, RIGHT)?;
    scene(&mut desk, false)?;
    assert!(is_on(&desk));
    Ok(())
}

#[test]
fn resting_on_the_bell_shows_a_tooltip_in_icon_and_text_style() -> TestResult {
    for style in [BarStyle::Icons, BarStyle::Text] {
        let mut desk = Desk::start("tooltip")?;
        desk.with_state(|s| s.snapshot.config.bar.style = style)?;
        desk.bar.redraw_and_flush()?;
        desk.settle()?;
        let (x0, x1) = desk.bar.hit_regions().notify.ok_or("no bell")?;
        desk.point(u32::midpoint(x0, x1), 14)?;
        desk.until("the tooltip", |d| Ok(d.bar.tooltip_open()))?;
        desk.point(100, 400)?;
        desk.until("the tooltip to close", |d| Ok(!d.bar.tooltip_open()))?;
    }
    Ok(())
}

#[test]
fn volume_and_brightness_changes_show_a_centred_overlay_that_ignores_input() -> TestResult {
    let mut desk = Desk::start("osd")?;
    // A colour nothing else on the screen has; the overlay's bar is drawn in the accent.
    let accent = RgbaColor {
        r: 1,
        g: 250,
        b: 3,
        a: 255,
    };
    // The bar shows the accent too (the focused tag), so look at the middle of the screen.
    let centre = |d: &Desk| -> Result<Option<RgbaColor>, Box<dyn std::error::Error>> {
        // 30 px into the track of a 240x64 overlay in the middle of the screen.
        let (x, y) = (OUT_W / 2 - 120 + 16 + 30, OUT_H / 2 - 32 + 47);
        Ok(d.frame()?.get_pixel(x, y))
    };
    desk.with_state(|s| {
        s.snapshot.config.theme.accent = "#01fa03".to_owned();
        s.snapshot.audio = AudioState {
            default_sink_name: Some("speakers".to_owned()),
            sink_volume_pct: 40,
            ..AudioState::default()
        };
    })?;
    desk.settle()?;
    assert_ne!(centre(&desk)?, Some(accent), "the first state is no change");
    desk.with_state(|s| s.snapshot.audio.sink_volume_pct = 45)?;
    desk.until("the volume overlay", |d| Ok(centre(d)? == Some(accent)))?;
    assert!(desk.point(OUT_W / 2, OUT_H / 2)?, "clicks go through it");
    desk.advance(Duration::from_millis(1200));
    desk.until("the overlay to go", |d| Ok(centre(d)? != Some(accent)))?;

    std::fs::write(desk.dir.join("backlight/panel/brightness"), "75")?;
    desk.advance(Duration::from_millis(100));
    desk.until("the brightness overlay", |d| Ok(centre(d)? == Some(accent)))?;
    // Locking hides it at once.
    desk.with_state(|s| s.snapshot.privacy.session_locked = true)?;
    desk.until("the lock to hide it", |d| Ok(centre(d)? != Some(accent)))
}

/// Widgets make way for a full-screen window; what the desktop has to say does not.
#[test]
fn a_full_screen_window_hides_neither_a_card_nor_the_volume_overlay() -> TestResult {
    let mut desk = Desk::start("film")?;
    let accent = RgbaColor {
        r: 1,
        g: 250,
        b: 3,
        a: 255,
    };
    let film = serde_json::from_value(serde_json::json!({
        "id": 1, "app_id": "x", "title": "", "output": "default", "tag_mask": 1,
        "floating": false, "fullscreen": true, "urgent": false, "pid": null,
        "geometry": { "x": 0, "y": 0, "width": OUT_W, "height": OUT_H },
    }))?;
    desk.with_state(|s| {
        s.snapshot.config.theme.accent = "#01fa03".to_owned();
        s.snapshot.audio.default_sink_name = Some("speakers".to_owned());
        s.snapshot.wm.outputs = vec![trellis_proto::OutputState::default()];
        s.snapshot.wm.windows = vec![film];
    })?;
    desk.settle()?;
    desk.post(&[], 0)?;
    desk.until("the card", |d| Ok(d.find(PINK)? == Some(PICTURE)))?;
    desk.with_state(|s| s.snapshot.audio.sink_volume_pct += 5)?;
    desk.until("the volume overlay", |d| {
        let (x, y) = (OUT_W / 2 - 120 + 16 + 8, OUT_H / 2 - 32 + 47);
        Ok(d.frame()?.get_pixel(x, y) == Some(accent))
    })?;
    desk.settle()?;
    assert_eq!(desk.find(PINK)?, Some(PICTURE), "the card stays");
    Ok(())
}
