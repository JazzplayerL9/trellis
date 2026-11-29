//! Overflow-safe `dwl`-style tiling geometry solver.
//!
//! All geometry calculations use checked/saturating integer math so degenerate monitors
//! (e.g., `0x0` virtual outputs, tiny split panes, or oversized gap settings) degrade
//! gracefully to valid non-negative rectangles instead of underflowing or panicking.

use trellis_proto::{LayoutKind, Rect};

/// Parameters controlling tiled window layout on an output.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LayoutParams {
    /// Active layout algorithm (`Tile`, `Monocle`, or `Floating`).
    pub kind: LayoutKind,
    /// Number of windows placed in the master column (`>= 1`).
    pub nmaster: u8,
    /// Fraction of usable width allocated to the master column (`0.1..=0.9`).
    pub mfact: f32,
    /// Inner gap between adjacent tiled windows in logical pixels.
    pub inner_gap_px: u16,
    /// Outer gap between tiled windows and the work-area edge in logical pixels.
    pub outer_gap_px: u16,
}

/// Computes target rectangles for `window_count` tiled windows inside `work_area`.
///
/// - For [`LayoutKind::Floating`] or `window_count == 0`, returns an empty vector (floating
///   windows retain their user-controlled geometry).
/// - For [`LayoutKind::Monocle`], every tiled window receives the padded `work_area`.
/// - For [`LayoutKind::Tile`], windows `0..master_count` stack vertically on the left
///   column and remaining windows stack vertically on the right column.
#[must_use]
pub fn solve_layout(work_area: Rect, window_count: usize, params: LayoutParams) -> Vec<Rect> {
    if window_count == 0 || params.kind == LayoutKind::Floating {
        return Vec::new();
    }

    let padded = inset_rect(work_area, u32::from(params.outer_gap_px));

    if params.kind == LayoutKind::Monocle {
        return vec![padded; window_count];
    }

    let nmaster = usize::from(params.nmaster.max(1));
    let master_count = window_count.min(nmaster);
    let stack_count = window_count.saturating_sub(master_count);
    let inner_gap = u32::from(params.inner_gap_px);

    if stack_count == 0 {
        return split_vertical(padded, master_count, inner_gap);
    }

    let usable_w = padded.width.saturating_sub(inner_gap);
    let clamped_mfact = if params.mfact.is_finite() {
        params.mfact.clamp(0.1, 0.9)
    } else {
        0.55
    };

    // Safe conversion: clamped_mfact is in [0.1, 0.9], usable_w fits in u32.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let raw_master_w = (f64::from(usable_w) * f64::from(clamped_mfact)).round() as u32;
    let master_w = raw_master_w.min(usable_w);
    let stack_w = usable_w.saturating_sub(master_w);

    let master_area = Rect {
        x: padded.x,
        y: padded.y,
        width: master_w,
        height: padded.height,
    };
    let stack_x = padded
        .x
        .saturating_add(i32::try_from(master_w.saturating_add(inner_gap)).unwrap_or(i32::MAX));
    let stack_area = Rect {
        x: stack_x,
        y: padded.y,
        width: stack_w,
        height: padded.height,
    };

    let mut out = split_vertical(master_area, master_count, inner_gap);
    out.extend(split_vertical(stack_area, stack_count, inner_gap));
    out
}

/// Centers a floating window of size `width x height` inside `area`, clamping dimensions
/// if the window exceeds `area`.
#[must_use]
pub fn center_rect(area: Rect, width: u32, height: u32) -> Rect {
    let clamped_w = width.min(area.width);
    let clamped_h = height.min(area.height);
    let offset_x = i32::try_from(area.width.saturating_sub(clamped_w) / 2).unwrap_or(0);
    let offset_y = i32::try_from(area.height.saturating_sub(clamped_h) / 2).unwrap_or(0);
    Rect {
        x: area.x.saturating_add(offset_x),
        y: area.y.saturating_add(offset_y),
        width: clamped_w,
        height: clamped_h,
    }
}

fn inset_rect(rect: Rect, margin: u32) -> Rect {
    let double_margin = margin.saturating_mul(2);
    let margin_i32 = i32::try_from(margin).unwrap_or(i32::MAX);
    Rect {
        x: rect.x.saturating_add(margin_i32),
        y: rect.y.saturating_add(margin_i32),
        width: rect.width.saturating_sub(double_margin),
        height: rect.height.saturating_sub(double_margin),
    }
}

