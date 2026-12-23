//! Shared OpenGL ES multi-pass compositor for `wayland_drm` (`--drm`) and
//! `wayland_nested` (`--nested`).
//!
//! Renders the desktop backdrop, status bar, and `wl_shm` clients (`foot`, `trellis-shell`),
//! then composites hardware-accelerated `zwp_linux_dmabuf_v1` client surfaces (and their
//! child subsurfaces) zero-copy on the GPU via `GlesRenderer::import_dmabuf`, followed by
//! crisp window focus borders, the Privacy Blackout frame, and the software pointer cursor
//! on top of all surfaces.

use std::collections::HashMap;

use smithay::backend::allocator::Fourcc;
use smithay::backend::renderer::gles::{GlesFrame, GlesRenderer, GlesTarget, GlesTexture};
use smithay::backend::renderer::sync::SyncPoint;
use smithay::backend::renderer::{
    Bind as _, Color32F, ExportMem as _, Frame, ImportDma as _, ImportMem as _, Offscreen as _,
    Renderer as _, Texture as _, TextureMapping as _,
};
use smithay::reexports::wayland_server::backend::ObjectId;
use smithay::utils::{Physical, Point, Rectangle, Size, Transform};
use tracing::warn;
use trellis_proto::Rect;
use trellis_proto::config::RgbaColor;

use crate::capture::CapturedImage;
use crate::headless_render::Framebuffer;
use crate::wayland_headless::{
    CaptureLayer, CapturedShmBuffer, DmabufSurfacePlacement, FloatingShmPlacement,
    HeadlessWaylandState, WindowBorderOverlay, WindowCaptureScene,
};

/// Per-surface GPU texture cache for `wl_shm` windows and the software pointer cursor.
///
/// Keyed by Wayland [`ObjectId`] and monotonic buffer revision so typing or scrolling in one
/// `wl_shm` client (e.g. `foot` or the `trellis-shell` status bar) uploads only that single
/// surface's pixels without re-rendering or re-uploading the full desktop base framebuffer.
#[derive(Default)]
pub struct ShmTextureCache {
    surfaces: HashMap<ObjectId, (u64, GlesTexture)>,
    cursor: Option<(u32, GlesTexture)>,
}

impl ShmTextureCache {
    /// Creates an empty `wl_shm` texture cache.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    fn get_or_upload(
        &mut self,
        renderer: &mut GlesRenderer,
        id: &ObjectId,
        buf: &CapturedShmBuffer,
    ) -> Option<GlesTexture> {
        if let Some((rev, tex)) = self.surfaces.get(id)
            && *rev == buf.revision
        {
            return Some(tex.clone());
        }
        let w = i32::try_from(buf.width).unwrap_or(1).max(1);
        let h = i32::try_from(buf.height).unwrap_or(1).max(1);
        match renderer.import_memory(&buf.rgba, Fourcc::Abgr8888, Size::from((w, h)), false) {
            Ok(tex) => {
                self.surfaces
                    .insert(id.clone(), (buf.revision, tex.clone()));
                Some(tex)
            }
            Err(err) => {
                warn!(error = %err, "failed importing wl_shm surface into GLES");
                None
            }
        }
    }

    fn get_or_upload_cursor(
        &mut self,
        renderer: &mut GlesRenderer,
        state: &HeadlessWaylandState,
    ) -> Result<(GlesTexture, i32, i32), String> {
        let (cursor_x, cursor_y, cursor_scale) = state.physical_cursor_geometry();
        if let Some((cached_scale, tex)) = &self.cursor
            && *cached_scale == cursor_scale
        {
            return Ok((tex.clone(), cursor_x, cursor_y));
        }
        let (cursor_fb, cursor_x, cursor_y) = state.render_cursor_sprite();
        let cur_w = i32::try_from(cursor_fb.width()).unwrap_or(16);
        let cur_h = i32::try_from(cursor_fb.height()).unwrap_or(16);
        let tex = renderer
            .import_memory(
                cursor_fb.as_rgba(),
                Fourcc::Abgr8888,
                Size::from((cur_w, cur_h)),
                false,
            )
            .map_err(|err| format!("import cursor sprite failed: {err}"))?;
        self.cursor = Some((cursor_scale, tex.clone()));
        Ok((tex, cursor_x, cursor_y))
    }

    fn prune(&mut self, keep: impl Fn(&ObjectId) -> bool) {
        self.surfaces.retain(|id, _| keep(id));
    }
}

