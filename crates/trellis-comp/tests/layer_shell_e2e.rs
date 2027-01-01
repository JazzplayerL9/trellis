//! `wlr-layer-shell` surfaces other than the Trellis bar, end to end against an isolated
//! headless compositor (the `Super+R` bemenu menu is one).
//!
//! A real `wayland-client` maps a tiled window and the Trellis bar, then opens an `overlay`
//! layer surface the way `bemenu -c` does (anchored to all four edges, fixed size, exclusive
//! keyboard interactivity) and checks that:
//! 1. it is configured with its requested size and drawn centered in the area below the bar,
//!    above the window, while the bar stays where it was (it used to replace the bar);
//! 2. it takes the keyboard once it has a buffer (keys reach it, not the window), keeps it
//!    when a new window maps, and gives it back to the focused window when destroyed or
//!    unmapped, without ever moving the window-management focus;
//! 3. the pointer over it targets it;
//! 4. a layer surface that does not ask for the keyboard never gets it;
//! 5. clicks on an overlay covering the bar or a popup go to the overlay, not to the tag pill
//!    or popup beneath, while the pills keep working where nothing covers them;
//! 6. a layer surface showing a `dmabuf` (not drawn) does not take the keyboard.
//!
//! Never touches the host desktop: the server binds in a fresh temporary directory.

use std::io::Write as _;
use std::os::fd::AsFd as _;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use smithay::backend::allocator::{Format, Fourcc, Modifier};
use smithay::backend::input::{ButtonState, KeyState};
use trellis_comp::HeadlessWaylandServer;
use trellis_comp::headless_render::Framebuffer;
use trellis_comp::wayland_headless::{NodeKind, SceneNode};
use trellis_proto::TrellisConfig;
use trellis_proto::config::RgbaColor;
use wayland_client::protocol::{
    wl_buffer, wl_callback, wl_compositor, wl_keyboard, wl_pointer, wl_region, wl_registry,
    wl_seat, wl_shm, wl_shm_pool, wl_surface,
};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy as _, QueueHandle};
use wayland_protocols::wp::linux_dmabuf::zv1::client::{
    zwp_linux_buffer_params_v1, zwp_linux_dmabuf_v1,
};
use wayland_protocols::xdg::shell::client::{
    xdg_popup, xdg_positioner, xdg_surface, xdg_toplevel, xdg_wm_base,
};
use wayland_protocols_wlr::layer_shell::v1::client::{zwlr_layer_shell_v1, zwlr_layer_surface_v1};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const OUT_W: u32 = 1280;
const OUT_H: u32 = 800;

#[derive(Default)]
struct Client {
    compositor: Option<wl_compositor::WlCompositor>,
    shm: Option<wl_shm::WlShm>,
    wm_base: Option<xdg_wm_base::XdgWmBase>,
    layer_shell: Option<zwlr_layer_shell_v1::ZwlrLayerShellV1>,
    seat: Option<wl_seat::WlSeat>,
    dmabuf: Option<zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1>,
    keyboard_focus: Option<wayland_client::backend::ObjectId>,
    keys: Vec<(Option<wayland_client::backend::ObjectId>, u32)>,
    pointer_focus: Option<wayland_client::backend::ObjectId>,
    layer_configures: Vec<(wayland_client::backend::ObjectId, u32, u32)>,
    /// Frame callbacks that arrived.
    frames: u32,
}

impl Dispatch<wl_callback::WlCallback, ()> for Client {
    fn event(
        state: &mut Self,
        _: &wl_callback::WlCallback,
        _: wl_callback::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        state.frames += 1;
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
                "xdg_wm_base" => state.wm_base = Some(registry.bind(name, 2, qh, ())),
                "zwlr_layer_shell_v1" => state.layer_shell = Some(registry.bind(name, 4, qh, ())),
                "zwp_linux_dmabuf_v1" => state.dmabuf = Some(registry.bind(name, 3, qh, ())),
                "wl_seat" => state.seat = Some(registry.bind(name, 7, qh, ())),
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
    wl_surface::WlSurface,
    wl_shm::WlShm,
    wl_shm_pool::WlShmPool,
    wl_buffer::WlBuffer,
    wl_seat::WlSeat,
    xdg_toplevel::XdgToplevel,
    xdg_popup::XdgPopup,
    xdg_positioner::XdgPositioner,
    zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1,
    zwp_linux_buffer_params_v1::ZwpLinuxBufferParamsV1,
    zwlr_layer_shell_v1::ZwlrLayerShellV1,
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

impl Dispatch<zwlr_layer_surface_v1::ZwlrLayerSurfaceV1, ()> for Client {
    fn event(
        state: &mut Self,
        layer: &zwlr_layer_surface_v1::ZwlrLayerSurfaceV1,
        event: zwlr_layer_surface_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zwlr_layer_surface_v1::Event::Configure {
            serial,
            width,
            height,
        } = event
        {
            layer.ack_configure(serial);
            state.layer_configures.push((layer.id(), width, height));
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
            wl_keyboard::Event::Enter { surface, .. } => state.keyboard_focus = Some(surface.id()),
            wl_keyboard::Event::Leave { .. } => state.keyboard_focus = None,
            wl_keyboard::Event::Key {
                key,
                state: wayland_client::WEnum::Value(wl_keyboard::KeyState::Pressed),
                ..
            } => state.keys.push((state.keyboard_focus.clone(), key)),
            _ => {}
        }
    }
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
            wl_pointer::Event::Enter { surface, .. } => state.pointer_focus = Some(surface.id()),
            wl_pointer::Event::Leave { .. } => state.pointer_focus = None,
            _ => {}
        }
    }
}

fn runtime_dir() -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    std::env::temp_dir().join(format!("trellis-wl-layer-{}-{nanos}", std::process::id()))
}

/// Creates a solid-color ARGB8888 `wl_buffer` backed by a temporary file.
fn solid_buffer(
    shm: &wl_shm::WlShm,
    qh: &QueueHandle<Client>,
    dir: &Path,
    (w, h): (i32, i32),
    argb: u32,
) -> Result<wl_buffer::WlBuffer, Box<dyn std::error::Error>> {
    let path = dir.join(format!("buf-{argb:08x}-{w}x{h}"));
    let mut file = std::fs::File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(true)
        .open(&path)?;
    let pixels = usize::try_from(w * h)?;
    let mut bytes = Vec::with_capacity(pixels * 4);
    for _ in 0..pixels {
        bytes.extend_from_slice(&argb.to_le_bytes());
    }
    file.write_all(&bytes)?;
    file.flush()?;
    let pool = shm.create_pool(file.as_fd(), w * h * 4, qh, ());
    let buffer = pool.create_buffer(0, w, h, w * 4, wl_shm::Format::Argb8888, qh, ());
    pool.destroy();
    let _ = std::fs::remove_file(&path);
    Ok(buffer)
}

