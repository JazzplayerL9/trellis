//! Which part of a stored `wl_shm` frame a commit changes, and which parts changed lately.
//!
//! Pure logic, no Wayland types: [`resolve_damage`] turns a client's damage requests into
//! rectangles that are safe to copy, [`BufferDamage`] remembers the last few sets of them so
//! the GPU texture cache can upload only what it has not seen, and [`copy_rows`] is the one
//! place that reads client memory.
//!
//! # Invariants
//! - A [`BufRect`] made here is never empty and lies inside the buffer it was made for.
//! - Whatever a client sends (negative origins, sizes of `i32::MAX`, rectangles far outside
//!   the buffer, thousands of them), the result is either "copy everything" (`None`) or a
//!   short list of such rectangles. Client damage is a hint about what to copy; it is never
//!   used as an offset before it has been clamped.
//! - [`BufferDamage::since`] never claims less than what changed: when it cannot tell, it
//!   answers `None` ("everything").
//!
//! # Research (Rule #5)
//! - **Smithay 0.7** (`backend::renderer::utils::wayland`, `gles::import_shm_buffer`, MIT):
//!   damage is accumulated per commit and the texture is updated with `glTexSubImage2D` per
//!   damage rectangle; a commit without damage, or with a new buffer size, uploads everything.
//!   Surface damage is converted with the buffer scale and transform. The same rules are used
//!   here; a transformed or viewport-cropped surface simply copies everything, because
//!   Trellis stores buffers unrotated and has no client that both rotates and repaints partly.
//! - **wlroots** (`types/wlr_compositor.c`, `surface_update_damage`, MIT): surface damage is
//!   clipped to the surface, buffer damage to the buffer, and a size, scale or transform
//!   change damages the whole buffer.
//! - **Weston** (`libweston/renderer-gl/gl-renderer.c`, `gl_renderer_flush_damage`, MIT):
//!   rows of the damaged rectangles are uploaded straight from the pool with
//!   `GL_UNPACK_ROW_LENGTH`; without the extension the whole buffer is.
//! - **niri** and **cosmic-comp** (GPL-3.0, behaviour only) use Smithay's path unchanged.
//!
//! No code was copied from any of these projects.

use std::collections::VecDeque;

/// More rectangles than this are merged into their bounding box.
pub const MAX_DAMAGE_RECTS: usize = 16;

/// How many updates [`BufferDamage`] remembers.
pub const DAMAGE_HISTORY: usize = 8;

/// A non-empty rectangle in buffer pixels, inside its buffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BufRect {
    /// Left edge.
    pub x: u32,
    /// Top edge.
    pub y: u32,
    /// Width, at least 1.
    pub w: u32,
    /// Height, at least 1.
    pub h: u32,
}

impl BufRect {
    /// The whole of a `width` x `height` buffer, or `None` if it has no pixels.
    #[must_use]
    pub const fn whole(width: u32, height: u32) -> Option<Self> {
        if width == 0 || height == 0 {
            return None;
        }
        Some(Self {
            x: 0,
            y: 0,
            w: width,
            h: height,
        })
    }

    /// Bytes of RGBA in the rectangle.
    #[must_use]
    pub const fn bytes(self) -> u64 {
        (self.w as u64)
            .saturating_mul(self.h as u64)
            .saturating_mul(4)
    }

    /// The smallest rectangle holding both.
    #[must_use]
    pub fn union(self, other: Self) -> Self {
        let x = self.x.min(other.x);
        let y = self.y.min(other.y);
        let right = self
            .x
            .saturating_add(self.w)
            .max(other.x.saturating_add(other.w));
        let bottom = self
            .y
            .saturating_add(self.h)
            .max(other.y.saturating_add(other.h));
        Self {
            x,
            y,
            w: right.saturating_sub(x),
            h: bottom.saturating_sub(y),
        }
    }
}

