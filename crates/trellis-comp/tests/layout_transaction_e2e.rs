//! Layout transactions for tiled windows, end to end with a real `wayland-client`.
//!
//! Every window here is a solid-colour `wl_shm` toplevel whose test code decides exactly when
//! it acks a `configure` and commits a buffer at the new size, so each check sees a
//! transaction in a known state. Pixels come from the CPU compositor
//! (`composite_shm_windows_only`), which draws from the same presented layout, saved buffers
//! and closed-window snapshots as the GPU passes. The checks:
//! - (a) A tiled window closes: until its neighbour answers, the neighbour's old tile shows
//!   its old frame and the closed window's tile shows the closed window's last frame (never
//!   backdrop), even after the neighbour commits a new frame at its old size.
//! - (b) A tiled window opens: nothing moves until both windows have answered, and the frame
//!   after the last answer shows the whole new layout at once.
//! - (c) A client that never answers: the timeout shows the new layout anyway.
//! - (a2) A window closes like `foot` does (null buffer, roundtrip, then destroy): the same
//!   as (a), and the layout that the DRM base frame's window cards come from never lists the
//!   unmapped window, so no card shows through. A hidden window that maps again tiles again.
//! - (d) The session locks, or Privacy Blackout starts, while a transaction holds a closed
//!   window's snapshot: the transaction ends at once and the snapshot is never shown again.

use std::collections::HashMap;
use std::os::fd::AsFd as _;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use trellis_comp::headless_render::Framebuffer;
use trellis_comp::{HeadlessWaylandServer, KeyModifiers, KeySymbol};
use trellis_proto::config::RgbaColor;
use trellis_proto::{Rect, TrellisConfig};
use wayland_client::protocol::{
    wl_buffer, wl_compositor, wl_registry, wl_shm, wl_shm_pool, wl_surface,
};
use wayland_client::{Connection, Dispatch, EventQueue, QueueHandle};
use wayland_protocols::ext::session_lock::v1::client::{
    ext_session_lock_manager_v1, ext_session_lock_v1,
};
use wayland_protocols::xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base};

type TestResult = Result<(), Box<dyn std::error::Error>>;
type Shared = Arc<Mutex<HeadlessWaylandServer>>;

const OUT_W: u32 = 1280;
const OUT_H: u32 = 720;
/// Default `theme.border_px`: borders are drawn inside the window geometry.
const BORDER: u32 = 2;

const RED: u32 = 0xffc0_3030;
const BLUE: u32 = 0xff30_40c0;
const GREEN: u32 = 0xff30_b050;
const YELLOW: u32 = 0xffd0_c020;
/// The framebuffer starts as this colour; any of it inside a tile means missing content.
const SENTINEL: RgbaColor = RgbaColor {
    r: 255,
    g: 0,
    b: 255,
    a: 255,
};

/// Long enough that a transaction only ends when the test makes it (or locks, or blacks out).
const HOLD: Duration = Duration::from_secs(30);

#[derive(Default)]
struct Client {
    compositor: Option<wl_compositor::WlCompositor>,
    shm: Option<wl_shm::WlShm>,
    wm_base: Option<xdg_wm_base::XdgWmBase>,
    lock_manager: Option<ext_session_lock_manager_v1::ExtSessionLockManagerV1>,
    /// Size of the last `xdg_toplevel.configure` per window tag, until its `xdg_surface`
    /// configure arrives.
    pending_size: HashMap<u32, (i32, i32)>,
    /// Every complete configure per window tag: `(serial, width, height)`.
    configures: HashMap<u32, Vec<(u32, i32, i32)>>,
    locked: bool,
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
                "ext_session_lock_manager_v1" => {
                    state.lock_manager = Some(registry.bind(name, 1, qh, ()));
                }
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
    ext_session_lock_manager_v1::ExtSessionLockManagerV1,
);

