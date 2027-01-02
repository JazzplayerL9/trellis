//! Shared OpenGL ES multi-pass compositor for `wayland_drm` (`--drm`) and
//! `wayland_nested` (`--nested`).
//!
//! Draws the uploaded base frame, then the scene shared with the CPU path
//! ([`HeadlessWaylandState::scene`]): `wl_shm` surfaces through a per-surface texture cache and
//! `zwp_linux_dmabuf_v1` surfaces zero-copy via `GlesRenderer::import_dmabuf`, each window with
//! the corners, border and shadow of [`crate::look`]; then the Privacy Blackout frame and the
//! software pointer cursor. [`TintPass`] is the night light's fallback: the finished frame once
//! more, with its channels scaled.

use std::collections::HashMap;

use smithay::backend::allocator::Fourcc;
use smithay::backend::allocator::dmabuf::Dmabuf;
use smithay::backend::renderer::gles::{
    GlesError, GlesFrame, GlesRenderer, GlesTarget, GlesTexture,
};
use smithay::backend::renderer::sync::SyncPoint;
use smithay::backend::renderer::{
    Bind as _, Color32F, ExportMem as _, Frame, ImportDma as _, ImportMem as _, Offscreen as _,
    Renderer as _, Texture as _, TextureMapping as _,
};
use smithay::utils::{Buffer as BufferCoord, Physical, Rectangle, Size, Transform};
use tracing::warn;
use trellis_proto::Rect;
use trellis_proto::config::RgbaColor;

use crate::capture::CapturedImage;
use crate::cursor::CursorShape;
use crate::headless_render::Framebuffer;
use crate::look::shaders::{LookShaders, TexturePaint, damage, draw_plain_ring, physical};
use crate::look::shape::RoundedRect;
use crate::wayland_headless::{
    CaptureLayer, CapturedShmBuffer, HeadlessWaylandState, NodeKind, PixelSource, SceneNode,
    SurfaceContent, WindowCaptureScene,
};

pub mod repaint;
mod shm_upload;
mod tint;

pub use tint::TintPass;

/// Per-surface GPU texture cache for `wl_shm` windows and the software pointer cursor.
///
/// Keyed by [`PixelSource`]. Each texture follows its surface's stored frame and takes
/// only the rectangles that changed since it was last drawn (see the `shm_upload` submodule),
/// so typing in a `wl_shm` client (e.g. `foot`) uploads a character cell, not the window, and
/// never the desktop base frame.
#[derive(Default)]
pub struct ShmTextureCache {
    /// The texture of each surface's stored frame (`None`: its last upload failed).
    surfaces: HashMap<PixelSource, Option<shm_upload::CachedShm>>,
    /// The pointer image, by shape and scale.
    cursor: Option<((CursorShape, u32), GlesTexture)>,
    /// Compiled shaders for corners, borders and shadows.
    look: LookShaders,
    /// Bytes of `wl_shm` pixels uploaded since [`Self::take_uploaded_bytes`].
    uploaded_bytes: u64,
    /// Some surface could not be made a texture since [`Self::take_import_failed`].
    import_failed: bool,
}

impl ShmTextureCache {
    /// Creates an empty `wl_shm` texture cache.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Compiles the look shaders if needed; `false` if this driver cannot (windows are then
    /// drawn square, without shadows).
    pub fn look_available(&mut self, renderer: &mut GlesRenderer) -> bool {
        self.look.prepare(renderer);
        self.look.available()
    }

    /// Bytes of `wl_shm` pixels uploaded to the GPU since the last call (for
    /// [`crate::perf_stats`]).
    pub const fn take_uploaded_bytes(&mut self) -> u64 {
        let bytes = self.uploaded_bytes;
        self.uploaded_bytes = 0;
        bytes
    }

    /// Whether a surface was left out of a frame since the last call, because its pixels could
    /// not be made a texture.
    pub const fn take_import_failed(&mut self) -> bool {
        let failed = self.import_failed;
        self.import_failed = false;
        failed
    }