const RED: u32 = 0xffff_0000;
const GREEN: u32 = 0xff00_ff00;
const BLUE: u32 = 0xff00_00ff;
const GREY: u32 = 0xff80_8080;

const fn rgb(r: u8, g: u8, b: u8) -> RgbaColor {
    RgbaColor { r, g, b, a: 255 }
}

fn spawn_pump(
    srv: &Arc<Mutex<HeadlessWaylandServer>>,
) -> (Arc<AtomicBool>, std::thread::JoinHandle<()>) {
    let stop = Arc::new(AtomicBool::new(false));
    let (srv_bg, stop_bg) = (Arc::clone(srv), Arc::clone(&stop));
    let handle = std::thread::spawn(move || {
        while !stop_bg.load(Ordering::Relaxed) {
            if let Ok(mut s) = srv_bg.lock() {
                let _ = s.pump_once();
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    });
    (stop, handle)
}

fn with_server<T>(
    srv: &Arc<Mutex<HeadlessWaylandServer>>,
    f: impl FnOnce(&mut HeadlessWaylandServer) -> T,
) -> Result<T, Box<dyn std::error::Error>> {
    let mut guard = srv.lock().map_err(|_| "server mutex poisoned")?;
    Ok(f(&mut guard))
}

/// CPU-composited frame of the current scene.
fn frame(
    srv: &Arc<Mutex<HeadlessWaylandServer>>,
) -> Result<Framebuffer, Box<dyn std::error::Error>> {
    with_server(srv, |s| {
        let mut fb = Framebuffer::new(OUT_W, OUT_H, rgb(0, 0, 0));
        s.state().composite_shm_overlays(&mut fb);
        fb
    })
}

/// Presses and releases evdev key `code` through the compositor's keyboard.
fn tap_key(srv: &Arc<Mutex<HeadlessWaylandServer>>, code: u32) -> TestResult {
    with_server(srv, |s| {
        s.forward_key_event(code + 8, KeyState::Pressed)?;
        s.forward_key_event(code + 8, KeyState::Released)
    })??;
    Ok(())
}

/// Maps a toplevel with a 200x200 `argb` buffer; returns its surface.
fn map_window(
    client: &mut Client,
    queue: &mut EventQueue<Client>,
    dir: &Path,
    argb: u32,
) -> Result<(wl_surface::WlSurface, xdg_toplevel::XdgToplevel), Box<dyn std::error::Error>> {
    let (surface, _, toplevel) = map_xdg_window(client, queue, dir, argb)?;
    Ok((surface, toplevel))
}

/// A mapped window's `wl_surface`, `xdg_surface` and `xdg_toplevel`.
type Window = (
    wl_surface::WlSurface,
    xdg_surface::XdgSurface,
    xdg_toplevel::XdgToplevel,
);

/// [`map_window`], also returning the `xdg_surface` (the parent of popups).
fn map_xdg_window(
    client: &mut Client,
    queue: &mut EventQueue<Client>,
    dir: &Path,
    argb: u32,
) -> Result<Window, Box<dyn std::error::Error>> {
    let qh = queue.handle();
    let compositor = client.compositor.clone().ok_or("no wl_compositor")?;
    let shm = client.shm.clone().ok_or("no wl_shm")?;
    let wm_base = client.wm_base.clone().ok_or("no xdg_wm_base")?;
    let surface = compositor.create_surface(&qh, ());
    let xdg = wm_base.get_xdg_surface(&surface, &qh, ());
    let toplevel = xdg.get_toplevel(&qh, ());
    surface.commit();
    queue.roundtrip(client)?;
    let buffer = solid_buffer(&shm, &qh, dir, (200, 200), argb)?;
    surface.attach(Some(&buffer), 0, 0);
    surface.commit();
    queue.roundtrip(client)?;
    Ok((surface, xdg, toplevel))
}

/// A layer surface plus its `wl_surface`.
struct Layer {
    surface: wl_surface::WlSurface,
    layer: zwlr_layer_surface_v1::ZwlrLayerSurfaceV1,
}

/// Creates a layer surface, sends its initial commit and waits for the configure.
#[allow(clippy::too_many_arguments)]
fn create_layer(
    client: &mut Client,
    queue: &mut EventQueue<Client>,
    namespace: &str,
    layer: zwlr_layer_shell_v1::Layer,
    anchor: zwlr_layer_surface_v1::Anchor,
    size: (u32, u32),
    zone: i32,
    keyboard: zwlr_layer_surface_v1::KeyboardInteractivity,
) -> Result<Layer, Box<dyn std::error::Error>> {
    let qh = queue.handle();
    let compositor = client.compositor.clone().ok_or("no wl_compositor")?;
    let shell = client.layer_shell.clone().ok_or("no zwlr_layer_shell_v1")?;
    let surface = compositor.create_surface(&qh, ());
    let ls = shell.get_layer_surface(&surface, None, layer, namespace.to_owned(), &qh, ());
    ls.set_anchor(anchor);
    ls.set_size(size.0, size.1);
    ls.set_exclusive_zone(zone);
    ls.set_keyboard_interactivity(keyboard);
    surface.commit();
    queue.roundtrip(client)?;
    Ok(Layer { surface, layer: ls })
}

/// Attaches a `size` buffer of `argb` to `layer` and commits.
fn fill_layer(
    client: &mut Client,
    queue: &mut EventQueue<Client>,
    dir: &Path,
    layer: &Layer,
    size: (i32, i32),
    argb: u32,
) -> TestResult {
    let qh = queue.handle();
    let shm = client.shm.clone().ok_or("no wl_shm")?;
    let buffer = solid_buffer(&shm, &qh, dir, size, argb)?;
    layer.surface.attach(Some(&buffer), 0, 0);
    layer.surface.commit();
    queue.roundtrip(client)?;
    Ok(())
}

fn last_configure(client: &Client, layer: &Layer) -> Option<(u32, u32)> {
    client
        .layer_configures
        .iter()
        .rev()
        .find(|(id, _, _)| *id == layer.layer.id())
        .map(|(_, w, h)| (*w, *h))
}

/// Animations and rounded corners off: these checks read whole pixels right after a change.
const fn still(mut config: TrellisConfig) -> TrellisConfig {
    config.theme.animations = false;
    config.theme.corner_radius_px = 0;
    config
}

#[test]
#[allow(clippy::too_many_lines)]
fn exclusive_overlay_menu_is_centered_takes_and_returns_the_keyboard() -> TestResult {
    use zwlr_layer_surface_v1::{Anchor, KeyboardInteractivity};
    let dir = runtime_dir();
    let server = HeadlessWaylandServer::bind_in_dir(
        &dir,
        "wayland-trellis-layer-0",
        still(TrellisConfig::default()),
        OUT_W,
        OUT_H,
    )?;
    let socket = server.socket_path().to_path_buf();
    let srv = Arc::new(Mutex::new(server));
    let (stop, pump) = spawn_pump(&srv);

    let outcome = (|| -> TestResult {
        let conn = Connection::from_socket(UnixStream::connect(&socket)?)?;
        let mut queue = conn.new_event_queue();
        let qh = queue.handle();
        let mut client = Client::default();
        let _registry = conn.display().get_registry(&qh, ());
        queue.roundtrip(&mut client)?;
        let seat = client.seat.clone().ok_or("no wl_seat")?;
        let _keyboard = seat.get_keyboard(&qh, ());
        let _pointer = seat.get_pointer(&qh, ());
        queue.roundtrip(&mut client)?;

        // The Trellis bar, and a tiled window that gets the keyboard.
        let bar = create_layer(
            &mut client,
            &mut queue,
            "trellis-bar",
            zwlr_layer_shell_v1::Layer::Top,
            Anchor::Top | Anchor::Left | Anchor::Right,
            (0, 28),
            28,
            KeyboardInteractivity::None,
        )?;
        assert_eq!(last_configure(&client, &bar), Some((OUT_W, 28)));
        fill_layer(&mut client, &mut queue, &dir, &bar, (1280, 28), BLUE)?;
        let (window, _window_toplevel) = map_window(&mut client, &mut queue, &dir, RED)?;
        assert_eq!(client.keyboard_focus, Some(window.id()));
        let focused_window = with_server(&srv, |s| s.wm_state().focused_window_id)?;
        assert!(focused_window.is_some());

        // `bemenu -c`: overlay, all four anchors, fixed size, exclusive keyboard, zone 0.
        let menu = create_layer(
            &mut client,
            &mut queue,
            "menu",
            zwlr_layer_shell_v1::Layer::Overlay,
            Anchor::Top | Anchor::Bottom | Anchor::Left | Anchor::Right,
            (400, 100),
            0,
            KeyboardInteractivity::Exclusive,
        )?;
        assert_eq!(last_configure(&client, &menu), Some((400, 100)));
        // No buffer yet: not mapped, so the window keeps the keyboard.
        assert_eq!(client.keyboard_focus, Some(window.id()));

        fill_layer(&mut client, &mut queue, &dir, &menu, (400, 100), GREEN)?;
        assert_eq!(
            client.keyboard_focus,
            Some(menu.surface.id()),
            "menu must take the keyboard"
        );
        tap_key(&srv, 30)?; // KEY_A
        queue.roundtrip(&mut client)?;
        assert_eq!(client.keys.last(), Some(&(Some(menu.surface.id()), 30)));
        // The window-management focus (the `Super+N` target) never moves to a layer surface.
        assert_eq!(
            with_server(&srv, |s| s.wm_state().focused_window_id)?,
            focused_window
        );

        // Drawn centered in the 1280x772 area below the bar, above the window; the bar stays.
        let fb = frame(&srv)?;
        let (menu_x, menu_y) = (440_u32, 28 + 336);
        assert_eq!(fb.get_pixel(menu_x, menu_y), Some(rgb(0, 255, 0)));
        assert_eq!(
            fb.get_pixel(menu_x + 399, menu_y + 99),
            Some(rgb(0, 255, 0))
        );
        assert_ne!(fb.get_pixel(menu_x - 1, menu_y), Some(rgb(0, 255, 0)));
        assert_ne!(fb.get_pixel(menu_x, menu_y + 100), Some(rgb(0, 255, 0)));
        assert_eq!(
            fb.get_pixel(5, 5),
            Some(rgb(0, 0, 255)),
            "bar must stay at the top"
        );
        assert_eq!(fb.get_pixel(640, 5), Some(rgb(0, 0, 255)));
        let gpu = with_server(&srv, |s| {
            let scene = s.state().scene();
            let rect = |node: &SceneNode<'_>| {
                node.surfaces
                    .first()
                    .map(|p| (p.dst.x, p.dst.y, p.dst.width, p.dst.height))
            };
            (
                scene.last().and_then(rect),
                scene
                    .iter()
                    .find(|n| n.kind == NodeKind::Bar)
                    .and_then(rect),
            )
        })?;
        assert_eq!(
            gpu.0,
            Some((440, 364, 400, 100)),
            "the menu is drawn on top"
        );
        assert_eq!(gpu.1, Some((0, 0, 1280, 28)), "the bar is still drawn");

        // The pointer over the menu targets the menu.
        with_server(&srv, |s| s.handle_pointer_absolute(640.0, 400.0))??;
        queue.roundtrip(&mut client)?;
        assert_eq!(client.pointer_focus, Some(menu.surface.id()));

        // A window mapping while the menu is open does not steal the keyboard.
        let (second, _second_toplevel) = map_window(&mut client, &mut queue, &dir, GREY)?;
        assert_eq!(client.keyboard_focus, Some(menu.surface.id()));

        // Destroying the menu hands the keyboard to the focused window.
        menu.layer.destroy();
        menu.surface.destroy();
        queue.roundtrip(&mut client)?;
        let focused_now = with_server(&srv, |s| s.wm_state().focused_window_id)?;
        assert!(focused_now.is_some());
        assert_eq!(client.keyboard_focus, Some(second.id()));
        tap_key(&srv, 48)?; // KEY_B
        queue.roundtrip(&mut client)?;
        assert_eq!(client.keys.last(), Some(&(Some(second.id()), 48)));
        let fb = frame(&srv)?;
        assert_ne!(
            fb.get_pixel(menu_x, menu_y),
            Some(rgb(0, 255, 0)),
            "menu gone"
        );

        // A menu that unmaps (null buffer) instead of being destroyed also gives it back.
        let menu2 = create_layer(
            &mut client,
            &mut queue,
            "menu",
            zwlr_layer_shell_v1::Layer::Top,
            Anchor::Top | Anchor::Left | Anchor::Right,
            (0, 40),
            0,
            KeyboardInteractivity::Exclusive,
        )?;
        // Stretched between left and right, laid out below the bar.
        assert_eq!(last_configure(&client, &menu2), Some((OUT_W, 40)));
        fill_layer(&mut client, &mut queue, &dir, &menu2, (1280, 40), GREEN)?;
        assert_eq!(client.keyboard_focus, Some(menu2.surface.id()));
        let fb = frame(&srv)?;
        assert_eq!(
            fb.get_pixel(5, 28),
            Some(rgb(0, 255, 0)),
            "top menu sits under the bar"
        );
        assert_eq!(fb.get_pixel(5, 5), Some(rgb(0, 0, 255)));
        menu2.surface.attach(None, 0, 0);
        menu2.surface.commit();
        queue.roundtrip(&mut client)?;
        assert_eq!(client.keyboard_focus, Some(second.id()));
        Ok(())
    })();

    stop.store(true, Ordering::Relaxed);
    let _ = pump.join();
    let _ = std::fs::remove_dir_all(&dir);
    outcome
}

#[test]
fn layer_surfaces_without_keyboard_interactivity_never_take_the_keyboard() -> TestResult {
    use zwlr_layer_surface_v1::{Anchor, KeyboardInteractivity};
    let dir = runtime_dir();
    let server = HeadlessWaylandServer::bind_in_dir(
        &dir,
        "wayland-trellis-layer-1",
        still(TrellisConfig::default()),
        OUT_W,
        OUT_H,
    )?;
    let socket = server.socket_path().to_path_buf();
    let srv = Arc::new(Mutex::new(server));
    let (stop, pump) = spawn_pump(&srv);

    let outcome = (|| -> TestResult {
        let conn = Connection::from_socket(UnixStream::connect(&socket)?)?;
        let mut queue = conn.new_event_queue();
        let qh = queue.handle();
        let mut client = Client::default();
        let _registry = conn.display().get_registry(&qh, ());
        queue.roundtrip(&mut client)?;
        let seat = client.seat.clone().ok_or("no wl_seat")?;
        let _keyboard = seat.get_keyboard(&qh, ());
        queue.roundtrip(&mut client)?;
        let (window, _toplevel) = map_window(&mut client, &mut queue, &dir, RED)?;
        assert_eq!(client.keyboard_focus, Some(window.id()));

        // A notification-style overlay in the top-right corner; and an exclusive surface on
        // the bottom layer, where the protocol does not demand exclusive focus.
        let note = create_layer(
            &mut client,
            &mut queue,
            "notifications",
            zwlr_layer_shell_v1::Layer::Overlay,
            Anchor::Top | Anchor::Right,
            (300, 80),
            0,
            KeyboardInteractivity::None,
        )?;
        fill_layer(&mut client, &mut queue, &dir, &note, (300, 80), GREEN)?;
        let low = create_layer(
            &mut client,
            &mut queue,
            "desktop-widget",
            zwlr_layer_shell_v1::Layer::Bottom,
            Anchor::Bottom,
            (100, 50),
            0,
            KeyboardInteractivity::Exclusive,
        )?;
        fill_layer(&mut client, &mut queue, &dir, &low, (100, 50), BLUE)?;
        assert_eq!(client.keyboard_focus, Some(window.id()));
        tap_key(&srv, 30)?;
        queue.roundtrip(&mut client)?;
        assert_eq!(client.keys.last(), Some(&(Some(window.id()), 30)));

        // The pointer reaches the bottom-layer surface only where the window leaves it bare,
        // here in the gap at the screen's edge.
        let _pointer = seat.get_pointer(&qh, ());
        queue.roundtrip(&mut client)?;
        let middle = f64::from(OUT_W) / 2.0;
        for (above_edge, over) in [(2.0, low.surface.id()), (30.0, window.id())] {
            let y = f64::from(OUT_H) - above_edge;
            with_server(&srv, |s| s.handle_pointer_absolute(middle, y))??;
            queue.roundtrip(&mut client)?;
            assert_eq!(
                client.pointer_focus,
                Some(over),
                "{above_edge} above the edge"
            );
        }

        // The corner overlay is drawn in the corner, above the window.
        let fb = frame(&srv)?;
        assert_eq!(fb.get_pixel(OUT_W - 1, 0), Some(rgb(0, 255, 0)));
        assert_eq!(fb.get_pixel(OUT_W - 300, 79), Some(rgb(0, 255, 0)));
        assert_ne!(fb.get_pixel(OUT_W - 301, 0), Some(rgb(0, 255, 0)));

        // It gets the pointer, until it sets an empty input region (as tooltips do): then the
        // window under it does.
        let _pointer = seat.get_pointer(&qh, ());
        queue.roundtrip(&mut client)?;
        let point = (f64::from(OUT_W - 150), 60.0);
        with_server(&srv, |s| s.handle_pointer_absolute(point.0, point.1))??;
        queue.roundtrip(&mut client)?;
        assert_eq!(client.pointer_focus, Some(note.surface.id()));
        let region = client
            .compositor
            .clone()
            .ok_or("no wl_compositor")?
            .create_region(&qh, ());
        note.surface.set_input_region(Some(&region));
        note.surface.commit();
        queue.roundtrip(&mut client)?;
        with_server(&srv, |s| s.handle_pointer_absolute(point.0 + 1.0, point.1))??;
        queue.roundtrip(&mut client)?;
        assert_eq!(client.pointer_focus, Some(window.id()));
        Ok(())
    })();

    stop.store(true, Ordering::Relaxed);
    let _ = pump.join();
    let _ = std::fs::remove_dir_all(&dir);
    outcome
}

/// Two windows of applications the AI launched, and whose keyboard it is when they appear.
/// The scope lookup is replaced, since every window here belongs to this one process.
#[test]
#[allow(clippy::too_many_lines)]
fn a_window_the_ai_opened_never_takes_the_keyboard_from_the_user() -> TestResult {
    use zwlr_layer_surface_v1::{Anchor, KeyboardInteractivity};
    let dir = runtime_dir();
    let server = HeadlessWaylandServer::bind_in_dir(
        &dir,
        "wayland-trellis-layer-2",
        TrellisConfig::default(),
        OUT_W,
        OUT_H,
    )?;
    let socket = server.socket_path().to_path_buf();
    let srv = Arc::new(Mutex::new(server));
    let (stop, pump) = spawn_pump(&srv);
    let opened_by = |scope: Option<&'static str>| {
        with_server(&srv, |s| {
            s.state_mut()
                .set_ai_scope_lookup(Box::new(move |_| scope.map(str::to_owned)));
        })
    };
    let focused = || with_server(&srv, |s| s.wm_state().focused_window_id);

    let outcome = (|| -> TestResult {
        let conn = Connection::from_socket(UnixStream::connect(&socket)?)?;
        let mut queue = conn.new_event_queue();
        let qh = queue.handle();
        let mut client = Client::default();
        let _registry = conn.display().get_registry(&qh, ());
        queue.roundtrip(&mut client)?;
        let _keyboard = client
            .seat
            .clone()
            .ok_or("no wl_seat")?
            .get_keyboard(&qh, ());

        // On an empty tag nobody loses the keyboard, so the AI's window gets it, and a second
        // one of the same application may take it from the first.
        opened_by(Some("app-trellisai-a-1.scope"))?;
        let (first, first_toplevel) = map_window(&mut client, &mut queue, &dir, RED)?;
        assert_eq!(client.keyboard_focus, Some(first.id()));
        let (second, second_toplevel) = map_window(&mut client, &mut queue, &dir, RED)?;
        assert_eq!(client.keyboard_focus, Some(second.id()));

        // The user's own window takes it as always, and a late one of the AI's does not.
        opened_by(None)?;
        let (editor, _editor_toplevel) = map_window(&mut client, &mut queue, &dir, GREEN)?;
        assert_eq!(client.keyboard_focus, Some(editor.id()));
        let typing_in = focused()?;
        tap_key(&srv, 30)?;
        opened_by(Some("app-trellisai-b-2.scope"))?;
        let (late, _late_toplevel) = map_window(&mut client, &mut queue, &dir, BLUE)?;
        tap_key(&srv, 48)?;
        queue.roundtrip(&mut client)?;
        assert_eq!(client.keyboard_focus, Some(editor.id()));
        assert_eq!(
            client.keys,
            [(Some(editor.id()), 30), (Some(editor.id()), 48)]
        );
        assert_eq!(focused()?, typing_in);
        assert_eq!(with_server(&srv, |s| s.wm_state().windows.len())?, 4);

        // While the chat panel holds the keyboard it keeps it, and closing it hands the
        // keyboard to the window that was opened for the user meanwhile.
        let panel = create_layer(
            &mut client,
            &mut queue,
            "trellis-chat",
            zwlr_layer_shell_v1::Layer::Overlay,
            Anchor::Top | Anchor::Right,
            (400, 100),
            0,
            KeyboardInteractivity::OnDemand,
        )?;
        fill_layer(&mut client, &mut queue, &dir, &panel, (400, 100), GREY)?;
        assert_eq!(client.keyboard_focus, Some(panel.surface.id()));
        opened_by(Some("app-trellisai-c-3.scope"))?;
        let (asked_for, _asked_toplevel) = map_window(&mut client, &mut queue, &dir, BLUE)?;
        assert_eq!(client.keyboard_focus, Some(panel.surface.id()));

        // Once the user clicked a window, that one keeps the keyboard next to the open panel.
        let click = |x: f64, y: f64| {
            with_server(&srv, |s| {
                s.handle_pointer_absolute(x, y)?;
                s.handle_pointer_button(0x110, ButtonState::Pressed)?;
                s.handle_pointer_button(0x110, ButtonState::Released)
            })
        };
        let id = focused()?.ok_or("nothing is focused")?;
        let at = with_server(&srv, |s| {
            let wm = s.wm_state();
            wm.windows.iter().find(|w| w.id == id).map(|w| w.geometry)
        })?
        .ok_or("no such window")?;
        click(
            f64::from(at.x) + 5.0,
            f64::from(at.y) + f64::from(at.height) - 5.0,
        )??;
        queue.roundtrip(&mut client)?;
        assert_eq!(client.keyboard_focus, Some(asked_for.id()));
        opened_by(Some("app-trellisai-d-4.scope"))?;
        let (_unasked, unasked_toplevel) = map_window(&mut client, &mut queue, &dir, BLUE)?;
        assert_eq!(client.keyboard_focus, Some(asked_for.id()));
        unasked_toplevel.destroy();
        queue.roundtrip(&mut client)?;

        // A menu on top of the panel has the keyboard until it closes.
        click(f64::from(OUT_W) - 5.0, 95.0)??;
        queue.roundtrip(&mut client)?;
        assert_eq!(client.keyboard_focus, Some(panel.surface.id()));
        let menu = create_layer(
            &mut client,
            &mut queue,
            "menu",
            zwlr_layer_shell_v1::Layer::Top,
            Anchor::Bottom,
            (100, 50),
            0,
            KeyboardInteractivity::Exclusive,
        )?;
        fill_layer(&mut client, &mut queue, &dir, &menu, (100, 50), RED)?;
        assert_eq!(client.keyboard_focus, Some(menu.surface.id()));
        menu.layer.destroy();
        menu.surface.destroy();
        queue.roundtrip(&mut client)?;
        queue.roundtrip(&mut client)?;
        assert_eq!(client.keyboard_focus, Some(panel.surface.id()));

        // A window the user opens takes it from the panel.
        opened_by(None)?;
        let (mine, mine_toplevel) = map_window(&mut client, &mut queue, &dir, GREEN)?;
        assert_eq!(client.keyboard_focus, Some(mine.id()));
        mine_toplevel.destroy();
        queue.roundtrip(&mut client)?;

        // Closing the panel hands the keyboard to the window chosen before.
        click(
            f64::from(at.x) + 5.0,
            f64::from(at.y) + f64::from(at.height) - 5.0,
        )??;
        click(f64::from(OUT_W) - 5.0, 95.0)??;
        queue.roundtrip(&mut client)?;
        assert_eq!(client.keyboard_focus, Some(panel.surface.id()));
        panel.layer.destroy();
        panel.surface.destroy();
        queue.roundtrip(&mut client)?;
        queue.roundtrip(&mut client)?;
        assert_eq!(client.keyboard_focus, Some(asked_for.id()));
        assert_ne!(client.keyboard_focus, Some(late.id()));
        first_toplevel.destroy();
        second_toplevel.destroy();
        Ok(())
    })();
    stop.store(true, Ordering::Relaxed);
    let _ = pump.join();
    let _ = std::fs::remove_dir_all(&dir);
    outcome
}

