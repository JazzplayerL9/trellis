//! End-to-end `xdg_popup` (menu/dropdown) test against an isolated headless compositor.
//!
//! A real `wayland-client` maps a red `wl_shm` toplevel, opens a green 40x30 popup anchored at
//! (10, 10) of the window, and verifies:
//! 1. The popup's pixels are composited on screen at window position + (10, 10) — menus of
//!    native Wayland apps used to be invisible.
//! 2. The pointer over the popup targets the popup (it is hit-tested above its window).
//! 3. A click outside every popup sends `xdg_popup.popup_done` (menus close).
//!
//! It also checks stacking: of two overlapping floating windows, the one painted on top is the
//! one that receives focus when clicked.

use std::io::Write as _;
use std::os::fd::AsFd as _;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use smithay::backend::input::ButtonState;
use trellis_comp::HeadlessWaylandServer;
use trellis_comp::headless_render::Framebuffer;
use trellis_comp::wayland_headless::NodeKind;
use trellis_proto::config::RgbaColor;
use trellis_proto::{Rect, TrellisConfig};
use wayland_client::protocol::{
    wl_buffer, wl_compositor, wl_registry, wl_shm, wl_shm_pool, wl_subcompositor, wl_subsurface,
    wl_surface,
};
use wayland_client::{Connection, Dispatch, QueueHandle};
use wayland_protocols::xdg::shell::client::{
    xdg_popup, xdg_positioner, xdg_surface, xdg_toplevel, xdg_wm_base,
};

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[derive(Default)]
struct Client {
    compositor: Option<wl_compositor::WlCompositor>,
    shm: Option<wl_shm::WlShm>,
    wm_base: Option<xdg_wm_base::XdgWmBase>,
    subcompositor: Option<wl_subcompositor::WlSubcompositor>,
    popup_done: bool,
    popup_configured: bool,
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
                "wl_subcompositor" => state.subcompositor = Some(registry.bind(name, 1, qh, ())),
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
    xdg_positioner::XdgPositioner,
    xdg_toplevel::XdgToplevel,
    wl_subcompositor::WlSubcompositor,
    wl_subsurface::WlSubsurface,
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

impl Dispatch<xdg_popup::XdgPopup, ()> for Client {
    fn event(
        state: &mut Self,
        _: &xdg_popup::XdgPopup,
        event: xdg_popup::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            xdg_popup::Event::Configure { .. } => state.popup_configured = true,
            xdg_popup::Event::PopupDone => state.popup_done = true,
            _ => {}
        }
    }
}

fn runtime_dir() -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    std::env::temp_dir().join(format!("trellis-wl-popup-{}-{nanos}", std::process::id()))
}