    fn get_or_upload(
        &mut self,
        renderer: &mut GlesRenderer,
        id: &PixelSource,
        buf: &CapturedShmBuffer,
    ) -> Option<GlesTexture> {
        let slot = self.surfaces.entry(id.clone()).or_default();
        let (texture, uploaded) = shm_upload::sync(renderer, slot, buf)?;
        self.uploaded_bytes = self.uploaded_bytes.saturating_add(uploaded);
        Some(texture)
    }

    fn get_or_upload_cursor(
        &mut self,
        renderer: &mut GlesRenderer,
        state: &HeadlessWaylandState,
    ) -> Result<(GlesTexture, i32, i32), String> {
        let (cursor_x, cursor_y, cursor_scale) = state.physical_cursor_geometry();
        let image = (state.cursor_shape(), cursor_scale);
        if let Some((cached, tex)) = &self.cursor
            && *cached == image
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
        self.cursor = Some((image, tex.clone()));
        Ok((tex, cursor_x, cursor_y))
    }

    fn prune(&mut self, keep: impl Fn(&PixelSource) -> bool) {
        self.surfaces.retain(|id, _| keep(id));
    }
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

/// One scene node with its textures imported.
struct ImportedNode<'a> {
    node: &'a SceneNode<'a>,
    surfaces: Vec<ImportedSurface>,
}

/// One surface, ready to draw.
struct ImportedSurface {
    texture: GlesTexture,
    /// Part of the texture to show (`None`: all of it).
    src: Option<Rectangle<f64, BufferCoord>>,
    dst: Rect,
    y_inverted: bool,
}

/// Imports a `dmabuf`, warning (and skipping the surface) if the GPU refuses it.
fn import_client_dmabuf(renderer: &mut GlesRenderer, dmabuf: &Dmabuf) -> Option<GlesTexture> {
    renderer
        .import_dmabuf(dmabuf, None)
        .map_err(|err| warn!(error = %err, "failed importing client dmabuf into GLES"))
        .ok()
}

fn import_scene<'a>(
    renderer: &mut GlesRenderer,
    cache: &mut ShmTextureCache,
    scene: &'a [SceneNode<'a>],
) -> Vec<ImportedNode<'a>> {
    let mut failed = false;
    let nodes = scene
        .iter()
        .map(|node| {
            let surfaces = node
                .surfaces
                .iter()
                .filter_map(|surface| {
                    let (texture, src, y_inverted) = match &surface.content {
                        SurfaceContent::Shm(buf) => {
                            (cache.get_or_upload(renderer, &surface.id, buf), None, false)
                        }
                        SurfaceContent::Dmabuf { dmabuf, src, .. } => (
                            import_client_dmabuf(renderer, dmabuf),
                            *src,
                            dmabuf.y_inverted(),
                        ),
                    };
                    failed |= texture.is_none();
                    let texture = texture?;
                    Some(ImportedSurface {
                        texture,
                        src,
                        dst: surface.dst,
                        y_inverted,
                    })
                })
                .collect();
            ImportedNode { node, surfaces }
        })
        .collect();
    cache.import_failed |= failed;
    nodes
}

fn whole_texture(texture: &GlesTexture) -> Rectangle<f64, BufferCoord> {
    let size = texture.size();
    Rectangle::from_size(Size::from((f64::from(size.w), f64::from(size.h))))
}

fn draw_node(
    frame: &mut GlesFrame<'_, '_>,
    look: &LookShaders,
    imported: &ImportedNode<'_>,
    places: &[Rect],
) -> Result<(), GlesError> {
    let node = imported.node;
    if imported.surfaces.is_empty() && !node.is_outline() {
        return Ok(());
    }
    if let Some(backing) = node.backing {
        let parts = damage(&[backing], backing, places);
        if !parts.is_empty() {
            let black = Color32F::new(0.0, 0.0, 0.0, node.alpha);
            frame.draw_solid(physical(backing), &parts, black)?;
        }
    }
    if let Some(shadow) = &node.shadow {
        look.draw_shadow(frame, shadow, places)?;
    }
    for surface in &imported.surfaces {
        look.draw_texture(
            frame,
            &TexturePaint {
                texture: &surface.texture,
                src: surface
                    .src
                    .unwrap_or_else(|| whole_texture(&surface.texture)),
                dst: surface.dst,
                clip: node.clip,
                alpha: node.alpha,
                y_inverted: surface.y_inverted,
            },
            places,
        )?;
    }
    if let Some(border) = &node.border {
        look.draw_border(frame, border, places)?;
    }
    Ok(())
}