impl Dispatch<ext_session_lock_v1::ExtSessionLockV1, ()> for Client {
    fn event(
        state: &mut Self,
        _: &ext_session_lock_v1::ExtSessionLockV1,
        event: ext_session_lock_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if matches!(event, ext_session_lock_v1::Event::Locked) {
            state.locked = true;
        }
    }
}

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

/// Configures are recorded, never acked automatically: each test answers on purpose.
impl Dispatch<xdg_surface::XdgSurface, u32> for Client {
    fn event(
        state: &mut Self,
        _: &xdg_surface::XdgSurface,
        event: xdg_surface::Event,
        tag: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            let (w, h) = state.pending_size.get(tag).copied().unwrap_or((0, 0));
            state
                .configures
                .entry(*tag)
                .or_default()
                .push((serial, w, h));
        }
    }
}

impl Dispatch<xdg_toplevel::XdgToplevel, u32> for Client {
    fn event(
        state: &mut Self,
        _: &xdg_toplevel::XdgToplevel,
        event: xdg_toplevel::Event,
        tag: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_toplevel::Event::Configure { width, height, .. } = event {
            state.pending_size.insert(*tag, (width, height));
        }
    }
}

/// A solid-colour test window.
struct Window {
    tag: u32,
    surface: wl_surface::WlSurface,
    xdg: xdg_surface::XdgSurface,
    toplevel: xdg_toplevel::XdgToplevel,
}

struct Scene {
    srv: Shared,
    stop: Arc<AtomicBool>,
    pump: Option<std::thread::JoinHandle<()>>,
    dir: PathBuf,
    _conn: Connection,
    queue: EventQueue<Client>,
    client: Client,
    next_tag: u32,
}

impl Drop for Scene {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(pump) = self.pump.take() {
            let _ = pump.join();
        }
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn runtime_dir(name: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    std::env::temp_dir().join(format!(
        "trellis-wl-txn-{name}-{}-{nanos}",
        std::process::id()
    ))
}

const fn argb_to_rgba(argb: u32) -> RgbaColor {
    let [b, g, r, a] = argb.to_le_bytes();
    RgbaColor { r, g, b, a }
}

/// `true` if `cond`, else an error naming `what`.
fn check(cond: bool, what: impl Into<String>) -> TestResult {
    if cond {
        Ok(())
    } else {
        Err(what.into().into())
    }
}

/// `rect` without its border band.
fn inner(rect: Rect) -> Result<Rect, Box<dyn std::error::Error>> {
    let inset = i32::try_from(BORDER)?;
    Ok(Rect {
        x: rect.x + inset,
        y: rect.y + inset,
        width: rect.width.saturating_sub(BORDER * 2),
        height: rect.height.saturating_sub(BORDER * 2),
    })
}

/// A wrong pixel: `(x, y, what it was)`.
type FirstWrong = (i32, i32, Option<RgbaColor>);

/// Counts the pixels of `rect` that are not `argb`, and reports the first.
fn wrong_pixels(
    fb: &Framebuffer,
    rect: Rect,
    argb: u32,
) -> Result<(u32, Option<FirstWrong>), Box<dyn std::error::Error>> {
    let want = argb_to_rgba(argb);
    let mut wrong = 0;
    let mut first = None;
    for y in rect.y..rect.y + i32::try_from(rect.height)? {
        for x in rect.x..rect.x + i32::try_from(rect.width)? {
            let got = fb.get_pixel(u32::try_from(x)?, u32::try_from(y)?);
            if got != Some(want) {
                wrong += 1;
                first.get_or_insert((x, y, got));
            }
        }
    }
    Ok((wrong, first))
}

/// Every pixel inside `rect`'s border is exactly `argb`.
fn expect_fill(fb: &Framebuffer, rect: Rect, argb: u32, when: &str) -> TestResult {
    let (wrong, first) = wrong_pixels(fb, inner(rect)?, argb)?;
    check(
        wrong == 0,
        format!("{when}: {wrong} pixels of {rect:?} are not {argb:#010x}; first {first:?}"),
    )
}

/// No pixel of the whole frame is `argb`.
fn expect_absent(fb: &Framebuffer, argb: u32, when: &str) -> TestResult {
    let full = Rect {
        x: 0,
        y: 0,
        width: OUT_W,
        height: OUT_H,
    };
    let (wrong, _) = wrong_pixels(fb, full, argb)?;
    let total = OUT_W * OUT_H;
    check(
        wrong == total,
        format!("{when}: {} pixels still show {argb:#010x}", total - wrong),
    )
}

impl Scene {
    fn start(name: &str) -> Result<Self, Box<dyn std::error::Error>> {
        let dir = runtime_dir(name);
        let mut server = HeadlessWaylandServer::bind_in_dir(
            &dir,
            "wayland-txn-test",
            TrellisConfig::default(),
            OUT_W,
            OUT_H,
        )?;
        server.set_layout_transaction_timeout(HOLD);
        let socket = server.socket_path().to_path_buf();
        let srv: Shared = Arc::new(Mutex::new(server));
        let stop = Arc::new(AtomicBool::new(false));
        let (srv_bg, stop_bg) = (Arc::clone(&srv), Arc::clone(&stop));
        let pump = std::thread::spawn(move || {
            while !stop_bg.load(Ordering::Relaxed) {
                if let Ok(mut s) = srv_bg.lock() {
                    let _ = s.pump_once();
                }
                std::thread::sleep(Duration::from_millis(2));
            }
        });
        let conn = Connection::from_socket(UnixStream::connect(&socket)?)?;
        let mut queue = conn.new_event_queue();
        let mut client = Client::default();
        let _registry = conn.display().get_registry(&queue.handle(), ());
        queue.roundtrip(&mut client)?;
        Ok(Self {
            srv,
            stop,
            pump: Some(pump),
            dir,
            _conn: conn,
            queue,
            client,
            next_tag: 1,
        })
    }

