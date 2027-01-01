//! Isolated real-Wayland E2E test: the layer-shell bar renders at the output's buffer scale.
//!
//! Boots an in-process headless `trellis-comp` at scale 2 in a throwaway directory, connects
//! the real `wlr-layer-shell` bar client with the bundled test font, and checks the buffer the
//! compositor captured: twice the logical size, `buffer_scale` 2, background colour where
//! nothing is drawn, and anti-aliased (intermediate) text pixels, i.e. text drawn at full
//! resolution rather than upscaled from a 1× buffer. Nothing touches the host session.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use trellis_comp::HeadlessWaylandServer;
use trellis_proto::TrellisConfig;
use trellis_proto::config::RgbaColor;
use trellis_shell::LayerShellClient;
use trellis_shell::ipc_client::LiveShellState;
use trellis_shell::text::TextRenderer;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[test]
fn layer_bar_renders_at_buffer_scale_two_with_anti_aliased_text() -> TestResult {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let dir = std::env::temp_dir().join(format!(
        "trellis-bar-scale-e2e-{}-{nanos}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir)?;

    let cfg = TrellisConfig::default();
    let bar_h = u32::from(cfg.bar.height_px);
    let comp = HeadlessWaylandServer::bind_in_dir_scaled(
        &dir,
        "wayland-trellis-barscale-0",
        cfg.clone(),
        2560,
        1440,
        2,
    )?;
    let wl_sock = comp.socket_path().to_path_buf();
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
    let mut bar =
        LayerShellClient::connect_with_text(Some(&wl_sock), shared, Some(Arc::new(text)))?;

    let mut captured = None;
    for _ in 0..100 {
        bar.roundtrip()?;
        std::thread::sleep(Duration::from_millis(10));
        let latest = comp
            .lock()
            .map_err(|_| "compositor mutex poisoned")?
            .state()
            .latest_layer_shm_buffer()
            .cloned();
        if let Some(buf) = latest
            && buf.buffer_scale == 2
        {
            captured = Some(buf);
            break;
        }
    }
    stop.store(true, Ordering::Release);
    let _ = pump.join();
    let _ = std::fs::remove_dir_all(&dir);

    let buf = captured.ok_or("the bar never committed a scale-2 buffer")?;
    assert_eq!(
        (buf.width, buf.height),
        (2560, bar_h * 2),
        "1280×{bar_h} logical at 2×"
    );

    let bg = RgbaColor {
        r: 0x1c,
        g: 0x20,
        b: 0x1d,
        a: 0xff,
    };
    assert_eq!(
        buf.get_pixel(1600, bar_h),
        Some(bg),
        "empty middle is background"
    );

    // The default title ("Trellis Desktop") sits right of the tags; its glyph edges must have
    // many distinct grey levels. An upscaled 1× bitmap font would have exactly two colours.
    let mut levels = HashSet::new();
    for y in 0..buf.height {
        for x in 560..900 {
            if let Some(px) = buf.get_pixel(x, y) {
                levels.insert((px.r, px.g, px.b));
            }
        }
    }
    assert!(
        levels.len() > 12,
        "only {} colours in the title",
        levels.len()
    );
    assert!(!bar.is_closed());
    Ok(())
}