/// One damage request exactly as the client sent it: any `i32` in any field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RawDamage {
    /// `wl_surface.damage_buffer`: buffer pixels.
    Buffer {
        /// Left edge.
        x: i32,
        /// Top edge.
        y: i32,
        /// Width.
        w: i32,
        /// Height.
        h: i32,
    },
    /// `wl_surface.damage`: surface coordinates (buffer pixels divided by the buffer scale).
    Surface {
        /// Left edge.
        x: i32,
        /// Top edge.
        y: i32,
        /// Width.
        w: i32,
        /// Height.
        h: i32,
    },
}

/// `x .. x + len`, scaled, cut down to `0 .. limit`: `(start, length)`, or `None` if empty.
fn clamp_span(start: i32, len: i32, scale: u32, limit: u32) -> Option<(u32, u32)> {
    if len <= 0 {
        return None;
    }
    let scale = i64::from(scale.max(1));
    // Every product and sum fits: |i32| * u32 < 2^63.
    let from = i64::from(start).saturating_mul(scale).max(0);
    let to = i64::from(start)
        .saturating_add(i64::from(len))
        .saturating_mul(scale)
        .min(i64::from(limit));
    if to <= from {
        return None;
    }
    Some((u32::try_from(from).ok()?, u32::try_from(to - from).ok()?))
}

/// Merges `rects` into one bounding box if there are more than [`MAX_DAMAGE_RECTS`].
fn bounded(rects: Vec<BufRect>) -> Vec<BufRect> {
    if rects.len() <= MAX_DAMAGE_RECTS {
        return rects;
    }
    rects
        .into_iter()
        .reduce(BufRect::union)
        .into_iter()
        .collect()
}

/// Turns a commit's damage requests into rectangles of a `buf_w` x `buf_h` buffer.
///
/// - `None`: copy everything. That is the answer when the client sent no damage at all (as
///   Smithay does: many simple clients attach without damaging), and when it sent surface
///   damage that cannot be mapped to buffer pixels by the scale alone (`plain_mapping` is
///   `false`: the buffer is transformed or a viewport crops or scales it).
/// - `Some(rects)`: copy these. Each is clamped to the buffer, empty ones are dropped, and
///   more than [`MAX_DAMAGE_RECTS`] become their bounding box. `Some(vec![])` means damage
///   was sent but none of it touches the buffer: nothing changed.
#[must_use]
pub fn resolve_damage(
    raw: &[RawDamage],
    buf_w: u32,
    buf_h: u32,
    buffer_scale: u32,
    plain_mapping: bool,
) -> Option<Vec<BufRect>> {
    if raw.is_empty() {
        return None;
    }
    let mut rects = Vec::new();
    for damage in raw {
        let (x, y, w, h, scale) = match *damage {
            RawDamage::Buffer { x, y, w, h } => (x, y, w, h, 1),
            RawDamage::Surface { x, y, w, h } => {
                if !plain_mapping {
                    return None;
                }
                (x, y, w, h, buffer_scale)
            }
        };
        let (Some((x, w)), Some((y, h))) = (
            clamp_span(x, w, scale, buf_w),
            clamp_span(y, h, scale, buf_h),
        ) else {
            continue;
        };
        rects.push(BufRect { x, y, w, h });
        if rects.len() > MAX_DAMAGE_RECTS.saturating_mul(4) {
            // A client sending thousands of rectangles must not make us keep them all.
            rects = bounded(rects);
        }
    }
    Some(bounded(rects))
}

/// Which rectangles of one stored frame changed at each of its last few updates.
///
/// A stored frame starts at sequence number 0 with an empty history; every in-place update
/// adds one. A reader (the GPU texture cache) remembers the number it last saw and asks
/// [`Self::since`] what it missed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BufferDamage {
    seq: u64,
    /// `(sequence number after the update, what it changed)`, oldest first, at most
    /// [`DAMAGE_HISTORY`] entries with consecutive numbers ending at `seq`.
    recent: VecDeque<(u64, Vec<BufRect>)>,
}

impl BufferDamage {
    /// Records one in-place update that changed `rects`.
    pub fn record(&mut self, rects: Vec<BufRect>) {
        let Some(next) = self.seq.checked_add(1) else {
            // Unreachable in practice (2^64 updates). Forget the history, so every reader
            // sees a number it does not know and takes everything.
            self.recent.clear();
            self.seq = 0;
            return;
        };
        self.seq = next;
        self.recent.push_back((next, rects));
        while self.recent.len() > DAMAGE_HISTORY {
            let _ = self.recent.pop_front();
        }
    }

