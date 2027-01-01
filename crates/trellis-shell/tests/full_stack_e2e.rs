//! Full 3-component isolated sandbox E2E test:
//! `trellis-supervisor` (Unix IPC) + `trellis-comp` (Smithay headless Wayland) +
//! `trellis-shell` (`smithay-client-toolkit` `wlr-layer-shell-v1` + `wl_shm`).
//!
//! Proves that:
//! 1. `trellis-shell` anchors a real `wlr-layer-shell-v1` top bar with an exclusive zone
//!    and commits a real `wl_shm` `Argb8888` pixel buffer.
//! 2. `trellis-comp` applies the layer-shell exclusive zone dynamically to `CompositorCore`
//!    and captures `trellis-shell`'s exact live pixels from shared memory.
//! 3. Hot-reloading TOML theme colors in `trellis-supervisor` propagates over IPC to
//!    `trellis-shell`, which repaints its `wl_shm` buffer, and `trellis-comp` observes the
//!    exact updated RGB theme color in the newly committed Wayland buffer!

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use trellis_comp::{HeadlessWaylandServer, NewWindowSpec, WindowKind};
use trellis_proto::TrellisConfig;
use trellis_proto::config::RgbaColor;
use trellis_shell::LayerShellClient;
use trellis_shell::ipc_client::{LiveShellState, spawn_ipc_thread};
use trellis_shell::text::TextRenderer;
use trellis_supervisor::broker::SupervisorBroker;
use trellis_supervisor::role_verify::RoleVerifier;
use trellis_supervisor::server::{bind_socket, serve_with_verifier};

fn isolated_dir(label: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    std::env::temp_dir().join(format!(
        "trellis-fullstack-{label}-{}-{nanos}",
        std::process::id()
    ))
}

fn snapshot_comp(
    comp_shared: &Arc<Mutex<HeadlessWaylandServer>>,
) -> Result<
    (
        trellis_proto::WmState,
        Option<trellis_comp::CapturedShmBuffer>,
    ),
    Box<dyn std::error::Error>,
> {
    let guard = comp_shared
        .lock()
        .map_err(|_| "compositor mutex poisoned")?;
    let wm = guard.wm_state();
    let shm = guard.state().latest_layer_shm_buffer().cloned();
    drop(guard);
    Ok((wm, shm))
}

/// The shell IPC client runs inside this test binary, not a real `trellis-shell`, so let
/// this executable claim the role (still via real `SO_PEERCRED` + `/proc` resolution).
fn this_binary_verifier() -> Result<RoleVerifier, std::io::Error> {
    let me = std::env::current_exe()?;
    Ok(RoleVerifier::with_exe_policy(move |_, exe| exe == me))
}

