//! End-to-end screen capture against an isolated headless compositor (Rule #7).
//!
//! A real `wayland-client` maps a floating `wl_shm` window with a known per-pixel pattern on
//! the normal socket. Captures go through the trusted capture socket with the real
//! `trellis-shot` library, and every pixel is compared exactly. The tests also show that:
//! - capture is refused during Privacy Blackout and while the session is locked (even when
//!   the lock does not start a blackout), and works again afterwards;
//! - clients on the normal socket cannot see the capture globals, and binding one by its
//!   name is a protocol error;
//! - protocol misuse (`no_buffer`, `duplicate_frame`, wrong buffer size) gets the errors and
//!   failures the protocol defines, and a running session is stopped by a blackout;
//! - backend-rendered images (the `--drm` GPU path's contract) are checked before they reach
//!   the client, and `Xrgb8888` buffers get opaque pixels and a real presentation time;
//! - subsurfaces, `buffer_scale`, the live theme, placeholders and title updates behave as
//!   documented.

use std::io::Write as _;
use std::os::fd::AsFd as _;
use std::os::unix::fs::PermissionsExt as _;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use smithay::utils::{Clock, Monotonic};
use trellis_comp::capture::CapturedImage;
use trellis_comp::wayland_headless::{CaptureObjectCounts, CaptureRenderError};
use trellis_comp::{
    CaptureRendering, CaptureTarget, HeadlessWaylandServer, KeyModifiers, KeySymbol, NewWindowSpec,
    WindowKind,
};
use trellis_proto::TrellisConfig;
use trellis_shot::{CaptureOptions, ShotError, Target};
use wayland_client::protocol::{
    wl_buffer, wl_compositor, wl_output, wl_pointer, wl_registry, wl_seat, wl_shm, wl_shm_pool,
    wl_subcompositor, wl_subsurface, wl_surface,
};
use wayland_client::{Connection, Dispatch, EventQueue, QueueHandle, WEnum, event_created_child};
use wayland_protocols::ext::foreign_toplevel_list::v1::client::{
    ext_foreign_toplevel_handle_v1::{self, ExtForeignToplevelHandleV1},
    ext_foreign_toplevel_list_v1::{self, ExtForeignToplevelListV1},
};
use wayland_protocols::ext::image_capture_source::v1::client::{
    ext_foreign_toplevel_image_capture_source_manager_v1::ExtForeignToplevelImageCaptureSourceManagerV1,
    ext_image_capture_source_v1::ExtImageCaptureSourceV1,
    ext_output_image_capture_source_manager_v1::ExtOutputImageCaptureSourceManagerV1,
};
use wayland_protocols::ext::image_copy_capture::v1::client::{
    ext_image_copy_capture_cursor_session_v1::ExtImageCopyCaptureCursorSessionV1,
    ext_image_copy_capture_frame_v1::{self, ExtImageCopyCaptureFrameV1, FailureReason},
    ext_image_copy_capture_manager_v1::{self, ExtImageCopyCaptureManagerV1},
    ext_image_copy_capture_session_v1::{self, ExtImageCopyCaptureSessionV1},
};
use wayland_protocols::ext::session_lock::v1::client::{
    ext_session_lock_manager_v1::ExtSessionLockManagerV1,
    ext_session_lock_v1::{self, ExtSessionLockV1},
};
use wayland_protocols::xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base};

type TestResult = Result<(), Box<dyn std::error::Error>>;
type Shared = Arc<Mutex<HeadlessWaylandServer>>;

/// Interface names of every capture-related global.
const CAPTURE_GLOBALS: [&str; 4] = [
    "ext_image_copy_capture_manager_v1",
    "ext_output_image_capture_source_manager_v1",
    "ext_foreign_toplevel_image_capture_source_manager_v1",
    "ext_foreign_toplevel_list_v1",
];

const WIN_W: i32 = 300;
const WIN_H: i32 = 200;

/// The known pattern: every pixel of the 300x200 window differs from its neighbours.
fn pattern(x: u32, y: u32) -> [u8; 4] {
    let byte = |v: u32| u8::try_from(v & 0xff).unwrap_or(0);
    [byte(x), byte(y), byte(x ^ (y << 1)), 255]
}

// ---------------------------------------------------------------------------------------
// Test client (window owner, locker, and raw capture client)
// ---------------------------------------------------------------------------------------

/// What a capture session has told the client.
#[derive(Default)]
struct SessionSeen {
    size: Option<(u32, u32)>,
    done: bool,
    stopped: bool,
}

#[derive(Default)]
struct Client {
    globals: Vec<(u32, String)>,
    compositor: Option<wl_compositor::WlCompositor>,
    subcompositor: Option<wl_subcompositor::WlSubcompositor>,
    shm: Option<wl_shm::WlShm>,
    wm_base: Option<xdg_wm_base::XdgWmBase>,
    output: Option<wl_output::WlOutput>,
    seat: Option<wl_seat::WlSeat>,
    list: Option<ExtForeignToplevelListV1>,
    list_finished: bool,
    lock_manager: Option<ExtSessionLockManagerV1>,
    copy_manager: Option<ExtImageCopyCaptureManagerV1>,
    output_sources: Option<ExtOutputImageCaptureSourceManagerV1>,
    toplevel_sources: Option<ExtForeignToplevelImageCaptureSourceManagerV1>,
    locked: bool,
    /// Events of the last capture session.
    session: SessionSeen,
    /// `Ok(())` after `ready`, `Err(reason)` after `failed`.
    frame_outcome: Option<Result<(), WEnum<FailureReason>>>,
    /// The last `presentation_time` as (`tv_sec_hi`, `tv_sec_lo`, `tv_nsec`).
    presented: Option<(u32, u32, u32)>,
    /// Window-list events received: (`title`, `app_id`, `done`).
    handle_events: (u32, u32, u32),
    /// Open window-list handles: (handle, identifier, title).
    toplevels: Vec<(ExtForeignToplevelHandleV1, String, String)>,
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
                "wl_subcompositor" => state.subcompositor = Some(registry.bind(name, 1, qh, ())),
                "wl_shm" => state.shm = Some(registry.bind(name, 1, qh, ())),
                "xdg_wm_base" => state.wm_base = Some(registry.bind(name, 2, qh, ())),
                "wl_output" => state.output = Some(registry.bind(name, 4, qh, ())),
                "wl_seat" => state.seat = Some(registry.bind(name, 1, qh, ())),
                "ext_session_lock_manager_v1" => {
                    state.lock_manager = Some(registry.bind(name, 1, qh, ()));
                }
                "ext_image_copy_capture_manager_v1" => {
                    state.copy_manager = Some(registry.bind(name, 1, qh, ()));
                }
                "ext_output_image_capture_source_manager_v1" => {
                    state.output_sources = Some(registry.bind(name, 1, qh, ()));
                }
                "ext_foreign_toplevel_image_capture_source_manager_v1" => {
                    state.toplevel_sources = Some(registry.bind(name, 1, qh, ()));
                }
                "ext_foreign_toplevel_list_v1" => {
                    state.list = Some(registry.bind(name, 1, qh, ()));
                }
                _ => {}
            }
            state.globals.push((name, interface));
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
    wl_subcompositor::WlSubcompositor,
    wl_subsurface::WlSubsurface,
    wl_surface::WlSurface,
    wl_shm::WlShm,
    wl_shm_pool::WlShmPool,
    wl_buffer::WlBuffer,
    wl_output::WlOutput,
    wl_seat::WlSeat,
    wl_pointer::WlPointer,
    ExtImageCopyCaptureCursorSessionV1,
    xdg_toplevel::XdgToplevel,
    ExtSessionLockManagerV1,
    ExtImageCopyCaptureManagerV1,
    ExtOutputImageCaptureSourceManagerV1,
    ExtForeignToplevelImageCaptureSourceManagerV1,
    ExtImageCaptureSourceV1,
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

