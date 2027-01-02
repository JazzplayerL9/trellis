//! A real `wayland-client` whose windows are solid colours and answer configures only when
//! the test says so, against a headless server pumped on its own thread. Shared by the
//! layout-transaction and animation tests.

#![allow(
    dead_code,
    reason = "each test binary uses its own part of this harness"
)]
#![allow(missing_docs, reason = "test harness")]

use std::collections::HashMap;
use std::os::fd::AsFd as _;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use trellis_comp::HeadlessWaylandServer;
use trellis_comp::headless_render::Framebuffer;
use trellis_proto::config::RgbaColor;
use trellis_proto::{Rect, TrellisConfig};
use wayland_client::protocol::{
    wl_buffer, wl_compositor, wl_keyboard, wl_pointer, wl_region, wl_registry, wl_seat, wl_shm,
    wl_shm_pool, wl_surface,
};
use wayland_client::{Connection, Dispatch, EventQueue, QueueHandle, WEnum};
use wayland_protocols::ext::session_lock::v1::client::{
    ext_session_lock_manager_v1, ext_session_lock_v1,
};
use wayland_protocols::wp::cursor_shape::v1::client::{
    wp_cursor_shape_device_v1, wp_cursor_shape_manager_v1,
};
use wayland_protocols::wp::pointer_constraints::zv1::client::{
    zwp_confined_pointer_v1, zwp_locked_pointer_v1, zwp_pointer_constraints_v1,
};
use wayland_protocols::wp::pointer_gestures::zv1::client::{
    zwp_pointer_gesture_pinch_v1, zwp_pointer_gestures_v1,
};
use wayland_protocols::wp::relative_pointer::zv1::client::{
    zwp_relative_pointer_manager_v1, zwp_relative_pointer_v1,
};
use wayland_protocols::xdg::activation::v1::client::{xdg_activation_token_v1, xdg_activation_v1};
use wayland_protocols::xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base};
use wayland_protocols_wlr::layer_shell::v1::client::{zwlr_layer_shell_v1, zwlr_layer_surface_v1};

pub type TestResult = Result<(), Box<dyn std::error::Error>>;
pub type Shared = Arc<Mutex<HeadlessWaylandServer>>;

pub const OUT_W: u32 = 1280;
pub const OUT_H: u32 = 720;
/// Default `theme.border_px`: the client gets the window geometry without it.
pub const BORDER: u32 = 2;

pub const RED: u32 = 0xffc0_3030;
pub const BLUE: u32 = 0xff30_40c0;
pub const GREEN: u32 = 0xff30_b050;
pub const YELLOW: u32 = 0xffd0_c020;
/// The framebuffer starts as this colour; any of it inside a tile means missing content.
pub const SENTINEL: RgbaColor = RgbaColor {
    r: 255,
    g: 0,
    b: 255,
    a: 255,
};

/// Long enough that a transaction only ends when the test makes it (or locks, or blacks out).
pub const HOLD: Duration = Duration::from_secs(30);