async fn wait_for<F: Fn() -> bool>(cond: F) -> bool {
    for _ in 0..60 {
        if cond() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    false
}

#[expect(clippy::too_many_lines, reason = "long linear 3-daemon E2E script")]
#[tokio::test]
async fn supervisor_hot_reload_repaints_live_layer_shell_shm_buffer_in_headless_compositor()
-> Result<(), Box<dyn std::error::Error>> {
    let dir = isolated_dir("e2e");
    std::fs::create_dir_all(&dir)?;

    let mut initial_cfg = TrellisConfig::default();
    initial_cfg.bar.height_px = 36;
    let sup_sock = dir.join("supervisor.sock");
    let broker = SupervisorBroker::new(initial_cfg.clone());
    let listener = bind_socket(&sup_sock)?;
    let sup_task = tokio::spawn(serve_with_verifier(
        listener,
        sup_sock.clone(),
        broker.clone(),
        this_binary_verifier()?,
    ));

    let mut comp =
        HeadlessWaylandServer::bind_in_dir(&dir, "wayland-trellis-e2e-0", initial_cfg, 1280, 720)?;
    let wl_sock = comp.socket_path().to_path_buf();
    let win_id = comp.state_mut().core.map_window(NewWindowSpec {
        app_id: "foot".to_owned(),
        title: "E2E Window".to_owned(),
        initial_size: (800, 600),
        kind: WindowKind::Normal,
        parent_terminal_id: None,
    });

    let comp_shared = Arc::new(Mutex::new(comp));
    let stop_comp = Arc::new(AtomicBool::new(false));
    let comp_bg = Arc::clone(&comp_shared);
    let stop_bg = Arc::clone(&stop_comp);
    let comp_thread = std::thread::spawn(move || {
        while !stop_bg.load(Ordering::Relaxed) {
            if let Ok(mut guard) = comp_bg.lock() {
                let _ = guard.pump_once();
                let _ = guard.send_frame_callbacks();
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    });

    let shell_state = Arc::new(Mutex::new(LiveShellState::default()));
    let dirty = Arc::new(AtomicBool::new(false));
    let dirty_cb = Arc::clone(&dirty);
    spawn_ipc_thread(sup_sock, Arc::clone(&shell_state), move || {
        dirty_cb.store(true, Ordering::Release);
    });

    assert!(
        wait_for(|| shell_state
            .lock()
            .is_ok_and(|g| g.connected && g.snapshot.config.bar.height_px == 36))
        .await,
        "trellis-shell must receive initial 36px bar config from trellis-supervisor"
    );

    // Draw with the bundled test font so the bar never depends on the host's fonts.
    let font = std::fs::read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fonts/NotoSans-TestSubset.ttf"
    ))?;
    let text = TextRenderer::from_font_data(vec![(Arc::from(font), 0, "test".to_owned())])?;
    let mut layer_client = LayerShellClient::connect_with_text(
        Some(&wl_sock),
        Arc::clone(&shell_state),
        Some(Arc::new(text)),
    )?;
    layer_client.roundtrip()?;
    layer_client.roundtrip()?;
    assert!(layer_client.frames_committed() >= 1);

    tokio::time::sleep(Duration::from_millis(30)).await;
    let (wm, shm_opt) = snapshot_comp(&comp_shared)?;
    let win = wm
        .windows
        .iter()
        .find(|w| w.id == win_id)
        .ok_or("tiled window missing from WmState")?;
    // 720px height - 36px exclusive zone - 2 x 10px outer gap = 664px.
    assert_eq!(win.geometry.y, 46);
    assert_eq!(win.geometry.height, 664);

    let shm = shm_opt.ok_or("compositor must capture trellis-shell wl_shm bar buffer")?;
    assert_eq!((shm.width, shm.height), (1280, 36));
    assert_eq!(
        shm.get_pixel(600, 18),
        Some(RgbaColor {
            r: 0x1c,
            g: 0x20,
            b: 0x1d,
            a: 0xff
        })
    );

    // Live hot-reload TOML theme background -> supervisor -> shell -> Wayland SHM -> compositor!
    dirty.store(false, Ordering::Release);
    let _ = broker
        .apply_config_toml("[theme]\nbackground = \"#223344\"\n[bar]\nheight_px = 36\n")
        .await?;

    assert!(
        wait_for(|| dirty.load(Ordering::Acquire)
            && shell_state
                .lock()
                .is_ok_and(|g| g.snapshot.config.theme.background == "#223344"))
        .await
    );

    layer_client.redraw_and_flush()?;
    layer_client.roundtrip()?;
    tokio::time::sleep(Duration::from_millis(30)).await;

    let (_, reloaded_opt) = snapshot_comp(&comp_shared)?;
    let reloaded_shm = reloaded_opt.ok_or("compositor must capture updated wl_shm bar buffer")?;
    assert_eq!(
        reloaded_shm.get_pixel(600, 18),
        Some(RgbaColor {
            r: 0x22,
            g: 0x33,
            b: 0x44,
            a: 0xff
        }),
        "live hot-reloaded TOML theme color must appear in compositor-captured SHM pixels"
    );

    stop_comp.store(true, Ordering::Relaxed);
    let _ = comp_thread.join();
    sup_task.abort();
    let _ = std::fs::remove_dir_all(&dir);
    Ok(())
}