/// Runs `test` with a connected client (keyboard and pointer bound) against an isolated
/// server prepared by `setup`.
fn with_session(
    display: &str,
    setup: impl FnOnce(&mut HeadlessWaylandServer),
    test: impl FnOnce(
        &mut Client,
        &mut EventQueue<Client>,
        &Arc<Mutex<HeadlessWaylandServer>>,
        &Path,
    ) -> TestResult,
) -> TestResult {
    let dir = runtime_dir();
    let mut server =
        HeadlessWaylandServer::bind_in_dir(&dir, display, TrellisConfig::default(), OUT_W, OUT_H)?;
    setup(&mut server);
    let socket = server.socket_path().to_path_buf();
    let srv = Arc::new(Mutex::new(server));
    let (stop, pump) = spawn_pump(&srv);
    let outcome = (|| -> TestResult {
        let conn = Connection::from_socket(UnixStream::connect(&socket)?)?;
        let mut queue = conn.new_event_queue();
        let qh = queue.handle();
        let mut client = Client::default();
        let _registry = conn.display().get_registry(&qh, ());
        queue.roundtrip(&mut client)?;
        let seat = client.seat.clone().ok_or("no wl_seat")?;
        let _keyboard = seat.get_keyboard(&qh, ());
        let _pointer = seat.get_pointer(&qh, ());
        queue.roundtrip(&mut client)?;
        test(&mut client, &mut queue, &srv, &dir)
    })();
    stop.store(true, Ordering::Relaxed);
    let _ = pump.join();
    let _ = std::fs::remove_dir_all(&dir);
    outcome
}

