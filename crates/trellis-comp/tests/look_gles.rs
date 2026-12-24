//! The GLES renderer draws the same frame as the CPU one.
//!
//! Uses Mesa's software rasterizer through a surfaceless EGL device: never a real GPU, no
//! display, no window system. Skipped (with a message) where there is no software device.
#![cfg(any(feature = "nested", feature = "drm-libseat"))]

mod scene_support;

use std::time::{Duration, Instant};

use scene_support::{BLUE, GREEN, OUT_H, OUT_W, RED, Scene, TestResult, check};
use smithay::backend::egl::{EGLContext, EGLDevice, EGLDisplay};
use smithay::backend::renderer::ImportMem as _;
use smithay::backend::renderer::gles::{GlesRenderer, GlesTexture};
use smithay::utils::Size;
use trellis_comp::gles_composite::{
    ShmTextureCache, render_output_capture_gles, upload_base_texture,
};
use trellis_comp::headless_render::Framebuffer;
use trellis_proto::{AiStatusState, PrivacyState, TrellisConfig};

/// Largest difference allowed per channel: rounding in 8-bit blending, and sampling
/// precision where a moving window is stretched.
const TOLERANCE: u8 = 3;

/// A renderer on the software EGL device, or `None` if this machine has none.
#[allow(unsafe_code)]
fn software_renderer() -> Result<Option<GlesRenderer>, Box<dyn std::error::Error>> {
    let Some(device) = EGLDevice::enumerate()?.find(EGLDevice::is_software) else {
        return Ok(None);
    };
    // SAFETY: the device is moved into the display, which keeps it alive; nothing else here
    // creates a display for it.
    let display = unsafe { EGLDisplay::new(device) }?;
    let context = EGLContext::new(&display)?;
    // SAFETY: the context was just created, is used by this renderer only, and is current on
    // this thread only.
    Ok(Some(unsafe { GlesRenderer::new(context) }?))
}

/// The same frame from both paths: `(cpu, gles)`.
fn both(
    scene: &Scene,
    renderer: &mut GlesRenderer,
    cache: &mut ShmTextureCache,
) -> Result<(Framebuffer, Vec<u8>), Box<dyn std::error::Error>> {
    let server = scene.server()?;
    let state = server.state();
    let base = state
        .base_frame(PrivacyState::default(), AiStatusState::default())
        .render();
    let texture: GlesTexture = upload_base_texture(renderer, &base)?;
    let mut cpu = Framebuffer::clone(&base);
    state.composite_shm_windows_only(&mut cpu);
    let size = Size::from((i32::try_from(OUT_W)?, i32::try_from(OUT_H)?));
    let gles = render_output_capture_gles(renderer, size, Some(&texture), cache, state, false)?;
    drop(server);
    Ok((cpu, gles.rgba().to_vec()))
}

fn compare(cpu: &Framebuffer, gles: &[u8], what: &str) -> TestResult {
    check(cpu.as_rgba().len() == gles.len(), "different sizes")?;
    let (mut worst, mut at, mut count) = (0, 0, 0_u32);
    for (i, (a, b)) in cpu.as_rgba().iter().zip(gles).enumerate() {
        let diff = a.abs_diff(*b);
        if diff > TOLERANCE {
            count += 1;
        }
        if diff > worst {
            (worst, at) = (diff, i / 4);
        }
    }
    let width = usize::try_from(OUT_W)?;
    check(
        count == 0,
        format!(
            "{what}: {count} channel values differ by more than {TOLERANCE}; worst {worst} at \
             ({}, {})",
            at % width,
            at / width
        ),
    )
}

#[test]
fn gles_matches_the_cpu_at_rest_and_in_motion() -> TestResult {
    let Some(mut renderer) = software_renderer()? else {
        eprintln_skip();
        return Ok(());
    };
    let mut cache = ShmTextureCache::new();
    let mut scene = Scene::start("gles", TrellisConfig::default())?;
    let mut now = Instant::now();
    let step = |scene: &Scene, now: Instant| -> TestResult {
        let mut server = scene.server()?;
        server.state_mut().set_motion_clock(Some(now));
        server.pump_once()?;
        drop(server);
        Ok(())
    };
    step(&scene, now)?;
    let (left, right) = scene.two_tiled_plain()?;
    let note = scene.open("trellis-note")?;
    scene.answer(&note, GREEN)?;
    for _ in 0..3 {
        now += Duration::from_secs(1);
        step(&scene, now)?;
    }
    check(
        cache.look_available(&mut renderer),
        "shaders did not compile",
    )?;
    let (cpu, gles) = both(&scene, &mut renderer, &mut cache)?;
    compare(&cpu, &gles, "at rest")?;

    // The scene shows what it is meant to test: a cut corner and a shadow.
    let floating = scene.geometry("trellis-note")?;
    let pixel = |x: i32, y: i32| -> Result<_, Box<dyn std::error::Error>> {
        Ok(cpu.get_pixel(u32::try_from(x)?, u32::try_from(y)?))
    };
    let tile = scene.geometry("left")?;
    check(
        pixel(tile.x, tile.y)? != pixel(tile.x + 40, tile.y)?,
        "the tile's corner is not cut",
    )?;
    let below = floating.y + i32::try_from(floating.height)? + 3;
    let under = pixel(floating.x + 30, below)?.ok_or("off screen")?;
    let red = scene_support::argb_to_rgba(RED);
    let blue = scene_support::argb_to_rgba(BLUE);
    check(under != red && under != blue, "no shadow under the note")?;

    // Closing windows, a growing neighbour, and fades, mid-animation.
    scene.close(&right)?;
    scene.close(&note)?;
    scene.answer(&left, RED)?;
    for ms in [0, 40, 100] {
        step(&scene, now + Duration::from_millis(ms))?;
        check(scene.server()?.state().motion_active(), "nothing moves")?;
        let (cpu, gles) = both(&scene, &mut renderer, &mut cache)?;
        compare(&cpu, &gles, &format!("{ms} ms into closing"))?;
    }
    Ok(())
}

#[allow(clippy::print_stderr, reason = "a skipped test must say so")]
fn eprintln_skip() {
    eprintln!("skipped: no software EGL device on this machine");
}

/// While locked, the GPU frame is black whatever base texture it is given.
#[test]
fn a_locked_gles_frame_is_black() -> TestResult {
    let Some(mut renderer) = software_renderer()? else {
        eprintln_skip();
        return Ok(());
    };
    let mut cache = ShmTextureCache::new();
    let mut scene = Scene::start("gles-lock", TrellisConfig::default())?;
    let window = scene.open("secret")?;
    scene.answer(&window, RED)?;
    let qh = scene.queue.handle();
    let _lock = scene
        .client
        .lock_manager
        .clone()
        .ok_or("no lock manager")?
        .lock(&qh, ());
    scene.roundtrip()?;
    check(scene.client.locked, "not locked")?;
    let white = [255_u8; 4 * 16];
    let texture = renderer.import_memory(
        &white,
        smithay::backend::allocator::Fourcc::Abgr8888,
        Size::from((4, 4)),
        false,
    )?;
    let size = Size::from((i32::try_from(OUT_W)?, i32::try_from(OUT_H)?));
    let server = scene.server()?;
    let frame = render_output_capture_gles(
        &mut renderer,
        size,
        Some(&texture),
        &mut cache,
        server.state(),
        false,
    )?;
    drop(server);
    let (pixels, _) = frame.rgba().as_chunks::<4>();
    check(
        pixels.iter().all(|p| *p == [0, 0, 0, 255]),
        "something is visible on a locked screen",
    )
}