impl Dispatch<ExtForeignToplevelListV1, ()> for Client {
    fn event(
        state: &mut Self,
        _: &ExtForeignToplevelListV1,
        event: ext_foreign_toplevel_list_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            ext_foreign_toplevel_list_v1::Event::Toplevel { toplevel } => {
                state
                    .toplevels
                    .push((toplevel, String::new(), String::new()));
            }
            ext_foreign_toplevel_list_v1::Event::Finished => state.list_finished = true,
            _ => {}
        }
    }

    event_created_child!(Client, ExtForeignToplevelListV1, [
        ext_foreign_toplevel_list_v1::EVT_TOPLEVEL_OPCODE => (ExtForeignToplevelHandleV1, ()),
    ]);
}

impl Dispatch<ExtForeignToplevelHandleV1, ()> for Client {
    fn event(
        state: &mut Self,
        handle: &ExtForeignToplevelHandleV1,
        event: ext_foreign_toplevel_handle_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let entry = state.toplevels.iter_mut().find(|(h, _, _)| h == handle);
        match (event, entry) {
            (ext_foreign_toplevel_handle_v1::Event::Identifier { identifier }, Some(e)) => {
                e.1 = identifier;
            }
            (ext_foreign_toplevel_handle_v1::Event::Title { title }, Some(e)) => {
                e.2 = title;
                state.handle_events.0 += 1;
            }
            (ext_foreign_toplevel_handle_v1::Event::AppId { .. }, _) => {
                state.handle_events.1 += 1;
            }
            (ext_foreign_toplevel_handle_v1::Event::Done, _) => state.handle_events.2 += 1,
            (ext_foreign_toplevel_handle_v1::Event::Closed, _) => {
                state.toplevels.retain(|(h, _, _)| h != handle);
                handle.destroy();
            }
            _ => {}
        }
    }
}

impl Dispatch<ExtSessionLockV1, ()> for Client {
    fn event(
        state: &mut Self,
        _: &ExtSessionLockV1,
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

impl Dispatch<ExtImageCopyCaptureSessionV1, ()> for Client {
    fn event(
        state: &mut Self,
        _: &ExtImageCopyCaptureSessionV1,
        event: ext_image_copy_capture_session_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            ext_image_copy_capture_session_v1::Event::BufferSize { width, height } => {
                state.session.size = Some((width, height));
            }
            ext_image_copy_capture_session_v1::Event::Done => state.session.done = true,
            ext_image_copy_capture_session_v1::Event::Stopped => state.session.stopped = true,
            _ => {}
        }
    }
}

impl Dispatch<ExtImageCopyCaptureFrameV1, ()> for Client {
    fn event(
        state: &mut Self,
        _: &ExtImageCopyCaptureFrameV1,
        event: ext_image_copy_capture_frame_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            ext_image_copy_capture_frame_v1::Event::Ready => state.frame_outcome = Some(Ok(())),
            ext_image_copy_capture_frame_v1::Event::PresentationTime {
                tv_sec_hi,
                tv_sec_lo,
                tv_nsec,
            } => state.presented = Some((tv_sec_hi, tv_sec_lo, tv_nsec)),
            ext_image_copy_capture_frame_v1::Event::Failed { reason } => {
                state.frame_outcome = Some(Err(reason));
            }
            _ => {}
        }
    }
}

type Conn = (Connection, EventQueue<Client>, Client);

fn connect(socket: &Path) -> Result<Conn, Box<dyn std::error::Error>> {
    let conn = Connection::from_socket(UnixStream::connect(socket)?)?;
    let mut queue = conn.new_event_queue();
    let mut client = Client::default();
    let _registry = conn.display().get_registry(&queue.handle(), ());
    queue.roundtrip(&mut client)?;
    Ok((conn, queue, client))
}

/// A `wl_shm` buffer filled by `pixel(x, y) -> [r, g, b, a]`, in ARGB8888.
fn pattern_buffer(
    shm: &wl_shm::WlShm,
    qh: &QueueHandle<Client>,
    dir: &Path,
    size: (i32, i32),
    pixel: impl Fn(u32, u32) -> [u8; 4],
) -> Result<wl_buffer::WlBuffer, Box<dyn std::error::Error>> {
    Ok(shm_buffer(shm, qh, dir, size, wl_shm::Format::Argb8888, pixel)?.0)
}

/// A `wl_shm` buffer in `format` filled by `pixel(x, y) -> [r, g, b, a]`, and its backing
/// file, so the test can read back what the compositor wrote.
fn shm_buffer(
    shm: &wl_shm::WlShm,
    qh: &QueueHandle<Client>,
    dir: &Path,
    (width, height): (i32, i32),
    format: wl_shm::Format,
    pixel: impl Fn(u32, u32) -> [u8; 4],
) -> Result<(wl_buffer::WlBuffer, std::fs::File), Box<dyn std::error::Error>> {
    let path = dir.join(format!("buf-{width}x{height}-{}", unique()));
    let mut file = std::fs::File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(true)
        .open(&path)?;
    let mut bytes = Vec::new();
    for y in 0..u32::try_from(height)? {
        for x in 0..u32::try_from(width)? {
            let [r, g, b, a] = pixel(x, y);
            bytes.extend_from_slice(&[b, g, r, a]);
        }
    }
    file.write_all(&bytes)?;
    file.flush()?;
    let pool = shm.create_pool(file.as_fd(), width * height * 4, qh, ());
    let buffer = pool.create_buffer(0, width, height, width * 4, format, qh, ());
    pool.destroy();
    let _ = std::fs::remove_file(&path);
    Ok((buffer, file))
}

/// The bytes the compositor wrote into a buffer from [`shm_buffer`].
fn read_back(file: &mut std::fs::File) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    use std::io::{Read as _, Seek as _};
    file.rewind()?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// Maps a floating window (`app_id` matches the `^capture-` float rule) showing [`pattern`].
fn map_pattern_window(conn: &mut Conn, dir: &Path, app_id: &str) -> Result<Mapped, BoxError> {
    map_window(conn, dir, app_id, (WIN_W, WIN_H), 1)
}

type BoxError = Box<dyn std::error::Error>;
/// A mapped test window: its surface and toplevel.
type Mapped = (wl_surface::WlSurface, xdg_toplevel::XdgToplevel);

/// Maps a floating window with a `size` buffer of [`pattern`] at `buffer_scale`.
fn map_window(
    conn: &mut Conn,
    dir: &Path,
    app_id: &str,
    size: (i32, i32),
    buffer_scale: i32,
) -> Result<Mapped, BoxError> {
    let (_, queue, client) = conn;
    let qh = queue.handle();
    let compositor = client.compositor.clone().ok_or("no wl_compositor")?;
    let shm = client.shm.clone().ok_or("no wl_shm")?;
    let wm_base = client.wm_base.clone().ok_or("no xdg_wm_base")?;
    let surface = compositor.create_surface(&qh, ());
    let xdg = wm_base.get_xdg_surface(&surface, &qh, ());
    let toplevel = xdg.get_toplevel(&qh, ());
    toplevel.set_app_id(app_id.to_owned());
    surface.commit();
    queue.roundtrip(client)?;
    let buffer = pattern_buffer(&shm, &qh, dir, size, pattern)?;
    surface.set_buffer_scale(buffer_scale);
    surface.attach(Some(&buffer), 0, 0);
    surface.commit();
    queue.roundtrip(client)?;
    Ok((surface, toplevel))
}

