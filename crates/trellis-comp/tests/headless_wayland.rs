//! End-to-end isolated Wayland client <-> Smithay headless compositor integration test.
//!
//! Boots a real [`HeadlessWaylandServer`] inside a throwaway `/tmp/trellis-wl-test-*`
//! directory (never touching the host desktop's `WAYLAND_DISPLAY` or `~/.config`), connects
//! a real `wayland-client`, and verifies:
//! 1. `wl_compositor`, `wl_output` (`HEADLESS-0`), `xdg_wm_base`,
//!    `zxdg_decoration_manager_v1`, and `zwlr_layer_shell_v1` globals are advertised.
//! 2. Mapping two `xdg_toplevel` windows negotiates `ServerSide` decorations and computes
//!    exact `dwl` master-stack tiled geometries (`mfact = 0.55`, gaps, bar work area).
//! 3. Destroying the second window automatically reconfigures the first back to full width.
//! 4. Creating a `wlr-layer-shell` bar surface receives an exact output-width configure.

use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use trellis_comp::{ActionOutcome, GatedProtocol, HeadlessWaylandServer, KeyModifiers, KeySymbol};
use trellis_proto::{ClientRole, TrellisConfig};
use wayland_client::protocol::{
    wl_callback, wl_compositor, wl_keyboard, wl_output, wl_pointer, wl_registry, wl_seat,
    wl_surface,
};
use wayland_client::{Connection, Dispatch, QueueHandle};
use wayland_protocols::ext::idle_notify::v1::client::{
    ext_idle_notification_v1, ext_idle_notifier_v1,
};
use wayland_protocols::ext::session_lock::v1::client::{
    ext_session_lock_manager_v1, ext_session_lock_surface_v1, ext_session_lock_v1,
};
use wayland_protocols::xdg::decoration::zv1::client::{
    zxdg_decoration_manager_v1, zxdg_toplevel_decoration_v1,
};
use wayland_protocols::xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base};
use wayland_protocols_wlr::layer_shell::v1::client::{zwlr_layer_shell_v1, zwlr_layer_surface_v1};

#[derive(Default)]
struct TestClientState {
    compositor: Option<wl_compositor::WlCompositor>,
    wm_base: Option<xdg_wm_base::XdgWmBase>,
    decoration_mgr: Option<zxdg_decoration_manager_v1::ZxdgDecorationManagerV1>,
    layer_shell: Option<zwlr_layer_shell_v1::ZwlrLayerShellV1>,
    lock_manager: Option<ext_session_lock_manager_v1::ExtSessionLockManagerV1>,
    idle_notifier: Option<ext_idle_notifier_v1::ExtIdleNotifierV1>,
    idle_idled_count: usize,
    idle_resumed_count: usize,
    seat: Option<wl_seat::WlSeat>,
    bound_output: Option<wl_output::WlOutput>,
    outputs_seen: usize,
    decoration_modes: Vec<zxdg_toplevel_decoration_v1::Mode>,
    toplevel_sizes: Vec<(u32, i32, i32)>,
    closed_toplevels: Vec<u32>,
    layer_sizes: Vec<(u32, u32)>,
    lock_confirmed: bool,
    lock_finished: bool,
    lock_surface_sizes: Vec<(u32, u32)>,
    keys_received: Vec<u32>,
    keys_released: Vec<u32>,
    pointer_entered: usize,
    pointer_buttons: Vec<u32>,
    frame_callbacks_done: usize,
    advertised_globals: Vec<(String, u32)>,
}

impl Dispatch<wl_registry::WlRegistry, ()> for TestClientState {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        (): &(),
        _conn: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
        {
            state.advertised_globals.push((interface.clone(), version));
            match interface.as_str() {
                "wl_compositor" => {
                    state.compositor = Some(registry.bind(name, version.min(4), qh, ()));
                }
                "xdg_wm_base" => {
                    state.wm_base = Some(registry.bind(name, version.min(2), qh, ()));
                }
                "zxdg_decoration_manager_v1" => {
                    state.decoration_mgr = Some(registry.bind(name, version.min(1), qh, ()));
                }
                "zwlr_layer_shell_v1" => {
                    state.layer_shell = Some(registry.bind(name, version.min(4), qh, ()));
                }
                "ext_session_lock_manager_v1" => {
                    state.lock_manager = Some(registry.bind(name, version.min(1), qh, ()));
                }
                "ext_idle_notifier_v1" => {
                    state.idle_notifier = Some(registry.bind(name, version.min(2), qh, ()));
                }
                "wl_seat" => {
                    state.seat = Some(registry.bind(name, version.min(7), qh, ()));
                }
                "wl_output" => {
                    let out: wl_output::WlOutput = registry.bind(name, version.min(4), qh, ());
                    state.bound_output = Some(out);
                    state.outputs_seen += 1;
                }
                _ => {}
            }
        }
    }
}

