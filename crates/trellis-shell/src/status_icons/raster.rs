//! Turns an [`Icon`]'s layers into an 8-bit coverage mask at its final device size.
//!
//! `vello_cpu` (already used for glyphs in [`crate::text`]) antialiases each layer; the layers
//! are combined here, because a bar icon needs only two operations: keep the stronger ink, and
//! erase. Masks hold coverage, not colour, so one cached mask serves every theme colour.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use egui::Color32;
use vello_cpu::kurbo::{Affine, Cap, Join, Stroke};

use super::shapes::{Layer, Op, Pen};
use super::{GRID, Icon};
use crate::canvas::Canvas;

/// Tallest icon drawn, in device pixels (a 128 px bar at scale 4).
pub const MAX_ICON_PX: u32 = 512;

/// Cached masks before the cache is reset (a whole battery discharge at two scales fits).
const MAX_CACHED: usize = 512;

/// Coverage of one icon at one size.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IconMask {
    /// Width in device pixels.
    pub width: u32,
    /// Height in device pixels.
    pub height: u32,
    /// `width * height` coverage bytes, row by row.
    pub alpha: Vec<u8>,
}

/// Width in device pixels of `icon` when it is `height` pixels tall.
#[must_use]
pub fn icon_width(icon: Icon, height: u32) -> u32 {
    let w = (icon.width() * f64::from(height.min(MAX_ICON_PX)) / GRID).ceil();
    // At most 22/16 of MAX_ICON_PX.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let px = w.max(0.0) as u32;
    px
}

/// The mask of `icon` at `height` device pixels, from a process-wide cache.
#[must_use]
pub fn icon_mask(icon: Icon, height: u32) -> Arc<IconMask> {
    type Cache = Mutex<HashMap<(Icon, u32), Arc<IconMask>>>;
    static CACHE: OnceLock<Cache> = OnceLock::new();
    let height = height.min(MAX_ICON_PX);
    let key = (icon, height);
    let Ok(mut cache) = CACHE.get_or_init(Cache::default).lock() else {
        return Arc::new(rasterize(icon, height));
    };
    if let Some(mask) = cache.get(&key) {
        return Arc::clone(mask);
    }
    if cache.len() >= MAX_CACHED {
        cache.clear();
    }
    let mask = Arc::new(rasterize(icon, height));
    cache.insert(key, Arc::clone(&mask));
    mask
}

/// Draws `icon`, `height` device pixels tall, with its top-left corner at `(x, y)` in `color`.
pub fn draw_icon(canvas: &mut Canvas<'_>, icon: Icon, x: u32, y: u32, height: u32, color: Color32) {
    let mask = icon_mask(icon, height);
    let row_len = usize::try_from(mask.width).unwrap_or(0).max(1);
    for (py, row) in (i64::from(y)..).zip(mask.alpha.chunks(row_len)) {
        for (px, coverage) in (i64::from(x)..).zip(row) {
            canvas.blend(px, py, color, *coverage);
        }
    }
}

/// Rasterizes without the cache.
fn rasterize(icon: Icon, height: u32) -> IconMask {
    let width = icon_width(icon, height);
    let len = usize::try_from(u64::from(width) * u64::from(height)).unwrap_or(0);
    let mut alpha = vec![0_u8; len];
    if len > 0 {
        let unit = f64::from(height) / GRID;
        for layer in icon.layers() {
            let coverage = layer_coverage(&layer, width, height, unit);
            combine(&mut alpha, &coverage, layer.op);
        }
    }
    IconMask {
        width,
        height,
        alpha,
    }
}

/// Applies one layer's coverage to the mask so far.
fn combine(alpha: &mut [u8], coverage: &[u8], op: Op) {
    for (dst, src) in alpha.iter_mut().zip(coverage) {
        *dst = match op {
            Op::Ink(opacity) => (*dst).max(scale_u8(*src, opacity)),
            Op::Erase => scale_u8(*dst, f32::from(255 - *src) / 255.0),
        };
    }
}

/// `value` times `factor`, rounded and kept within a byte.
fn scale_u8(value: u8, factor: f32) -> u8 {
    let scaled = (f32::from(value) * factor).round().clamp(0.0, 255.0);
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let byte = scaled as u8;
    byte
}

/// Antialiased coverage of one layer over the whole icon box.
fn layer_coverage(layer: &Layer, width: u32, height: u32, unit: f64) -> Vec<u8> {
    let (Ok(w), Ok(h)) = (u16::try_from(width), u16::try_from(height)) else {
        return Vec::new();
    };
    let mut ctx = vello_cpu::RenderContext::new(w, h);
    ctx.set_transform(Affine::scale(unit));
    ctx.set_paint(vello_cpu::color::OpaqueColor::<vello_cpu::color::Srgb>::WHITE);
    let stroke = |width: f64| {
        Stroke::new(width)
            .with_caps(Cap::Round)
            .with_join(Join::Round)
    };
    match layer.pen {
        Pen::Fill => ctx.fill_path(&layer.path),
        Pen::Stroke(width) => {
            ctx.set_stroke(stroke(width));
            ctx.stroke_path(&layer.path);
        }
        Pen::FillAndStroke(width) => {
            ctx.fill_path(&layer.path);
            ctx.set_stroke(stroke(width));
            ctx.stroke_path(&layer.path);
        }
    }
    let mut pixmap = vello_cpu::Pixmap::new(w, h);
    let mut resources = vello_cpu::Resources::new();
    ctx.render(&mut pixmap, &mut resources);
    pixmap
        .data_as_u8_slice()
        .as_chunks::<4>()
        .0
        .iter()
        .map(|px| px[3])
        .collect()
}