/// Converts an `RgbaColor` (`0..=255`) into Smithay's normalized `Color32F` (`0.0..=1.0`).
fn to_color32f(c: RgbaColor) -> Color32F {
    Color32F::new(
        f32::from(c.r) / 255.0,
        f32::from(c.g) / 255.0,
        f32::from(c.b) / 255.0,
        f32::from(c.a) / 255.0,
    )
}

/// Draws a 4-edge solid border rectangle directly on the GPU via `Frame::draw_solid`.
fn draw_solid_border(
    frame: &mut GlesFrame<'_, '_>,
    rect: Rect,
    thickness: u32,
    color: RgbaColor,
    output_bounds: Rectangle<i32, Physical>,
) -> Result<(), String> {
    if thickness == 0 || rect.width == 0 || rect.height == 0 {
        return Ok(());
    }
    let t = thickness.min(rect.width / 2).min(rect.height / 2).max(1);
    let t_i32 = i32::try_from(t).unwrap_or(1);
    let w_i32 = i32::try_from(rect.width).unwrap_or(1);
    let h_i32 = i32::try_from(rect.height).unwrap_or(1);
    let col = to_color32f(color);

    let edges = [
        Rectangle::new(Point::from((rect.x, rect.y)), Size::from((w_i32, t_i32))),
        Rectangle::new(
            Point::from((rect.x, rect.y.saturating_add(h_i32.saturating_sub(t_i32)))),
            Size::from((w_i32, t_i32)),
        ),
        Rectangle::new(Point::from((rect.x, rect.y)), Size::from((t_i32, h_i32))),
        Rectangle::new(
            Point::from((rect.x.saturating_add(w_i32.saturating_sub(t_i32)), rect.y)),
            Size::from((t_i32, h_i32)),
        ),
    ];

    for edge in edges {
        if let Some(clipped) = edge.intersection(output_bounds) {
            let local_damage = Rectangle::from_size(clipped.size);
            frame
                .draw_solid(clipped, &[local_damage], col)
                .map_err(|err| format!("draw_solid border failed: {err}"))?;
        }
    }
    Ok(())
}

/// Uploads a CPU base frame (backdrop, bar, `wl_shm` windows; no cursor) as a GLES texture.
///
/// Live backends cache the result and re-upload only when the base actually changed, so
/// pointer motion and GPU-client frames never pay for a full-screen CPU render + upload.
///
/// # Errors
/// Returns a descriptive error string if the texture upload fails.
pub fn upload_base_texture(
    renderer: &mut GlesRenderer,
    base_fb: &Framebuffer,
) -> Result<GlesTexture, String> {
    let fb_w = i32::try_from(base_fb.width()).unwrap_or(1);
    let fb_h = i32::try_from(base_fb.height()).unwrap_or(1);
    renderer
        .import_memory(
            base_fb.as_rgba(),
            Fourcc::Abgr8888,
            Size::from((fb_w, fb_h)),
            false,
        )
        .map_err(|err| format!("import base framebuffer failed: {err}"))
}