/// Left-clicks at `at` and returns the selected tags afterwards.
fn click(
    srv: &Arc<Mutex<HeadlessWaylandServer>>,
    at: (f64, f64),
) -> Result<u16, Box<dyn std::error::Error>> {
    with_server(srv, |s| {
        s.handle_pointer_absolute(at.0, at.1)?;
        s.handle_pointer_button(0x110, ButtonState::Pressed)?;
        s.handle_pointer_button(0x110, ButtonState::Released)?;
        Ok::<_, trellis_comp::HeadlessError>(())
    })??;
    with_server(srv, |s| {
        s.wm_state().outputs.first().map(|o| o.selected_tags)
    })?
    .ok_or_else(|| "no output".into())
}

/// An `overlay` surface covering the whole output, bar included, like the tray menu's.
fn full_overlay(
    client: &mut Client,
    queue: &mut EventQueue<Client>,
    dir: &Path,
) -> Result<Layer, Box<dyn std::error::Error>> {
    use zwlr_layer_surface_v1::{Anchor, KeyboardInteractivity};
    let overlay = create_layer(
        client,
        queue,
        "cover",
        zwlr_layer_shell_v1::Layer::Overlay,
        Anchor::Top | Anchor::Bottom | Anchor::Left | Anchor::Right,
        (0, 0),
        -1,
        KeyboardInteractivity::None,
    )?;
    let size = (i32::try_from(OUT_W)?, i32::try_from(OUT_H)?);
    fill_layer(client, queue, dir, &overlay, size, GREEN)?;
    Ok(overlay)
}