// ---------------------------------------------------------------------------------------
// Server harness
// ---------------------------------------------------------------------------------------

fn unique() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos())
}

struct Harness {
    dir: PathBuf,
    srv: Shared,
    socket: PathBuf,
    capture_socket: PathBuf,
    stop: Arc<AtomicBool>,
    pump: Option<std::thread::JoinHandle<()>>,
}

impl Harness {
    fn start(
        label: &str,
        config: TrellisConfig,
        scale: u32,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        // Short names: Unix socket paths are limited to 108 bytes, and `TMPDIR` may be long
        // (for example under `cargo mutants`).
        let dir = std::env::temp_dir().join(format!(
            "twc-{label}-{}-{}",
            std::process::id(),
            unique() % 1_000_000_000
        ));
        std::fs::create_dir_all(&dir)?;
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
        let mut config = config;
        // These checks compare whole pixels right after a change.
        config.theme.animations = false;
        // The minute can change between two pictures.
        "12:00".clone_into(&mut config.bar.clock_format);
        config.theme.corner_radius_px = 0;
        config.rules.push(trellis_proto::config::WindowRuleConfig {
            name: "float-capture-probes".to_owned(),
            app_id_regex: Some("^capture-".to_owned()),
            floating: Some(true),
            ..trellis_proto::config::WindowRuleConfig::default()
        });
        let mut server = HeadlessWaylandServer::bind_in_dir_scaled(
            &dir,
            "wayland-tc-0",
            config,
            1280 * scale,
            800 * scale,
            scale,
        )?;
        let capture_socket = server.enable_capture_socket()?;
        let socket = server.socket_path().to_path_buf();
        let srv = Arc::new(Mutex::new(server));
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
        Ok(Self {
            dir,
            srv,
            socket,
            capture_socket,
            stop,
            pump: Some(pump),
        })
    }

    fn window(
        &self,
        app_id: &str,
    ) -> Result<trellis_proto::WindowSummary, Box<dyn std::error::Error>> {
        let s = self.srv.lock().map_err(|_| "server mutex poisoned")?;
        let found = s
            .wm_state()
            .windows
            .into_iter()
            .find(|w| w.app_id == app_id);
        drop(s);
        Ok(found.ok_or("window not mapped")?)
    }

    fn shoot(&self, target: &Target) -> Result<trellis_shot::Image, ShotError> {
        let options = CaptureOptions {
            paint_cursor: false,
            timeout: Duration::from_secs(5),
        };
        trellis_shot::capture(&self.capture_socket, target, options)
    }

    fn toggle_blackout(&self) -> TestResult {
        let mut s = self.srv.lock().map_err(|_| "server mutex poisoned")?;
        let _ = s.simulate_key(KeyModifiers::SUPER_SHIFT, KeySymbol::Letter('p'))?;
        drop(s);
        Ok(())
    }

    /// Runs `f` on the locked server.
    fn with_server<T>(
        &self,
        f: impl FnOnce(&mut HeadlessWaylandServer) -> T,
    ) -> Result<T, BoxError> {
        let mut s = self.srv.lock().map_err(|_| "server mutex poisoned")?;
        let out = f(&mut s);
        drop(s);
        Ok(out)
    }