    /// The sequence number of the frame as it is now.
    #[must_use]
    pub const fn seq(&self) -> u64 {
        self.seq
    }

    /// What changed after the reader saw sequence number `seen`.
    ///
    /// `None` means "treat everything as changed": `seen` is older than the history reaches,
    /// or is not a number this frame has had yet. `Some(vec![])` means nothing changed.
    #[must_use]
    pub fn since(&self, seen: u64) -> Option<Vec<BufRect>> {
        if seen == self.seq {
            return Some(Vec::new());
        }
        if seen > self.seq {
            return None;
        }
        let (oldest, _) = self.recent.front()?;
        if *oldest > seen.saturating_add(1) {
            return None;
        }
        let missed: Vec<BufRect> = self
            .recent
            .iter()
            .filter(|(seq, _)| *seq > seen)
            .flat_map(|(_, rects)| rects.iter().copied())
            .collect();
        Some(bounded(missed))
    }
}

/// Where a `wl_shm` buffer lies inside its pool, checked against the pool's length.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PoolLayout {
    width: usize,
    height: usize,
    stride: usize,
    offset: usize,
}

/// Largest accepted `wl_shm` buffer side (pixels).
pub const MAX_SHM_DIMENSION: usize = 16_384;
/// Largest accepted `wl_shm` buffer area: an 8K (7680x4320) frame with headroom.
pub const MAX_SHM_PIXELS: usize = 40_000_000;

/// Why a buffer's layout was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LayoutError {
    /// A dimension, the stride or the offset is negative, zero where it may not be, or the
    /// stride is narrower than a row.
    Malformed,
    /// Larger than [`MAX_SHM_DIMENSION`] or [`MAX_SHM_PIXELS`].
    TooLarge,
    /// The last row would end beyond the pool.
    OutsidePool,
}

impl PoolLayout {
    /// Validates the geometry a client gave for a buffer against the length of its pool **as
    /// it is now**. Every row of an accepted layout lies inside `0..pool_len`.
    ///
    /// # Errors
    /// Returns a [`LayoutError`] saying which check failed.
    pub fn checked(
        (width, height): (i32, i32),
        stride: i32,
        offset: i32,
        pool_len: usize,
    ) -> Result<Self, LayoutError> {
        let field = |v: i32| usize::try_from(v).map_err(|_| LayoutError::Malformed);
        let (width, height, stride, offset) = (
            field(width)?,
            field(height)?,
            field(stride)?,
            field(offset)?,
        );
        let row_bytes = width.checked_mul(4).ok_or(LayoutError::Malformed)?;
        if width == 0 || height == 0 || stride < row_bytes {
            return Err(LayoutError::Malformed);
        }
        // Each commit may copy the whole buffer into compositor memory, so refuse absurd
        // sizes (a client could otherwise make us allocate gigabytes per surface).
        if width > MAX_SHM_DIMENSION
            || height > MAX_SHM_DIMENSION
            || width.saturating_mul(height) > MAX_SHM_PIXELS
        {
            return Err(LayoutError::TooLarge);
        }
        let end = stride
            .checked_mul(height - 1)
            .and_then(|rows| rows.checked_add(offset))
            .and_then(|start| start.checked_add(row_bytes))
            .ok_or(LayoutError::OutsidePool)?;
        if end > pool_len {
            return Err(LayoutError::OutsidePool);
        }
        Ok(Self {
            width,
            height,
            stride,
            offset,
        })
    }

    /// Buffer width in pixels.
    #[must_use]
    pub fn width(&self) -> u32 {
        u32::try_from(self.width).unwrap_or(u32::MAX)
    }

    /// Buffer height in pixels.
    #[must_use]
    pub fn height(&self) -> u32 {
        u32::try_from(self.height).unwrap_or(u32::MAX)
    }

    /// Bytes of a tightly packed RGBA copy of the whole buffer.
    #[must_use]
    pub const fn rgba_len(&self) -> usize {
        self.width.saturating_mul(self.height).saturating_mul(4)
    }