/// Composites a complete frame onto `target` from a cached base texture and per-surface
/// `wl_shm` texture cache.
///
/// Layers (painter's order): the base texture (backdrop, stand-in cards and bar), the scene
/// ([`HeadlessWaylandState::scene`]: every window, panel and menu with its shadow and border),
/// the Privacy Blackout frame, and (if `draw_cursor`) the cached software cursor. While the
/// session is locked the base is not drawn at all: the frame is black plus the lock surface.
///
/// # Errors
/// Returns a descriptive error string if texture import or GLES frame submission fails.
#[allow(clippy::too_many_arguments)]
pub fn composite_frame_gles(
    renderer: &mut GlesRenderer,
    target: &mut GlesTarget<'_>,
    phys_size: Size<i32, Physical>,
    output_transform: Transform,
    base_tex: Option<&GlesTexture>,
    shm_cache: &mut ShmTextureCache,
    state: &HeadlessWaylandState,
    privacy_active: bool,
    privacy_border: (u32, RgbaColor),
    draw_cursor: bool,
) -> Result<SyncPoint, String> {
    let whole = output_rect(phys_size);
    composite_scene_gles(
        renderer,
        target,
        phys_size,
        output_transform,
        base_tex,
        shm_cache,
        state,
        &state.scene(),
        &[whole],
        privacy_active,
        privacy_border,
        draw_cursor,
    )
}

/// The whole output.
fn output_rect(size: Size<i32, Physical>) -> Rect {
    Rect {
        x: 0,
        y: 0,
        width: u32::try_from(size.w).unwrap_or(0),
        height: u32::try_from(size.h).unwrap_or(0),
    }
}