fn split_vertical(area: Rect, count: usize, gap: u32) -> Vec<Rect> {
    if count == 0 {
        return Vec::new();
    }
    let count_u32 = u32::try_from(count).unwrap_or(u32::MAX);
    let total_gaps = gap.saturating_mul(count_u32.saturating_sub(1));
    let usable_h = area.height.saturating_sub(total_gaps);
    let base_h = usable_h / count_u32;
    let remainder = usable_h % count_u32;

    let mut rects = Vec::with_capacity(count);
    let mut cursor_y = area.y;

    for idx in 0..count {
        let extra = u32::from(u32::try_from(idx).unwrap_or(u32::MAX) < remainder);
        let h = base_h.saturating_add(extra);
        rects.push(Rect {
            x: area.x,
            y: cursor_y,
            width: area.width,
            height: h,
        });
        let step = i32::try_from(h.saturating_add(gap)).unwrap_or(i32::MAX);
        cursor_y = cursor_y.saturating_add(step);
    }

    rects
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCREEN: Rect = Rect {
        x: 0,
        y: 28,
        width: 1920,
        height: 1052,
    };

    #[test]
    fn single_window_tile_fills_padded_work_area() {
        let rects = solve_layout(
            SCREEN,
            1,
            LayoutParams {
                kind: LayoutKind::Tile,
                nmaster: 1,
                mfact: 0.55,
                inner_gap_px: 10,
                outer_gap_px: 10,
            },
        );
        assert_eq!(
            rects,
            vec![Rect {
                x: 10,
                y: 38,
                width: 1900,
                height: 1032,
            }]
        );
    }

    #[test]
    fn master_stack_splits_width_and_stack_height_precisely_without_overlap()
    -> Result<(), &'static str> {
        let rects = solve_layout(
            Rect {
                x: 0,
                y: 0,
                width: 1000,
                height: 600,
            },
            3,
            LayoutParams {
                kind: LayoutKind::Tile,
                nmaster: 1,
                mfact: 0.5,
                inner_gap_px: 10,
                outer_gap_px: 0,
            },
        );
        assert_eq!(rects.len(), 3);
        let (m, s1, s2) = (
            rects.first().ok_or("master rect")?,
            rects.get(1).ok_or("stack rect 1")?,
            rects.get(2).ok_or("stack rect 2")?,
        );
        assert_eq!(
            *m,
            Rect {
                x: 0,
                y: 0,
                width: 495,
                height: 600
            }
        );
        assert_eq!(
            *s1,
            Rect {
                x: 505,
                y: 0,
                width: 495,
                height: 295
            }
        );
        assert_eq!(
            *s2,
            Rect {
                x: 505,
                y: 305,
                width: 495,
                height: 295
            }
        );
        Ok(())
    }

    #[test]
    fn monocle_and_floating_layouts_behave_distinctly() {
        let monocle = solve_layout(
            SCREEN,
            3,
            LayoutParams {
                kind: LayoutKind::Monocle,
                nmaster: 1,
                mfact: 0.5,
                inner_gap_px: 8,
                outer_gap_px: 4,
            },
        );
        assert_eq!(monocle.len(), 3);
        assert_eq!(monocle.first(), monocle.get(1));
        assert_eq!(monocle.first().map(|r| r.width), Some(1912));

        let floating = solve_layout(
            SCREEN,
            3,
            LayoutParams {
                kind: LayoutKind::Floating,
                nmaster: 1,
                mfact: 0.5,
                inner_gap_px: 8,
                outer_gap_px: 4,
            },
        );
        assert_eq!(floating, Vec::new());
    }

    #[test]
    fn degenerate_zero_and_oversized_gap_inputs_never_panic() {
        let tiny = Rect {
            x: 0,
            y: 0,
            width: 5,
            height: 5,
        };
        let rects = solve_layout(
            tiny,
            4,
            LayoutParams {
                kind: LayoutKind::Tile,
                nmaster: 0,
                mfact: f32::NAN,
                inner_gap_px: 100,
                outer_gap_px: 100,
            },
        );
        assert_eq!(rects.len(), 4);
        for r in rects {
            assert_eq!(r.width, 0);
            assert_eq!(r.height, 0);
        }
    }

    #[test]
    fn center_rect_centers_and_clamps_oversized_dialogs() {
        let centered = center_rect(
            Rect {
                x: 100,
                y: 50,
                width: 1000,
                height: 600,
            },
            400,
            200,
        );
        assert_eq!(
            centered,
            Rect {
                x: 400,
                y: 250,
                width: 400,
                height: 200
            }
        );

        let clamped = center_rect(
            Rect {
                x: 10,
                y: 20,
                width: 300,
                height: 200,
            },
            999,
            888,
        );
        assert_eq!(
            clamped,
            Rect {
                x: 10,
                y: 20,
                width: 300,
                height: 200
            }
        );
    }
}
