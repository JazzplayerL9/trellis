//! Keeps one GPU texture per `wl_shm` surface up to date with as little upload as possible.
//!
//! A commit that changed one character cell used to make a new texture and upload the whole
//! window. Now the texture of a stored frame is kept for as long as that frame lives and only
//! the rectangles the frame's [`BufferDamage`](crate::wayland_headless::BufferDamage) names
//! are uploaded into it (`glTexSubImage2D` through Smithay's `ImportMem::update_memory`).
//!
//! # Invariants
//! - After [`sync`] the texture holds exactly the pixels of the frame it was given: the
//!   result of any sequence of partial uploads equals one full upload.
//! - A texture is updated in place only for the frame it was made from
//!   ([`CapturedShmBuffer::instance`]). Another frame under the same surface id (a layout
//!   transaction swaps a surface's saved and live frames; a closed window leaves a snapshot)
//!   gets a new texture.
//! - When the damage history cannot say what was missed (too many commits between two
//!   draws), everything is uploaded into the same texture; when an upload fails, a new texture
//!   is made. Nothing is ever skipped on doubt.
//!
//! # Research (Rule #5)
//! Smithay 0.7's own `wl_shm` path (`GlesRenderer::import_shm_buffer`, MIT) keeps one texture
//! per surface and calls `glTexSubImage2D` per damage rectangle, with a full `glTexImage2D`
//! when the size changed. Weston's `gl_renderer_flush_damage` (MIT) does the same from the
//! pool. Both read client memory; Trellis uploads from its own copy, so the frame the CPU
//! path and captures see is the frame on the GPU. No code was copied.

use smithay::backend::allocator::Fourcc;
use smithay::backend::renderer::ImportMem as _;
use smithay::backend::renderer::gles::{GlesRenderer, GlesTexture};
use smithay::utils::{Rectangle, Size};
use tracing::warn;

use crate::wayland_headless::{BufRect, CapturedShmBuffer};

/// The texture of one surface's stored frame.
pub(super) struct CachedShm {
    /// [`CapturedShmBuffer::instance`] of the frame the texture was made from.
    instance: u64,
    /// The frame's damage sequence number the texture is current with.
    seen: u64,
    /// Size of the texture, buffer pixels.
    size: (u32, u32),
    pub(super) texture: GlesTexture,
}

/// What must be uploaded to make a cached texture show a frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum UploadPlan {
    /// The texture is current.
    Nothing,
    /// These rectangles into the existing texture.
    Rects(Vec<BufRect>),
    /// Everything into the existing texture.
    Whole,
    /// A new texture.
    NewTexture,
}

/// Decides the cheapest correct upload. `cached` is `(instance, seen, size)` of the texture
/// in the cache, if there is one.
pub(super) fn plan_upload(
    cached: Option<(u64, u64, (u32, u32))>,
    buf: &CapturedShmBuffer,
) -> UploadPlan {
    let Some((instance, seen, size)) = cached else {
        return UploadPlan::NewTexture;
    };
    if instance != buf.instance || size != (buf.width, buf.height) {
        return UploadPlan::NewTexture;
    }
    match buf.damage.since(seen) {
        None => UploadPlan::Whole,
        Some(rects) if rects.is_empty() => UploadPlan::Nothing,
        Some(rects) => UploadPlan::Rects(rects),
    }
}

/// `rect` as Smithay wants it, or `None` if it does not fit an `i32`.
fn region(rect: BufRect) -> Option<Rectangle<i32, smithay::utils::Buffer>> {
    Some(Rectangle::new(
        (i32::try_from(rect.x).ok()?, i32::try_from(rect.y).ok()?).into(),
        (i32::try_from(rect.w).ok()?, i32::try_from(rect.h).ok()?).into(),
    ))
}

/// Uploads `rects` of `buf` into `texture`. `false` if any of them failed.
fn upload_rects(
    renderer: &mut GlesRenderer,
    texture: &GlesTexture,
    buf: &CapturedShmBuffer,
    rects: &[BufRect],
) -> bool {
    rects.iter().all(|rect| {
        let Some(region) = region(*rect) else {
            return false;
        };
        // `update_memory` takes the whole image and reads the region out of it.
        renderer
            .update_memory(texture, &buf.rgba, region)
            .map_err(|err| warn!(error = %err, "partial wl_shm upload failed; uploading all"))
            .is_ok()
    })
}

