//! The night light's drawn fallback: a frame for the screen comes out with its channels
//! scaled, the right way up, while a capture of the same moment stays neutral.
//!
//! Uses Mesa's software rasterizer through a surfaceless EGL device: never a real GPU, no
//! display, no window system. Skipped (with a message) where there is no software device.
#![cfg(any(feature = "nested", feature = "drm-libseat"))]

mod egl_support;
mod scene_support;

use egl_support::software_renderer;
use scene_support::{BLUE, OUT_H, OUT_W, RED, Scene, TestResult, check};
use smithay::backend::allocator::Fourcc;
use smithay::backend::renderer::gles::{GlesRenderer, GlesTexture};
use smithay::backend::renderer::{Bind as _, ExportMem as _, Offscreen as _, TextureMapping as _};
use smithay::utils::{Rectangle, Size, Transform};
use trellis_comp::gles_composite::{
    ShmTextureCache, TintPass, composite_frame_gles, render_output_capture_gles,
    upload_base_texture,
};
use trellis_proto::config::RgbaColor;
use trellis_proto::night_light::channel_factors;
use trellis_proto::{AiStatusState, PrivacyState, TrellisConfig};

/// The frame as the screen gets it with `factors`, and a capture of the same moment.
fn screen_and_capture(
    scene: &Scene,
    renderer: &mut GlesRenderer,
    pass: &mut TintPass,
    factors: Option<[f32; 3]>,
) -> Result<(Vec<u8>, Vec<u8>), Box<dyn std::error::Error>> {
    let mut cache = ShmTextureCache::new();
    let server = scene.server()?;
    let state = server.state();
    let base = state
        .base_frame(PrivacyState::default(), AiStatusState::default())
        .render();
    let texture: GlesTexture = upload_base_texture(renderer, &base)?;
    let size = Size::from((i32::try_from(OUT_W)?, i32::try_from(OUT_H)?));
    let capture =
        render_output_capture_gles(renderer, size, Some(&texture), &mut cache, state, false)?;

    let mut screen: GlesTexture =
        renderer.create_buffer(Fourcc::Abgr8888, Size::from((size.w, size.h)))?;
    let no_border = (
        0,
        RgbaColor {
            r: 0,
            g: 0,
            b: 0,
            a: 0,
        },
    );
    let sync = pass.render(renderer, &mut screen, size, factors, |renderer, target| {
        composite_frame_gles(
            renderer,
            target,
            size,
            Transform::Normal,
            Some(&texture),
            &mut cache,
            state,
            false,
            no_border,
            false,
        )
    })?;
    sync.wait().map_err(|err| format!("{err:?}"))?;
    let target = renderer.bind(&mut screen)?;
    let region = Rectangle::from_size(Size::from((size.w, size.h)));
    let mapping = renderer.copy_framebuffer(&target, region, Fourcc::Abgr8888)?;
    drop(target);
    check(mapping.flipped(), "rows are expected top first")?;
    let shown = renderer.map_texture(&mapping)?.to_vec();
    drop(server);
    Ok((shown, capture.rgba().to_vec()))
}

#[allow(clippy::print_stderr, reason = "a skipped test must say so")]
fn eprintln_skip() {
    eprintln!("skipped: no software EGL device on this machine");
}

#[test]
fn the_screen_is_warm_and_the_capture_is_not() -> TestResult {
    let Some(mut renderer) = software_renderer()? else {
        eprintln_skip();
        return Ok(());
    };
    let mut scene = Scene::start("night-gles", TrellisConfig::default())?;
    let (left, right) = (scene.open("left")?, scene.open("right")?);
    scene.answer(&left, RED)?;
    scene.answer(&right, BLUE)?;
    let mut pass = TintPass::default();

    // Without factors the pass is not taken: the screen shows what a capture shows.
    let (shown, capture) = screen_and_capture(&scene, &mut renderer, &mut pass, None)?;
    check(
        shown == capture,
        "a neutral screen differs from its capture",
    )?;
    check(
        capture
            .as_chunks::<4>()
            .0
            .iter()
            .any(|[_, _, blue, _]| *blue > 200),
        "the scene has no blue to lose",
    )?;

    for kelvin in [4500, 1700] {
        #[allow(clippy::cast_possible_truncation)]
        let factors = channel_factors(kelvin).map(|factor| factor as f32);
        let (shown, capture) = screen_and_capture(&scene, &mut renderer, &mut pass, Some(factors))?;
        check(shown.len() == capture.len(), "different sizes")?;
        let mut worst = 0.0_f32;
        let pixels = shown.as_chunks::<4>().0.iter();
        for (warm, neutral) in pixels.zip(capture.as_chunks::<4>().0) {
            for ((warm, neutral), factor) in warm.iter().zip(neutral).zip(factors) {
                let wanted = f32::from(*neutral) * factor;
                worst = worst.max((f32::from(*warm) - wanted).abs());
            }
            check(warm[3] == 255, "the screen is opaque")?;
        }
        // Every pixel is its captured self times the factor: the same picture, the same way up.
        check(worst <= 2.0, format!("{kelvin} K: off by {worst}"))?;
        check(shown != capture, format!("{kelvin} K changed nothing"))?;
    }

    // Back to neutral: exactly the capture again.
    pass.rest();
    let (shown, capture) = screen_and_capture(&scene, &mut renderer, &mut pass, None)?;
    check(shown == capture, "the screen did not return to neutral")?;
    Ok(())
}