#[test]
fn an_overlay_above_the_bar_takes_clicks_from_the_tag_pills() -> TestResult {
    with_session(
        "wayland-trellis-layer-12",
        |_| {},
        |client, queue, srv, dir| {
            // Pills are 26 px apart, the first around x = 15.
            let pill = |tag: u8| (f64::from(tag).mul_add(26.0, -11.0), 14.0);
            assert_eq!(click(srv, pill(2))?, 0b10, "an ordinary tag click");
            let overlay = full_overlay(client, queue, dir)?;
            assert_eq!(click(srv, pill(3))?, 0b10, "the overlay covers the pill");
            queue.roundtrip(client)?;
            assert_eq!(client.pointer_focus, Some(overlay.surface.id()));

            // An overlay that accepts no input there (an on-screen display) lets the click through.
            let compositor = client.compositor.clone().ok_or("no wl_compositor")?;
            let region = compositor.create_region(&queue.handle(), ());
            region.add(0, 100, 50, 50);
            overlay.surface.set_input_region(Some(&region));
            overlay.surface.commit();
            queue.roundtrip(client)?;
            assert_eq!(click(srv, pill(4))?, 0b1000);
            let _ = click(srv, (10.0, 110.0))?;
            queue.roundtrip(client)?;
            assert_eq!(client.pointer_focus, Some(overlay.surface.id()));

            overlay.surface.set_input_region(None);
            overlay.surface.commit();
            queue.roundtrip(client)?;
            assert_eq!(click(srv, pill(1))?, 0b1000);
            overlay.layer.destroy();
            overlay.surface.destroy();
            queue.roundtrip(client)?;
            assert_eq!(click(srv, pill(1))?, 0b1, "works again without the overlay");
            Ok(())
        },
    )
}