/// Composites a complete frame onto `target` from a cached base texture and per-surface
/// `wl_shm` texture cache.
///
/// Layers (painter's order): static base texture (backdrop + fallback bar, or black when
/// session-locked), tiled `wl_shm` windows + borders (or the lock surface when locked),
/// zero-copy GPU `dmabuf` windows + borders, `trellis-shell` layer bar, floating `wl_shm`
/// windows/popups + borders, Privacy Blackout border, and (if `draw_cursor`) the cached
/// software cursor.
///
/// # Errors
/// Returns a descriptive error string if texture import or GLES frame submission fails.
#[allow(clippy::too_many_arguments)]
pub fn composite_frame_gles(
    renderer: &mut GlesRenderer,
    target: &mut GlesTarget<'_>,
    phys_size: Size<i32, Physical>,
    output_transform: Transform,
    base_tex: &GlesTexture,
    shm_cache: &mut ShmTextureCache,
    state: &HeadlessWaylandState,
    privacy_active: bool,
    privacy_border: (u32, RgbaColor),
    draw_cursor: bool,
) -> Result<SyncPoint, String> {
    let base_size = base_tex.size();
    let (fb_w, fb_h) = (base_size.w, base_size.h);
    let full_rect: Rectangle<i32, Physical> = Rectangle::from_size(phys_size);
    let locked = state.is_session_locked();

    let shm_scene = state.collect_shm_scene_placements();
    let imported_tiled_shm = import_shm_placements(renderer, shm_cache, shm_scene.tiled);
    let imported_layer_bar = import_shm_placements(renderer, shm_cache, shm_scene.layer_bar);
    let imported_floating_shm = import_shm_placements(renderer, shm_cache, shm_scene.floating);

    let (placements, borders) = if state.has_active_dmabuf_surfaces() {
        state.collect_dmabuf_placements()
    } else {
        (Vec::new(), Vec::new())
    };
    let imported_dmabuf: Vec<(DmabufSurfacePlacement, GlesTexture)> = placements
        .into_iter()
        .filter_map(|p| match renderer.import_dmabuf(&p.dmabuf, None) {
            Ok(tex) => Some((p, tex)),
            Err(err) => {
                warn!(error = %err, "failed importing client dmabuf into GLES");
                None
            }
        })
        .collect();

    let (cursor_tex, cursor_x, cursor_y) = shm_cache.get_or_upload_cursor(renderer, state)?;
    let cur_size = cursor_tex.size();
    shm_cache.prune(|id| state.has_shm_buffer(id));

    let mut frame = renderer
        .render(target, phys_size, output_transform)
        .map_err(|err| format!("render begin failed: {err}"))?;

    // Pass 1: Static backdrop + fallback status bar (or black blank when session-locked).
    Frame::render_texture_from_to(
        &mut frame,
        base_tex,
        Rectangle::from_size(Size::from((f64::from(fb_w), f64::from(fb_h)))),
        full_rect,
        &[full_rect],
        &[full_rect],
        Transform::Normal,
        1.0,
    )
    .map_err(|err| format!("render base texture failed: {err}"))?;

    // Pass 2a: Tiled `wl_shm` windows + borders (or the active lock surface when locked).
    render_shm_pass(&mut frame, &imported_tiled_shm, full_rect)?;
    for b in &shm_scene.tiled_borders {
        draw_solid_border(&mut frame, b.rect, b.thickness, b.color, full_rect)?;
    }

    // Pass 2b: Zero-copy GPU `zwp_linux_dmabuf_v1` client surfaces + borders.
    render_dmabuf_pass(&mut frame, &imported_dmabuf, full_rect)?;
    for b in &borders {
        draw_solid_border(&mut frame, b.rect, b.thickness, b.color, full_rect)?;
    }

    // Pass 2c: Layer-shell status bar (`trellis-shell`), empty while session-locked.
    render_shm_pass(&mut frame, &imported_layer_bar, full_rect)?;

    // Pass 2d: Floating `wl_shm` windows, `xdg_popup` menus, and X11 override-redirect menus.
    render_shm_pass(&mut frame, &imported_floating_shm, full_rect)?;

    // Pass 3: Floating borders, Privacy Blackout frame, and cached software cursor on top.
    render_gpu_overlays(
        &mut frame,
        &shm_scene.floating_borders,
        privacy_active && !locked,
        privacy_border,
        draw_cursor.then_some(&cursor_tex),
        (cursor_x, cursor_y, cur_size.w, cur_size.h),
        full_rect,
    )?;

    frame
        .finish()
        .map_err(|err| format!("frame finish failed: {err}"))
}

fn import_shm_placements<'a>(
    renderer: &mut GlesRenderer,
    shm_cache: &mut ShmTextureCache,
    placements: impl IntoIterator<Item = FloatingShmPlacement<'a>>,
) -> Vec<(FloatingShmPlacement<'a>, GlesTexture)> {
    placements
        .into_iter()
        .filter_map(|p| {
            let tex = shm_cache.get_or_upload(renderer, &p.surface_id, p.buffer)?;
            Some((p, tex))
        })
        .collect()
}