    /// For row `row` of `rect`: `(offset in the pool, offset in the packed copy, bytes)`, or
    /// `None` if that row is not inside this buffer.
    fn row_span(&self, rect: BufRect, row: u32) -> Option<(usize, usize, usize)> {
        let x = usize::try_from(rect.x).ok()?;
        let y = usize::try_from(rect.y.checked_add(row)?).ok()?;
        let w = usize::try_from(rect.w).ok()?;
        if row >= rect.h || y >= self.height || x.checked_add(w)? > self.width {
            return None;
        }
        let src = self
            .stride
            .checked_mul(y)?
            .checked_add(self.offset)?
            .checked_add(x.checked_mul(4)?)?;
        let dst = self.width.checked_mul(y)?.checked_add(x)?.checked_mul(4)?;
        Some((src, dst, w.checked_mul(4)?))
    }
}

/// Converts a row of little-endian ARGB words (bytes B, G, R, A) to RGBA in place. With
/// `opaque` the alpha byte is ignored and set to 255 (`Xrgb8888`).
///
/// A pixel is turned as one number, not byte by byte: only so does the compiler take four of
/// them at once, also for a processor without more than SSE2. Measured 2027-01-01 with
/// [`copy_rows`] on a window as large as the screen, 23 MB: 5.0 ms, before 8.8 ms.
pub fn bgra_row_to_rgba(row: &mut [u8], opaque: bool) {
    let alpha = if opaque { 0xff00_0000 } else { 0 };
    for pixel in row.as_chunks_mut::<4>().0 {
        let argb = u32::from_le_bytes(*pixel);
        let red = (argb >> 16) & 0xff;
        let blue = (argb & 0xff) << 16;
        *pixel = ((argb & 0xff00_ff00) | red | blue | alpha).to_le_bytes();
    }
}

/// Copies `rects` of the buffer described by `layout` from a pool starting at `pool` into
/// `rgba`, the tightly packed RGBA copy of that buffer, converting as [`bgra_row_to_rgba`].
/// Returns the bytes copied.
///
/// Rows that do not fit `layout` or `rgba` are skipped, so a wrong rectangle can never read
/// or write out of bounds.
///
/// # Why a raw copy
/// The pool is memory another process can write to at any time, so no `&[u8]` to it is ever
/// made. Each row is copied once with [`std::ptr::copy_nonoverlapping`] into memory we own,
/// and converted there with ordinary safe code the compiler can vectorise. (The earlier code
/// read every byte with `read_volatile`, which cannot be vectorised and was the largest CPU
/// cost of a commit.) A client changing the pool during the copy gets a torn frame of its
/// own pixels, as in every compositor.
///
/// # Safety
/// `pool` must be valid for reads of `pool_len` bytes for the whole call, where `pool_len` is
/// the length `layout` was [checked](PoolLayout::checked) against. A pool that shrinks is the
/// caller's concern: Smithay's `with_buffer_contents` maps zero pages over a pool whose file
/// was truncated and reports the access as failed.
pub unsafe fn copy_rows(
    pool: *const u8,
    layout: PoolLayout,
    rgba: &mut [u8],
    rects: &[BufRect],
    opaque: bool,
) -> u64 {
    let mut copied = 0_u64;
    for rect in rects {
        for row in 0..rect.h {
            let Some((src, dst, len)) = layout.row_span(*rect, row) else {
                continue;
            };
            let Some(target) = dst.checked_add(len).and_then(|end| rgba.get_mut(dst..end)) else {
                continue;
            };
            // SAFETY: `row_span` only returns rows inside the buffer, and `checked` proved
            // every row of the buffer lies inside `0..pool_len`, which the caller guarantees
            // is readable. `target` is `len` bytes of our own memory and cannot overlap the
            // pool mapping.
            unsafe {
                std::ptr::copy_nonoverlapping(pool.add(src), target.as_mut_ptr(), len);
            }
            bgra_row_to_rgba(target, opaque);
            copied = copied.saturating_add(u64::try_from(len).unwrap_or(u64::MAX));
        }
    }
    copied
}

#[cfg(test)]
mod tests;