#[test]
fn an_overlay_above_a_popup_takes_its_pointer() -> TestResult {
    with_session(
        "wayland-trellis-layer-13",
        |_| {},
        |client, queue, srv, dir| {
            let (_window, parent, _toplevel) = map_xdg_window(client, queue, dir, RED)?;
            let qh = queue.handle();
            let (compositor, wm_base, shm) = (
                client.compositor.clone().ok_or("no wl_compositor")?,
                client.wm_base.clone().ok_or("no xdg_wm_base")?,
                client.shm.clone().ok_or("no wl_shm")?,
            );
            let positioner = wm_base.create_positioner(&qh, ());
            positioner.set_size(40, 30);
            positioner.set_anchor_rect(10, 10, 1, 1);
            positioner.set_anchor(xdg_positioner::Anchor::TopLeft);
            positioner.set_gravity(xdg_positioner::Gravity::BottomRight);
            let menu = compositor.create_surface(&qh, ());
            let menu_xdg = wm_base.get_xdg_surface(&menu, &qh, ());
            let _popup = menu_xdg.get_popup(Some(&parent), &positioner, &qh, ());
            menu_xdg.set_window_geometry(0, 0, 40, 30);
            menu.commit();
            queue.roundtrip(client)?;
            menu.attach(Some(&solid_buffer(&shm, &qh, dir, (40, 30), BLUE)?), 0, 0);
            menu.commit();
            queue.roundtrip(client)?;

            let (x, y) = with_server(srv, |s| {
                s.wm_state()
                    .windows
                    .first()
                    .map(|w| (f64::from(w.geometry.x), f64::from(w.geometry.y)))
            })?
            .ok_or("no window")?;
            let over_menu = (x + 25.0, y + 20.0);
            with_server(srv, |s| s.handle_pointer_absolute(over_menu.0, over_menu.1))??;
            queue.roundtrip(client)?;
            assert_eq!(client.pointer_focus, Some(menu.id()));

            let overlay = full_overlay(client, queue, dir)?;
            with_server(srv, |s| {
                s.handle_pointer_absolute(over_menu.0 + 1.0, over_menu.1)
            })??;
            queue.roundtrip(client)?;
            assert_eq!(client.pointer_focus, Some(overlay.surface.id()));
            Ok(())
        },
    )
}

