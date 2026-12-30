//! The small picture in the bar that shows the active layout.
//!
//! It is not a stored icon: the layout itself arranges a few sample windows in the picture's
//! rectangle (`trellis_layout::Registry::arrange`), so a layout added later has its picture at
//! once and the picture cannot disagree with what the layout does. Awesome shows a stored icon
//! per layout in its `layoutbox`; drawing from the rule is ours.
//!
//! A layout that places nothing (`floating`) or that this build does not know has no picture;
//! the bar then writes its symbol as before.

use std::sync::LazyLock;

use trellis_layout::{Gaps, Memory, Params, Registry, Request, Tile};
use trellis_proto::{LayoutId, Rect};

/// The layouts a picture can be drawn from.
static LAYOUTS: LazyLock<Registry> = LazyLock::new(Registry::builtin);

/// Sample windows in the picture: enough to tell the layouts apart at this size.
const WINDOWS: u64 = 4;

/// Where the sample windows of `layout` go inside `area`, with `gap` pixels between them, and
/// which one is drawn in the stronger colour: the one the layout puts on top, else the first
/// (the master). `None` if there is nothing to draw.
#[must_use]
pub fn layout_picture(layout: LayoutId, area: Rect, gap: u16) -> Option<(Vec<Rect>, usize)> {
    if !LAYOUTS.contains(layout) || area.width == 0 || area.height == 0 {
        return None;
    }
    let tiles: Vec<Tile> = (1..=WINDOWS).map(Tile::new).collect();
    let arranged = LAYOUTS.arrange(
        layout,
        &Request {
            work_area: area,
            output: area,
            tiles: &tiles,
            focused: Some(0),
            params: &Params::default(),
            memory: &Memory::default(),
            gaps: Gaps {
                inner: gap,
                outer: 0,
            },
        },
    );
    if arranged.rects.is_empty() || arranged.problem.is_some() {
        return None;
    }
    Some((arranged.rects, arranged.top.unwrap_or(0)))
}

#[cfg(test)]
mod tests {
    use super::*;

    const AREA: Rect = Rect {
        x: 251,
        y: 6,
        width: 22,
        height: 16,
    };

    #[test]
    fn every_layout_but_floating_has_a_picture_inside_its_area() {
        for info in LAYOUTS.infos() {
            let picture = layout_picture(info.id, AREA, 1);
            assert_eq!(picture.is_none(), info.floating, "{}", info.id);
            for rect in picture.map(|(rects, _)| rects).unwrap_or_default() {
                assert!(rect.width > 0 && rect.height > 0, "{}: {rect:?}", info.id);
                assert!(
                    rect.x >= AREA.x
                        && rect.y >= AREA.y
                        && rect.x.saturating_add_unsigned(rect.width) <= 273
                        && rect.y.saturating_add_unsigned(rect.height) <= 22,
                    "{}: {rect:?}",
                    info.id
                );
            }
        }
        assert_eq!(layout_picture(LayoutId::literal("nonesuch"), AREA, 1), None);
    }

    #[test]
    fn pictures_differ_between_layouts() {
        let mut seen: Vec<Vec<Rect>> = Vec::new();
        for info in LAYOUTS.infos().filter(|info| !info.floating) {
            let rects = layout_picture(info.id, AREA, 1)
                .map(|(rects, _)| rects)
                .unwrap_or_default();
            // `monocle` and `fullscreen` are the same picture: one window.
            if info.single {
                continue;
            }
            assert!(!seen.contains(&rects), "{} looks like another", info.id);
            seen.push(rects);
        }
    }
}