/// [`composite_frame_gles`] with the scene to draw, painting only `places` of the target: what
/// it held elsewhere stays. The places must not overlap (see [`repaint`]).
///
/// # Errors
/// Returns a descriptive error string if texture import or GLES frame submission fails.
#[allow(clippy::too_many_arguments)]
pub fn composite_scene_gles(
    renderer: &mut GlesRenderer,
    target: &mut GlesTarget<'_>,
    phys_size: Size<i32, Physical>,
    output_transform: Transform,
    base_tex: Option<&GlesTexture>,
    shm_cache: &mut ShmTextureCache,
    state: &HeadlessWaylandState,
    scene: &[SceneNode<'_>],
    places: &[Rect],
    privacy_active: bool,
    privacy_border: (u32, RgbaColor),
    draw_cursor: bool,
) -> Result<SyncPoint, String> {
    let output = output_rect(phys_size);
    let full_rect: Rectangle<i32, Physical> = Rectangle::from_size(phys_size);
    let painted = damage(&[output], output, places);
    let locked = state.is_session_locked();
    shm_cache.look.prepare(renderer);
    let scene = import_scene(renderer, shm_cache, scene);
    let (cursor_tex, cursor_x, cursor_y) = shm_cache.get_or_upload_cursor(renderer, state)?;
    shm_cache.prune(|id| state.has_shm_buffer(id));

    let mut frame = renderer
        .render(target, phys_size, output_transform)
        .map_err(|err| format!("render begin failed: {err}"))?;
    if let Some(base) = base_tex.filter(|_| !locked) {
        Frame::render_texture_from_to(
            &mut frame,
            base,
            whole_texture(base),
            full_rect,
            &painted,
            &[full_rect],
            Transform::Normal,
            1.0,
        )
        .map_err(|err| format!("render base texture failed: {err}"))?;
    } else {
        // Fail closed: nothing but the lock client's own surface may appear.
        frame
            .clear(Color32F::BLACK, &painted)
            .map_err(|err| format!("clear failed: {err}"))?;
    }
    for node in &scene {
        draw_node(&mut frame, &shm_cache.look, node, places)
            .map_err(|err| format!("drawing a {:?} failed: {err}", node.node.kind))?;
    }
    if privacy_active && !locked {
        let (thickness, color) = privacy_border;
        draw_plain_ring(&mut frame, output, thickness, color, 1.0, places)
            .map_err(|err| format!("privacy frame failed: {err}"))?;
    }
    if draw_cursor {
        render_cursor(&mut frame, &cursor_tex, (cursor_x, cursor_y), places)?;
    }
    frame
        .finish()
        .map_err(|err| format!("frame finish failed: {err}"))
}

fn render_cursor(
    frame: &mut GlesFrame<'_, '_>,
    texture: &GlesTexture,
    at: (i32, i32),
    places: &[Rect],
) -> Result<(), String> {
    let size = texture.size();
    let rect = placed(at.0, at.1, size.w.unsigned_abs(), size.h.unsigned_abs());
    let parts = damage(&[rect], rect, places);
    if parts.is_empty() {
        return Ok(());
    }
    Frame::render_texture_from_to(
        frame,
        texture,
        whole_texture(texture),
        physical(rect),
        &parts,
        &[],
        Transform::Normal,
        1.0,
    )
    .map_err(|err| format!("render cursor sprite failed: {err}"))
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
/// without the Privacy Blackout frame and the clipboard list) into an offscreen texture and reads it back.
///
/// Callers must have checked that capture is allowed; this function only draws.
///
/// # Errors
/// Returns a description if allocation, rendering or readback fails.
pub fn render_output_capture_gles(
    renderer: &mut GlesRenderer,
    phys_size: Size<i32, Physical>,
    base_tex: Option<&GlesTexture>,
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
    let sync = composite_scene_gles(
        renderer,
        &mut target,
        phys_size,
        Transform::Normal,
        base_tex,
        shm_cache,
        state,
        &state.capture_scene(),
        &[output_rect(phys_size)],
        false,
        no_border,
        draw_cursor,
    )?;
    sync.wait()
        .map_err(|err| format!("capture render did not finish: {err:?}"))?;
    read_back(renderer, target, phys_size)
}

const fn placed(x: i32, y: i32, width: u32, height: u32) -> Rect {
    Rect {
        x,
        y,
        width,
        height,
    }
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
    let output = Rect {
        x: 0,
        y: 0,
        width: scene.width,
        height: scene.height,
    };
    let mut imported = Vec::with_capacity(scene.layers.len());
    for layer in &scene.layers {
        imported.push(match layer {
            CaptureLayer::Shm(p) => ImportedSurface {
                texture: shm_cache
                    .get_or_upload(
                        renderer,
                        &PixelSource::Client(p.surface_id.clone()),
                        p.buffer,
                    )
                    .ok_or_else(|| "capture: wl_shm upload failed".to_owned())?,
                src: None,
                dst: placed(p.phys_x, p.phys_y, p.phys_w, p.phys_h),
                y_inverted: false,
            },
            CaptureLayer::Dmabuf(p) => ImportedSurface {
                texture: import_client_dmabuf(renderer, &p.dmabuf)
                    .ok_or_else(|| "capture: dmabuf import failed".to_owned())?,
                src: p.src_rect,
                dst: placed(p.phys_x, p.phys_y, p.phys_w, p.phys_h),
                y_inverted: p.dmabuf.y_inverted(),
            },
        });
    }
    // The window's own pixels only: no corners, border, shadow or animation.
    let bare = SceneNode {
        kind: NodeKind::Tiled,
        window: None,
        backing: None,
        shadow: None,
        surfaces: Vec::new(),
        clip: RoundedRect::new(output, 0),
        alpha: 1.0,
        border: None,
        private: false,
    };
    let window = ImportedNode {
        node: &bare,
        surfaces: imported,
    };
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
        draw_node(&mut frame, &shm_cache.look, &window, &[output])
            .map_err(|err| format!("capture draw failed: {err}"))?;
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
