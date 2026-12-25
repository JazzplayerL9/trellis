//! Partial texture uploads draw exactly what full uploads draw.
//!
//! Every frame is rendered twice on Mesa's software rasterizer (a surfaceless EGL device:
//! never a real GPU, no display): once with a texture cache that lives through the whole
//! test and so updates its textures in place, and once with a new cache that uploads
//! everything. The two images must be identical byte for byte. Skipped (with a message)
//! where there is no software device.
#![cfg(any(feature = "nested", feature = "drm-libseat"))]

mod egl_support;
mod perf_support;

use egl_support::software_renderer;
use perf_support::{Damage, Fallible, Pool, Rig, Rng, TestResult, Win, check};
use smithay::backend::renderer::gles::{GlesRenderer, GlesTexture};
use smithay::utils::Size;
use trellis_comp::HeadlessWaylandState;
use trellis_comp::gles_composite::{
    ShmTextureCache, render_output_capture_gles, upload_base_texture,
};
use trellis_proto::{AiStatusState, PrivacyState, TrellisConfig};
use wayland_client::protocol::wl_shm;

const OUT: (u32, u32) = (320, 240);

/// Corners, borders and shadows as shipped, but nothing that moves between two draws.
///
/// The built-in bar's clock does move. It shows nanoseconds here, so a comparison that reads
/// it twice fails every time, not only in a run that crosses a full minute.
fn still() -> TrellisConfig {
    let mut config = TrellisConfig::default();
    config.theme.animations = false;
    "%H:%M:%S%.9f".clone_into(&mut config.bar.clock_format);
    config
}

#[allow(clippy::print_stderr, reason = "a skipped test must say so")]
fn eprintln_skip() {
    eprintln!("skipped: no software EGL device on this machine");
}

/// The picture under the windows, with the bar and its clock as they are now.
fn base_texture(
    renderer: &mut GlesRenderer,
    state: &HeadlessWaylandState,
) -> Fallible<GlesTexture> {
    let base = state
        .base_frame(PrivacyState::default(), AiStatusState::default())
        .render();
    Ok(upload_base_texture(renderer, &base)?)
}

/// The frame of `state` over `base`, as drawn with `cache`.
fn draw(
    state: &HeadlessWaylandState,
    base: &GlesTexture,
    renderer: &mut GlesRenderer,
    cache: &mut ShmTextureCache,
) -> Fallible<Vec<u8>> {
    let size = Size::from((i32::try_from(OUT.0)?, i32::try_from(OUT.1)?));
    let image = render_output_capture_gles(renderer, size, Some(base), cache, state, false)?;
    Ok(image.rgba().to_vec())
}

/// Draws with the long-lived `cache` and with a new one; both must agree exactly. Returns
/// the bytes the long-lived cache uploaded for this frame.
///
/// Both draws show one moment: they share one base frame, whose clock could otherwise reach
/// the next minute in between, and the server is locked, so its pump cannot change the state.
fn same_as_fresh(
    rig: &Rig,
    renderer: &mut GlesRenderer,
    cache: &mut ShmTextureCache,
    when: &str,
) -> Fallible<u64> {
    let server = rig.server()?;
    let state = server.state();
    let base = base_texture(renderer, state)?;
    let _ = cache.take_uploaded_bytes();
    let incremental = draw(state, &base, renderer, cache)?;
    let uploaded = cache.take_uploaded_bytes();
    let full = draw(state, &base, renderer, &mut ShmTextureCache::new())?;
    drop(server);
    if incremental != full {
        let at = incremental
            .iter()
            .zip(&full)
            .position(|(a, b)| a != b)
            .unwrap_or(0)
            / 4;
        let width = usize::try_from(OUT.0)?;
        return Err(format!(
            "{when}: the incremental frame differs from a full one, first at ({}, {})",
            at % width,
            at / width
        )
        .into());
    }
    Ok(uploaded)
}