    fn server(&self) -> Result<std::sync::MutexGuard<'_, HeadlessWaylandServer>, String> {
        self.srv
            .lock()
            .map_err(|_| "server mutex poisoned".to_owned())
    }

    fn roundtrip(&mut self) -> TestResult {
        self.queue.roundtrip(&mut self.client)?;
        // One more pump so the server has ticked after the client's last request.
        self.queue.roundtrip(&mut self.client)?;
        Ok(())
    }

    fn pending(&self) -> Result<bool, Box<dyn std::error::Error>> {
        Ok(self.server()?.state().layout_transaction_pending())
    }

    fn frame(&self) -> Result<Framebuffer, Box<dyn std::error::Error>> {
        let mut fb = Framebuffer::new(OUT_W, OUT_H, SENTINEL);
        self.server()?.state().composite_shm_windows_only(&mut fb);
        Ok(fb)
    }

    /// The core's current geometry of window `app_id` (the truth, not what is on screen).
    fn geometry(&self, app_id: &str) -> Result<Rect, Box<dyn std::error::Error>> {
        let wm = self.server()?.wm_state();
        Ok(wm
            .windows
            .iter()
            .find(|w| w.app_id == app_id)
            .map(|w| w.geometry)
            .ok_or_else(|| format!("{app_id} not mapped"))?)
    }

    /// Creates a toplevel and makes its initial commit (it maps and gets its first
    /// configure); it shows nothing until [`Self::answer`].
    fn open(&mut self, app_id: &str) -> Result<Window, Box<dyn std::error::Error>> {
        let qh = self.queue.handle();
        let tag = self.next_tag;
        self.next_tag += 1;
        let compositor = self.client.compositor.clone().ok_or("no wl_compositor")?;
        let wm_base = self.client.wm_base.clone().ok_or("no xdg_wm_base")?;
        let surface = compositor.create_surface(&qh, ());
        let xdg = wm_base.get_xdg_surface(&surface, &qh, tag);
        let toplevel = xdg.get_toplevel(&qh, tag);
        toplevel.set_app_id(app_id.to_owned());
        surface.commit();
        self.roundtrip()?;
        Ok(Window {
            tag,
            surface,
            xdg,
            toplevel,
        })
    }