#[derive(Default)]
pub struct Client {
    pub compositor: Option<wl_compositor::WlCompositor>,
    pub shm: Option<wl_shm::WlShm>,
    pub wm_base: Option<xdg_wm_base::XdgWmBase>,
    pub lock_manager: Option<ext_session_lock_manager_v1::ExtSessionLockManagerV1>,
    /// Size of the last `xdg_toplevel.configure` per window tag, until its `xdg_surface`
    /// configure arrives.
    pub pending_size: HashMap<u32, (i32, i32)>,
    /// Every complete configure per window tag: `(serial, width, height)`.
    pub configures: HashMap<u32, Vec<(u32, i32, i32)>>,
    /// `xdg_toplevel` states of the last configure per window tag, sorted.
    pub states: HashMap<u32, Vec<u32>>,
    pub layer_shell: Option<zwlr_layer_shell_v1::ZwlrLayerShellV1>,
    pub locked: bool,
    pub seat: Option<wl_seat::WlSeat>,
    pub pointer: Option<wl_pointer::WlPointer>,
    pub keyboard: Option<wl_keyboard::WlKeyboard>,
    /// The surface that has the keyboard.
    pub keyboard_on: Option<wl_surface::WlSurface>,
    /// Every key event: `(evdev code, pressed)`.
    pub keys: Vec<(u32, bool)>,
    pub activation: Option<xdg_activation_v1::XdgActivationV1>,
    pub cursor_shapes: Option<wp_cursor_shape_manager_v1::WpCursorShapeManagerV1>,
    /// Tokens from `xdg_activation_token_v1.done`.
    pub tokens: Vec<String>,
    pub constraints: Option<zwp_pointer_constraints_v1::ZwpPointerConstraintsV1>,
    pub relative: Option<zwp_relative_pointer_manager_v1::ZwpRelativePointerManagerV1>,
    /// `locked`, `unlocked`, `confined`, `unconfined`, as they came; repetitions left out,
    /// because Smithay tells a client that loses the pointer that it is `unlocked` in any case.
    pub held: Vec<&'static str>,
    pub gestures: Option<zwp_pointer_gestures_v1::ZwpPointerGesturesV1>,
    /// What came of a pinch, in order.
    pub pinches: Vec<String>,
    /// Every relative motion: `[x, y, x unaccelerated, y unaccelerated]`, and its time.
    pub motions: Vec<([f64; 4], u64)>,
    /// The serial of the last `wl_pointer.enter`.
    pub entered: Option<u32>,
    /// Every button event: `(serial, button, pressed)`.
    pub buttons: Vec<(u32, u32, bool)>,
    /// The surface the pointer is on and where on it.
    pub pointer_at: Option<(wl_surface::WlSurface, f64, f64)>,
    /// How many motions it was told of.
    pub pointer_moves: usize,
    /// Every scroll event as text, `|` ending a frame that had any.
    pub scrolls: Vec<String>,
    /// The windows it was asked to close, by tag.
    pub asked_to_close: Vec<u32>,
}