/// A mapped window showing slot 0 of a two-slot pool of the size it was configured to.
fn shown(rig: &mut Rig, app_id: &str, argb: u32) -> Fallible<(Win, Pool)> {
    let win = rig.open(app_id)?;
    let (w, h) = rig.configured_size(&win)?;
    let mut pool = rig.pool((w, h), 2, 0, wl_shm::Format::Argb8888)?;
    pool.fill(0, (0, 0, w, h), argb)?;
    rig.ack(&win);
    rig.commit(&win, Some((&pool, 0)), &[Damage::Buffer(0, 0, w, h)])?;
    Ok((win, pool))
}

const fn colour(rng: &mut Rng) -> u32 {
    #[allow(clippy::cast_possible_truncation, reason = "any 32 bits make a colour")]
    let bits = rng.next() as u32;
    bits | 0xff00_0000
}

/// One character cell repainted: only that cell is uploaded, and the frame is exact.
#[test]
fn a_one_cell_commit_uploads_one_cell() -> TestResult {
    let Some(mut renderer) = software_renderer()? else {
        eprintln_skip();
        return Ok(());
    };
    let mut cache = ShmTextureCache::new();
    let mut rig = Rig::start("gles-cell", still(), OUT, 1)?;
    let (win, mut pool) = shown(&mut rig, "term", 0xff20_3040)?;
    let whole = u64::try_from(pool.width * pool.height * 4)?;
    let first = same_as_fresh(&rig, &mut renderer, &mut cache, "first frame")?;
    check(
        first == whole,
        format!("first frame uploaded {first} of {whole} bytes"),
    )?;

    let again = same_as_fresh(&rig, &mut renderer, &mut cache, "unchanged frame")?;
    check(
        again == 0,
        format!("an unchanged frame uploaded {again} bytes"),
    )?;

    pool.fill(0, (40, 60, 10, 20), 0xffff_ffff)?;
    rig.commit(&win, Some((&pool, 0)), &[Damage::Buffer(40, 60, 10, 20)])?;
    let cell = same_as_fresh(&rig, &mut renderer, &mut cache, "one cell")?;
    check(
        cell == 10 * 20 * 4,
        format!("one cell uploaded {cell} bytes"),
    )
}

/// A commit without damage replaces the stored frame by a new one of the same size, whose
/// damage history starts again at zero. The texture made from the old frame says nothing
/// about the new one: everything is uploaded.
#[test]
fn a_new_frame_of_the_same_size_is_uploaded_whole() -> TestResult {
    let Some(mut renderer) = software_renderer()? else {
        eprintln_skip();
        return Ok(());
    };
    let mut cache = ShmTextureCache::new();
    let mut rig = Rig::start("gles-replaced", still(), OUT, 1)?;
    let (win, mut pool) = shown(&mut rig, "term", 0xff20_3040)?;
    let whole = u64::try_from(pool.width * pool.height * 4)?;
    let _ = same_as_fresh(&rig, &mut renderer, &mut cache, "first frame")?;

    pool.fill(0, (3, 3, 30, 30), 0xffee_1111)?;
    rig.commit(&win, Some((&pool, 0)), &[])?;
    let uploaded = same_as_fresh(&rig, &mut renderer, &mut cache, "replaced frame")?;
    check(
        uploaded == whole,
        format!("a replaced frame uploaded {uploaded} of {whole} bytes"),
    )
}

/// The pixel of the frame at `(x, y)`, as RGBA.
fn pixel(image: &[u8], x: i32, y: i32) -> Fallible<[u8; 4]> {
    let at = (usize::try_from(y)? * usize::try_from(OUT.0)? + usize::try_from(x)?) * 4;
    let bytes = image.get(at..at + 4).ok_or("pixel outside the frame")?;
    Ok(<[u8; 4]>::try_from(bytes)?)
}