    /// The newest configure window `win` received: `(serial, width, height)`.
    fn latest_configure(&self, win: &Window) -> Result<(u32, i32, i32), String> {
        self.client
            .configures
            .get(&win.tag)
            .and_then(|list| list.last().copied())
            .ok_or_else(|| format!("window {} has no configure", win.tag))
    }

    /// Commits a solid `argb` buffer of `size` (no ack).
    fn draw(&mut self, win: &Window, (w, h): (i32, i32), argb: u32) -> TestResult {
        let qh = self.queue.handle();
        let shm = self.client.shm.clone().ok_or("no wl_shm")?;
        let count = usize::try_from(w * h)?;
        let bytes: Vec<u8> = std::iter::repeat_n(argb.to_le_bytes(), count)
            .flatten()
            .collect();
        let path = self.dir.join(format!("pool-{}", win.tag));
        std::fs::write(&path, &bytes)?;
        let file = std::fs::File::options()
            .read(true)
            .write(true)
            .open(&path)?;
        let pool = shm.create_pool(file.as_fd(), i32::try_from(bytes.len())?, &qh, ());
        let buffer = pool.create_buffer(0, w, h, w * 4, wl_shm::Format::Argb8888, &qh, ());
        pool.destroy();
        let _ = std::fs::remove_file(&path);
        win.surface.attach(Some(&buffer), 0, 0);
        win.surface.damage_buffer(0, 0, w, h);
        win.surface.commit();
        self.roundtrip()?;
        Ok(())
    }

    /// Acks the newest configure and commits a solid buffer at its size, like a
    /// well-behaved client.
    fn answer(&mut self, win: &Window, argb: u32) -> TestResult {
        let (serial, w, h) = self.latest_configure(win)?;
        check(w > 0 && h > 0, format!("configure without a size: {w}x{h}"))?;
        win.xdg.ack_configure(serial);
        self.draw(win, (w, h), argb)
    }

    /// Unmaps `win` the way `foot` does before it closes: a null buffer on the main
    /// surface, a commit, and a roundtrip. The toplevel still exists afterwards.
    fn unmap(&mut self, win: &Window) -> TestResult {
        win.surface.attach(None, 0, 0);
        win.surface.commit();
        self.roundtrip()
    }

    /// `true` if the layout that frames are drawn from (the DRM base frame draws a window
    /// card for each entry) still lists window `app_id`.
    fn presented_lists(&self, app_id: &str) -> Result<bool, Box<dyn std::error::Error>> {
        Ok(self
            .server()?
            .state()
            .presented_wm_state()
            .windows
            .iter()
            .any(|w| w.app_id == app_id))
    }

    fn close(&mut self, win: &Window) -> TestResult {
        win.toplevel.destroy();
        win.xdg.destroy();
        win.surface.destroy();
        self.roundtrip()
    }

    /// Two tiled windows, `left` (red) and `right` (blue), both answered and drawn.
    fn two_tiled(&mut self) -> Result<(Window, Window), Box<dyn std::error::Error>> {
        let left = self.open("left")?;
        self.answer(&left, RED)?;
        let right = self.open("right")?;
        self.answer(&right, BLUE)?;
        // The left window answers its shrink; the opening transaction then commits.
        self.answer(&left, RED)?;
        check(!self.pending()?, "setup transaction still pending")?;
        let fb = self.frame()?;
        expect_fill(&fb, self.geometry("left")?, RED, "setup left")?;
        expect_fill(&fb, self.geometry("right")?, BLUE, "setup right")?;
        Ok((left, right))
    }
}