impl Dispatch<wl_pointer::WlPointer, ()> for Client {
    fn event(
        state: &mut Self,
        _: &wl_pointer::WlPointer,
        event: wl_pointer::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_pointer::Event::Enter {
                surface,
                surface_x,
                surface_y,
                serial,
            } => {
                state.entered = Some(serial);
                state.pointer_at = Some((surface, surface_x, surface_y));
            }
            wl_pointer::Event::Motion {
                surface_x,
                surface_y,
                ..
            } => {
                state.pointer_moves += 1;
                if let Some(at) = &mut state.pointer_at {
                    (at.1, at.2) = (surface_x, surface_y);
                }
            }
            wl_pointer::Event::Leave { .. } => state.pointer_at = None,
            wl_pointer::Event::Button {
                serial,
                button,
                state: how,
                ..
            } => {
                let pressed = how == WEnum::Value(wl_pointer::ButtonState::Pressed);
                state.buttons.push((serial, button, pressed));
            }
            wl_pointer::Event::AxisSource { axis_source } => {
                state.scrolls.push(format!("source {axis_source:?}"));
            }
            wl_pointer::Event::Axis { axis, value, .. } => {
                state.scrolls.push(format!("{axis:?} {value}"));
            }
            wl_pointer::Event::AxisValue120 { axis, value120 } => {
                state.scrolls.push(format!("{axis:?} step {value120}"));
            }
            wl_pointer::Event::AxisStop { axis, .. } => {
                state.scrolls.push(format!("{axis:?} stop"));
            }
            wl_pointer::Event::Frame if state.scrolls.last().is_some_and(|last| last != "|") => {
                state.scrolls.push("|".to_owned());
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_keyboard::WlKeyboard, ()> for Client {
    fn event(
        state: &mut Self,
        _: &wl_keyboard::WlKeyboard,
        event: wl_keyboard::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_keyboard::Event::Enter { surface, .. } => state.keyboard_on = Some(surface),
            wl_keyboard::Event::Leave { .. } => state.keyboard_on = None,
            wl_keyboard::Event::Key {
                key, state: how, ..
            } => {
                let pressed = how == WEnum::Value(wl_keyboard::KeyState::Pressed);
                state.keys.push((key, pressed));
            }
            _ => {}
        }
    }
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
                "wl_seat" => {
                    let seat: wl_seat::WlSeat = registry.bind(name, 8, qh, ());
                    state.pointer = Some(seat.get_pointer(qh, ()));
                    state.keyboard = Some(seat.get_keyboard(qh, ()));
                    state.seat = Some(seat);
                }
                "xdg_activation_v1" => state.activation = Some(registry.bind(name, 1, qh, ())),
                "wp_cursor_shape_manager_v1" => {
                    state.cursor_shapes = Some(registry.bind(name, 1, qh, ()));
                }
                "zwp_pointer_constraints_v1" => {
                    state.constraints = Some(registry.bind(name, 1, qh, ()));
                }
                "zwp_pointer_gestures_v1" => {
                    state.gestures = Some(registry.bind(name, 1, qh, ()));
                }
                "zwp_relative_pointer_manager_v1" => {
                    state.relative = Some(registry.bind(name, 1, qh, ()));
                }
                "xdg_wm_base" => state.wm_base = Some(registry.bind(name, 2, qh, ())),
                "zwlr_layer_shell_v1" => state.layer_shell = Some(registry.bind(name, 4, qh, ())),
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
    wl_region::WlRegion,
    xdg_activation_v1::XdgActivationV1,
    wp_cursor_shape_manager_v1::WpCursorShapeManagerV1,
    wp_cursor_shape_device_v1::WpCursorShapeDeviceV1,
    zwp_pointer_constraints_v1::ZwpPointerConstraintsV1,
    zwp_relative_pointer_manager_v1::ZwpRelativePointerManagerV1,
    zwp_pointer_gestures_v1::ZwpPointerGesturesV1,
    wl_seat::WlSeat,
    wl_surface::WlSurface,
    wl_shm::WlShm,
    wl_shm_pool::WlShmPool,
    wl_buffer::WlBuffer,
    ext_session_lock_manager_v1::ExtSessionLockManagerV1,
    zwlr_layer_shell_v1::ZwlrLayerShellV1,
);

impl Dispatch<xdg_activation_token_v1::XdgActivationTokenV1, ()> for Client {
    fn event(
        state: &mut Self,
        _: &xdg_activation_token_v1::XdgActivationTokenV1,
        event: xdg_activation_token_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_activation_token_v1::Event::Done { token } = event {
            state.tokens.push(token);
        }
    }
}

impl Dispatch<zwp_locked_pointer_v1::ZwpLockedPointerV1, ()> for Client {
    fn event(
        state: &mut Self,
        _: &zwp_locked_pointer_v1::ZwpLockedPointerV1,
        event: zwp_locked_pointer_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        state.hear_held(match event {
            zwp_locked_pointer_v1::Event::Locked => "locked",
            _ => "unlocked",
        });
    }
}

impl Dispatch<zwp_confined_pointer_v1::ZwpConfinedPointerV1, ()> for Client {
    fn event(
        state: &mut Self,
        _: &zwp_confined_pointer_v1::ZwpConfinedPointerV1,
        event: zwp_confined_pointer_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        state.hear_held(match event {
            zwp_confined_pointer_v1::Event::Confined => "confined",
            _ => "unconfined",
        });
    }
}

impl Dispatch<zwp_relative_pointer_v1::ZwpRelativePointerV1, ()> for Client {
    fn event(
        state: &mut Self,
        _: &zwp_relative_pointer_v1::ZwpRelativePointerV1,
        event: zwp_relative_pointer_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zwp_relative_pointer_v1::Event::RelativeMotion {
            utime_hi,
            utime_lo,
            dx,
            dy,
            dx_unaccel,
            dy_unaccel,
        } = event
        {
            let time = (u64::from(utime_hi) << 32) | u64::from(utime_lo);
            state.motions.push(([dx, dy, dx_unaccel, dy_unaccel], time));
        }
    }
}

impl Dispatch<zwp_pointer_gesture_pinch_v1::ZwpPointerGesturePinchV1, ()> for Client {
    fn event(
        state: &mut Self,
        _: &zwp_pointer_gesture_pinch_v1::ZwpPointerGesturePinchV1,
        event: zwp_pointer_gesture_pinch_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use zwp_pointer_gesture_pinch_v1::Event;
        state.pinches.push(match event {
            Event::Begin { fingers, .. } => format!("begin {fingers}"),
            Event::Update { scale, .. } => format!("scale {scale}"),
            Event::End { cancelled, .. } => format!("end {cancelled}"),
            _ => "?".to_owned(),
        });
    }
}

impl Dispatch<zwlr_layer_surface_v1::ZwlrLayerSurfaceV1, ()> for Client {
    fn event(
        _: &mut Self,
        layer: &zwlr_layer_surface_v1::ZwlrLayerSurfaceV1,
        event: zwlr_layer_surface_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zwlr_layer_surface_v1::Event::Configure { serial, .. } = event {
            layer.ack_configure(serial);
        }
    }
}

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
        if matches!(event, xdg_toplevel::Event::Close) {
            state.asked_to_close.push(*tag);
        }
        if let xdg_toplevel::Event::Configure {
            width,
            height,
            states,
        } = event
        {
            state.pending_size.insert(*tag, (width, height));
            let mut states: Vec<u32> = states
                .as_chunks::<4>()
                .0
                .iter()
                .map(|word| u32::from_ne_bytes(*word))
                .collect();
            states.sort_unstable();
            state.states.insert(*tag, states);
        }
    }
}