#[test]
fn an_exclusive_surface_that_is_not_drawn_does_not_take_the_keyboard() -> TestResult {
    use zwlr_layer_surface_v1::{Anchor, KeyboardInteractivity};
    let advertise = |s: &mut HeadlessWaylandServer| {
        s.enable_dmabuf(
            None,
            &[Format {
                code: Fourcc::Argb8888,
                modifier: Modifier::Linear,
            }],
        );
    };
    with_session(
        "wayland-trellis-layer-14",
        advertise,
        |client, queue, _, dir| {
            let (window, _toplevel) = map_window(client, queue, dir, RED)?;
            let grabber = create_layer(
                client,
                queue,
                "gpu-launcher",
                zwlr_layer_shell_v1::Layer::Overlay,
                Anchor::Top,
                (64, 64),
                0,
                KeyboardInteractivity::Exclusive,
            )?;
            // The compositor only passes the file on to the GPU, which this test never uses.
            let file = std::fs::File::create_new(dir.join("plane"))?;
            file.set_len(64 * 64 * 4)?;
            let qh = queue.handle();
            let params = client
                .dmabuf
                .clone()
                .ok_or("no zwp_linux_dmabuf_v1")?
                .create_params(&qh, ());
            params.add(file.as_fd(), 0, 0, 64 * 4, 0, 0);
            let buffer = params.create_immed(
                64,
                64,
                Fourcc::Argb8888 as u32,
                zwp_linux_buffer_params_v1::Flags::empty(),
                &qh,
                (),
            );
            grabber.surface.attach(Some(&buffer), 0, 0);
            grabber.surface.commit();
            queue.roundtrip(client)?;
            assert_eq!(client.keyboard_focus, Some(window.id()));

            // With content that is drawn, the same surface gets it.
            fill_layer(client, queue, dir, &grabber, (64, 64), GREEN)?;
            assert_eq!(client.keyboard_focus, Some(grabber.surface.id()));
            Ok(())
        },
    )
}

/// Pointer input on an overlay stops at its `wl_surface` input region: outside it (and
/// anywhere on a surface with an empty region) the window below gets the pointer.
#[test]
fn pointer_input_outside_an_overlays_input_region_reaches_the_window_below() -> TestResult {
    use zwlr_layer_surface_v1::{Anchor, KeyboardInteractivity};
    let dir = runtime_dir();
    let server = HeadlessWaylandServer::bind_in_dir(
        &dir,
        "wayland-trellis-layer-2",
        TrellisConfig::default(),
        OUT_W,
        OUT_H,
    )?;
    let socket = server.socket_path().to_path_buf();
    let srv = Arc::new(Mutex::new(server));
    let (stop, pump) = spawn_pump(&srv);

    let outcome = (|| -> TestResult {
        let conn = Connection::from_socket(UnixStream::connect(&socket)?)?;
        let mut queue = conn.new_event_queue();
        let qh = queue.handle();
        let mut client = Client::default();
        let _registry = conn.display().get_registry(&qh, ());
        queue.roundtrip(&mut client)?;
        let seat = client.seat.clone().ok_or("no wl_seat")?;
        let _pointer = seat.get_pointer(&qh, ());
        queue.roundtrip(&mut client)?;
        let (window, _toplevel) = map_window(&mut client, &mut queue, &dir, RED)?;

        // A 300x200 overlay in the top-right corner: x 980..1280, y 0..200.
        let note = create_layer(
            &mut client,
            &mut queue,
            "notifications",
            zwlr_layer_shell_v1::Layer::Overlay,
            Anchor::Top | Anchor::Right,
            (300, 200),
            0,
            KeyboardInteractivity::None,
        )?;
        let compositor = client.compositor.clone().ok_or("no wl_compositor")?;
        let region = compositor.create_region(&qh, ());
        region.add(10, 20, 100, 50);
        note.surface.set_input_region(Some(&region));
        fill_layer(&mut client, &mut queue, &dir, &note, (300, 200), GREEN)?;

        let mut target = |x: f64, y: f64| -> Result<_, Box<dyn std::error::Error>> {
            with_server(&srv, |s| s.handle_pointer_absolute(x, y))??;
            queue.roundtrip(&mut client)?;
            Ok(client.pointer_focus.clone())
        };
        let (card, below) = (Some(note.surface.id()), Some(window.id()));
        assert_eq!(target(990.0, 20.0)?, card, "first pixel of the region");
        assert_eq!(target(1089.9, 69.9)?, card, "last pixel of the region");
        assert_eq!(target(989.9, 40.0)?, below, "left of it");
        assert_eq!(target(1090.0, 40.0)?, below, "right of it");
        assert_eq!(target(1000.0, 70.0)?, below, "under it");

        // An empty region takes no input at all.
        let empty = compositor.create_region(&qh, ());
        note.surface.set_input_region(Some(&empty));
        note.surface.commit();
        queue.roundtrip(&mut client)?;
        with_server(&srv, |s| s.handle_pointer_absolute(1000.0, 41.0))??;
        queue.roundtrip(&mut client)?;
        assert_eq!(client.pointer_focus, below);
        Ok(())
    })();

    stop.store(true, Ordering::Relaxed);
    let _ = pump.join();
    let _ = std::fs::remove_dir_all(&dir);
    outcome
}