/// (a) Closing a tiled window never shows backdrop where it or its neighbour were.
#[test]
fn closed_window_keeps_its_tile_until_the_neighbour_answers() -> TestResult {
    let mut scene = Scene::start("close")?;
    let (left, right) = scene.two_tiled()?;
    let left_old = scene.geometry("left")?;
    let right_old = scene.geometry("right")?;
    scene.close(&right)?;

    let left_new = scene.geometry("left")?;
    check(
        left_new.width > left_old.width,
        format!("the left window should grow: {left_old:?} -> {left_new:?}"),
    )?;
    check(
        scene.pending()?,
        "closing a tiled window must start a transaction",
    )?;
    let fb = scene.frame()?;
    expect_fill(&fb, left_old, RED, "pending: left keeps its old tile")?;
    expect_fill(
        &fb,
        right_old,
        BLUE,
        "pending: the closed window's last frame",
    )?;

    // A new frame at the old size (the client is still busy): still the saved frame.
    let (_, old_w, old_h) = scene
        .client
        .configures
        .get(&left.tag)
        .and_then(|list| list.iter().rev().nth(1).copied())
        .ok_or("left has no earlier configure")?;
    scene.draw(&left, (old_w, old_h), YELLOW)?;
    check(
        scene.pending()?,
        "an unacked commit must not end the transaction",
    )?;
    let fb = scene.frame()?;
    expect_fill(
        &fb,
        left_old,
        RED,
        "pending: the saved frame, not the new one",
    )?;
    expect_fill(
        &fb,
        right_old,
        BLUE,
        "pending: ghost after neighbour's commit",
    )?;

    // The real answer: the new layout in one frame, the ghost gone.
    scene.answer(&left, GREEN)?;
    check(!scene.pending()?, "the answer must commit the transaction")?;
    let fb = scene.frame()?;
    expect_fill(&fb, left_new, GREEN, "committed: left fills the output")?;
    expect_absent(&fb, BLUE, "committed: the closed window's snapshot")?;
    Ok(())
}

/// (a2) `foot` unmaps its window (null buffer + roundtrip) before destroying it. From the
/// unmap on, its tile shows its last frame (never backdrop or a window card) until the
/// neighbour answers.
#[test]
fn window_unmapped_before_close_keeps_its_tile() -> TestResult {
    let mut scene = Scene::start("unmap-close")?;
    let (left, right) = scene.two_tiled()?;
    let left_old = scene.geometry("left")?;
    let right_old = scene.geometry("right")?;

    scene.unmap(&right)?;
    check(
        !scene.presented_lists("right")?,
        "unmapped: the window must leave the drawn layout (no window card in the base frame)",
    )?;
    check(
        scene.pending()?,
        "unmapping a tiled window must start a transaction",
    )?;
    let fb = scene.frame()?;
    expect_fill(&fb, left_old, RED, "unmapped: left keeps its old tile")?;
    expect_fill(&fb, right_old, BLUE, "unmapped: the window's last frame")?;

    scene.close(&right)?;
    check(scene.pending()?, "the destroy must not end the transaction")?;
    let fb = scene.frame()?;
    expect_fill(&fb, left_old, RED, "destroyed: left keeps its old tile")?;
    expect_fill(
        &fb,
        right_old,
        BLUE,
        "destroyed: the closed window's last frame",
    )?;

    scene.answer(&left, GREEN)?;
    check(!scene.pending()?, "the answer must commit the transaction")?;
    let fb = scene.frame()?;
    expect_fill(
        &fb,
        scene.geometry("left")?,
        GREEN,
        "committed: left fills the output",
    )?;
    expect_absent(&fb, BLUE, "committed: the closed window's snapshot")?;
    Ok(())
}