/// A client is drawn inside its window's border, so buffer pixel `(x, y)` is on screen at
/// the content rectangle's origin plus `(x, y)`. A partially uploaded cell must land exactly
/// there: its four edges are checked to the pixel, in the incrementally updated texture.
#[test]
fn a_repainted_cell_lands_at_the_content_offset() -> TestResult {
    const BASE: [u8; 4] = [0x20, 0x30, 0x40, 0xff];
    const CELL: [u8; 4] = [0xf0, 0xe0, 0x10, 0xff];
    let Some(mut renderer) = software_renderer()? else {
        eprintln_skip();
        return Ok(());
    };
    let mut cache = ShmTextureCache::new();
    let mut rig = Rig::start("gles-offset", still(), OUT, 1)?;
    let (win, mut pool) = shown(&mut rig, "term", 0xff20_3040)?;
    let _ = same_as_fresh(&rig, &mut renderer, &mut cache, "first frame")?;

    let server = rig.server()?;
    let frame = server
        .wm_state()
        .windows
        .first()
        .map(|w| w.geometry)
        .ok_or("no window")?;
    let content = server.state().content_rect(frame);
    drop(server);
    check(
        content.x > frame.x && content.y > frame.y,
        format!("the content {content:?} is not inside the frame {frame:?}"),
    )?;
    check(
        (
            i32::try_from(content.width)?,
            i32::try_from(content.height)?,
        ) == (pool.width, pool.height),
        "the buffer is not the size of the content rectangle",
    )?;

    let (x, y, w, h) = (40, 60, 10, 20);
    pool.fill(0, (x, y, w, h), 0xfff0_e010)?;
    rig.commit(&win, Some((&pool, 0)), &[Damage::Buffer(x, y, w, h)])?;
    let uploaded = same_as_fresh(&rig, &mut renderer, &mut cache, "one cell")?;
    check(uploaded == 10 * 20 * 4, "the cell was not a partial upload")?;
    let server = rig.server()?;
    let base = base_texture(&mut renderer, server.state())?;
    let image = draw(server.state(), &base, &mut renderer, &mut cache)?;
    drop(server);
    let (left, top) = (content.x + x, content.y + y);
    for (px, py, want, what) in [
        (left, top, CELL, "first pixel of the cell"),
        (left + w - 1, top + h - 1, CELL, "last pixel of the cell"),
        (left - 1, top, BASE, "left of the cell"),
        (left, top - 1, BASE, "above the cell"),
        (left + w, top + h - 1, BASE, "right of the cell"),
        (left + w - 1, top + h, BASE, "below the cell"),
    ] {
        let got = pixel(&image, px, py)?;
        check(
            got == want,
            format!("{what} at ({px}, {py}) is {got:?}, not {want:?}"),
        )?;
    }
    Ok(())
}

/// Random partial repaints with zero to many commits between two draws (more than the
/// damage history holds), buffer swaps and new buffer sizes.
#[test]
fn random_commits_draw_the_same_with_partial_and_full_uploads() -> TestResult {
    let Some(mut renderer) = software_renderer()? else {
        eprintln_skip();
        return Ok(());
    };
    for seed in [7_u64, 0xfeed_f00d] {
        let mut rng = Rng(seed);
        let mut cache = ShmTextureCache::new();
        let mut rig = Rig::start("gles-random", still(), OUT, 1)?;
        let (win, mut pool) = shown(&mut rig, "term", 0xff20_3040)?;
        let mut front = 0;
        let mut partial_frames = 0;
        for frame in 0..40 {
            let commits = match rng.below(6) {
                0 => 0,
                1 => 12,
                _ => 1 + rng.below(3),
            };
            for _ in 0..commits {
                if rng.below(15) == 0 {
                    // A buffer of another size: the texture cannot be reused.
                    let size = (rng.range(40, 200), rng.range(40, 160));
                    pool = rig.pool(size, 2, 4, wl_shm::Format::Argb8888)?;
                    front = 0;
                    pool.fill(0, (0, 0, size.0, size.1), colour(&mut rng))?;
                    rig.commit(
                        &win,
                        Some((&pool, 0)),
                        &[Damage::Buffer(0, 0, size.0, size.1)],
                    )?;
                    continue;
                }
                let back = if rng.below(2) == 0 { 1 - front } else { front };
                if back != front {
                    pool.copy_slot(front, back)?;
                }
                let rect = (
                    rng.range(-5, pool.width),
                    rng.range(-5, pool.height),
                    rng.range(1, 40),
                    rng.range(1, 40),
                );
                pool.fill(back, rect, colour(&mut rng))?;
                let (x, y, w, h) = rect;
                rig.commit(&win, Some((&pool, back)), &[Damage::Buffer(x, y, w, h)])?;
                front = back;
            }
            let when = format!("seed {seed:#x}, frame {frame} after {commits} commits");
            let uploaded = same_as_fresh(&rig, &mut renderer, &mut cache, &when)?;
            let whole = u64::try_from(pool.width * pool.height * 4)?;
            if commits > 0 && uploaded < whole {
                partial_frames += 1;
            }
        }
        check(
            partial_frames > 5,
            "the partial upload path hardly ever ran",
        )?;
    }
    Ok(())
}