/// The chat panel moves to `overlay` while a proposal waits for a decision. Whatever is made
/// after that (a notification, a floated widget, a tooltip) must neither cover it nor take its
/// clicks; only a menu, which takes the keyboard from it as well, may.
#[test]
#[allow(clippy::too_many_lines)]
fn nothing_covers_the_chat_panel_on_overlay_while_it_has_the_keyboard() -> TestResult {
    use zwlr_layer_surface_v1::{Anchor, KeyboardInteractivity};
    let dir = runtime_dir();
    let server = HeadlessWaylandServer::bind_in_dir(
        &dir,
        "wayland-trellis-layer-probe",
        still(TrellisConfig::default()),
        OUT_W,
        OUT_H,
    )?;
    let socket = server.socket_path().to_path_buf();
    let srv = Arc::new(Mutex::new(server));
    let (stop, pump) = spawn_pump(&srv);

    let outcome = (|| -> TestResult {
        let conn = Connection::from_socket(UnixStream::connect(&socket)?)?;
        let mut queue = conn.new_event_queue();
        let qh = queue.handle();
        let mut client = Client::default();
        let _registry = conn.display().get_registry(&qh, ());
        queue.roundtrip(&mut client)?;
        let seat = client.seat.clone().ok_or("no wl_seat")?;
        let _keyboard = seat.get_keyboard(&qh, ());
        let _pointer = seat.get_pointer(&qh, ());
        queue.roundtrip(&mut client)?;

        let panel = create_layer(
            &mut client,
            &mut queue,
            trellis_proto::chat_signal::CHAT_PANEL_NAMESPACE,
            zwlr_layer_shell_v1::Layer::Top,
            Anchor::Top | Anchor::Bottom | Anchor::Right,
            (440, 0),
            0,
            KeyboardInteractivity::OnDemand,
        )?;
        let (w, h) = last_configure(&client, &panel).ok_or("no configure")?;
        fill_layer(
            &mut client,
            &mut queue,
            &dir,
            &panel,
            (i32::try_from(w)?, i32::try_from(h)?),
            RED,
        )?;
        queue.roundtrip(&mut client)?;
        assert_eq!(client.keyboard_focus, Some(panel.surface.id()));

        let spot = (f64::from(OUT_W - 100), f64::from(OUT_H - 100));
        let cover = |client: &mut Client,
                     queue: &mut EventQueue<Client>,
                     layer,
                     keyboard|
         -> Result<Layer, Box<dyn std::error::Error>> {
            let above = create_layer(
                client,
                queue,
                // Not a widget: those are below everything on their layer anyway.
                "someone-else",
                layer,
                Anchor::Bottom | Anchor::Right,
                (260, 300),
                0,
                keyboard,
            )?;
            fill_layer(client, queue, &dir, &above, (260, 300), GREEN)?;
            with_server(&srv, |s| s.handle_pointer_absolute(spot.0 - 1.0, spot.1))??;
            with_server(&srv, |s| s.handle_pointer_absolute(spot.0, spot.1))??;
            queue.roundtrip(client)?;
            Ok(above)
        };
        let seen = || -> Result<_, Box<dyn std::error::Error>> {
            // Beside the pointer, which is drawn as well.
            Ok(frame(&srv)?.get_pixel(OUT_W - 180, OUT_H - 200))
        };
        let (red, green) = (Some(rgb(255, 0, 0)), Some(rgb(0, 255, 0)));

        // Without a proposal the panel is on `top` like others: the newest is in front.
        let none = KeyboardInteractivity::None;
        let first = cover(
            &mut client,
            &mut queue,
            zwlr_layer_shell_v1::Layer::Top,
            none,
        )?;
        assert_eq!(seen()?, green);
        assert_eq!(client.pointer_focus, Some(first.surface.id()));

        panel.layer.set_layer(zwlr_layer_shell_v1::Layer::Overlay);
        panel.surface.commit();
        queue.roundtrip(&mut client)?;
        for layer in [
            zwlr_layer_shell_v1::Layer::Top,
            zwlr_layer_shell_v1::Layer::Overlay,
        ] {
            let _newer = cover(&mut client, &mut queue, layer, none)?;
            assert_eq!(seen()?, red, "{layer:?}");
            assert_eq!(client.pointer_focus, Some(panel.surface.id()), "{layer:?}");
            assert_eq!(client.keyboard_focus, Some(panel.surface.id()), "{layer:?}");
        }

        // A menu is in front, and has the keys.
        let menu = cover(
            &mut client,
            &mut queue,
            zwlr_layer_shell_v1::Layer::Overlay,
            KeyboardInteractivity::Exclusive,
        )?;
        assert_eq!(seen()?, green);
        assert_eq!(client.pointer_focus, Some(menu.surface.id()));
        assert_eq!(client.keyboard_focus, Some(menu.surface.id()));
        Ok(())
    })();

    stop.store(true, Ordering::Relaxed);
    let _ = pump.join();
    let _ = std::fs::remove_dir_all(&dir);
    outcome
}

/// A widget behind a window is drawn for nobody, but only if nothing shines through the window,
/// and it is paced as usual again the moment something does.
#[test]
fn a_widget_behind_a_solid_window_gets_no_callbacks() -> TestResult {
    use zwlr_layer_surface_v1::{Anchor, KeyboardInteractivity};
    let plain = |server: &mut HeadlessWaylandServer| {
        let _ = server
            .state_mut()
            .apply_config(still(TrellisConfig::default()));
    };
    with_session(
        "wayland-trellis-behind",
        plain,
        |client, queue, srv, dir| {
            let qh = queue.handle();
            let (window, xdg, _toplevel) = map_xdg_window(client, queue, dir, 0x8000_00ff)?;
            let place = with_server(srv, |s| s.wm_state().windows.first().map(|w| w.geometry))?
                .ok_or("no window")?;
            let (w, h) = (i32::try_from(place.width)?, i32::try_from(place.height)?);
            let buffer = solid_buffer(
                &client.shm.clone().ok_or("no wl_shm")?,
                &qh,
                dir,
                (w, h),
                0x8000_00ff,
            )?;
            xdg.set_window_geometry(0, 0, w, h);
            window.attach(Some(&buffer), 0, 0);
            window.commit();
            queue.roundtrip(client)?;

            let widget = create_layer(
                client,
                queue,
                "trellis-widget",
                zwlr_layer_shell_v1::Layer::Bottom,
                Anchor::Top | Anchor::Left,
                (100, 80),
                0,
                KeyboardInteractivity::None,
            )?;
            widget.layer.set_margin(200, 0, 0, 300);
            fill_layer(client, queue, dir, &widget, (100, 80), GREEN)?;

            // One new picture that asks for the next frame: is it answered once a frame was drawn?
            let served = |client: &mut Client,
                          queue: &mut EventQueue<Client>|
             -> Result<bool, Box<dyn std::error::Error>> {
                with_server(srv, HeadlessWaylandServer::send_frame_callbacks)??;
                queue.roundtrip(client)?;
                let before = client.frames;
                let _callback = widget.surface.frame(&qh, ());
                fill_layer(client, queue, dir, &widget, (100, 80), RED)?;
                with_server(srv, HeadlessWaylandServer::send_frame_callbacks)??;
                queue.roundtrip(client)?;
                Ok(client.frames > before)
            };
            assert!(served(client, queue)?, "it shines through");

            let compositor = client.compositor.clone().ok_or("no wl_compositor")?;
            let region = compositor.create_region(&qh, ());
            region.add(0, 0, w, h);
            window.set_opaque_region(Some(&region));
            window.commit();
            queue.roundtrip(client)?;
            assert!(!served(client, queue)?, "nobody sees it");

            // A hole in the region.
            region.subtract(310, 150, 20, 20);
            window.set_opaque_region(Some(&region));
            window.commit();
            queue.roundtrip(client)?;
            assert!(served(client, queue)?, "through the hole");
            Ok(())
        },
    )
}