/// A window that hides (null buffer) and shows again (a new initial commit, then a buffer)
/// leaves the tiled layout and comes back into it.
#[test]
fn hidden_window_maps_again_on_its_next_initial_commit() -> TestResult {
    let mut scene = Scene::start("unmap-remap")?;
    let (left, right) = scene.two_tiled()?;
    scene.unmap(&right)?;
    scene.answer(&left, GREEN)?;
    check(!scene.pending()?, "the hide transaction must commit")?;
    check(
        scene.geometry("right").is_err(),
        "a hidden window must not keep a tile",
    )?;

    // Show again: the initial commit (no buffer) maps it and gets a configure.
    right.surface.commit();
    scene.roundtrip()?;
    let right_new = scene.geometry("right")?;
    scene.answer(&right, YELLOW)?;
    scene.answer(&left, RED)?;
    check(!scene.pending()?, "the show transaction must commit")?;
    let fb = scene.frame()?;
    expect_fill(&fb, right_new, YELLOW, "shown again in its tile")?;
    expect_fill(&fb, scene.geometry("left")?, RED, "left shrank back")?;
    Ok(())
}

/// A null buffer before a window's first buffer unmaps nothing: the window keeps its tile
/// and its configure, and its first real frame shows in it.
#[test]
fn null_buffer_before_the_first_frame_keeps_the_window() -> TestResult {
    let mut scene = Scene::start("unmap-early")?;
    let only = scene.open("only")?;
    let tile = scene.geometry("only")?;
    scene.unmap(&only)?;
    check(
        scene.geometry("only")? == tile,
        "the window must keep its tile",
    )?;
    scene.answer(&only, RED)?;
    expect_fill(&scene.frame()?, tile, RED, "the first frame")?;
    Ok(())
}

/// (b) Opening a tiled window: the old layout stays until both answer, then the whole new
/// layout appears in a single frame.
#[test]
fn opened_window_and_neighbour_appear_together() -> TestResult {
    let mut scene = Scene::start("open")?;
    let first = scene.open("first")?;
    scene.answer(&first, RED)?;
    let full = scene.geometry("first")?;
    let fb = scene.frame()?;
    expect_fill(&fb, full, RED, "one window")?;

    let second = scene.open("second")?;
    let first_new = scene.geometry("first")?;
    let second_new = scene.geometry("second")?;
    check(
        scene.pending()?,
        "opening a tiled window must start a transaction",
    )?;
    expect_fill(&scene.frame()?, full, RED, "before any answer")?;

    scene.answer(&second, BLUE)?;
    check(scene.pending()?, "one answer of two must not commit")?;
    let fb = scene.frame()?;
    expect_fill(&fb, full, RED, "after the new window answered")?;
    expect_absent(&fb, BLUE, "the new window before the commit")?;

    scene.answer(&first, GREEN)?;
    check(!scene.pending()?, "the last answer must commit")?;
    let fb = scene.frame()?;
    expect_fill(&fb, first_new, GREEN, "committed: first in its new tile")?;
    expect_fill(&fb, second_new, BLUE, "committed: second in its tile")?;
    expect_absent(&fb, RED, "committed: the old frame")?;
    Ok(())
}

/// (c) A client that never answers cannot hold the layout: the timeout applies it.
#[test]
fn timeout_applies_the_layout_without_an_answer() -> TestResult {
    let mut scene = Scene::start("timeout")?;
    scene
        .server()?
        .set_layout_transaction_timeout(Duration::from_millis(1000));
    let stuck = scene.open("stuck")?;
    scene.answer(&stuck, RED)?;
    let stuck_old = scene.geometry("stuck")?;
    // The transaction starts when "fresh" opens, so its deadline is at least this + 1 s.
    let started = std::time::Instant::now();
    let fresh = scene.open("fresh")?;
    scene.answer(&fresh, BLUE)?;
    let pending = scene.pending()?;
    let frame = scene.frame()?;
    // Only meaningful if both were observed inside the window: a heavily loaded machine
    // can pass the deadline first, and the exact deadline is pinned by the pure unit test
    // `timeout_commits_without_answers_exactly_at_the_deadline`.
    if started.elapsed() < Duration::from_millis(1000) {
        check(pending, "waiting for the stuck window")?;
        expect_absent(&frame, BLUE, "before the timeout")?;
    }

    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while scene.pending()? && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    check(!scene.pending()?, "the timeout must end the transaction")?;
    let fb = scene.frame()?;
    expect_fill(&fb, scene.geometry("fresh")?, BLUE, "after the timeout")?;
    let stuck_new = scene.geometry("stuck")?;
    check(
        stuck_new.width < stuck_old.width,
        "the stuck window shrank in the core",
    )?;
    // Its old (larger) frame, clipped to its new tile.
    expect_fill(&fb, stuck_new, RED, "the stuck window's old frame, clipped")?;
    Ok(())
}