/// Makes `slot` hold a texture showing `buf`, uploading as little as [`plan_upload`] allows.
/// Returns the texture and the bytes uploaded, or `None` if the GPU refused the frame (the
/// slot is then empty).
pub(super) fn sync(
    renderer: &mut GlesRenderer,
    slot: &mut Option<CachedShm>,
    buf: &CapturedShmBuffer,
) -> Option<(GlesTexture, u64)> {
    let whole = u64::try_from(buf.rgba.len()).unwrap_or(u64::MAX);
    let plan = plan_upload(slot.as_ref().map(|c| (c.instance, c.seen, c.size)), buf);
    if let Some(cached) = slot.as_mut() {
        let uploaded = match &plan {
            UploadPlan::Nothing => Some(0),
            UploadPlan::Rects(rects) => {
                upload_rects(renderer, &cached.texture, buf, rects).then(|| {
                    rects
                        .iter()
                        .copied()
                        .map(BufRect::bytes)
                        .fold(0, u64::saturating_add)
                })
            }
            UploadPlan::Whole => BufRect::whole(buf.width, buf.height)
                .filter(|all| upload_rects(renderer, &cached.texture, buf, &[*all]))
                .map(|_| whole),
            UploadPlan::NewTexture => None,
        };
        if let Some(bytes) = uploaded {
            cached.seen = buf.damage.seq();
            return Some((cached.texture.clone(), bytes));
        }
    }
    *slot = None;
    let w = i32::try_from(buf.width).unwrap_or(1).max(1);
    let h = i32::try_from(buf.height).unwrap_or(1).max(1);
    match renderer.import_memory(&buf.rgba, Fourcc::Abgr8888, Size::from((w, h)), false) {
        Ok(texture) => {
            *slot = Some(CachedShm {
                instance: buf.instance,
                seen: buf.damage.seq(),
                size: (buf.width, buf.height),
                texture: texture.clone(),
            });
            Some((texture, whole))
        }
        Err(err) => {
            warn!(error = %err, "failed importing wl_shm surface into GLES");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wayland_headless::BufferDamage;

    fn frame(instance: u64, updates: &[&[BufRect]]) -> CapturedShmBuffer {
        let mut damage = BufferDamage::default();
        for rects in updates {
            damage.record(rects.to_vec());
        }
        CapturedShmBuffer {
            width: 8,
            height: 4,
            buffer_scale: 1,
            revision: instance,
            instance,
            opaque: false,
            damage,
            rgba: vec![0; 8 * 4 * 4],
        }
    }

    const CELL: BufRect = BufRect {
        x: 1,
        y: 1,
        w: 2,
        h: 2,
    };

    #[test]
    fn nothing_cached_or_another_frame_needs_a_new_texture() {
        let buf = frame(5, &[]);
        assert_eq!(plan_upload(None, &buf), UploadPlan::NewTexture);
        // Another instance under the same surface id, even at the same sequence number.
        assert_eq!(
            plan_upload(Some((4, 0, (8, 4))), &buf),
            UploadPlan::NewTexture
        );
        // The same instance with a texture of another size cannot be updated in place.
        assert_eq!(
            plan_upload(Some((5, 0, (4, 8))), &buf),
            UploadPlan::NewTexture
        );
    }

    #[test]
    fn a_current_texture_uploads_nothing_and_a_stale_one_its_damage() {
        let buf = frame(5, &[&[CELL][..], &[][..]]);
        assert_eq!(plan_upload(Some((5, 2, (8, 4))), &buf), UploadPlan::Nothing);
        // The second update changed nothing.
        assert_eq!(plan_upload(Some((5, 1, (8, 4))), &buf), UploadPlan::Nothing);
        assert_eq!(
            plan_upload(Some((5, 0, (8, 4))), &buf),
            UploadPlan::Rects(vec![CELL])
        );
    }

    #[test]
    fn an_unknown_history_uploads_everything_into_the_same_texture() {
        let many: Vec<&[BufRect]> = vec![&[CELL][..]; 20];
        let buf = frame(5, &many);
        // The texture is older than the history reaches.
        assert_eq!(plan_upload(Some((5, 3, (8, 4))), &buf), UploadPlan::Whole);
        // The texture claims a sequence number the frame has not had.
        assert_eq!(plan_upload(Some((5, 21, (8, 4))), &buf), UploadPlan::Whole);
        assert_eq!(
            plan_upload(Some((5, 19, (8, 4))), &buf),
            UploadPlan::Rects(vec![CELL])
        );
    }
}