    fn blackout_active(&self) -> Result<bool, Box<dyn std::error::Error>> {
        let s = self.srv.lock().map_err(|_| "server mutex poisoned")?;
        Ok(s.state().core.privacy_gate().is_active())
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(pump) = self.pump.take() {
            let _ = pump.join();
        }
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// Default `theme.border_px`.
const BORDER: u32 = 2;

/// Size of the client's part of `win`.
const fn content_size(win: &trellis_proto::WindowSummary) -> (u32, u32) {
    (
        win.geometry.width - BORDER * 2,
        win.geometry.height - BORDER * 2,
    )
}

/// Asserts that `image` is exactly the [`pattern`] window, each source pixel shown as a
/// `scale` x `scale` block starting at `(ox, oy)`.
fn assert_pattern_at(image: &trellis_shot::Image, (ox, oy): (u32, u32), scale: u32) -> TestResult {
    for y in 0..u32::try_from(WIN_H)? {
        for x in 0..u32::try_from(WIN_W)? {
            for (dx, dy) in [
                (0, 0),
                (scale - 1, 0),
                (0, scale - 1),
                (scale - 1, scale - 1),
            ] {
                let (px, py) = (ox + x * scale + dx, oy + y * scale + dy);
                let got = image.pixel(px, py);
                if got != Some(pattern(x, y)) {
                    return Err(format!(
                        "pixel ({px}, {py}) from source ({x}, {y}) is {got:?}, expected {:?}",
                        pattern(x, y)
                    )
                    .into());
                }
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------------------

#[test]
fn trusted_tool_captures_a_window_and_the_output_pixel_exact() -> TestResult {
    let h = Harness::start("exact", TrellisConfig::default(), 1)?;
    let mut owner = connect(&h.socket)?;
    map_pattern_window(&mut owner, &h.dir, "capture-probe")?;
    let win = h.window("capture-probe")?;
    assert!(win.floating, "the probe must float");
    let (win_w, win_h) = content_size(&win);
    assert!(
        win_w > 300 && win_h > 200,
        "floating windows open larger than the buffer"
    );

    // A window capture is the window without its border: the client's 300x200 buffer at its
    // top-left corner, and transparent pixels where the window shows nothing.
    let shot = h.shoot(&Target::Window(win.id))?;
    assert_eq!((shot.width, shot.height), (win_w, win_h));
    assert_pattern_at(&shot, (0, 0), 1)?;
    assert_eq!(shot.pixel(300, 0), Some([0, 0, 0, 0]));
    assert_eq!(shot.pixel(0, 200), Some([0, 0, 0, 0]));
    assert_eq!(shot.pixel(win_w - 1, win_h - 1), Some([0, 0, 0, 0]));

    // The whole output, by name and by default: every pixel of the window is on screen,
    // inside the border.
    for target in [
        Target::Output(Some("HEADLESS-0".into())),
        Target::Output(None),
    ] {
        let screen = h.shoot(&target)?;
        assert_eq!((screen.width, screen.height), (1280, 800));
        let origin = (
            u32::try_from(win.geometry.x)? + BORDER,
            u32::try_from(win.geometry.y)? + BORDER,
        );
        assert_pattern_at(&screen, origin, 1)?;
    }

    // A PNG of the capture decodes back to the same pixels.
    let mut png = Vec::new();
    trellis_shot::write_png(&shot, &mut png)?;
    let mut reader = png::Decoder::new(std::io::Cursor::new(png)).read_info()?;
    let mut decoded = vec![0; reader.output_buffer_size().ok_or("png size")?];
    let info = reader.next_frame(&mut decoded)?;
    assert_eq!(
        decoded.get(..info.buffer_size()),
        Some(shot.rgba.as_slice())
    );

    // Unknown targets are reported, not guessed.
    assert!(matches!(
        h.shoot(&Target::Window(win.id + 1000)),
        Err(ShotError::NoSuchWindow(id)) if id == win.id + 1000
    ));
    assert!(matches!(
        h.shoot(&Target::Output(Some("DP-9".into()))),
        Err(ShotError::NoSuchOutput(name)) if name == "DP-9"
    ));
    drop(owner);
    Ok(())
}

/// Where two pictures of one size differ: left, top, right, bottom, how many pixels, and the first
/// one of each.
fn differing(a: &trellis_shot::Image, b: &trellis_shot::Image) -> Option<String> {
    let width = usize::try_from(a.width).ok()?.max(1);
    let pairs = a
        .rgba
        .as_chunks::<4>()
        .0
        .iter()
        .zip(b.rgba.as_chunks::<4>().0);
    let places: Vec<_> = pairs
        .enumerate()
        .filter(|(_, (a, b))| a != b)
        .map(|(n, colors)| (n % width, n / width, colors))
        .collect();
    let xs = || places.iter().map(|(x, _, _)| *x);
    let ys = || places.iter().map(|(_, y, _)| *y);
    Some(format!(
        "x {}..={}, y {}..={}, {} pixels, {:?}",
        xs().min()?,
        xs().max()?,
        ys().min()?,
        ys().max()?,
        places.len(),
        places.first()?
    ))
}

/// While the desktop is shown (`Super+Ctrl+D`) a screenshot of the output is what is on the
/// screen, so without the windows, and a window can still be captured by itself, as one on
/// another tag can. Afterwards both are as before.
#[test]
fn an_output_capture_shows_the_desktop_and_a_window_capture_the_window() -> TestResult {
    let h = Harness::start("desktop", TrellisConfig::default(), 1)?;
    let empty = h.shoot(&Target::Output(None))?;
    let mut owner = connect(&h.socket)?;
    map_pattern_window(&mut owner, &h.dir, "capture-probe")?;
    let win = h.window("capture-probe")?;
    let origin = (
        u32::try_from(win.geometry.x)? + BORDER,
        u32::try_from(win.geometry.y)? + BORDER,
    );
    let before = h.shoot(&Target::Output(None))?;
    assert_pattern_at(&before, origin, 1)?;
    let press = || {
        h.with_server(|s| -> TestResult {
            let _ = s.simulate_key(KeyModifiers::SUPER_CTRL, KeySymbol::Letter('d'))?;
            // The keys go up again: the next press is a new one.
            for code in [32, 29, 125] {
                s.inject_evdev_key(code, false)?;
            }
            Ok(())
        })?
    };

    press()?;
    assert!(h.with_server(|s| s.state().shown_desktop().hides_windows())?);
    let screen = h.shoot(&Target::Output(None))?;
    assert_eq!((screen.width, screen.height), (1280, 800));
    assert_eq!(
        differing(&screen, &empty),
        None,
        "something of a window out of view is in the screenshot; the window was at {:?}",
        win.geometry
    );
    let shot = h.shoot(&Target::Window(win.id))?;
    assert_eq!((shot.width, shot.height), content_size(&win));
    assert_pattern_at(&shot, (0, 0), 1)?;

    press()?;
    let after = h.shoot(&Target::Output(None))?;
    assert!(after.rgba == before.rgba, "the screenshot is not as before");
    drop(owner);
    Ok(())
}

#[test]
fn hidpi_window_capture_is_in_physical_pixels() -> TestResult {
    let h = Harness::start("hidpi", TrellisConfig::default(), 2)?;
    let mut owner = connect(&h.socket)?;
    map_pattern_window(&mut owner, &h.dir, "capture-hidpi")?;
    let win = h.window("capture-hidpi")?;
    let shot = h.shoot(&Target::Window(win.id))?;
    // A scale-1 buffer on a scale-2 output: every logical pixel is a 2x2 physical block.
    assert_eq!(
        (shot.width, shot.height),
        (content_size(&win).0 * 2, content_size(&win).1 * 2)
    );
    assert_pattern_at(&shot, (0, 0), 2)?;
    assert_eq!(shot.pixel(600, 0), Some([0, 0, 0, 0]));
    drop(owner);
    Ok(())
}

/// Whoever takes the picture: a password manager is black in it, and cannot be taken by itself.
#[test]
fn private_windows_are_black_in_every_picture() -> TestResult {
    let mut config = TrellisConfig::default();
    config.privacy.private_windows = vec!["capture-diary".to_owned()];
    let h = Harness::start("private", config, 1)?;
    for app_id in ["capture-diary", "org.keepassxc.KeePassXC"] {
        let mut owner = connect(&h.socket)?;
        map_pattern_window(&mut owner, &h.dir, app_id)?;
        let win = h.window(app_id)?;
        assert!(h.shoot(&Target::Window(win.id)).is_err(), "{app_id}");
        let screen = h.shoot(&Target::Output(None))?;
        let left = u32::try_from(win.geometry.x)? + BORDER;
        let top = u32::try_from(win.geometry.y)? + BORDER;
        for (x, y) in [(0, 0), (1, 1), (150, 100), (299, 199)] {
            let pixel = screen.pixel(left + x, top + y);
            assert_eq!(pixel, Some([0, 0, 0, 255]), "{app_id} at {x},{y}");
        }
    }
    Ok(())
}

#[test]
fn capture_is_refused_during_privacy_blackout_and_works_again_after() -> TestResult {
    let h = Harness::start("blackout", TrellisConfig::default(), 1)?;
    let mut owner = connect(&h.socket)?;
    map_pattern_window(&mut owner, &h.dir, "capture-private")?;
    let win = h.window("capture-private")?;
    assert!(h.shoot(&Target::Window(win.id)).is_ok());

    h.toggle_blackout()?;
    assert!(h.blackout_active()?);
    assert!(matches!(
        h.shoot(&Target::Window(win.id)),
        Err(ShotError::Refused)
    ));
    assert!(matches!(
        h.shoot(&Target::Output(None)),
        Err(ShotError::Refused)
    ));

    h.toggle_blackout()?;
    assert!(!h.blackout_active()?);
    let shot = h.shoot(&Target::Window(win.id))?;
    assert_pattern_at(&shot, (0, 0), 1)?;
    drop(owner);
    Ok(())
}

#[test]
fn capture_is_refused_while_locked_even_without_a_lock_blackout() -> TestResult {
    let mut config = TrellisConfig::default();
    config.privacy.blackout_on_screen_lock = false;
    let h = Harness::start("lock", config, 1)?;
    let mut owner = connect(&h.socket)?;
    map_pattern_window(&mut owner, &h.dir, "capture-locked")?;
    let win = h.window("capture-locked")?;
    assert!(h.shoot(&Target::Window(win.id)).is_ok());

    let (_conn, mut queue, mut locker) = connect(&h.socket)?;
    let manager = locker
        .lock_manager
        .clone()
        .ok_or("no session lock manager")?;
    let lock = manager.lock(&queue.handle(), ());
    queue.roundtrip(&mut locker)?;
    assert!(locker.locked, "the compositor must confirm the lock");
    assert!(
        !h.blackout_active()?,
        "this lock must not start a blackout, so the lock check alone is tested"
    );
    assert!(matches!(
        h.shoot(&Target::Window(win.id)),
        Err(ShotError::Refused)
    ));
    assert!(matches!(
        h.shoot(&Target::Output(None)),
        Err(ShotError::Refused)
    ));

    lock.unlock_and_destroy();
    queue.roundtrip(&mut locker)?;
    let shot = h.shoot(&Target::Window(win.id))?;
    assert_pattern_at(&shot, (0, 0), 1)?;
    drop(owner);
    Ok(())
}

#[test]
fn untrusted_clients_cannot_see_or_bind_the_capture_globals() -> TestResult {
    let h = Harness::start("untrusted", TrellisConfig::default(), 1)?;

    // The capture socket is private to the user and not named like a Wayland display.
    let mode = std::fs::metadata(&h.capture_socket)?.permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
    let name = h
        .capture_socket
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or("socket name")?;
    assert_eq!(name, "trellis-capture-wayland-tc-0");

    let (_tconn, _tqueue, trusted) = connect(&h.capture_socket)?;
    for interface in CAPTURE_GLOBALS {
        assert!(
            trusted.globals.iter().any(|(_, i)| i == interface),
            "trusted client must see {interface}"
        );
    }
    let (_uconn, _uqueue, untrusted) = connect(&h.socket)?;
    assert!(untrusted.globals.iter().any(|(_, i)| i == "wl_compositor"));
    for interface in CAPTURE_GLOBALS {
        assert!(
            !untrusted.globals.iter().any(|(_, i)| i == interface),
            "normal client must not see {interface}"
        );
    }
    assert!(untrusted.copy_manager.is_none());

    // Guessing the global's name from the trusted registry does not help: binding a global
    // the client cannot see is a protocol error that ends its connection.
    let (name, _) = trusted
        .globals
        .iter()
        .find(|(_, i)| i == "ext_image_copy_capture_manager_v1")
        .ok_or("trusted name")?
        .clone();
    let (conn, mut queue, mut rogue) = connect(&h.socket)?;
    let registry = conn.display().get_registry(&queue.handle(), ());
    let _stolen: ExtImageCopyCaptureManagerV1 = registry.bind(name, 1, &queue.handle(), ());
    assert!(
        queue.roundtrip(&mut rogue).is_err(),
        "binding a hidden capture global must end the connection"
    );
    assert!(
        queue.roundtrip(&mut rogue).is_err(),
        "the connection stays dead"
    );
    // The honest client on the same socket is unaffected.
    let (_c, mut q, mut fine) = connect(&h.socket)?;
    q.roundtrip(&mut fine)?;
    Ok(())
}

/// A raw trusted capture client with an output session already advertising constraints.
fn raw_output_session(
    h: &Harness,
) -> Result<(Conn, ExtImageCopyCaptureSessionV1), Box<dyn std::error::Error>> {
    let mut raw = connect(&h.capture_socket)?;
    let (_, queue, client) = &mut raw;
    let qh = queue.handle();
    let manager = client.copy_manager.clone().ok_or("capture manager")?;
    let sources = client.output_sources.clone().ok_or("output sources")?;
    let output = client.output.clone().ok_or("output")?;
    let source = sources.create_source(&output, &qh, ());
    let session = manager.create_session(
        &source,
        ext_image_copy_capture_manager_v1::Options::empty(),
        &qh,
        (),
    );
    queue.roundtrip(client)?;
    Ok((raw, session))
}

#[test]
fn protocol_misuse_gets_the_defined_errors_and_failures() -> TestResult {
    let h = Harness::start("misuse", TrellisConfig::default(), 1)?;

    // Constraints: the output size, then done.
    let ((first_conn, mut queue, mut client), session) = raw_output_session(&h)?;
    assert_eq!(client.session.size, Some((1280, 800)));
    assert!(client.session.done && !client.session.stopped);

    // A buffer of the wrong size fails with buffer_constraints (not a protocol error).
    let shm = client.shm.clone().ok_or("shm")?;
    let qh = queue.handle();
    let small = pattern_buffer(&shm, &qh, &h.dir, (10, 10), |_, _| [1, 2, 3, 255])?;
    let frame = session.create_frame(&qh, ());
    frame.attach_buffer(&small);
    frame.damage_buffer(0, 0, 10, 10);
    frame.capture();
    queue.roundtrip(&mut client)?;
    assert_eq!(
        client.frame_outcome,
        Some(Err(WEnum::Value(FailureReason::BufferConstraints)))
    );

    // A second frame while the first still exists is duplicate_frame.
    let _second = session.create_frame(&qh, ());
    assert!(queue.roundtrip(&mut client).is_err());
    let err = first_conn
        .protocol_error()
        .ok_or("expected a protocol error")?;
    assert_eq!(
        (err.object_interface.as_str(), err.code),
        ("ext_image_copy_capture_session_v1", 1),
        "duplicate_frame"
    );

    // capture without attach_buffer is no_buffer.
    let ((conn, mut queue, mut client), session) = raw_output_session(&h)?;
    let frame = session.create_frame(&queue.handle(), ());
    frame.capture();
    assert!(queue.roundtrip(&mut client).is_err());
    let err = conn.protocol_error().ok_or("expected a protocol error")?;
    assert_eq!(
        (err.object_interface.as_str(), err.code),
        ("ext_image_copy_capture_frame_v1", 1),
        "no_buffer"
    );
    Ok(())
}

#[test]
fn a_running_session_is_stopped_when_blackout_starts() -> TestResult {
    let h = Harness::start("stop", TrellisConfig::default(), 1)?;
    let ((_c, mut queue, mut client), session) = raw_output_session(&h)?;
    assert!(client.session.done && !client.session.stopped);

    h.toggle_blackout()?;
    // Give the compositor a pump to enforce the policy, then read the events.
    std::thread::sleep(Duration::from_millis(30));
    queue.roundtrip(&mut client)?;
    assert!(
        client.session.stopped,
        "blackout must stop running sessions"
    );

    // A frame on the stopped session fails with `stopped`, and no pixels are written.
    let shm = client.shm.clone().ok_or("shm")?;
    let qh = queue.handle();
    let buffer = pattern_buffer(&shm, &qh, &h.dir, (1280, 800), |_, _| [9, 9, 9, 255])?;
    let frame = session.create_frame(&qh, ());
    frame.attach_buffer(&buffer);
    frame.damage_buffer(0, 0, 1280, 800);
    frame.capture();
    queue.roundtrip(&mut client)?;
    assert_eq!(
        client.frame_outcome,
        Some(Err(WEnum::Value(FailureReason::Stopped)))
    );
    Ok(())
}

#[test]
fn the_window_list_names_windows_by_id_and_empties_during_blackout() -> TestResult {
    let h = Harness::start("list", TrellisConfig::default(), 1)?;
    let mut owner = connect(&h.socket)?;
    map_pattern_window(&mut owner, &h.dir, "capture-listed")?;
    let win = h.window("capture-listed")?;

    let (_conn, mut queue, mut lister) = connect(&h.capture_socket)?;
    queue.roundtrip(&mut lister)?;
    let ids: Vec<u64> = lister
        .toplevels
        .iter()
        .filter_map(|(_, ident, _)| trellis_proto::capture::parse_toplevel_identifier(ident))
        .map(|(id, _)| id)
        .collect();
    assert_eq!(
        ids,
        vec![win.id],
        "one handle, identified by the compositor window id"
    );

    // Blackout closes every handle: titles are as private as pixels.
    h.toggle_blackout()?;
    std::thread::sleep(Duration::from_millis(30));
    queue.roundtrip(&mut lister)?;
    assert!(
        lister.toplevels.is_empty(),
        "no window may be listed during blackout"
    );

    // Afterwards the window comes back with a fresh handle.
    h.toggle_blackout()?;
    std::thread::sleep(Duration::from_millis(30));
    queue.roundtrip(&mut lister)?;
    assert_eq!(lister.toplevels.len(), 1);
    drop(owner);
    Ok(())
}

/// Somebody who shares a window and looks at another tab of its group goes on sharing it.
#[test]
fn a_window_behind_a_tab_stays_listed_and_can_be_captured() -> TestResult {
    let h = Harness::start("tabs", TrellisConfig::default(), 1)?;
    let mut owner = connect(&h.socket)?;
    map_pattern_window(&mut owner, &h.dir, "shared")?;
    let shared = h.window("shared")?.id;
    let (_conn, mut queue, mut lister) = connect(&h.capture_socket)?;
    queue.roundtrip(&mut lister)?;
    let names = |lister: &Client| -> Vec<String> {
        let all = lister.toplevels.iter();
        all.map(|(_, ident, _)| ident.clone()).collect()
    };
    let before = names(&lister);
    assert_eq!(before.len(), 1);

    let grouped = h.with_server(|s| s.state_mut().core.toggle_group())?;
    assert!(grouped, "no group");
    let mut other = connect(&h.socket)?;
    map_pattern_window(&mut other, &h.dir, "other")?;
    assert!(h.with_server(|s| s.state().core.is_behind_tab(shared))?);
    std::thread::sleep(Duration::from_millis(30));
    queue.roundtrip(&mut lister)?;
    let after = names(&lister);
    assert_eq!(after.len(), 2);
    assert!(before.iter().all(|one| after.contains(one)), "{after:?}");
    assert_pattern_at(&h.shoot(&Target::Window(shared))?, (0, 0), 1)
}

/// A raw trusted capture client with a `paint_cursors` session on window `window_id`.
fn raw_window_session(
    h: &Harness,
    window_id: u64,
) -> Result<(Conn, ExtImageCopyCaptureSessionV1), BoxError> {
    let mut raw = connect(&h.capture_socket)?;
    let (_, queue, client) = &mut raw;
    queue.roundtrip(client)?;
    let qh = queue.handle();
    let handle = client
        .toplevels
        .iter()
        .find(|(_, ident, _)| {
            trellis_proto::capture::parse_toplevel_identifier(ident).map(|(id, _)| id)
                == Some(window_id)
        })
        .map(|(h, _, _)| h.clone())
        .ok_or("window not listed")?;
    let manager = client.copy_manager.clone().ok_or("capture manager")?;
    let sources = client.toplevel_sources.clone().ok_or("toplevel sources")?;
    let source = sources.create_source(&handle, &qh, ());
    let session = manager.create_session(
        &source,
        ext_image_copy_capture_manager_v1::Options::PaintCursors,
        &qh,
        (),
    );
    queue.roundtrip(client)?;
    Ok((raw, session))
}

/// What one backend-rendered capture produced for the client.
struct BackendOutcome {
    outcome: Option<Result<(), WEnum<FailureReason>>>,
    target: CaptureTarget,
    paint_cursors: bool,
}

/// Captures one frame into `buffer` with the server in [`CaptureRendering::Backend`] mode,
/// then plays the backend: completes the job with `rendered` and reports what the client got.
fn backend_capture(
    h: &Harness,
    conn: &mut Conn,
    session: &ExtImageCopyCaptureSessionV1,
    buffer: &wl_buffer::WlBuffer,
    rendered: Result<CapturedImage, CaptureRenderError>,
) -> Result<BackendOutcome, BoxError> {
    let (_, queue, client) = conn;
    let qh = queue.handle();
    client.frame_outcome = None;
    let frame = session.create_frame(&qh, ());
    frame.attach_buffer(buffer);
    frame.damage_buffer(0, 0, i32::MAX, i32::MAX);
    frame.capture();
    queue.roundtrip(client)?;
    assert_eq!(
        client.frame_outcome, None,
        "backend mode must wait for the backend"
    );
    let jobs = h.with_server(|s| s.state_mut().take_pending_captures())?;
    let [job] = jobs.as_slice() else {
        return Err(format!("expected one pending capture, got {}", jobs.len()).into());
    };
    h.with_server(|s| {
        s.state_mut().complete_capture(job, rendered);
        s.flush_clients()
    })??;
    queue.roundtrip(client)?;
    let result = BackendOutcome {
        outcome: client.frame_outcome.take(),
        target: job.target(),
        paint_cursors: job.paint_cursors(),
    };
    frame.destroy();
    Ok(result)
}

#[test]
fn backend_rendered_images_are_checked_before_they_reach_the_client() -> TestResult {
    let h = Harness::start("backend", TrellisConfig::default(), 1)?;
    h.with_server(|s| s.set_capture_rendering(CaptureRendering::Backend))?;
    let mut owner = connect(&h.socket)?;
    map_pattern_window(&mut owner, &h.dir, "capture-backend")?;
    let win = h.window("capture-backend")?;
    let (gw, gh) = content_size(&win);
    let (mut conn, session) = raw_window_session(&h, win.id)?;
    assert_eq!(conn.2.session.size, Some((gw, gh)));
    let shm = conn.2.shm.clone().ok_or("shm")?;
    let qh = conn.1.handle();
    let size = (i32::try_from(gw)?, i32::try_from(gh)?);
    let (buffer, mut file) =
        shm_buffer(&shm, &qh, &h.dir, size, wl_shm::Format::Xrgb8888, |_, _| {
            [7, 7, 7, 7]
        })?;
    let solid = |rgba: [u8; 4]| -> Result<CapturedImage, BoxError> {
        let count = usize::try_from(gw)?.saturating_mul(usize::try_from(gh)?);
        Ok(CapturedImage::new(gw, gh, rgba.repeat(count)).ok_or("image")?)
    };

    // An image of the wrong size never reaches the client.
    let got = backend_capture(&h, &mut conn, &session, &buffer, Ok(solid([1, 2, 3, 4])?))?;
    assert_eq!(got.target, CaptureTarget::Window(win.id));
    assert!(got.paint_cursors, "the session asked for cursors");
    let wrong = CapturedImage::new(1, 1, vec![1, 2, 3, 4]).ok_or("image")?;
    let got = backend_capture(&h, &mut conn, &session, &buffer, Ok(wrong))?;
    assert_eq!(got.outcome, Some(Err(WEnum::Value(FailureReason::Unknown))));
    assert_eq!(
        read_back(&mut file)?.get(..4),
        Some([3, 2, 1, 0xff].as_slice())
    );

    // Render errors map to the protocol's reasons.
    let gone = backend_capture(
        &h,
        &mut conn,
        &session,
        &buffer,
        Err(CaptureRenderError::SourceGone),
    )?;
    assert_eq!(
        gone.outcome,
        Some(Err(WEnum::Value(FailureReason::Stopped)))
    );
    let gpu = backend_capture(
        &h,
        &mut conn,
        &session,
        &buffer,
        Err(CaptureRenderError::NeedsGpu),
    )?;
    assert_eq!(gpu.outcome, Some(Err(WEnum::Value(FailureReason::Unknown))));

    // A good image: Xrgb8888 pixels are B, G, R and an opaque X byte, with a real timestamp.
    let got = backend_capture(
        &h,
        &mut conn,
        &session,
        &buffer,
        Ok(solid([10, 20, 30, 0x80])?),
    )?;
    assert_eq!(got.outcome, Some(Ok(())));
    let bytes = read_back(&mut file)?;
    assert_eq!(bytes.len(), usize::try_from(gw * gh * 4)?);
    assert!(
        bytes
            .as_chunks::<4>()
            .0
            .iter()
            .all(|px| *px == [30, 20, 10, 0xff])
    );
    let now: Duration = Clock::<Monotonic>::new().now().into();
    let (hi, lo, nsec) = conn.2.presented.ok_or("no presentation_time")?;
    assert_eq!(hi, 0);
    assert!(
        u64::from(lo).abs_diff(now.as_secs()) <= 2,
        "{lo} vs {}",
        now.as_secs()
    );
    assert!(nsec < 1_000_000_000);

    // A session without the paint_cursors option says so.
    let (mut out_conn, out_session) = raw_output_session(&h)?;
    let out_shm = out_conn.2.shm.clone().ok_or("shm")?;
    let out_buffer = pattern_buffer(
        &out_shm,
        &out_conn.1.handle(),
        &h.dir,
        (1280, 800),
        |_, _| [0; 4],
    )?;
    let got = backend_capture(
        &h,
        &mut out_conn,
        &out_session,
        &out_buffer,
        Err(CaptureRenderError::NeedsGpu),
    )?;
    assert_eq!(got.target, CaptureTarget::Output);
    assert!(!got.paint_cursors);
    drop(owner);
    Ok(())
}

/// Waits until the compositor's capture object counts satisfy `done`.
fn wait_for_counts(
    h: &Harness,
    done: impl Fn(&CaptureObjectCounts) -> bool,
) -> Result<CaptureObjectCounts, BoxError> {
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    loop {
        let counts = h.with_server(|s| s.state().capture_object_counts())?;
        if done(&counts) || std::time::Instant::now() > deadline {
            return Ok(counts);
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn capture_objects_are_freed_on_destroy_stop_and_disconnect() -> TestResult {
    let h = Harness::start("freed", TrellisConfig::default(), 1)?;
    h.with_server(|s| s.set_capture_rendering(CaptureRendering::Backend))?;
    let mut owner = connect(&h.socket)?;
    map_pattern_window(&mut owner, &h.dir, "capture-freed")?;

    // Two sessions, each with a frame waiting for the backend.
    let ((conn, mut queue, mut client), first) = raw_output_session(&h)?;
    let second = {
        let manager = client.copy_manager.clone().ok_or("manager")?;
        let sources = client.output_sources.clone().ok_or("sources")?;
        let output = client.output.clone().ok_or("output")?;
        let source = sources.create_source(&output, &queue.handle(), ());
        manager.create_session(
            &source,
            ext_image_copy_capture_manager_v1::Options::empty(),
            &queue.handle(),
            (),
        )
    };
    let shm = client.shm.clone().ok_or("shm")?;
    let qh = queue.handle();
    let buffer = pattern_buffer(&shm, &qh, &h.dir, (1280, 800), |_, _| [0; 4])?;
    let frames: Vec<_> = [&first, &second]
        .into_iter()
        .map(|session| {
            let frame = session.create_frame(&qh, ());
            frame.attach_buffer(&buffer);
            frame.capture();
            frame
        })
        .collect();
    queue.roundtrip(&mut client)?;
    let counts = h.with_server(|s| s.state().capture_object_counts())?;
    assert_eq!((counts.sessions, counts.frames, counts.pending), (2, 2, 2));
    assert_eq!(
        (counts.lists, counts.handles),
        (1, 1),
        "the raw client lists one window"
    );

    // Destroying a frame forgets it, and only it.
    let [frame_one, frame_two] = frames.as_slice() else {
        return Err("two frames".into());
    };
    frame_one.destroy();
    queue.roundtrip(&mut client)?;
    let counts = h.with_server(|s| s.state().capture_object_counts())?;
    assert_eq!((counts.frames, counts.pending), (1, 1));
    // The capture still waiting is the other frame's.
    let jobs = h.with_server(|s| s.state_mut().take_pending_captures())?;
    assert_eq!(
        jobs.len(),
        1,
        "the surviving frame's capture is still pending"
    );
    frame_two.destroy();
    queue.roundtrip(&mut client)?;
    let counts = h.with_server(|s| s.state().capture_object_counts())?;
    assert_eq!((counts.frames, counts.pending), (0, 0));
    drop(jobs);
    // The session may now make a new frame (no duplicate_frame from a stale entry).
    let _again = first.create_frame(&qh, ());
    queue.roundtrip(&mut client)?;

    // `stop` ends one list: it gets `finished` and no new windows; other lists still do.
    let (lconn, mut lqueue, mut lister) = connect(&h.capture_socket)?;
    lqueue.roundtrip(&mut lister)?;
    lister.list.clone().ok_or("list")?.stop();
    lqueue.roundtrip(&mut lister)?;
    assert!(lister.list_finished);
    let counts = h.with_server(|s| s.state().capture_object_counts())?;
    assert_eq!((counts.lists, counts.handles), (1, 2));
    map_pattern_window(&mut owner, &h.dir, "capture-freed-2")?;
    std::thread::sleep(Duration::from_millis(30));
    lqueue.roundtrip(&mut lister)?;
    queue.roundtrip(&mut client)?;
    assert_eq!(
        lister.toplevels.len(),
        1,
        "a stopped list gets no new windows"
    );
    assert_eq!(client.toplevels.len(), 2, "the other list does");

    // Disconnecting frees what that client owned, and nothing of the other client's.
    drop((lconn, lqueue, lister));
    let counts = wait_for_counts(&h, |c| c.handles == 2)?;
    assert_eq!((counts.sessions, counts.lists, counts.handles), (2, 1, 2));
    drop((conn, queue, client));
    let none = CaptureObjectCounts::default();
    let counts = wait_for_counts(&h, |c| *c == none)?;
    assert_eq!(counts, none);
    drop(owner);
    Ok(())
}

#[test]
fn pointer_cursor_sessions_are_stopped_because_unsupported() -> TestResult {
    let h = Harness::start("cursor", TrellisConfig::default(), 1)?;
    let (_conn, mut queue, mut client) = connect(&h.capture_socket)?;
    let qh = queue.handle();
    let manager = client.copy_manager.clone().ok_or("manager")?;
    let sources = client.output_sources.clone().ok_or("sources")?;
    let output = client.output.clone().ok_or("output")?;
    let pointer = client.seat.clone().ok_or("seat")?.get_pointer(&qh, ());
    let source = sources.create_source(&output, &qh, ());
    let cursor = manager.create_pointer_cursor_session(&source, &pointer, &qh, ());
    let _session = cursor.get_capture_session(&qh, ());
    queue.roundtrip(&mut client)?;
    assert!(client.session.stopped);
    assert_eq!(
        client.session.size, None,
        "no constraints for an unsupported session"
    );
    Ok(())
}

#[test]
fn bad_damage_and_double_capture_are_protocol_errors() -> TestResult {
    let h = Harness::start("damage", TrellisConfig::default(), 1)?;
    for (case, code) in [("damage", 2), ("twice", 3)] {
        let ((conn, mut queue, mut client), session) = raw_output_session(&h)?;
        let shm = client.shm.clone().ok_or("shm")?;
        let qh = queue.handle();
        let buffer = pattern_buffer(&shm, &qh, &h.dir, (1280, 800), |_, _| [0; 4])?;
        let frame = session.create_frame(&qh, ());
        frame.attach_buffer(&buffer);
        if case == "damage" {
            frame.damage_buffer(0, 0, -1, 10);
        } else {
            frame.capture();
            frame.capture();
        }
        assert!(queue.roundtrip(&mut client).is_err(), "{case}");
        let err = conn.protocol_error().ok_or("expected a protocol error")?;
        assert_eq!(
            (err.object_interface.as_str(), err.code),
            ("ext_image_copy_capture_frame_v1", code),
            "{case}"
        );
    }
    Ok(())
}

#[test]
fn nested_subsurfaces_are_captured_at_their_offsets() -> TestResult {
    let h = Harness::start("subsurf", TrellisConfig::default(), 1)?;
    let mut owner = connect(&h.socket)?;
    let (parent, _toplevel) = map_pattern_window(&mut owner, &h.dir, "capture-subsurf")?;
    let (_, queue, client) = &mut owner;
    let qh = queue.handle();
    let compositor = client.compositor.clone().ok_or("compositor")?;
    let subcompositor = client.subcompositor.clone().ok_or("subcompositor")?;
    let shm = client.shm.clone().ok_or("shm")?;
    // child: 16x8 red at (40, 30); grandchild: 4x2 blue at (10, 5) inside the child.
    let child = compositor.create_surface(&qh, ());
    let child_sub = subcompositor.get_subsurface(&child, &parent, &qh, ());
    child_sub.set_position(40, 30);
    let grandchild = compositor.create_surface(&qh, ());
    let grand_sub = subcompositor.get_subsurface(&grandchild, &child, &qh, ());
    grand_sub.set_position(10, 5);
    let red = pattern_buffer(&shm, &qh, &h.dir, (16, 8), |_, _| [200, 10, 20, 255])?;
    let blue = pattern_buffer(&shm, &qh, &h.dir, (4, 2), |_, _| [10, 20, 200, 255])?;
    grandchild.attach(Some(&blue), 0, 0);
    grandchild.commit();
    child.attach(Some(&red), 0, 0);
    child.commit();
    parent.commit();
    queue.roundtrip(client)?;
    std::thread::sleep(Duration::from_millis(30));

    let win = h.window("capture-subsurf")?;
    let shot = h.shoot(&Target::Window(win.id))?;
    let red_px = Some([200, 10, 20, 255]);
    let blue_px = Some([10, 20, 200, 255]);
    assert_eq!(shot.pixel(39, 30), Some(pattern(39, 30)));
    assert_eq!(shot.pixel(40, 30), red_px);
    assert_eq!(shot.pixel(55, 37), red_px);
    assert_eq!(shot.pixel(56, 37), Some(pattern(56, 37)));
    assert_eq!(shot.pixel(49, 35), red_px);
    assert_eq!(shot.pixel(50, 35), blue_px);
    assert_eq!(shot.pixel(53, 36), blue_px);
    assert_eq!(shot.pixel(54, 36), red_px);
    Ok(())
}

#[test]
fn a_scale_2_buffer_on_a_scale_2_output_is_captured_one_to_one() -> TestResult {
    let h = Harness::start("bufscale", TrellisConfig::default(), 2)?;
    let mut owner = connect(&h.socket)?;
    map_window(&mut owner, &h.dir, "capture-bufscale", (600, 400), 2)?;
    let win = h.window("capture-bufscale")?;
    let shot = h.shoot(&Target::Window(win.id))?;
    for y in 0..400 {
        for x in 0..600 {
            if shot.pixel(x, y) != Some(pattern(x, y)) {
                return Err(format!("pixel ({x}, {y}) is {:?}", shot.pixel(x, y)).into());
            }
        }
    }
    assert_eq!(shot.pixel(600, 0), Some([0, 0, 0, 0]));
    Ok(())
}

#[test]
fn output_captures_use_the_live_theme() -> TestResult {
    let mut config = TrellisConfig::default();
    config.theme.background = "#805020".to_owned();
    let theme = config.theme.clone();
    let h = Harness::start("theme", config, 1)?;
    let screen = h.shoot(&Target::Output(None))?;
    let backdrop = trellis_comp::look::backdrop::gradient(1280, 800, &theme);
    let expected = backdrop
        .get_pixel(1, 799)
        .map(|p| [p.r, p.g, p.b, p.a])
        .ok_or("pixel")?;
    assert_eq!(screen.pixel(1, 799), Some(expected));
    // #805020 keeps its hue: this really is the configured color, not the default green.
    assert!(expected[0] > expected[1] && expected[1] > expected[2]);
    Ok(())
}

#[test]
fn placeholder_windows_cannot_be_captured_or_listed() -> TestResult {
    let h = Harness::start("placeholder", TrellisConfig::default(), 1)?;
    h.with_server(|s| {
        s.state_mut().seed_starter_placeholders(vec![NewWindowSpec {
            app_id: "trellis-welcome".to_owned(),
            title: "Welcome".to_owned(),
            initial_size: (400, 300),
            kind: WindowKind::Normal,
            parent_terminal_id: None,
        }]);
    })?;
    let placeholder = h.window("trellis-welcome")?;
    assert!(matches!(
        h.shoot(&Target::Window(placeholder.id)),
        Err(ShotError::NoSuchWindow(id)) if id == placeholder.id
    ));
    let (_conn, mut queue, mut lister) = connect(&h.capture_socket)?;
    queue.roundtrip(&mut lister)?;
    assert!(
        lister.toplevels.is_empty(),
        "placeholders have no client to show"
    );
    Ok(())
}

#[test]
fn window_list_sends_each_title_and_app_id_change_once() -> TestResult {
    let h = Harness::start("rename", TrellisConfig::default(), 1)?;
    let mut owner = connect(&h.socket)?;
    let (surface, toplevel) = map_pattern_window(&mut owner, &h.dir, "capture-rename")?;
    let (_conn, mut queue, mut lister) = connect(&h.capture_socket)?;
    queue.roundtrip(&mut lister)?;
    assert_eq!(lister.toplevels.len(), 1);

    let settle = |queue: &mut EventQueue<Client>, lister: &mut Client| -> TestResult {
        for _ in 0..5 {
            std::thread::sleep(Duration::from_millis(15));
            queue.roundtrip(lister)?;
        }
        Ok(())
    };
    settle(&mut queue, &mut lister)?;
    let before = lister.handle_events;

    toplevel.set_title("Renamed".to_owned());
    surface.commit();
    owner.1.roundtrip(&mut owner.2)?;
    settle(&mut queue, &mut lister)?;
    let after_title = lister.handle_events;
    assert_eq!(
        lister.toplevels.first().map(|(_, _, t)| t.as_str()),
        Some("Renamed")
    );
    assert_eq!(
        (
            after_title.0 - before.0,
            after_title.1 - before.1,
            after_title.2 - before.2
        ),
        (1, 0, 1),
        "exactly one title and one done, nothing resent"
    );

    toplevel.set_app_id("capture-renamed".to_owned());
    surface.commit();
    owner.1.roundtrip(&mut owner.2)?;
    settle(&mut queue, &mut lister)?;
    let after_app = lister.handle_events;
    assert_eq!(
        (
            after_app.0 - after_title.0,
            after_app.1 - after_title.1,
            after_app.2 - after_title.2
        ),
        (0, 1, 1),
        "exactly one app_id and one done"
    );
    Ok(())
}