fn render_shm_pass(
    frame: &mut GlesFrame<'_, '_>,
    imported: &[(FloatingShmPlacement<'_>, GlesTexture)],
    full_rect: Rectangle<i32, Physical>,
) -> Result<(), String> {
    for (placement, tex) in imported {
        let tex_size = tex.size();
        let src = Rectangle::from_size(Size::from((f64::from(tex_size.w), f64::from(tex_size.h))));
        let dst = Rectangle::new(
            Point::from((placement.phys_x, placement.phys_y)),
            Size::from((
                i32::try_from(placement.phys_w).unwrap_or(1),
                i32::try_from(placement.phys_h).unwrap_or(1),
            )),
        );
        let Some(allowed_bounds) = placement.clip_rect.intersection(full_rect) else {
            continue;
        };
        if let Some(visible) = dst.intersection(allowed_bounds) {
            let local_damage = Rectangle::new(
                Point::from((
                    visible.loc.x.saturating_sub(dst.loc.x),
                    visible.loc.y.saturating_sub(dst.loc.y),
                )),
                visible.size,
            );
            Frame::render_texture_from_to(
                frame,
                tex,
                src,
                dst,
                &[local_damage],
                &[],
                Transform::Normal,
                1.0,
            )
            .map_err(|err| format!("render shm texture failed: {err}"))?;
        }
    }
    Ok(())
}

fn render_dmabuf_pass(
    frame: &mut GlesFrame<'_, '_>,
    imported: &[(DmabufSurfacePlacement, GlesTexture)],
    full_rect: Rectangle<i32, Physical>,
) -> Result<(), String> {
    for (placement, tex) in imported {
        let tex_size = tex.size();
        let src = placement.src_rect.unwrap_or_else(|| {
            Rectangle::from_size(Size::from((f64::from(tex_size.w), f64::from(tex_size.h))))
        });
        let dst = Rectangle::new(
            Point::from((placement.phys_x, placement.phys_y)),
            Size::from((
                i32::try_from(placement.phys_w).unwrap_or(1),
                i32::try_from(placement.phys_h).unwrap_or(1),
            )),
        );
        let Some(allowed_bounds) = placement.clip_rect.intersection(full_rect) else {
            continue;
        };
        if let Some(visible) = dst.intersection(allowed_bounds) {
            let local_damage = Rectangle::new(
                Point::from((
                    visible.loc.x.saturating_sub(dst.loc.x),
                    visible.loc.y.saturating_sub(dst.loc.y),
                )),
                visible.size,
            );
            Frame::render_texture_from_to(
                frame,
                tex,
                src,
                dst,
                &[local_damage],
                &[],
                Transform::Normal,
                1.0,
            )
            .map_err(|err| format!("render dmabuf texture failed: {err}"))?;
        }
    }
    Ok(())
}

fn render_gpu_overlays(
    frame: &mut GlesFrame<'_, '_>,
    borders: &[WindowBorderOverlay],
    privacy_active: bool,
    privacy_border: (u32, RgbaColor),
    cursor_tex: Option<&GlesTexture>,
    cursor: (i32, i32, i32, i32),
    full_rect: Rectangle<i32, Physical>,
) -> Result<(), String> {
    for b in borders {
        draw_solid_border(frame, b.rect, b.thickness, b.color, full_rect)?;
    }

    if privacy_active {
        let (p_thickness, p_color) = privacy_border;
        let out_rect = Rect {
            x: 0,
            y: 0,
            width: u32::try_from(full_rect.size.w).unwrap_or(0),
            height: u32::try_from(full_rect.size.h).unwrap_or(0),
        };
        draw_solid_border(frame, out_rect, p_thickness, p_color, full_rect)?;
    }

    let (cursor_x, cursor_y, cur_w, cur_h) = cursor;
    let cursor_dst = Rectangle::new(
        Point::from((cursor_x, cursor_y)),
        Size::from((cur_w, cur_h)),
    );
    if let Some(cursor_tex) = cursor_tex
        && cursor_dst.intersection(full_rect).is_some()
    {
        let local_damage = Rectangle::from_size(cursor_dst.size);
        Frame::render_texture_from_to(
            frame,
            cursor_tex,
            Rectangle::from_size(Size::from((f64::from(cur_w), f64::from(cur_h)))),
            cursor_dst,
            &[local_damage],
            &[],
            Transform::Normal,
            1.0,
        )
        .map_err(|err| format!("render cursor sprite failed: {err}"))?;
    }
    Ok(())
}

/// Reads `size` pixels back from the bound offscreen `target` as top-row-first RGBA8.
fn read_back(
    renderer: &mut GlesRenderer,
    target: GlesTarget<'_>,
    size: Size<i32, Physical>,
) -> Result<CapturedImage, String> {
    let region = Rectangle::from_size(Size::from((size.w, size.h)));
    let mapping = renderer
        .copy_framebuffer(&target, region, Fourcc::Abgr8888)
        .map_err(|err| format!("capture readback failed: {err}"))?;
    drop(target);
    let flipped = mapping.flipped();
    let bytes = renderer
        .map_texture(&mapping)
        .map_err(|err| format!("capture mapping failed: {err}"))?;
    let width = u32::try_from(size.w).map_err(|_| "capture width".to_owned())?;
    let height = u32::try_from(size.h).map_err(|_| "capture height".to_owned())?;
    let row_bytes = usize::try_from(width)
        .ok()
        .and_then(|w| w.checked_mul(4))
        .ok_or_else(|| "capture row size".to_owned())?;
    let rgba = rows_top_first(bytes, row_bytes, flipped);
    CapturedImage::new(width, height, rgba)
        .ok_or_else(|| "capture readback returned the wrong number of bytes".to_owned())
}

/// Reorders a `glReadPixels` download so the image's top row comes first.
///
/// Smithay's `TextureMapping::flipped` means "flipped compared to a lower-left origin": `true`
/// says the rows are *already* top-row-first. Smithay's GLES `render` always applies a y-flip to
/// its projection, so `GlesMapping::flipped()` is always `true` and the bytes need no
/// reordering. Only an unflipped (GL-native, bottom-row-first) download is reversed. Reading
/// this backwards made every GPU capture upside down (found on hardware, 2026-12-23).
fn rows_top_first(bytes: &[u8], row_bytes: usize, flipped: bool) -> Vec<u8> {
    if flipped || row_bytes == 0 {
        return bytes.to_vec();
    }
    let mut rgba = Vec::with_capacity(bytes.len());
    for row in bytes.chunks_exact(row_bytes).rev() {
        rgba.extend_from_slice(row);
    }
    rgba
}

/// Creates an offscreen `size` texture to render a capture into.
fn capture_texture(
    renderer: &mut GlesRenderer,
    size: Size<i32, Physical>,
) -> Result<GlesTexture, String> {
    renderer
        .create_buffer(Fourcc::Abgr8888, Size::from((size.w, size.h)))
        .map_err(|err| format!("capture buffer allocation failed: {err}"))
}

/// Renders the whole output as it is on screen (same passes as [`composite_frame_gles`],
/// without the Privacy Blackout frame) into an offscreen texture and reads it back.
///
/// Callers must have checked that capture is allowed; this function only draws.
///
/// # Errors
/// Returns a description if allocation, rendering or readback fails.
pub fn render_output_capture_gles(
    renderer: &mut GlesRenderer,
    phys_size: Size<i32, Physical>,
    base_tex: &GlesTexture,
    shm_cache: &mut ShmTextureCache,
    state: &HeadlessWaylandState,
    draw_cursor: bool,
) -> Result<CapturedImage, String> {
    let mut tex = capture_texture(renderer, phys_size)?;
    let mut target = renderer
        .bind(&mut tex)
        .map_err(|err| format!("capture bind failed: {err}"))?;
    let no_border = (
        0,
        RgbaColor {
            r: 0,
            g: 0,
            b: 0,
            a: 0,
        },
    );
    let sync = composite_frame_gles(
        renderer,
        &mut target,
        phys_size,
        Transform::Normal,
        base_tex,
        shm_cache,
        state,
        false,
        no_border,
        draw_cursor,
    )?;
    sync.wait()
        .map_err(|err| format!("capture render did not finish: {err:?}"))?;
    read_back(renderer, target, phys_size)
}

/// One imported window layer, ready to draw.
enum ImportedLayer<'a> {
    Shm(FloatingShmPlacement<'a>, GlesTexture),
    Dmabuf(DmabufSurfacePlacement, GlesTexture),
}

/// Renders one window's surfaces (`wl_shm` and `dmabuf`) into an offscreen texture of the
/// window's size and reads it back. Pixels the window does not cover are transparent.
///
/// # Errors
/// Returns a description if import, allocation, rendering or readback fails.
pub fn render_window_capture_gles(
    renderer: &mut GlesRenderer,
    shm_cache: &mut ShmTextureCache,
    scene: &WindowCaptureScene<'_>,
) -> Result<CapturedImage, String> {
    let size: Size<i32, Physical> = Size::from((
        i32::try_from(scene.width).map_err(|_| "capture width".to_owned())?,
        i32::try_from(scene.height).map_err(|_| "capture height".to_owned())?,
    ));
    let mut imported = Vec::with_capacity(scene.layers.len());
    for layer in &scene.layers {
        match layer {
            CaptureLayer::Shm(p) => {
                let tex = shm_cache
                    .get_or_upload(renderer, &p.surface_id, p.buffer)
                    .ok_or_else(|| "capture: wl_shm upload failed".to_owned())?;
                imported.push(ImportedLayer::Shm(p.clone(), tex));
            }
            CaptureLayer::Dmabuf(p) => {
                let tex = renderer
                    .import_dmabuf(&p.dmabuf, None)
                    .map_err(|err| format!("capture: dmabuf import failed: {err}"))?;
                imported.push(ImportedLayer::Dmabuf(p.clone(), tex));
            }
        }
    }
    let full_rect: Rectangle<i32, Physical> = Rectangle::from_size(size);
    let mut tex = capture_texture(renderer, size)?;
    let mut target = renderer
        .bind(&mut tex)
        .map_err(|err| format!("capture bind failed: {err}"))?;
    let sync = {
        let mut frame = renderer
            .render(&mut target, size, Transform::Normal)
            .map_err(|err| format!("capture render begin failed: {err}"))?;
        frame
            .clear(Color32F::new(0.0, 0.0, 0.0, 0.0), &[full_rect])
            .map_err(|err| format!("capture clear failed: {err}"))?;
        for layer in imported {
            match layer {
                ImportedLayer::Shm(p, tex) => render_shm_pass(&mut frame, &[(p, tex)], full_rect)?,
                ImportedLayer::Dmabuf(p, tex) => {
                    render_dmabuf_pass(&mut frame, &[(p, tex)], full_rect)?;
                }
            }
        }
        frame
            .finish()
            .map_err(|err| format!("capture frame finish failed: {err}"))?
    };
    sync.wait()
        .map_err(|err| format!("capture render did not finish: {err:?}"))?;
    read_back(renderer, target, size)
}

#[cfg(test)]
mod tests {
    use super::rows_top_first;

    // Three one-pixel rows: top (1), middle (2), bottom (3).
    const TOP_FIRST: [u8; 12] = [1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3];
    const BOTTOM_FIRST: [u8; 12] = [3, 3, 3, 3, 2, 2, 2, 2, 1, 1, 1, 1];

    #[test]
    fn flipped_downloads_are_already_top_first() {
        // Smithay's GLES renderer always y-flips, so its mappings report `flipped() == true`
        // and must be kept as they are. Reversing them made hardware captures upside down.
        assert_eq!(rows_top_first(&TOP_FIRST, 4, true), TOP_FIRST.to_vec());
    }

    #[test]
    fn unflipped_gl_downloads_are_reversed() {
        assert_eq!(rows_top_first(&BOTTOM_FIRST, 4, false), TOP_FIRST.to_vec());
        assert_eq!(rows_top_first(&[], 4, false), Vec::<u8>::new());
        assert_eq!(rows_top_first(&TOP_FIRST, 0, false), TOP_FIRST.to_vec());
    }
}