/// (d1) The session locks while a closed window's snapshot is held: nothing of it is ever
/// shown again, not even after unlocking.
#[test]
fn lock_during_a_transaction_drops_the_snapshot() -> TestResult {
    let mut scene = Scene::start("lock")?;
    let (_left, right) = scene.two_tiled()?;
    scene.close(&right)?;
    check(scene.pending()?, "transaction pending before the lock")?;

    let qh = scene.queue.handle();
    let lock = scene
        .client
        .lock_manager
        .clone()
        .ok_or("no ext_session_lock_manager_v1")?
        .lock(&qh, ());
    scene.roundtrip()?;
    check(scene.client.locked, "lock not confirmed")?;
    check(
        !scene.pending()?,
        "the lock must end the transaction at once",
    )?;
    let fb = scene.frame()?;
    expect_absent(&fb, BLUE, "locked: the closed window's snapshot")?;
    expect_absent(&fb, RED, "locked: window content")?;

    lock.unlock_and_destroy();
    scene.roundtrip()?;
    check(
        !scene.server()?.state().is_session_locked(),
        "unlock failed",
    )?;
    expect_absent(&scene.frame()?, BLUE, "unlocked: the dropped snapshot")?;
    Ok(())
}

/// (d2) Privacy Blackout starting during a transaction ends it and drops the snapshot.
#[test]
fn blackout_during_a_transaction_drops_the_snapshot() -> TestResult {
    let mut scene = Scene::start("blackout")?;
    let (_left, right) = scene.two_tiled()?;
    scene.close(&right)?;
    check(scene.pending()?, "transaction pending before blackout")?;
    let outcome = scene
        .server()?
        .simulate_key(KeyModifiers::SUPER_SHIFT, KeySymbol::Letter('p'))?;
    check(outcome.is_some(), "the blackout chord did nothing")?;
    scene.roundtrip()?;
    check(
        scene.server()?.state().core.privacy_gate().is_active(),
        "blackout not active",
    )?;
    check(
        !scene.pending()?,
        "blackout must end the transaction at once",
    )?;
    expect_absent(
        &scene.frame()?,
        BLUE,
        "blackout: the closed window's snapshot",
    )?;
    Ok(())
}

/// Floating windows never start a transaction: a floating window that opens and resizes
/// leaves the tiled layout and its frames alone.
#[test]
fn floating_note_never_starts_a_transaction() -> TestResult {
    let mut scene = Scene::start("float")?;
    let tiled = scene.open("tiled")?;
    scene.answer(&tiled, RED)?;
    let tile = scene.geometry("tiled")?;
    // The default rules float `trellis-note`.
    let note = scene.open("trellis-note")?;
    check(!scene.pending()?, "a floating window started a transaction")?;
    scene.answer(&note, BLUE)?;
    check(
        !scene.pending()?,
        "a floating window's frame started a transaction",
    )?;
    let note_rect = scene.geometry("trellis-note")?;
    let fb = scene.frame()?;
    expect_fill(&fb, note_rect, BLUE, "the note shows at once")?;
    check(scene.geometry("tiled")? == tile, "the tiled window moved")?;
    scene.close(&note)?;
    check(
        !scene.pending()?,
        "closing a floating window started a transaction",
    )?;
    expect_absent(&scene.frame()?, BLUE, "the closed note")?;
    Ok(())
}
