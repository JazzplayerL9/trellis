//! Where a floating window goes when it has no place yet: the middle of the work area.
//!
//! The tiling layouts lived here until they moved to the `trellis-layout` crate, which also has
//! the gap rule; [`crate::CompositorCore`] asks it through `workspace/layouts.rs`.

use trellis_proto::Rect;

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

#[cfg(test)]
mod tests {
    use super::*;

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