/// A solid-colour test window.
pub struct Window {
    pub tag: u32,
    pub surface: wl_surface::WlSurface,
    pub xdg: xdg_surface::XdgSurface,
    pub toplevel: xdg_toplevel::XdgToplevel,
}

impl Client {
    fn hear_held(&mut self, event: &'static str) {
        if self.held.last() != Some(&event) {
            self.held.push(event);
        }
    }
}

pub struct Scene {
    pub srv: Shared,
    pub stop: Arc<AtomicBool>,
    pub pump: Option<std::thread::JoinHandle<()>>,
    pub dir: PathBuf,
    pub conn: Connection,
    pub socket: PathBuf,
    pub queue: EventQueue<Client>,
    pub client: Client,
    pub next_tag: u32,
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

pub fn runtime_dir(name: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    std::env::temp_dir().join(format!(
        "trellis-wl-txn-{name}-{}-{nanos}",
        std::process::id()
    ))
}

pub const fn argb_to_rgba(argb: u32) -> RgbaColor {
    let [b, g, r, a] = argb.to_le_bytes();
    RgbaColor { r, g, b, a }
}

/// `true` if `cond`, else an error naming `what`.
pub fn check(cond: bool, what: impl Into<String>) -> TestResult {
    if cond {
        Ok(())
    } else {
        Err(what.into().into())
    }
}

/// `rect` without its border band.
pub fn inner(rect: Rect) -> Result<Rect, Box<dyn std::error::Error>> {
    let inset = i32::try_from(BORDER)?;
    Ok(Rect {
        x: rect.x + inset,
        y: rect.y + inset,
        width: rect.width.saturating_sub(BORDER * 2),
        height: rect.height.saturating_sub(BORDER * 2),
    })
}

/// A wrong pixel: `(x, y, what it was)`.
pub type FirstWrong = (i32, i32, Option<RgbaColor>);

/// Counts the pixels of `rect` that are not `argb`, and reports the first.
pub fn wrong_pixels(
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
pub fn expect_fill(fb: &Framebuffer, rect: Rect, argb: u32, when: &str) -> TestResult {
    let (wrong, first) = wrong_pixels(fb, inner(rect)?, argb)?;
    check(
        wrong == 0,
        format!("{when}: {wrong} pixels of {rect:?} are not {argb:#010x}; first {first:?}"),
    )
}

/// No pixel of the whole frame is `argb`.
/// That `now` is the picture `before`; or else the part of it that is not.
pub fn expect_same(now: &Framebuffer, before: &Framebuffer, when: &str) -> TestResult {
    let mut other: Option<[u32; 4]> = None;
    for y in 0..before.height() {
        for x in 0..before.width() {
            if now.get_pixel(x, y) != before.get_pixel(x, y) {
                let [x0, y0, x1, y1] = other.unwrap_or([x, y, x, y]);
                other = Some([x0.min(x), y0.min(y), x1.max(x), y1.max(y)]);
            }
        }
    }
    other.map_or(Ok(()), |place| {
        Err(format!("{when}: another picture at {place:?}").into())
    })
}

pub fn expect_absent(fb: &Framebuffer, argb: u32, when: &str) -> TestResult {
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

/// A connection of its own with the globals bound.
pub fn connect(
    socket: &std::path::Path,
) -> Result<(Connection, EventQueue<Client>, Client), Box<dyn std::error::Error>> {
    let conn = Connection::from_socket(UnixStream::connect(socket)?)?;
    let mut queue = conn.new_event_queue();
    let mut client = Client::default();
    let _registry = conn.display().get_registry(&queue.handle(), ());
    queue.roundtrip(&mut client)?;
    Ok((conn, queue, client))
}

impl Scene {
    pub fn start(name: &str, config: TrellisConfig) -> Result<Self, Box<dyn std::error::Error>> {
        let dir = runtime_dir(name);
        let mut server =
            HeadlessWaylandServer::bind_in_dir(&dir, "wayland-txn-test", config, OUT_W, OUT_H)?;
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
        let (conn, queue, client) = connect(&socket)?;
        Ok(Self {
            srv,
            stop,
            pump: Some(pump),
            dir,
            conn,
            socket,
            queue,
            client,
            next_tag: 1,
        })
    }

    pub fn server(&self) -> Result<std::sync::MutexGuard<'_, HeadlessWaylandServer>, String> {
        self.srv
            .lock()
            .map_err(|_| "server mutex poisoned".to_owned())
    }

    pub fn roundtrip(&mut self) -> TestResult {
        self.queue.roundtrip(&mut self.client)?;
        // One more pump so the server has ticked after the client's last request.
        self.queue.roundtrip(&mut self.client)?;
        Ok(())
    }

    pub fn pending(&self) -> Result<bool, Box<dyn std::error::Error>> {
        Ok(self.server()?.state().layout_transaction_pending())
    }

    pub fn frame(&self) -> Result<Framebuffer, Box<dyn std::error::Error>> {
        let mut fb = Framebuffer::new(OUT_W, OUT_H, SENTINEL);
        self.server()?.state().composite_shm_windows_only(&mut fb);
        Ok(fb)
    }

    /// The core's current geometry of window `app_id` (the truth, not what is on screen).
    pub fn geometry(&self, app_id: &str) -> Result<Rect, Box<dyn std::error::Error>> {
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
    pub fn open(&mut self, app_id: &str) -> Result<Window, Box<dyn std::error::Error>> {
        self.open_with(app_id, |_| ())
    }

    /// [`Self::open`] with requests made before the initial commit.
    pub fn open_with(
        &mut self,
        app_id: &str,
        before: impl FnOnce(&xdg_toplevel::XdgToplevel),
    ) -> Result<Window, Box<dyn std::error::Error>> {
        let qh = self.queue.handle();
        let tag = self.next_tag;
        self.next_tag += 1;
        let compositor = self.client.compositor.clone().ok_or("no wl_compositor")?;
        let wm_base = self.client.wm_base.clone().ok_or("no xdg_wm_base")?;
        let surface = compositor.create_surface(&qh, ());
        let xdg = wm_base.get_xdg_surface(&surface, &qh, tag);
        let toplevel = xdg.get_toplevel(&qh, tag);
        toplevel.set_app_id(app_id.to_owned());
        before(&toplevel);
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
    pub fn latest_configure(&self, win: &Window) -> Result<(u32, i32, i32), String> {
        self.client
            .configures
            .get(&win.tag)
            .and_then(|list| list.last().copied())
            .ok_or_else(|| format!("window {} has no configure", win.tag))
    }

    /// Commits a solid `argb` buffer of `size` (no ack).
    pub fn draw(&mut self, win: &Window, size: (i32, i32), argb: u32) -> TestResult {
        self.draw_with(win, size, |_, _| argb)
    }

    /// Commits a buffer of `size` whose pixel `(x, y)` is `argb(x, y)` (no ack).
    pub fn draw_with(
        &mut self,
        win: &Window,
        size: (i32, i32),
        argb: impl Fn(i32, i32) -> u32,
    ) -> TestResult {
        self.paint(&win.surface, size, argb)
    }

    /// Commits a solid `argb` buffer of `size` to any surface.
    pub fn fill(
        &mut self,
        surface: &wl_surface::WlSurface,
        size: (i32, i32),
        argb: u32,
    ) -> TestResult {
        self.paint(surface, size, |_, _| argb)
    }

    fn paint(
        &mut self,
        surface: &wl_surface::WlSurface,
        (w, h): (i32, i32),
        argb: impl Fn(i32, i32) -> u32,
    ) -> TestResult {
        let qh = self.queue.handle();
        let shm = self.client.shm.clone().ok_or("no wl_shm")?;
        let bytes: Vec<u8> = (0..h)
            .flat_map(|y| (0..w).map(move |x| (x, y)))
            .flat_map(|(x, y)| argb(x, y).to_le_bytes())
            .collect();
        let path = self.dir.join("pool");
        std::fs::write(&path, &bytes)?;
        let file = std::fs::File::options()
            .read(true)
            .write(true)
            .open(&path)?;
        let pool = shm.create_pool(file.as_fd(), i32::try_from(bytes.len())?, &qh, ());
        let buffer = pool.create_buffer(0, w, h, w * 4, wl_shm::Format::Argb8888, &qh, ());
        pool.destroy();
        let _ = std::fs::remove_file(&path);
        surface.attach(Some(&buffer), 0, 0);
        surface.damage_buffer(0, 0, w, h);
        surface.commit();
        self.roundtrip()?;
        Ok(())
    }

    /// Acks the newest configure and commits a solid buffer at its size, like a
    /// well-behaved client.
    pub fn answer(&mut self, win: &Window, argb: u32) -> TestResult {
        let (serial, w, h) = self.latest_configure(win)?;
        check(w > 0 && h > 0, format!("configure without a size: {w}x{h}"))?;
        win.xdg.ack_configure(serial);
        self.draw(win, (w, h), argb)
    }

    /// Unmaps `win` the way `foot` does before it closes: a null buffer on the main
    /// surface, a commit, and a roundtrip. The toplevel still exists afterwards.
    pub fn unmap(&mut self, win: &Window) -> TestResult {
        win.surface.attach(None, 0, 0);
        win.surface.commit();
        self.roundtrip()
    }

    /// `true` if the layout that frames are drawn from (the DRM base frame draws a window
    /// card for each entry) still lists window `app_id`.
    pub fn presented_lists(&self, app_id: &str) -> Result<bool, Box<dyn std::error::Error>> {
        Ok(self
            .server()?
            .state()
            .presented_wm_state()
            .windows
            .iter()
            .any(|w| w.app_id == app_id))
    }

    pub fn close(&mut self, win: &Window) -> TestResult {
        win.toplevel.destroy();
        win.xdg.destroy();
        win.surface.destroy();
        self.roundtrip()
    }

    /// Two tiled windows, `left` (red) and `right` (blue), both answered and drawn.
    pub fn two_tiled_plain(&mut self) -> Result<(Window, Window), Box<dyn std::error::Error>> {
        let left = self.open("left")?;
        self.answer(&left, RED)?;
        let right = self.open("right")?;
        self.answer(&right, BLUE)?;
        // The left window answers its shrink; the opening transaction then commits.
        self.answer(&left, RED)?;
        check(!self.pending()?, "setup transaction still pending")?;
        Ok((left, right))
    }

    /// [`Self::two_tiled_plain`], checked pixel by pixel (square corners, no animations).
    pub fn two_tiled(&mut self) -> Result<(Window, Window), Box<dyn std::error::Error>> {
        let (left, right) = self.two_tiled_plain()?;
        let fb = self.frame()?;
        expect_fill(&fb, self.geometry("left")?, RED, "setup left")?;
        expect_fill(&fb, self.geometry("right")?, BLUE, "setup right")?;
        Ok((left, right))
    }
}