impl Dispatch<wl_compositor::WlCompositor, ()> for TestClientState {
    fn event(
        _: &mut Self,
        _: &wl_compositor::WlCompositor,
        _: wl_compositor::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_surface::WlSurface, ()> for TestClientState {
    fn event(
        _: &mut Self,
        _: &wl_surface::WlSurface,
        _: wl_surface::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_output::WlOutput, ()> for TestClientState {
    fn event(
        _: &mut Self,
        _: &wl_output::WlOutput,
        _: wl_output::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<xdg_wm_base::XdgWmBase, ()> for TestClientState {
    fn event(
        _: &mut Self,
        wm_base: &xdg_wm_base::XdgWmBase,
        event: xdg_wm_base::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            wm_base.pong(serial);
        }
    }
}

impl Dispatch<xdg_surface::XdgSurface, u32> for TestClientState {
    fn event(
        _: &mut Self,
        surface: &xdg_surface::XdgSurface,
        event: xdg_surface::Event,
        _: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            surface.ack_configure(serial);
        }
    }
}

impl Dispatch<xdg_toplevel::XdgToplevel, u32> for TestClientState {
    fn event(
        state: &mut Self,
        _: &xdg_toplevel::XdgToplevel,
        event: xdg_toplevel::Event,
        tag: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            xdg_toplevel::Event::Configure { width, height, .. } => {
                state.toplevel_sizes.push((*tag, width, height));
            }
            xdg_toplevel::Event::Close => {
                state.closed_toplevels.push(*tag);
            }
            _ => {}
        }
    }
}

impl Dispatch<zxdg_decoration_manager_v1::ZxdgDecorationManagerV1, ()> for TestClientState {
    fn event(
        _: &mut Self,
        _: &zxdg_decoration_manager_v1::ZxdgDecorationManagerV1,
        _: zxdg_decoration_manager_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<zxdg_toplevel_decoration_v1::ZxdgToplevelDecorationV1, ()> for TestClientState {
    fn event(
        state: &mut Self,
        _: &zxdg_toplevel_decoration_v1::ZxdgToplevelDecorationV1,
        event: zxdg_toplevel_decoration_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zxdg_toplevel_decoration_v1::Event::Configure { mode } = event
            && let wayland_client::WEnum::Value(val) = mode
        {
            state.decoration_modes.push(val);
        }
    }
}

impl Dispatch<zwlr_layer_shell_v1::ZwlrLayerShellV1, ()> for TestClientState {
    fn event(
        _: &mut Self,
        _: &zwlr_layer_shell_v1::ZwlrLayerShellV1,
        _: zwlr_layer_shell_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<zwlr_layer_surface_v1::ZwlrLayerSurfaceV1, ()> for TestClientState {
    fn event(
        state: &mut Self,
        surface: &zwlr_layer_surface_v1::ZwlrLayerSurfaceV1,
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
            surface.ack_configure(serial);
            state.layer_sizes.push((width, height));
        }
    }
}

impl Dispatch<ext_session_lock_manager_v1::ExtSessionLockManagerV1, ()> for TestClientState {
    fn event(
        _: &mut Self,
        _: &ext_session_lock_manager_v1::ExtSessionLockManagerV1,
        _: ext_session_lock_manager_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ext_session_lock_v1::ExtSessionLockV1, ()> for TestClientState {
    fn event(
        state: &mut Self,
        _: &ext_session_lock_v1::ExtSessionLockV1,
        event: ext_session_lock_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            ext_session_lock_v1::Event::Locked => state.lock_confirmed = true,
            ext_session_lock_v1::Event::Finished => state.lock_finished = true,
            _ => {}
        }
    }
}

impl Dispatch<ext_session_lock_surface_v1::ExtSessionLockSurfaceV1, ()> for TestClientState {
    fn event(
        state: &mut Self,
        surface: &ext_session_lock_surface_v1::ExtSessionLockSurfaceV1,
        event: ext_session_lock_surface_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let ext_session_lock_surface_v1::Event::Configure {
            serial,
            width,
            height,
        } = event
        {
            surface.ack_configure(serial);
            state.lock_surface_sizes.push((width, height));
        }
    }
}

impl Dispatch<ext_idle_notifier_v1::ExtIdleNotifierV1, ()> for TestClientState {
    fn event(
        _: &mut Self,
        _: &ext_idle_notifier_v1::ExtIdleNotifierV1,
        _: ext_idle_notifier_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ext_idle_notification_v1::ExtIdleNotificationV1, ()> for TestClientState {
    fn event(
        state: &mut Self,
        _: &ext_idle_notification_v1::ExtIdleNotificationV1,
        event: ext_idle_notification_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            ext_idle_notification_v1::Event::Idled => state.idle_idled_count += 1,
            ext_idle_notification_v1::Event::Resumed => state.idle_resumed_count += 1,
            _ => {}
        }
    }
}

impl Dispatch<wl_seat::WlSeat, ()> for TestClientState {
    fn event(
        _: &mut Self,
        _: &wl_seat::WlSeat,
        _: wl_seat::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_keyboard::WlKeyboard, ()> for TestClientState {
    fn event(
        state: &mut Self,
        _: &wl_keyboard::WlKeyboard,
        event: wl_keyboard::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_keyboard::Event::Key {
            key,
            state: key_state,
            ..
        } = event
        {
            if key_state == wayland_client::WEnum::Value(wl_keyboard::KeyState::Released) {
                state.keys_released.push(key);
            } else {
                state.keys_received.push(key);
            }
        }
    }
}

impl Dispatch<wl_pointer::WlPointer, ()> for TestClientState {
    fn event(
        state: &mut Self,
        _: &wl_pointer::WlPointer,
        event: wl_pointer::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_pointer::Event::Enter { .. } => state.pointer_entered += 1,
            wl_pointer::Event::Button { button, .. } => state.pointer_buttons.push(button),
            _ => {}
        }
    }
}

impl Dispatch<wl_callback::WlCallback, ()> for TestClientState {
    fn event(
        state: &mut Self,
        _: &wl_callback::WlCallback,
        event: wl_callback::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if matches!(event, wl_callback::Event::Done { .. }) {
            state.frame_callbacks_done += 1;
        }
    }
}

fn isolated_runtime_dir(label: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    std::env::temp_dir().join(format!("trellis-wl-{label}-{}-{nanos}", std::process::id()))
}

/// The default config with 6 px gaps, which the tile sizes in these tests are computed from.
fn six_px_gaps() -> TrellisConfig {
    let mut config = TrellisConfig::default();
    config.tiling.inner_gap_px = 6;
    config.tiling.outer_gap_px = 6;
    config
}

#[expect(
    clippy::too_many_lines,
    reason = "long linear E2E script; split in the unwrap-free rewrite"
)]
#[test]
fn real_wayland_client_negotiates_ssd_tiling_and_layer_shell_headlessly()
-> Result<(), Box<dyn std::error::Error>> {
    let runtime_dir = isolated_runtime_dir("e2e");
    let mut server = HeadlessWaylandServer::bind_in_dir(
        &runtime_dir,
        "wayland-trellis-test-0",
        six_px_gaps(),
        1920,
        1080,
    )?;
    let socket_path = server.socket_path().to_path_buf();

    let stop = Arc::new(AtomicBool::new(false));
    let stop_bg = Arc::clone(&stop);
    let server_thread = std::thread::spawn(move || {
        let _ = server.run_until(Duration::from_millis(2), |_| {
            stop_bg.load(Ordering::Relaxed)
        });
        server.wm_state()
    });

    // Connect a REAL Wayland client to our isolated headless socket!
    let stream = UnixStream::connect(&socket_path)?;
    let conn = Connection::from_socket(stream)?;
    let mut queue = conn.new_event_queue();
    let qh = queue.handle();
    let mut state = TestClientState::default();

    let _registry = conn.display().get_registry(&qh, ());
    queue.roundtrip(&mut state)?;

    assert_eq!(state.outputs_seen, 1);
    let comp = state.compositor.clone().ok_or("wl_compositor bound")?;
    let wm_base = state.wm_base.clone().ok_or("xdg_wm_base bound")?;
    let dec_mgr = state
        .decoration_mgr
        .clone()
        .ok_or("zxdg_decoration_manager_v1 bound")?;
    let layer_shell = state
        .layer_shell
        .clone()
        .ok_or("zwlr_layer_shell_v1 bound")?;

    // 1. Create a wlr-layer-shell top bar surface with Top|Left|Right anchors and exclusive zone.
    let bar_wl = comp.create_surface(&qh, ());
    let bar_layer = layer_shell.get_layer_surface(
        &bar_wl,
        None,
        zwlr_layer_shell_v1::Layer::Top,
        "trellis-bar".to_owned(),
        &qh,
        (),
    );
    bar_layer.set_anchor(
        zwlr_layer_surface_v1::Anchor::Top
            | zwlr_layer_surface_v1::Anchor::Left
            | zwlr_layer_surface_v1::Anchor::Right,
    );
    bar_layer.set_size(0, 28);
    bar_layer.set_exclusive_zone(28);
    bar_wl.commit();
    queue.roundtrip(&mut state)?;
    assert_eq!(state.layer_sizes.last(), Some(&(1920, 28)));

    // 2. Map Window 1 -> receives ServerSide decoration + the full tiled work area
    //    (1908x1040) minus its 2px border on each side (1904x1036).
    let s1 = comp.create_surface(&qh, ());
    let x1 = wm_base.get_xdg_surface(&s1, &qh, 1);
    let t1 = x1.get_toplevel(&qh, 1);
    let d1 = dec_mgr.get_toplevel_decoration(&t1, &qh, ());
    d1.set_mode(zxdg_toplevel_decoration_v1::Mode::ClientSide); // Ask for CSD; compositor enforces SSD!
    s1.commit();
    queue.roundtrip(&mut state)?;

    assert_eq!(
        state.decoration_modes.last(),
        Some(&zxdg_toplevel_decoration_v1::Mode::ServerSide),
        "compositor must enforce ServerSide decorations"
    );
    assert_eq!(
        state
            .toplevel_sizes
            .iter()
            .rev()
            .find(|(id, _, _)| *id == 1),
        Some(&(1, 1904, 1036))
    );

    // 3. Map Window 2 -> master-stack splits 1914px (1908px and half the 6px inner gap on each
    //    side, `trellis_layout::Gaps`) at mfact=0.55: 1053px + 861px. Each loses the 6px gap
    //    (1047px, 855px) and 4px of border.
    let s2 = comp.create_surface(&qh, ());
    let x2 = wm_base.get_xdg_surface(&s2, &qh, 2);
    let t2 = x2.get_toplevel(&qh, 2);
    s2.commit();
    queue.roundtrip(&mut state)?;

    assert_eq!(
        state
            .toplevel_sizes
            .iter()
            .rev()
            .find(|(id, _, _)| *id == 1),
        Some(&(1, 1043, 1036))
    );
    assert_eq!(
        state
            .toplevel_sizes
            .iter()
            .rev()
            .find(|(id, _, _)| *id == 2),
        Some(&(2, 851, 1036))
    );

    // 4. Destroy Window 2 -> Window 1 re-expands to full width.
    t2.destroy();
    x2.destroy();
    s2.destroy();
    queue.roundtrip(&mut state)?;
    assert_eq!(
        state
            .toplevel_sizes
            .iter()
            .rev()
            .find(|(id, _, _)| *id == 1),
        Some(&(1, 1904, 1036))
    );

    bar_layer.destroy();
    bar_wl.destroy();
    d1.destroy();
    t1.destroy();
    x1.destroy();
    s1.destroy();
    queue.roundtrip(&mut state)?;

    stop.store(true, Ordering::Relaxed);
    let final_wm = server_thread
        .join()
        .map_err(|_| "headless server thread panicked")?;
    assert_eq!(final_wm.windows, Vec::new());

    let _ = std::fs::remove_dir_all(&runtime_dir);
    Ok(())
}

fn press_key(
    shared_srv: &Arc<Mutex<HeadlessWaylandServer>>,
    mods: KeyModifiers,
    key: KeySymbol,
) -> Result<Option<ActionOutcome>, Box<dyn std::error::Error>> {
    let mut srv = shared_srv.lock().map_err(|_| "server mutex poisoned")?;
    let res = srv.simulate_key(mods, key)?;
    drop(srv);
    Ok(res)
}

fn latest_size(state: &TestClientState, id: u32) -> Option<(i32, i32)> {
    state
        .toplevel_sizes
        .iter()
        .rev()
        .find(|(wid, _, _)| *wid == id)
        .map(|(_, w, h)| (*w, *h))
}

#[test]
fn simulated_keybinds_drive_real_wayland_mfact_monocle_privacy_and_close()
-> Result<(), Box<dyn std::error::Error>> {
    let runtime_dir = isolated_runtime_dir("simkeys");
    let server = HeadlessWaylandServer::bind_in_dir(
        &runtime_dir,
        "wayland-trellis-sim-0",
        six_px_gaps(),
        1920,
        1080,
    )?;
    let socket_path = server.socket_path().to_path_buf();
    let shared_srv = Arc::new(Mutex::new(server));

    let stop = Arc::new(AtomicBool::new(false));
    let stop_bg = Arc::clone(&stop);
    let srv_bg = Arc::clone(&shared_srv);
    let bg = std::thread::spawn(move || {
        while !stop_bg.load(Ordering::Relaxed) {
            if let Ok(mut guard) = srv_bg.lock() {
                let _ = guard.pump_once();
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    });

    let stream = UnixStream::connect(&socket_path)?;
    let conn = Connection::from_socket(stream)?;
    let mut queue = conn.new_event_queue();
    let qh = queue.handle();
    let mut state = TestClientState::default();
    let _registry = conn.display().get_registry(&qh, ());
    queue.roundtrip(&mut state)?;

    let comp = state.compositor.clone().ok_or("wl_compositor")?;
    let wm_base = state.wm_base.clone().ok_or("xdg_wm_base")?;

    // Map two real Wayland toplevel windows -> starts at mfact = 0.55 (1047 + 855).
    let s1 = comp.create_surface(&qh, ());
    let x1 = wm_base.get_xdg_surface(&s1, &qh, 1);
    let t1 = x1.get_toplevel(&qh, 1);
    s1.commit();
    let s2 = comp.create_surface(&qh, ());
    let x2 = wm_base.get_xdg_surface(&s2, &qh, 2);
    let t2 = x2.get_toplevel(&qh, 2);
    s2.commit();
    queue.roundtrip(&mut state)?;

    // 1. Simulate Super+L (widen master by +0.05 -> mfact=0.60 -> 1142px + 760px,
    //    each minus 4px of border).
    assert_eq!(
        press_key(&shared_srv, KeyModifiers::SUPER, KeySymbol::Letter('l'))?,
        Some(ActionOutcome::RelayoutRequired)
    );
    queue.roundtrip(&mut state)?;
    assert_eq!(latest_size(&state, 1), Some((1138, 1036)));
    assert_eq!(latest_size(&state, 2), Some((756, 1036)));

    // 2. Simulate Super+M (Monocle) -> both real Wayland windows expand to 1908x1040 (minus the border).
    assert_eq!(
        press_key(&shared_srv, KeyModifiers::SUPER, KeySymbol::Letter('m'))?,
        Some(ActionOutcome::RelayoutRequired)
    );
    queue.roundtrip(&mut state)?;
    assert_eq!(latest_size(&state, 1), Some((1904, 1036)));
    assert_eq!(latest_size(&state, 2), Some((1904, 1036)));

    // 3. Simulate Super+Shift+P (Immutable Privacy Blackout chord) -> AI screencopy blocked!
    let privacy_outcome = press_key(
        &shared_srv,
        KeyModifiers::SUPER_SHIFT,
        KeySymbol::Letter('p'),
    )?;
    assert!(matches!(privacy_outcome, Some(ActionOutcome::PrivacyChanged(p)) if p.active));
    let ai_allowed = {
        let srv = shared_srv.lock().map_err(|_| "server mutex poisoned")?;
        let allowed = srv
            .state()
            .core
            .privacy_gate()
            .allows_protocol(ClientRole::AiAgent, GatedProtocol::Screencopy);
        drop(srv);
        allowed
    };
    assert!(!ai_allowed);

    // 4. Simulate Super+Shift+Q (Close Focused -> window 2 receives real xdg_toplevel::Close!).
    let close_outcome = press_key(
        &shared_srv,
        KeyModifiers::SUPER_SHIFT,
        KeySymbol::Letter('q'),
    )?;
    assert!(matches!(
        close_outcome,
        Some(ActionOutcome::CloseWindowRequested(_))
    ));
    queue.roundtrip(&mut state)?;
    assert_eq!(state.closed_toplevels, vec![2]);

    t2.destroy();
    x2.destroy();
    s2.destroy();
    t1.destroy();
    x1.destroy();
    s1.destroy();
    queue.roundtrip(&mut state)?;

    stop.store(true, Ordering::Relaxed);
    let _ = bg.join();
    let _ = std::fs::remove_dir_all(&runtime_dir);
    Ok(())
}

#[test]
fn ext_session_lock_engages_privacy_configures_full_output_and_unlocks()
-> Result<(), Box<dyn std::error::Error>> {
    let runtime_dir = isolated_runtime_dir("session-lock");
    let server = HeadlessWaylandServer::bind_in_dir(
        &runtime_dir,
        "wayland-trellis-lock-0",
        six_px_gaps(),
        1920,
        1080,
    )?;
    let socket_path = server.socket_path().to_path_buf();
    let shared_srv = Arc::new(Mutex::new(server));

    let stop = Arc::new(AtomicBool::new(false));
    let stop_bg = Arc::clone(&stop);
    let srv_bg = Arc::clone(&shared_srv);
    let bg = std::thread::spawn(move || {
        while !stop_bg.load(Ordering::Relaxed) {
            if let Ok(mut guard) = srv_bg.lock() {
                let _ = guard.pump_once();
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    });

    let stream = UnixStream::connect(&socket_path)?;
    let conn = Connection::from_socket(stream)?;
    let mut queue = conn.new_event_queue();
    let qh = queue.handle();
    let mut state = TestClientState::default();
    let _registry = conn.display().get_registry(&qh, ());
    queue.roundtrip(&mut state)?;

    let comp = state.compositor.clone().ok_or("wl_compositor")?;
    let lock_mgr = state
        .lock_manager
        .clone()
        .ok_or("ext_session_lock_manager_v1 bound")?;
    let output = state.bound_output.clone().ok_or("wl_output bound")?;

    // 1. Acquire real ext-session-lock-v1 lock -> compositor confirms locked & engages PrivacyGate!
    let lock = lock_mgr.lock(&qh, ());
    queue.roundtrip(&mut state)?;
    assert!(
        state.lock_confirmed,
        "compositor must send ext_session_lock_v1::locked"
    );
    assert!(!state.lock_finished);

    let (locked_now, ai_blocked) = {
        let srv = shared_srv.lock().map_err(|_| "server mutex poisoned")?;
        let locked = srv.state().is_session_locked();
        let blocked = !srv
            .state()
            .core
            .privacy_gate()
            .allows_protocol(ClientRole::AiAgent, GatedProtocol::Screencopy);
        drop(srv);
        (locked, blocked)
    };
    assert!(locked_now);
    assert!(
        ai_blocked,
        "session lock must immediately block AI screencopy"
    );

    // 2. Create full-output lock surface -> receives 1920x1080 configure and records commit!
    let lock_wl = comp.create_surface(&qh, ());
    let lock_surface = lock.get_lock_surface(&lock_wl, &output, &qh, ());
    queue.roundtrip(&mut state)?;
    assert_eq!(state.lock_surface_sizes, vec![(1920, 1080)]);

    lock_wl.commit();
    queue.roundtrip(&mut state)?;
    let committed = {
        let srv = shared_srv.lock().map_err(|_| "server mutex poisoned")?;
        let res = srv.state().is_lock_surface_committed() && srv.state().lock_surface_count() == 1;
        drop(srv);
        res
    };
    assert!(
        committed,
        "lock surface commit must be tracked for zero-flash sleep handshake"
    );

    // 3. Unlock cleanly -> releases session lock & ScreenLock privacy while keeping clipboard mask!
    lock_surface.destroy();
    lock_wl.destroy();
    lock.unlock_and_destroy();
    queue.roundtrip(&mut state)?;

    let (still_locked, privacy_after) = {
        let srv = shared_srv.lock().map_err(|_| "server mutex poisoned")?;
        let res = (
            srv.state().is_session_locked(),
            srv.state().core.privacy_gate().state(),
        );
        drop(srv);
        res
    };
    assert!(!still_locked);
    assert!(!privacy_after.active);
    assert!(
        privacy_after.clipboard_masked,
        "clipboard must remain masked after screen unlock until next user copy"
    );

    stop.store(true, Ordering::Relaxed);
    let _ = bg.join();
    let _ = std::fs::remove_dir_all(&runtime_dir);
    Ok(())
}

/// A connected test client: connection, its event queue + handle, and bound-global state.
type TestClient = (
    Connection,
    wayland_client::EventQueue<TestClientState>,
    QueueHandle<TestClientState>,
    TestClientState,
);

/// Connects a fresh Wayland client to `socket_path` and binds its globals.
fn connect_client(socket_path: &std::path::Path) -> Result<TestClient, Box<dyn std::error::Error>> {
    let conn = Connection::from_socket(UnixStream::connect(socket_path)?)?;
    let mut queue = conn.new_event_queue();
    let qh = queue.handle();
    let mut state = TestClientState::default();
    let _registry = conn.display().get_registry(&qh, ());
    queue.roundtrip(&mut state)?;
    Ok((conn, queue, qh, state))
}

fn server_locked(
    shared_srv: &Arc<Mutex<HeadlessWaylandServer>>,
) -> Result<bool, Box<dyn std::error::Error>> {
    let srv = shared_srv.lock().map_err(|_| "server mutex poisoned")?;
    Ok(srv.state().is_session_locked())
}

#[test]
fn logind_hears_about_the_lock_screen_from_its_real_state() -> Result<(), Box<dyn std::error::Error>>
{
    let bus = trellis_test_support::PrivateBus::start("locked-hint")?;
    let logind = trellis_test_support::FakeLogind::start(&bus)?;
    let hints = |wanted: &[bool]| {
        let deadline = Instant::now() + Duration::from_secs(10);
        while logind.locked_hints() != wanted && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(logind.locked_hints(), wanted);
    };
    let runtime_dir = isolated_runtime_dir("locked-hint");
    let mut server = HeadlessWaylandServer::bind_in_dir(
        &runtime_dir,
        "wayland-trellis-locked-hint-0",
        six_px_gaps(),
        640,
        480,
    )?;
    server.enable_locked_hint(trellis_comp::logind::LogindBus::at(bus.address()));
    let socket_path = server.socket_path().to_path_buf();
    let shared_srv = Arc::new(Mutex::new(server));
    let stop = Arc::new(AtomicBool::new(false));
    let (stop_bg, srv_bg) = (Arc::clone(&stop), Arc::clone(&shared_srv));
    let bg = std::thread::spawn(move || {
        while !stop_bg.load(Ordering::Relaxed) {
            if let Ok(mut guard) = srv_bg.lock() {
                let _ = guard.pump_once();
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    });
    hints(&[false]);

    let (_conn, mut queue, qh, mut state) = connect_client(&socket_path)?;
    let manager = state.lock_manager.clone().ok_or("no lock manager")?;
    let lock = manager.lock(&qh, ());
    queue.roundtrip(&mut state)?;
    assert!(state.lock_confirmed);
    hints(&[false, true]);
    lock.unlock_and_destroy();
    queue.roundtrip(&mut state)?;
    hints(&[false, true, false]);

    // A locker that dies without unlocking leaves the session, and the hint, locked.
    let (conn, mut queue, qh, mut state) = connect_client(&socket_path)?;
    let manager = state.lock_manager.clone().ok_or("no lock manager")?;
    let lock = manager.lock(&qh, ());
    queue.roundtrip(&mut state)?;
    hints(&[false, true, false, true]);
    drop((lock, manager, state, qh, queue, conn));
    std::thread::sleep(Duration::from_millis(300));
    assert!(server_locked(&shared_srv)?);
    hints(&[false, true, false, true]);

    stop.store(true, Ordering::Relaxed);
    let _ = bg.join();
    let _ = std::fs::remove_dir_all(&runtime_dir);
    Ok(())
}

#[test]
fn rogue_session_lock_client_cannot_unlock_and_keybinds_are_inert_while_locked()
-> Result<(), Box<dyn std::error::Error>> {
    let runtime_dir = isolated_runtime_dir("lock-rogue");
    let server = HeadlessWaylandServer::bind_in_dir(
        &runtime_dir,
        "wayland-trellis-lock-rogue-0",
        six_px_gaps(),
        1920,
        1080,
    )?;
    let socket_path = server.socket_path().to_path_buf();
    let shared_srv = Arc::new(Mutex::new(server));
    let stop = Arc::new(AtomicBool::new(false));
    let stop_bg = Arc::clone(&stop);
    let srv_bg = Arc::clone(&shared_srv);
    let bg = std::thread::spawn(move || {
        while !stop_bg.load(Ordering::Relaxed) {
            if let Ok(mut guard) = srv_bg.lock() {
                let _ = guard.pump_once();
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    });

    let outcome = (|| -> Result<(), Box<dyn std::error::Error>> {
        // Legitimate locker A.
        let (_conn_a, mut queue_a, qh_a, mut state_a) = connect_client(&socket_path)?;
        let mgr_a = state_a.lock_manager.clone().ok_or("A: no lock manager")?;
        let lock_a = mgr_a.lock(&qh_a, ());
        queue_a.roundtrip(&mut state_a)?;
        assert!(
            state_a.lock_confirmed,
            "A must be confirmed as the session locker"
        );
        assert!(server_locked(&shared_srv)?);

        // Rogue client B: its lock must be refused (`finished`), and its
        // `unlock_and_destroy` must NOT end A's lock (Smithay forwards it to `unlock()`).
        let (_conn_b, mut queue_b, qh_b, mut state_b) = connect_client(&socket_path)?;
        let mgr_b = state_b.lock_manager.clone().ok_or("B: no lock manager")?;
        let lock_b = mgr_b.lock(&qh_b, ());
        queue_b.roundtrip(&mut state_b)?;
        assert!(
            !state_b.lock_confirmed,
            "second locker must not be confirmed"
        );
        assert!(
            state_b.lock_finished,
            "second locker must receive `finished`"
        );
        // B tries to put its own (fake) lock surface on screen: it must be ignored.
        let comp_b = state_b.compositor.clone().ok_or("B: no compositor")?;
        let out_b = state_b.bound_output.clone().ok_or("B: no output")?;
        let fake = comp_b.create_surface(&qh_b, ());
        let _fake_lock = lock_b.get_lock_surface(&fake, &out_b, &qh_b, ());
        queue_b.roundtrip(&mut state_b)?;
        assert!(
            state_b.lock_surface_sizes.is_empty(),
            "a refused locker's surface must not be configured"
        );
        {
            let srv = shared_srv.lock().map_err(|_| "server mutex poisoned")?;
            assert_eq!(
                srv.state().lock_surface_count(),
                0,
                "fake lock surface must not be tracked"
            );
        }
        lock_b.unlock_and_destroy();
        // B is disconnected with a protocol error, so this roundtrip is expected to fail.
        let _ = queue_b.roundtrip(&mut state_b);
        queue_a.roundtrip(&mut state_a)?;
        assert!(
            server_locked(&shared_srv)?,
            "a rogue client's unlock_and_destroy must not unlock the session"
        );

        // No compositor keybind may fire while locked (reload would restart unlocked).
        for (mods, key) in [
            (KeyModifiers::SUPER_SHIFT, KeySymbol::Letter('q')),
            (KeyModifiers::SUPER_SHIFT, KeySymbol::Letter('e')),
            (KeyModifiers::SUPER_SHIFT, KeySymbol::Letter('p')),
        ] {
            assert_eq!(press_key(&shared_srv, mods, key)?, None);
        }
        assert!(server_locked(&shared_srv)?);

        // The legitimate locker can still unlock.
        lock_a.unlock_and_destroy();
        queue_a.roundtrip(&mut state_a)?;
        assert!(
            !server_locked(&shared_srv)?,
            "the confirmed locker must be able to unlock"
        );
        Ok(())
    })();

    stop.store(true, Ordering::Relaxed);
    let _ = bg.join();
    let _ = std::fs::remove_dir_all(&runtime_dir);
    outcome
}

#[test]
fn real_wayland_client_receives_keyboard_pointer_and_frame_callbacks()
-> Result<(), Box<dyn std::error::Error>> {
    use smithay::backend::input::{ButtonState, KeyState};

    let runtime_dir = isolated_runtime_dir("input-fwd");
    let server = HeadlessWaylandServer::bind_in_dir(
        &runtime_dir,
        "wayland-trellis-input-0",
        six_px_gaps(),
        1920,
        1080,
    )?;
    let socket_path = server.socket_path().to_path_buf();
    let shared_srv = Arc::new(Mutex::new(server));

    let stop = Arc::new(AtomicBool::new(false));
    let stop_bg = Arc::clone(&stop);
    let srv_bg = Arc::clone(&shared_srv);
    let bg = std::thread::spawn(move || {
        while !stop_bg.load(Ordering::Relaxed) {
            if let Ok(mut guard) = srv_bg.lock() {
                let _ = guard.pump_once();
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    });

    let stream = UnixStream::connect(&socket_path)?;
    let conn = Connection::from_socket(stream)?;
    let mut queue = conn.new_event_queue();
    let qh = queue.handle();
    let mut state = TestClientState::default();
    let _registry = conn.display().get_registry(&qh, ());
    queue.roundtrip(&mut state)?;

    let comp = state.compositor.clone().ok_or("wl_compositor")?;
    let wm_base = state.wm_base.clone().ok_or("xdg_wm_base")?;
    let seat = state.seat.clone().ok_or("wl_seat bound")?;
    let _kbd = seat.get_keyboard(&qh, ());
    let _ptr = seat.get_pointer(&qh, ());

    let surf = comp.create_surface(&qh, ());
    let xdg = wm_base.get_xdg_surface(&surf, &qh, 1);
    let top = xdg.get_toplevel(&qh, 1);
    let _frame_cb = surf.frame(&qh, ());
    surf.commit();
    queue.roundtrip(&mut state)?;

    // Forward real pointer motion + left click + keystroke + frame callback!
    {
        let mut srv = shared_srv.lock().map_err(|_| "server mutex poisoned")?;
        srv.handle_pointer_absolute(400.0, 400.0)?;
        srv.handle_pointer_button(0x110, ButtonState::Pressed)?;
        srv.forward_key_event(30 + 8, KeyState::Pressed)?; // evdev KEY_A (30)
        srv.send_frame_callbacks()?;
        drop(srv);
    }
    queue.roundtrip(&mut state)?;

    assert!(state.pointer_entered >= 1, "wl_pointer::enter must fire");
    assert_eq!(state.pointer_buttons, vec![0x110]);
    assert_eq!(state.keys_received, vec![30]);
    assert_eq!(state.frame_callbacks_done, 1);

    // Session pause / VT switch mid-keypress: every held key is released to the client so it
    // never sees a stuck key (e.g. Ctrl+Alt) after switching back.
    {
        let mut srv = shared_srv.lock().map_err(|_| "server mutex poisoned")?;
        srv.state_mut().release_all_pressed_keys();
        srv.send_frame_callbacks()?;
        drop(srv);
    }
    queue.roundtrip(&mut state)?;
    assert_eq!(
        state.keys_released,
        vec![30],
        "held key must be released on session pause"
    );

    top.destroy();
    xdg.destroy();
    surf.destroy();
    queue.roundtrip(&mut state)?;

    stop.store(true, Ordering::Relaxed);
    let _ = bg.join();
    let _ = std::fs::remove_dir_all(&runtime_dir);
    Ok(())
}

#[test]
fn two_separate_wayland_clients_tile_without_protocol_id_collision_and_bar_click_switches_tags()
-> Result<(), Box<dyn std::error::Error>> {
    use smithay::backend::input::ButtonState;

    let runtime_dir = isolated_runtime_dir("multi-client-hidpi");
    // Simulate a 3000x2000 14" HiDPI screen at scale 2 (1500x1000 logical).
    let server = HeadlessWaylandServer::bind_in_dir_scaled(
        &runtime_dir,
        "wayland-trellis-hidpi-0",
        six_px_gaps(),
        3000,
        2000,
        2,
    )?;
    assert_eq!(server.state().output_scale(), 2);
    assert_eq!(server.state().output_size(), (1500, 1000));

    let socket_path = server.socket_path().to_path_buf();
    let shared_srv = Arc::new(Mutex::new(server));

    let stop = Arc::new(AtomicBool::new(false));
    let stop_bg = Arc::clone(&stop);
    let srv_bg = Arc::clone(&shared_srv);
    let bg = std::thread::spawn(move || {
        while !stop_bg.load(Ordering::Relaxed) {
            if let Ok(mut guard) = srv_bg.lock() {
                let _ = guard.pump_once();
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    });

    // Connect Client A (simulates first `foot` instance).
    let conn_a = Connection::from_socket(UnixStream::connect(&socket_path)?)?;
    let mut queue_a = conn_a.new_event_queue();
    let qh_a = queue_a.handle();
    let mut state_a = TestClientState::default();
    let _reg_a = conn_a.display().get_registry(&qh_a, ());
    queue_a.roundtrip(&mut state_a)?;

    let comp_a = state_a.compositor.clone().ok_or("client A wl_compositor")?;
    let wm_a = state_a.wm_base.clone().ok_or("client A xdg_wm_base")?;
    let surf_a = comp_a.create_surface(&qh_a, ());
    let xdg_a = wm_a.get_xdg_surface(&surf_a, &qh_a, 1);
    let top_a = xdg_a.get_toplevel(&qh_a, 1);
    surf_a.commit();
    queue_a.roundtrip(&mut state_a)?;

    let first_size_a = latest_size(&state_a, 1).ok_or("client A received initial configure")?;
    assert_eq!(first_size_a, (1484, 956));

    // Connect Client B (simulates pressing Super+Enter a second time for a second `foot`).
    // Both clients independently allocate identical Wayland `protocol_id()` numbers!
    let conn_b = Connection::from_socket(UnixStream::connect(&socket_path)?)?;
    let mut queue_b = conn_b.new_event_queue();
    let qh_b = queue_b.handle();
    let mut state_b = TestClientState::default();
    let _reg_b = conn_b.display().get_registry(&qh_b, ());
    queue_b.roundtrip(&mut state_b)?;

    let comp_b = state_b.compositor.clone().ok_or("client B wl_compositor")?;
    let wm_b = state_b.wm_base.clone().ok_or("client B xdg_wm_base")?;
    let surf_b = comp_b.create_surface(&qh_b, ());
    let xdg_b = wm_b.get_xdg_surface(&surf_b, &qh_b, 1);
    let top_b = xdg_b.get_toplevel(&qh_b, 1);
    surf_b.commit();
    queue_b.roundtrip(&mut state_b)?;
    queue_a.roundtrip(&mut state_a)?;

    // BOTH Client A and Client B must remain tracked and receive tiled master/stack widths!
    let tiled_a = latest_size(&state_a, 1).ok_or("client A received tiled resize configure")?;
    let tiled_b = latest_size(&state_b, 1).ok_or("client B received tiled configure")?;
    assert!(
        tiled_a.0 < first_size_a.0,
        "client A must shrink from {first_size_a:?} into master half, got {tiled_a:?}"
    );
    assert!(
        tiled_b.0 < first_size_a.0,
        "client B must occupy stack half, got {tiled_b:?}"
    );
    assert_eq!(tiled_a.1, 956);
    assert_eq!(tiled_b.1, 956);

    // Click workspace tag pill `2` in the top status bar -> switches active tag to Tag 2!
    {
        let mut srv = shared_srv.lock().map_err(|_| "server mutex poisoned")?;
        srv.handle_pointer_absolute(42.0, 14.0)?;
        srv.handle_pointer_button(0x110, ButtonState::Pressed)?;
        let selected = srv.wm_state().outputs.first().map(|o| o.selected_tags);
        assert_eq!(
            selected,
            Some(1_u16 << 1),
            "clicking tag 2 pill must switch to tag 2"
        );

        // Click tag pill `1` -> switches back to Tag 1!
        srv.handle_pointer_absolute(15.0, 14.0)?;
        srv.handle_pointer_button(0x110, ButtonState::Pressed)?;
        let selected_back = srv.wm_state().outputs.first().map(|o| o.selected_tags);
        assert_eq!(
            selected_back,
            Some(1_u16),
            "clicking tag 1 pill must switch back to tag 1"
        );
        drop(srv);
    }

    top_b.destroy();
    xdg_b.destroy();
    surf_b.destroy();
    queue_b.roundtrip(&mut state_b)?;
    queue_a.roundtrip(&mut state_a)?;

    // After closing Client B, Client A must cleanly expand back to full screen!
    assert_eq!(latest_size(&state_a, 1), Some(first_size_a));

    top_a.destroy();
    xdg_a.destroy();
    surf_a.destroy();
    queue_a.roundtrip(&mut state_a)?;

    stop.store(true, Ordering::Relaxed);
    let _ = bg.join();
    let _ = std::fs::remove_dir_all(&runtime_dir);
    Ok(())
}

#[test]
fn dmabuf_v4_feedback_subcompositor_and_viewporter_advertise_for_gpu_clients()
-> Result<(), Box<dyn std::error::Error>> {
    use smithay::backend::allocator::{Format, Fourcc, Modifier};

    let runtime_dir = isolated_runtime_dir("dmabuf-globals");
    let mut server = HeadlessWaylandServer::bind_in_dir_scaled(
        &runtime_dir,
        "wayland-trellis-dmabuf-0",
        six_px_gaps(),
        3000,
        2000,
        2,
    )?;
    assert!(!server.state().has_dmabuf_global());
    server.enable_dmabuf(
        Some(0x0000_E280),
        &[
            Format {
                code: Fourcc::Argb8888,
                modifier: Modifier::Linear,
            },
            Format {
                code: Fourcc::Xrgb8888,
                modifier: Modifier::Linear,
            },
        ],
    );
    assert!(server.state().has_dmabuf_global());

    let socket_path = server.socket_path().to_path_buf();
    let shared_srv = Arc::new(Mutex::new(server));

    let stop = Arc::new(AtomicBool::new(false));
    let stop_bg = Arc::clone(&stop);
    let srv_bg = Arc::clone(&shared_srv);
    let bg = std::thread::spawn(move || {
        while !stop_bg.load(Ordering::Relaxed) {
            if let Ok(mut guard) = srv_bg.lock() {
                let _ = guard.pump_once();
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    });

    let conn = Connection::from_socket(UnixStream::connect(&socket_path)?)?;
    let mut queue = conn.new_event_queue();
    let qh = queue.handle();
    let mut state = TestClientState::default();
    let _reg = conn.display().get_registry(&qh, ());
    queue.roundtrip(&mut state)?;

    let dmabuf_ver = state
        .advertised_globals
        .iter()
        .find(|(iface, _)| iface == "zwp_linux_dmabuf_v1")
        .map(|(_, ver)| *ver);
    assert!(
        dmabuf_ver.is_some_and(|v| v >= 4),
        "expected zwp_linux_dmabuf_v1 v4+, got {dmabuf_ver:?}"
    );
    assert!(
        state
            .advertised_globals
            .iter()
            .any(|(iface, _)| iface == "wl_subcompositor"),
        "wl_subcompositor must be advertised for Firefox/Chromium/Electron"
    );
    assert!(
        state
            .advertised_globals
            .iter()
            .any(|(iface, _)| iface == "wp_viewporter"),
        "wp_viewporter must be advertised for modern Wayland clients"
    );

    stop.store(true, Ordering::Relaxed);
    let _ = bg.join();
    let _ = std::fs::remove_dir_all(&runtime_dir);
    Ok(())
}

#[expect(
    clippy::too_many_lines,
    reason = "long linear E2E script; split in the unwrap-free rewrite"
)]
#[test]
fn sloppy_focus_follows_mouse_and_toplevel_title_sync_work_end_to_end()
-> Result<(), Box<dyn std::error::Error>> {
    let runtime_dir = isolated_runtime_dir("ffm-title");
    let server = HeadlessWaylandServer::bind_in_dir(
        &runtime_dir,
        "wayland-trellis-ffm-0",
        six_px_gaps(),
        1500,
        1000,
    )?;
    let socket_path = server.socket_path().to_path_buf();
    let shared_srv = Arc::new(Mutex::new(server));

    let stop = Arc::new(AtomicBool::new(false));
    let stop_bg = Arc::clone(&stop);
    let srv_bg = Arc::clone(&shared_srv);
    let bg = std::thread::spawn(move || {
        while !stop_bg.load(Ordering::Relaxed) {
            if let Ok(mut guard) = srv_bg.lock() {
                let _ = guard.pump_once();
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    });

    // Client A (left master)
    let conn_a = Connection::from_socket(UnixStream::connect(&socket_path)?)?;
    let (mut queue_a, mut state_a) = (conn_a.new_event_queue(), TestClientState::default());
    let qh_a = queue_a.handle();
    let _reg_a = conn_a.display().get_registry(&qh_a, ());
    queue_a.roundtrip(&mut state_a)?;
    let surf_a = state_a
        .compositor
        .clone()
        .ok_or("A")?
        .create_surface(&qh_a, ());
    let xdg_a = state_a
        .wm_base
        .clone()
        .ok_or("A")?
        .get_xdg_surface(&surf_a, &qh_a, 1);
    let top_a = xdg_a.get_toplevel(&qh_a, 1);
    top_a.set_app_id("firefox".to_owned());
    top_a.set_title("Trellis Docs — Mozilla Firefox".to_owned());
    surf_a.commit();
    queue_a.roundtrip(&mut state_a)?;

    // Client B (right stack) -> newly mapped, so Client B starts focused.
    let conn_b = Connection::from_socket(UnixStream::connect(&socket_path)?)?;
    let (mut queue_b, mut state_b) = (conn_b.new_event_queue(), TestClientState::default());
    let qh_b = queue_b.handle();
    let _reg_b = conn_b.display().get_registry(&qh_b, ());
    queue_b.roundtrip(&mut state_b)?;
    let surf_b = state_b
        .compositor
        .clone()
        .ok_or("B")?
        .create_surface(&qh_b, ());
    let xdg_b = state_b
        .wm_base
        .clone()
        .ok_or("B")?
        .get_xdg_surface(&surf_b, &qh_b, 1);
    let top_b = xdg_b.get_toplevel(&qh_b, 1);
    top_b.set_app_id("foot".to_owned());
    top_b.set_title("foot terminal".to_owned());
    surf_b.commit();
    queue_b.roundtrip(&mut state_b)?;

    {
        let mut srv = shared_srv.lock().map_err(|_| "server mutex poisoned")?;
        let wm = srv.wm_state();
        assert_eq!(wm.windows.len(), 2);
        let id_a = wm
            .windows
            .iter()
            .find(|w| w.app_id == "firefox")
            .ok_or("firefox window synced")?
            .id;
        let id_b = wm
            .windows
            .iter()
            .find(|w| w.app_id == "foot")
            .ok_or("foot window synced")?
            .id;
        assert_eq!(wm.focused_window_id, Some(id_b));
        assert_eq!(
            wm.outputs.first().and_then(|o| o.focused_title.as_deref()),
            Some("foot terminal")
        );

        // Hover pointer over left master (Client A) WITHOUT clicking -> sloppy FFM focuses A!
        srv.handle_pointer_absolute(200.0, 500.0)?;
        let wm_after = srv.wm_state();
        assert_eq!(wm_after.focused_window_id, Some(id_a));
        assert_eq!(
            wm_after
                .outputs
                .first()
                .and_then(|o| o.focused_title.as_deref()),
            Some("Trellis Docs — Mozilla Firefox")
        );

        // Drift pointer into top status bar -> sloppy focus keeps Client A focused!
        srv.handle_pointer_absolute(500.0, 10.0)?;
        assert_eq!(srv.wm_state().focused_window_id, Some(id_a));

        // Hot-reload config with focus_follows_mouse = false -> hovering B no longer shifts focus!
        let mut cfg = TrellisConfig::default();
        cfg.input.focus_follows_mouse = false;
        srv.state_mut().apply_config(cfg)?;
        srv.handle_pointer_absolute(1200.0, 500.0)?;
        assert_eq!(srv.wm_state().focused_window_id, Some(id_a));

        // The pointer stays where it is when a key picks a window, and comes along if asked to.
        let next = |srv: &mut HeadlessWaylandServer| {
            srv.simulate_key(KeyModifiers::SUPER, KeySymbol::Letter('j'))
        };
        next(&mut srv)?;
        next(&mut srv)?;
        assert_eq!(srv.wm_state().focused_window_id, Some(id_a));
        assert_eq!(srv.state().pointer_position(), (1200.0, 500.0));
        let mut cfg = TrellisConfig::default();
        cfg.tiling.warp_pointer = true;
        srv.state_mut().apply_config(cfg)?;
        next(&mut srv)?;
        assert_eq!(srv.wm_state().focused_window_id, Some(id_b));
        assert_eq!(srv.state().pointer_position(), (1200.0, 500.0), "over it");
        next(&mut srv)?;
        assert_eq!(srv.wm_state().focused_window_id, Some(id_a));
        let window = srv.wm_state().windows.into_iter().find(|w| w.id == id_a);
        let rect = window.ok_or("window A")?.geometry;
        let (x, _) = srv.state().pointer_position();
        assert!((x - f64::from(rect.x) - f64::from(rect.width) / 2.0).abs() < 1.0);
        drop(srv);
    }

    top_b.destroy();
    xdg_b.destroy();
    surf_b.destroy();
    top_a.destroy();
    xdg_a.destroy();
    surf_a.destroy();
    queue_b.roundtrip(&mut state_b)?;
    queue_a.roundtrip(&mut state_a)?;

    stop.store(true, Ordering::Relaxed);
    let _ = bg.join();
    let _ = std::fs::remove_dir_all(&runtime_dir);
    Ok(())
}

#[test]
fn gui_relaunch_waits_for_the_pre_reload_instance_to_exit() -> Result<(), Box<dyn std::error::Error>>
{
    use std::time::Instant;
    use trellis_comp::reload::{ReloadCheckpoint, SavedGuiApp};

    let runtime_dir = isolated_runtime_dir("relaunch-wait");
    let mut server = HeadlessWaylandServer::bind_in_dir(
        &runtime_dir,
        "wayland-trellis-relaunch-0",
        six_px_gaps(),
        1920,
        1080,
    )?;
    // Stand-in for the old app instance that is still shutting down.
    let mut old_instance = std::process::Command::new("sleep").arg("0.4").spawn()?;
    let old_pid = i32::try_from(old_instance.id())?;
    let ckpt = ReloadCheckpoint::new(
        0b1,
        trellis_proto::LayoutId::TILE,
        0.55,
        1,
        false,
        false,
        Vec::new(),
        vec![SavedGuiApp {
            app_id: "trellis-relaunch-probe".to_owned(),
            // Harmless command that exits immediately once relaunched.
            argv: vec!["true".to_owned()],
            cwd: None,
            slot_index: 0,
            tag_mask: 0b1,
            floating: false,
            place: None,
            fullscreen: false,
            share: 1.0,
            tab: None,
            focused: false,
            pid: Some(old_pid),
        }],
        std::collections::BTreeMap::new(),
    );
    server.apply_reload_checkpoint(&ckpt);
    server.pump_once()?;
    assert_eq!(
        server.pending_relaunch_count(),
        1,
        "must wait while the old instance lives"
    );
    // A second reload right now must not lose the app that has no window yet.
    let again = server.build_reload_checkpoint();
    assert!(
        again
            .apps
            .iter()
            .any(|a| a.app_id == "trellis-relaunch-probe" && a.pid == Some(old_pid)),
        "pending relaunch must be carried into the next checkpoint: {:?}",
        again.apps
    );

    old_instance.wait()?;
    let deadline = Instant::now() + Duration::from_secs(5);
    while server.pending_relaunch_count() > 0 && Instant::now() < deadline {
        server.pump_once()?;
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        server.pending_relaunch_count(),
        0,
        "relaunch once the old instance exited"
    );
    drop(server);
    let _ = std::fs::remove_dir_all(&runtime_dir);
    Ok(())
}

#[test]
fn cancelled_reload_unfreezes_spawning() -> Result<(), Box<dyn std::error::Error>> {
    use std::time::Instant;
    use trellis_comp::reload::{ReloadCheckpoint, SavedGuiApp};

    let runtime_dir = isolated_runtime_dir("unfreeze");
    let mut server = HeadlessWaylandServer::bind_in_dir(
        &runtime_dir,
        "wayland-trellis-unfreeze-0",
        six_px_gaps(),
        1280,
        800,
    )?;
    let ckpt = ReloadCheckpoint::new(
        0b1,
        trellis_proto::LayoutId::TILE,
        0.55,
        1,
        false,
        false,
        Vec::new(),
        vec![SavedGuiApp {
            app_id: "trellis-unfreeze-probe".to_owned(),
            argv: vec!["true".to_owned()],
            cwd: None,
            slot_index: 0,
            tag_mask: 0b1,
            floating: false,
            place: None,
            fullscreen: false,
            share: 1.0,
            tab: None,
            focused: false,
            pid: None, // no old instance: ready immediately
        }],
        std::collections::BTreeMap::new(),
    );
    server.apply_reload_checkpoint(&ckpt);
    // A reload was committed: nothing may spawn.
    server.freeze_spawns();
    server.pump_once()?;
    assert_eq!(
        server.pending_relaunch_count(),
        1,
        "frozen: relaunch must wait"
    );
    // The reload got cancelled (session locked): spawning must work again.
    server.unfreeze_spawns();
    let deadline = Instant::now() + Duration::from_secs(5);
    while server.pending_relaunch_count() > 0 && Instant::now() < deadline {
        server.pump_once()?;
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(
        server.pending_relaunch_count(),
        0,
        "unfrozen: relaunch must run"
    );
    drop(server);
    let _ = std::fs::remove_dir_all(&runtime_dir);
    Ok(())
}

#[test]
fn pointer_motion_requests_a_light_redraw_not_a_base_rebuild()
-> Result<(), Box<dyn std::error::Error>> {
    let runtime_dir = isolated_runtime_dir("light-redraw");
    let mut server = HeadlessWaylandServer::bind_in_dir(
        &runtime_dir,
        "wayland-trellis-light-0",
        six_px_gaps(),
        1280,
        800,
    )?;
    server.pump_once()?;
    let _ = server.state_mut().take_surface_dirty();
    let _ = server.state_mut().take_light_redraw();

    // No windows: motion can't change focus, so only the GPU cursor needs redrawing.
    server.handle_pointer_absolute(300.0, 300.0)?;
    server.handle_pointer_absolute(310.0, 305.0)?;
    assert!(
        !server.state_mut().take_surface_dirty(),
        "pointer motion must not force a CPU base re-render"
    );
    assert!(
        server.state_mut().take_light_redraw(),
        "cursor must still be redrawn"
    );
    assert!(
        !server.state_mut().take_light_redraw(),
        "hint is cleared once taken"
    );
    drop(server);
    let _ = std::fs::remove_dir_all(&runtime_dir);
    Ok(())
}

#[test]
fn output_hotplug_resize_updates_scale_and_relayouts_tiling()
-> Result<(), Box<dyn std::error::Error>> {
    let runtime_dir = isolated_runtime_dir("hotplug-resize");
    let mut server = HeadlessWaylandServer::bind_in_dir_scaled(
        &runtime_dir,
        "wayland-trellis-hotplug-0",
        six_px_gaps(),
        3000,
        2000,
        2,
    )?;
    assert_eq!(server.state().output_scale(), 2);
    assert_eq!(
        server
            .wm_state()
            .outputs
            .first()
            .map(|o| (o.geometry.width, o.geometry.height)),
        Some((1500, 1000))
    );

    // Same physical dimensions + scale -> no-op.
    assert!(!server.state_mut().resize_output_scaled(3000, 2000, 2));

    // Hot-plug switch to a 1920x1080 1x external monitor -> scale & logical geometry update.
    assert!(server.state_mut().resize_output_scaled(1920, 1080, 1));
    assert_eq!(server.state().output_scale(), 1);
    assert_eq!(
        server
            .wm_state()
            .outputs
            .first()
            .map(|o| (o.geometry.width, o.geometry.height)),
        Some((1920, 1080))
    );
    assert!(server.state_mut().take_surface_dirty());

    // Zero dimensions are rejected safely without panicking.
    assert!(!server.state_mut().resize_output_scaled(0, 1080, 1));

    drop(server);
    let _ = std::fs::remove_dir_all(&runtime_dir);
    Ok(())
}

#[test]
fn ext_idle_notify_fires_idled_after_timeout_and_resumed_on_input()
-> Result<(), Box<dyn std::error::Error>> {
    let runtime_dir = isolated_runtime_dir("idle-notify");
    let server = HeadlessWaylandServer::bind_in_dir(
        &runtime_dir,
        "wayland-trellis-idle-0",
        six_px_gaps(),
        1280,
        720,
    )?;
    let socket_path = server.socket_path().to_path_buf();
    let shared_srv = Arc::new(Mutex::new(server));

    let stop = Arc::new(AtomicBool::new(false));
    let stop_bg = Arc::clone(&stop);
    let srv_bg = Arc::clone(&shared_srv);
    let bg = std::thread::spawn(move || {
        while !stop_bg.load(Ordering::Relaxed) {
            if let Ok(mut guard) = srv_bg.lock() {
                let _ = guard.pump_once();
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    });

    let conn = Connection::from_socket(UnixStream::connect(&socket_path)?)?;
    let mut queue = conn.new_event_queue();
    let qh = queue.handle();
    let mut state = TestClientState::default();
    let _reg = conn.display().get_registry(&qh, ());
    queue.roundtrip(&mut state)?;

    let notifier = state
        .idle_notifier
        .clone()
        .ok_or("compositor did not advertise ext_idle_notifier_v1")?;
    let seat = state
        .seat
        .clone()
        .ok_or("compositor did not advertise wl_seat")?;
    let notification = notifier.get_idle_notification(60, &seat, &qh, ());
    queue.roundtrip(&mut state)?;

    let idled_deadline = std::time::Instant::now() + Duration::from_secs(2);
    while std::time::Instant::now() < idled_deadline && state.idle_idled_count == 0 {
        std::thread::sleep(Duration::from_millis(15));
        queue.roundtrip(&mut state)?;
    }
    assert_eq!(state.idle_idled_count, 1, "idled must fire after timeout");
    assert_eq!(state.idle_resumed_count, 0);

    {
        let mut guard = shared_srv.lock().map_err(|_| "server mutex poisoned")?;
        guard.inject_evdev_key(30, true)?;
        guard.inject_evdev_key(30, false)?;
    }

    let resumed_deadline = std::time::Instant::now() + Duration::from_secs(2);
    while std::time::Instant::now() < resumed_deadline && state.idle_resumed_count == 0 {
        std::thread::sleep(Duration::from_millis(15));
        queue.roundtrip(&mut state)?;
    }
    assert_eq!(state.idle_resumed_count, 1, "resumed must fire after input");

    notification.destroy();
    notifier.destroy();
    queue.roundtrip(&mut state)?;

    stop.store(true, Ordering::Relaxed);
    let _ = bg.join();
    let _ = std::fs::remove_dir_all(&runtime_dir);
    Ok(())
}

#[test]
fn apply_config_idle_lock_timeout_arms_latches_and_rearms_on_input()
-> Result<(), Box<dyn std::error::Error>> {
    let runtime_dir = isolated_runtime_dir("idle-autolock");
    let mut cfg = TrellisConfig::default();
    cfg.privacy.idle_lock_timeout_secs = 0;
    let mut server = HeadlessWaylandServer::bind_in_dir(
        &runtime_dir,
        "wayland-trellis-autolock-0",
        cfg.clone(),
        800,
        600,
    )?;
    assert!(!server.state_mut().tick_idle_notifications());

    cfg.privacy.idle_lock_timeout_secs = 1;
    server.state_mut().apply_config(cfg)?;
    assert!(
        !server.state_mut().tick_idle_notifications(),
        "timer must start fresh after apply_config"
    );

    std::thread::sleep(Duration::from_millis(1050));
    assert!(
        server.state_mut().tick_idle_notifications(),
        "idle lock must trigger once elapsed"
    );
    assert!(
        !server.state_mut().tick_idle_notifications(),
        "idle lock must stay latched during the same idle period"
    );

    server.state_mut().notify_input_activity();
    std::thread::sleep(Duration::from_millis(1050));
    assert!(
        server.state_mut().tick_idle_notifications(),
        "idle lock must re-arm after user activity"
    );

    drop(server);
    let _ = std::fs::remove_dir_all(&runtime_dir);
    Ok(())
}

/// `Super+N` relies on this: a `wlr-layer-shell` surface (bar, overlay) never becomes a managed
/// window, so mapping one leaves `focused_window_id` on the app the user was looking at, and
/// the note target captured afterwards is still that app.
#[test]
fn layer_shell_surface_never_changes_focused_window_or_note_target()
-> Result<(), Box<dyn std::error::Error>> {
    let runtime_dir = isolated_runtime_dir("layerfocus");
    let server = HeadlessWaylandServer::bind_in_dir(
        &runtime_dir,
        "wayland-trellis-layerfocus-0",
        six_px_gaps(),
        1280,
        720,
    )?;
    let socket_path = server.socket_path().to_path_buf();
    let shared_srv = Arc::new(Mutex::new(server));
    let stop = Arc::new(AtomicBool::new(false));
    let (stop_bg, srv_bg) = (Arc::clone(&stop), Arc::clone(&shared_srv));
    let bg = std::thread::spawn(move || {
        while !stop_bg.load(Ordering::Relaxed) {
            if let Ok(mut guard) = srv_bg.lock() {
                let _ = guard.pump_once();
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    });

    let conn = Connection::from_socket(UnixStream::connect(&socket_path)?)?;
    let mut queue = conn.new_event_queue();
    let qh = queue.handle();
    let mut state = TestClientState::default();
    let _registry = conn.display().get_registry(&qh, ());
    queue.roundtrip(&mut state)?;
    let comp = state.compositor.clone().ok_or("wl_compositor")?;
    let wm_base = state.wm_base.clone().ok_or("xdg_wm_base")?;
    let layer_shell = state.layer_shell.clone().ok_or("zwlr_layer_shell_v1")?;

    let s1 = comp.create_surface(&qh, ());
    let x1 = wm_base.get_xdg_surface(&s1, &qh, 1);
    let t1 = x1.get_toplevel(&qh, 1);
    t1.set_title("Floaty Jumper".to_owned());
    s1.commit();
    queue.roundtrip(&mut state)?;
    let wm_state = |srv: &Arc<Mutex<HeadlessWaylandServer>>| {
        srv.lock()
            .map(|g| g.wm_state())
            .map_err(|_| "server mutex poisoned")
    };
    let before = wm_state(&shared_srv)?;
    let app_id = before.focused_window_id.ok_or("toplevel focused on map")?;

    for (ns, layer) in [
        ("trellis-bar", zwlr_layer_shell_v1::Layer::Top),
        ("overlay", zwlr_layer_shell_v1::Layer::Overlay),
    ] {
        let wl = comp.create_surface(&qh, ());
        let ls = layer_shell.get_layer_surface(&wl, None, layer, ns.to_owned(), &qh, ());
        ls.set_anchor(zwlr_layer_surface_v1::Anchor::Top);
        ls.set_size(400, 28);
        ls.set_keyboard_interactivity(zwlr_layer_surface_v1::KeyboardInteractivity::Exclusive);
        wl.commit();
        queue.roundtrip(&mut state)?;
    }
    let after = wm_state(&shared_srv)?;
    assert_eq!(after.focused_window_id, Some(app_id));
    assert_eq!(after.windows.len(), before.windows.len());
    assert_eq!(
        press_key(&shared_srv, KeyModifiers::SUPER, KeySymbol::Letter('n'))?,
        Some(ActionOutcome::NotePopupRequested(Some(
            trellis_comp::NoteTarget {
                window_id: app_id,
                title: "Floaty Jumper".to_owned(),
            }
        )))
    );

    stop.store(true, Ordering::Relaxed);
    let _ = bg.join();
    let _ = std::fs::remove_dir_all(&runtime_dir);
    Ok(())
}