/// A layout transaction swaps a surface between its saved and its live frame under one
/// surface id, and a second window comes and goes: the cache must never take one frame's
/// texture for the other's.
#[test]
fn saved_and_live_frames_never_share_a_texture() -> TestResult {
    let Some(mut renderer) = software_renderer()? else {
        eprintln_skip();
        return Ok(());
    };
    let mut cache = ShmTextureCache::new();
    let mut rig = Rig::start("gles-txn", still(), OUT, 1)?;
    let (left, mut pool) = shown(&mut rig, "left", 0xffa0_2020)?;
    let _ = same_as_fresh(&rig, &mut renderer, &mut cache, "one window")?;

    // A second window: `left` becomes a member of a pending transaction.
    let right = rig.open("right")?;
    check(
        rig.server()?.state().layout_transaction_pending(),
        "no transaction is pending",
    )?;
    let _ = same_as_fresh(&rig, &mut renderer, &mut cache, "transaction started")?;

    // The member draws twice without answering; the screen keeps its saved frame.
    for i in 0..2 {
        pool.fill(0, (10 + i * 30, 10, 20, 20), 0xff20_c020)?;
        rig.commit(
            &left,
            Some((&pool, 0)),
            &[Damage::Buffer(10 + i * 30, 10, 20, 20)],
        )?;
        let _ = same_as_fresh(&rig, &mut renderer, &mut cache, "member drew, unanswered")?;
    }

    // Both answer: the transaction commits and the live frames appear.
    let (w, h) = rig.configured_size(&right)?;
    let mut right_pool = rig.pool((w, h), 1, 0, wl_shm::Format::Argb8888)?;
    right_pool.fill(0, (0, 0, w, h), 0xff20_20a0)?;
    rig.ack(&right);
    rig.commit(
        &right,
        Some((&right_pool, 0)),
        &[Damage::Buffer(0, 0, w, h)],
    )?;
    let (w, h) = rig.configured_size(&left)?;
    let mut narrow = rig.pool((w, h), 1, 0, wl_shm::Format::Argb8888)?;
    narrow.fill(0, (0, 0, w, h), 0xffa0_2020)?;
    rig.ack(&left);
    rig.commit(&left, Some((&narrow, 0)), &[Damage::Buffer(0, 0, 1, 1)])?;
    check(
        !rig.server()?.state().layout_transaction_pending(),
        "the transaction did not end",
    )?;
    let _ = same_as_fresh(&rig, &mut renderer, &mut cache, "transaction committed")?;

    // Partial updates of both windows after the swap.
    narrow.fill(0, (5, 5, 9, 9), 0xffff_ff00)?;
    rig.commit(&left, Some((&narrow, 0)), &[Damage::Buffer(5, 5, 9, 9)])?;
    right_pool.fill(0, (7, 7, 3, 3), 0xff00_ffff)?;
    rig.commit(
        &right,
        Some((&right_pool, 0)),
        &[Damage::Buffer(7, 7, 3, 3)],
    )?;
    let uploaded = same_as_fresh(&rig, &mut renderer, &mut cache, "after the swap")?;
    check(
        uploaded == (9 * 9 + 3 * 3) * 4,
        format!("{uploaded} bytes uploaded for two small repaints"),
    )
}