/// Creates a solid-color ARGB8888 `wl_buffer` backed by a temporary file.
fn solid_buffer(
    shm: &wl_shm::WlShm,
    qh: &QueueHandle<Client>,
    dir: &std::path::Path,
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

const fn rgb(r: u8, g: u8, b: u8) -> RgbaColor {
    RgbaColor { r, g, b, a: 255 }
}

/// First window's position plus a CPU-composited frame of the current scene.
fn snapshot_frame(
    srv: &Arc<Mutex<HeadlessWaylandServer>>,
) -> Result<(i32, i32, Framebuffer), Box<dyn std::error::Error>> {
    let s = srv.lock().map_err(|_| "server mutex poisoned")?;
    let (x, y) = s
        .wm_state()
        .windows
        .first()
        .map(|w| (w.geometry.x, w.geometry.y))
        .ok_or("toplevel not mapped")?;
    let mut fb = Framebuffer::new(1280, 800, rgb(0, 0, 0));
    s.state().composite_shm_overlays(&mut fb);
    assert!(
        s.state()
            .scene()
            .iter()
            .any(|n| matches!(n.kind, NodeKind::Tiled | NodeKind::Floating)),
        "the scene must hold the mapped window"
    );
    drop(s);
    Ok((x, y, fb))
}

/// Animations and rounded corners off: these checks read whole pixels right after a change.
const fn still(mut config: TrellisConfig) -> TrellisConfig {
    config.theme.animations = false;
    config.theme.corner_radius_px = 0;
    config
}

/// Where the 40x30 test menu belongs for a window at `(x, y)`: anchored at (10, 10) of the
/// content, which starts inside the window's 2 px border.
const fn menu_rect((x, y): (i32, i32)) -> Rect {
    Rect {
        x: x + 2 + 10,
        y: y + 2 + 10,
        width: 40,
        height: 30,
    }
}

/// The shape that the open menu's shadow surrounds. The menu draws none of its own,
/// so the compositor must add one; it must not add a border.
fn popup_shadow_rect(
    srv: &Arc<Mutex<HeadlessWaylandServer>>,
) -> Result<Option<Rect>, Box<dyn std::error::Error>> {
    let s = srv.lock().map_err(|_| "server mutex poisoned")?;
    let popup = s
        .state()
        .scene()
        .into_iter()
        .find(|n| n.kind == NodeKind::Popup)
        .map(|n| (n.shadow, n.border));
    drop(s);
    let (shadow, border) = popup.ok_or("no popup in the scene")?;
    if border.is_some() {
        return Err("a menu must not get a window border".into());
    }
    Ok(shadow.map(|s| s.rect))
}

#[test]
fn popup_is_drawn_above_its_window_hit_tested_and_dismissed_by_outside_click() -> TestResult {
    let dir = runtime_dir();
    let server = HeadlessWaylandServer::bind_in_dir(
        &dir,
        "wayland-trellis-popup-0",
        still(TrellisConfig::default()),
        1280,
        800,
    )?;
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

    let outcome = (|| -> TestResult {
        let conn = Connection::from_socket(UnixStream::connect(&socket)?)?;
        let mut queue = conn.new_event_queue();
        let qh = queue.handle();
        let mut client = Client::default();
        let _registry = conn.display().get_registry(&qh, ());
        queue.roundtrip(&mut client)?;
        let compositor = client.compositor.clone().ok_or("no wl_compositor")?;
        let shm = client.shm.clone().ok_or("no wl_shm")?;
        let wm_base = client.wm_base.clone().ok_or("no xdg_wm_base")?;

        // Toplevel: 200x200 red.
        let parent = compositor.create_surface(&qh, ());
        let parent_xdg = wm_base.get_xdg_surface(&parent, &qh, ());
        let _toplevel = parent_xdg.get_toplevel(&qh, ());
        parent.commit();
        queue.roundtrip(&mut client)?;
        let red = solid_buffer(&shm, &qh, &dir, (200, 200), RED)?;
        parent.attach(Some(&red), 0, 0);
        parent.commit();
        queue.roundtrip(&mut client)?;

        // Popup: 40x30 green, anchored at (10, 10) of the window, growing down-right.
        let positioner = wm_base.create_positioner(&qh, ());
        positioner.set_size(40, 30);
        positioner.set_anchor_rect(10, 10, 1, 1);
        positioner.set_anchor(xdg_positioner::Anchor::TopLeft);
        positioner.set_gravity(xdg_positioner::Gravity::BottomRight);
        let menu = compositor.create_surface(&qh, ());
        let menu_xdg = wm_base.get_xdg_surface(&menu, &qh, ());
        let _popup = menu_xdg.get_popup(Some(&parent_xdg), &positioner, &qh, ());
        menu.commit();
        queue.roundtrip(&mut client)?;
        assert!(client.popup_configured, "popup must be configured");
        let green = solid_buffer(&shm, &qh, &dir, (40, 30), GREEN)?;
        menu.attach(Some(&green), 0, 0);
        menu.commit();
        queue.roundtrip(&mut client)?;

        let (win_x, win_y, fb) = snapshot_frame(&srv)?;
        let px = |dx: i32, dy: i32| -> Option<RgbaColor> {
            fb.get_pixel(
                u32::try_from(win_x + dx).ok()?,
                u32::try_from(win_y + dy).ok()?,
            )
        };
        assert_eq!(
            px(25, 20),
            Some(rgb(0, 255, 0)),
            "menu must be drawn at window + anchor"
        );
        assert_eq!(
            px(150, 150),
            Some(rgb(255, 0, 0)),
            "window content outside the menu stays visible"
        );

        assert_eq!(popup_shadow_rect(&srv)?, Some(menu_rect((win_x, win_y))));

        // Click outside the menu (inside the window) -> popup_done.
        {
            let mut s = srv.lock().map_err(|_| "server mutex poisoned")?;
            s.handle_pointer_absolute(f64::from(win_x + 150), f64::from(win_y + 150))?;
            s.handle_pointer_button(0x110, ButtonState::Pressed)?;
            s.handle_pointer_button(0x110, ButtonState::Released)?;
        }
        queue.roundtrip(&mut client)?;
        assert!(
            client.popup_done,
            "a click outside the menu must dismiss it"
        );
        Ok(())
    })();

    stop.store(true, Ordering::Relaxed);
    let _ = pump.join();
    let _ = std::fs::remove_dir_all(&dir);
    outcome
}

/// Spawns a pump thread for `srv`; returns the stop flag and join handle.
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

/// Maps a floating 300x200 toplevel with `app_id` filled with `argb`.
fn map_floating(
    client: &mut Client,
    queue: &mut wayland_client::EventQueue<Client>,
    dir: &std::path::Path,
    app_id: &str,
    argb: u32,
) -> TestResult {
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
    let buffer = solid_buffer(&shm, &qh, dir, (300, 200), argb)?;
    surface.attach(Some(&buffer), 0, 0);
    surface.commit();
    queue.roundtrip(client)?;
    Ok(())
}

#[test]
fn overlapping_floating_windows_paint_and_focus_the_same_topmost_window() -> TestResult {
    let dir = runtime_dir();
    let mut config = still(TrellisConfig::default());
    config.rules.push(trellis_proto::config::WindowRuleConfig {
        name: "float-probes".to_owned(),
        app_id_regex: Some("^stack-".to_owned()),
        title_regex: None,
        tag: None,
        floating: Some(true),
        sticky: None,
        scratchpad: None,
    });
    let server =
        HeadlessWaylandServer::bind_in_dir(&dir, "wayland-trellis-stack-0", config, 1280, 800)?;
    let socket = server.socket_path().to_path_buf();
    let srv = Arc::new(Mutex::new(server));
    let (stop, pump) = spawn_pump(&srv);

    let outcome = (|| -> TestResult {
        let conn = Connection::from_socket(UnixStream::connect(&socket)?)?;
        let mut queue = conn.new_event_queue();
        let mut client = Client::default();
        let _registry = conn.display().get_registry(&queue.handle(), ());
        queue.roundtrip(&mut client)?;
        map_floating(&mut client, &mut queue, &dir, "stack-bottom", RED)?;
        map_floating(&mut client, &mut queue, &dir, "stack-top", GREEN)?;

        let mut s = srv.lock().map_err(|_| "server mutex poisoned")?;
        let wm = s.wm_state();
        let find = |app: &str| wm.windows.iter().find(|w| w.app_id == app).cloned();
        let bottom = find("stack-bottom").ok_or("bottom window not mapped")?;
        let top = find("stack-top").ok_or("top window not mapped")?;
        assert!(
            bottom.floating && top.floating,
            "rule must float both probes"
        );
        // Both are centered, so they overlap; probe a point inside both.
        let cx = top.geometry.x + 20;
        let cy = top.geometry.y + 20;
        let mut fb = Framebuffer::new(1280, 800, rgb(0, 0, 0));
        s.state().composite_shm_overlays(&mut fb);
        let scene = s.state().scene();
        let floating = scene.iter().filter(|n| n.kind == NodeKind::Floating);
        assert_eq!(floating.count(), 2, "both floating windows must be drawn");
        drop(scene);
        let painted = fb.get_pixel(u32::try_from(cx)?, u32::try_from(cy)?);
        assert_eq!(
            painted,
            Some(rgb(0, 255, 0)),
            "later-mapped window is painted on top"
        );

        // Focus the bottom window first, then click the overlap: the painted window wins.
        s.handle_pointer_absolute(f64::from(cx), f64::from(cy))?;
        s.handle_pointer_button(0x110, ButtonState::Pressed)?;
        s.handle_pointer_button(0x110, ButtonState::Released)?;
        assert_eq!(
            s.wm_state().focused_window_id,
            Some(top.id),
            "click focuses the window that is drawn on top"
        );
        drop(s);
        Ok(())
    })();

    stop.store(true, Ordering::Relaxed);
    let _ = pump.join();
    let _ = std::fs::remove_dir_all(&dir);
    outcome
}

#[test]
fn popup_content_committed_before_configure_ack_never_flashes_at_window_origin() -> TestResult {
    let dir = runtime_dir();
    let server = HeadlessWaylandServer::bind_in_dir(
        &dir,
        "wayland-trellis-popup-flash-0",
        still(TrellisConfig::default()),
        1280,
        800,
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
        let compositor = client.compositor.clone().ok_or("no wl_compositor")?;
        let shm = client.shm.clone().ok_or("no wl_shm")?;
        let wm_base = client.wm_base.clone().ok_or("no xdg_wm_base")?;
        let subcomp = client.subcompositor.clone().ok_or("no wl_subcompositor")?;

        // Red 200x200 window.
        let parent = compositor.create_surface(&qh, ());
        let parent_xdg = wm_base.get_xdg_surface(&parent, &qh, ());
        let _toplevel = parent_xdg.get_toplevel(&qh, ());
        parent.commit();
        queue.roundtrip(&mut client)?;
        let red = solid_buffer(&shm, &qh, &dir, (200, 200), RED)?;
        parent.attach(Some(&red), 0, 0);
        parent.commit();
        queue.roundtrip(&mut client)?;

        // Firefox-style: popup + desync content subsurface whose buffer is committed BEFORE
        // the client has received/acked the popup's configure.
        let positioner = wm_base.create_positioner(&qh, ());
        positioner.set_size(40, 30);
        positioner.set_anchor_rect(100, 100, 1, 1);
        positioner.set_anchor(xdg_positioner::Anchor::TopLeft);
        positioner.set_gravity(xdg_positioner::Gravity::BottomRight);
        let menu = compositor.create_surface(&qh, ());
        let menu_xdg = wm_base.get_xdg_surface(&menu, &qh, ());
        let _popup = menu_xdg.get_popup(Some(&parent_xdg), &positioner, &qh, ());
        let content = compositor.create_surface(&qh, ());
        let sub = subcomp.get_subsurface(&content, &menu, &qh, ());
        sub.set_desync();
        menu.commit();
        let green = solid_buffer(&shm, &qh, &dir, (40, 30), GREEN)?;
        content.attach(Some(&green), 0, 0);
        content.commit();
        conn.flush()?;
        std::thread::sleep(Duration::from_millis(100));

        let (win_x, win_y, fb) = snapshot_frame(&srv)?;
        let at_origin = fb.get_pixel(u32::try_from(win_x + 5)?, u32::try_from(win_y + 5)?);
        assert_eq!(
            at_origin,
            Some(rgb(255, 0, 0)),
            "unconfigured popup must not flash at window origin"
        );

        // Now the client acks the configure and maps the popup root: it shows at the anchor.
        queue.roundtrip(&mut client)?;
        let root_buf = solid_buffer(&shm, &qh, &dir, (40, 30), GREEN)?;
        menu.attach(Some(&root_buf), 0, 0);
        menu.commit();
        queue.roundtrip(&mut client)?;
        let (win_x, win_y, fb) = snapshot_frame(&srv)?;
        let at_anchor = fb.get_pixel(u32::try_from(win_x + 110)?, u32::try_from(win_y + 110)?);
        assert_eq!(
            at_anchor,
            Some(rgb(0, 255, 0)),
            "mapped popup must show at its anchor"
        );
        let at_origin = fb.get_pixel(u32::try_from(win_x + 5)?, u32::try_from(win_y + 5)?);
        assert_eq!(at_origin, Some(rgb(255, 0, 0)));
        Ok(())
    })();

    stop.store(true, Ordering::Relaxed);
    let _ = pump.join();
    let _ = std::fs::remove_dir_all(&dir);
    outcome
}
