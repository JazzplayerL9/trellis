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
//!   failures the protocol defines, and a running session is stopped by a blackout.

use std::io::Write as _;
use std::os::fd::AsFd as _;
use std::os::unix::fs::PermissionsExt as _;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use trellis_comp::{HeadlessWaylandServer, KeyModifiers, KeySymbol};
use trellis_proto::TrellisConfig;
use trellis_shot::{CaptureOptions, ShotError, Target};
use wayland_client::protocol::{
    wl_buffer, wl_compositor, wl_output, wl_registry, wl_shm, wl_shm_pool, wl_surface,
};
use wayland_client::{Connection, Dispatch, EventQueue, QueueHandle, WEnum, event_created_child};
use wayland_protocols::ext::foreign_toplevel_list::v1::client::{
    ext_foreign_toplevel_handle_v1::{self, ExtForeignToplevelHandleV1},
    ext_foreign_toplevel_list_v1::{self, ExtForeignToplevelListV1},
};
use wayland_protocols::ext::image_capture_source::v1::client::{
    ext_image_capture_source_v1::ExtImageCaptureSourceV1,
    ext_output_image_capture_source_manager_v1::ExtOutputImageCaptureSourceManagerV1,
};
use wayland_protocols::ext::image_copy_capture::v1::client::{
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

#[derive(Default)]
struct Client {
    globals: Vec<(u32, String)>,
    compositor: Option<wl_compositor::WlCompositor>,
    shm: Option<wl_shm::WlShm>,
    wm_base: Option<xdg_wm_base::XdgWmBase>,
    output: Option<wl_output::WlOutput>,
    lock_manager: Option<ExtSessionLockManagerV1>,
    copy_manager: Option<ExtImageCopyCaptureManagerV1>,
    output_sources: Option<ExtOutputImageCaptureSourceManagerV1>,
    locked: bool,
    session_size: Option<(u32, u32)>,
    session_done: bool,
    session_stopped: bool,
    /// `Ok(())` after `ready`, `Err(reason)` after `failed`.
    frame_outcome: Option<Result<(), WEnum<FailureReason>>>,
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
                "wl_shm" => state.shm = Some(registry.bind(name, 1, qh, ())),
                "xdg_wm_base" => state.wm_base = Some(registry.bind(name, 2, qh, ())),
                "wl_output" => state.output = Some(registry.bind(name, 4, qh, ())),
                "ext_session_lock_manager_v1" => {
                    state.lock_manager = Some(registry.bind(name, 1, qh, ()));
                }
                "ext_image_copy_capture_manager_v1" => {
                    state.copy_manager = Some(registry.bind(name, 1, qh, ()));
                }
                "ext_output_image_capture_source_manager_v1" => {
                    state.output_sources = Some(registry.bind(name, 1, qh, ()));
                }
                "ext_foreign_toplevel_list_v1" => {
                    let _list: ExtForeignToplevelListV1 = registry.bind(name, 1, qh, ());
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
    wl_surface::WlSurface,
    wl_shm::WlShm,
    wl_shm_pool::WlShmPool,
    wl_buffer::WlBuffer,
    wl_output::WlOutput,
    xdg_toplevel::XdgToplevel,
    ExtSessionLockManagerV1,
    ExtImageCopyCaptureManagerV1,
    ExtOutputImageCaptureSourceManagerV1,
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
        if let ext_foreign_toplevel_list_v1::Event::Toplevel { toplevel } = event {
            state
                .toplevels
                .push((toplevel, String::new(), String::new()));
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
            (ext_foreign_toplevel_handle_v1::Event::Title { title }, Some(e)) => e.2 = title,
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
                state.session_size = Some((width, height));
            }
            ext_image_copy_capture_session_v1::Event::Done => state.session_done = true,
            ext_image_copy_capture_session_v1::Event::Stopped => state.session_stopped = true,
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
    (width, height): (i32, i32),
    pixel: impl Fn(u32, u32) -> [u8; 4],
) -> Result<wl_buffer::WlBuffer, Box<dyn std::error::Error>> {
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
    let buffer = pool.create_buffer(
        0,
        width,
        height,
        width * 4,
        wl_shm::Format::Argb8888,
        qh,
        (),
    );
    pool.destroy();
    let _ = std::fs::remove_file(&path);
    Ok(buffer)
}

/// Maps a floating window (`app_id` matches the `^capture-` float rule) showing [`pattern`].
fn map_pattern_window(conn: &mut Conn, dir: &Path, app_id: &str) -> TestResult {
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
    let buffer = pattern_buffer(&shm, &qh, dir, (WIN_W, WIN_H), pattern)?;
    surface.attach(Some(&buffer), 0, 0);
    surface.commit();
    queue.roundtrip(client)?;
    Ok(())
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
        let dir = std::env::temp_dir().join(format!(
            "trellis-wl-capture-{label}-{}-{}",
            std::process::id(),
            unique()
        ));
        std::fs::create_dir_all(&dir)?;
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
        let mut config = config;
        config.rules.push(trellis_proto::config::WindowRuleConfig {
            name: "float-capture-probes".to_owned(),
            app_id_regex: Some("^capture-".to_owned()),
            title_regex: None,
            tag: None,
            floating: Some(true),
            sticky: None,
            scratchpad: None,
        });
        let mut server = HeadlessWaylandServer::bind_in_dir_scaled(
            &dir,
            "wayland-trellis-capture-0",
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

/// Asserts that `image` is exactly the [`pattern`] window, each source pixel shown as a
/// `scale` x `scale` block starting at `(ox, oy)`, skipping an `inset` pixel frame (where the
/// compositor draws the window border on screen).
fn assert_pattern_at(
    image: &trellis_shot::Image,
    (ox, oy): (u32, u32),
    scale: u32,
    inset: u32,
) -> TestResult {
    for y in inset..u32::try_from(WIN_H)? {
        for x in inset..u32::try_from(WIN_W)? {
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
    let (win_w, win_h) = (win.geometry.width, win.geometry.height);
    assert!(
        win_w > 300 && win_h > 200,
        "floating windows open larger than the buffer"
    );

    // A window capture is the window's on-screen region: the client's 300x200 buffer at its
    // top-left corner, and transparent pixels where the window shows nothing.
    let shot = h.shoot(&Target::Window(win.id))?;
    assert_eq!((shot.width, shot.height), (win_w, win_h));
    assert_pattern_at(&shot, (0, 0), 1, 0)?;
    assert_eq!(shot.pixel(300, 0), Some([0, 0, 0, 0]));
    assert_eq!(shot.pixel(0, 200), Some([0, 0, 0, 0]));
    assert_eq!(shot.pixel(win_w - 1, win_h - 1), Some([0, 0, 0, 0]));

    // The whole output, by name and by default: the window sits at its geometry.
    for target in [
        Target::Output(Some("HEADLESS-0".into())),
        Target::Output(None),
    ] {
        let screen = h.shoot(&target)?;
        assert_eq!((screen.width, screen.height), (1280, 800));
        // On screen the focus border covers the window's outer `border_px` pixels.
        let border = u32::from(TrellisConfig::default().theme.border_px);
        let origin = (
            u32::try_from(win.geometry.x)?,
            u32::try_from(win.geometry.y)?,
        );
        assert_pattern_at(&screen, origin, 1, border)?;
        assert_ne!(screen.pixel(origin.0, origin.1), Some(pattern(0, 0)));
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
        (win.geometry.width * 2, win.geometry.height * 2)
    );
    assert_pattern_at(&shot, (0, 0), 2, 0)?;
    assert_eq!(shot.pixel(600, 0), Some([0, 0, 0, 0]));
    drop(owner);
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
    assert_pattern_at(&shot, (0, 0), 1, 0)?;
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
    assert_pattern_at(&shot, (0, 0), 1, 0)?;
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
    assert_eq!(name, "trellis-capture-wayland-trellis-capture-0");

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
    assert_eq!(client.session_size, Some((1280, 800)));
    assert!(client.session_done && !client.session_stopped);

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
    assert!(client.session_done && !client.session_stopped);

    h.toggle_blackout()?;
    // Give the compositor a pump to enforce the policy, then read the events.
    std::thread::sleep(Duration::from_millis(30));
    queue.roundtrip(&mut client)?;
    assert!(
        client.session_stopped,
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
