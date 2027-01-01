//! The small picture in the bar that shows the active layout.
//!
//! It is not a stored icon: the layout itself arranges a few sample windows in the picture's
//! rectangle (`trellis_layout::Registry::arrange`), so a layout added later has its picture at
//! once and the picture cannot disagree with what the layout does. Awesome shows a stored icon
//! per layout in its `layoutbox`; drawing from the rule is ours.
//!
//! A layout that places nothing (`floating`) or that this build does not know has no picture;
//! the bar then writes its symbol as before.

use std::sync::{Arc, LazyLock, Mutex, PoisonError};
use std::time::{Duration, Instant};

use egui::Color32;
use trellis_layout::{Gaps, Memory, Params, Registry, Request, Tile};
use trellis_layout_script::folder::Folder;
use trellis_proto::{LayoutId, Rect};

use crate::canvas::Canvas;

/// The layouts, and how they are kept up to date.
struct Known {
    registry: Arc<Registry>,
    folder: Folder,
    looked: Option<Instant>,
}

static KNOWN: LazyLock<Mutex<Known>> = LazyLock::new(|| {
    // Tests must not see the layouts of the person who runs them.
    let dir = trellis_proto::xdg::trellis_path(trellis_proto::xdg::BaseDir::Config, "layouts")
        .filter(|_| !cfg!(test));
    Mutex::new(Known {
        registry: Arc::new(Registry::builtin()),
        folder: dir.map(Folder::new).unwrap_or_default(),
        looked: None,
    })
});

/// How often to look for changes in the user's folder, at most.
const LOOK_EVERY: Duration = Duration::from_secs(1);

/// The layouts the compositor offers: the built-in ones and those in the user's folder, which
/// the compositor reads in the same way.
#[must_use]
pub fn layouts() -> Arc<Registry> {
    let mut known = KNOWN.lock().unwrap_or_else(PoisonError::into_inner);
    if known.looked.is_none_or(|at| at.elapsed() >= LOOK_EVERY) {
        known.looked = Some(Instant::now());
        if let Some(loaded) = known.folder.changed() {
            known.registry = Arc::new(loaded.registry);
        }
    }
    Arc::clone(&known.registry)
}

/// Sample windows in the picture: enough to tell the layouts apart at this size.
const WINDOWS: [u64; 4] = [1, 2, 3, 4];

/// The same for a layout that remembers, one opening after the other and not always behind the
/// last: that is where it differs from the others.
const OPENING: [&[u64]; 3] = [&[1, 2], &[1, 3, 2], &[1, 3, 4, 2]];

/// Where the sample windows of `layout` go inside `area`, with `gap` pixels between them, and
/// which one is drawn in the stronger colour: the one the layout puts on top, else the first
/// (the master). `None` if there is nothing to draw.
#[must_use]
pub fn layout_picture(layout: LayoutId, area: Rect, gap: u16) -> Option<(Vec<Rect>, usize)> {
    let layouts = layouts();
    let info = layouts.info(layout)?;
    if area.width == 0 || area.height == 0 {
        return None;
    }
    let arrange = |windows: &[u64], memory: &Memory| {
        let tiles: Vec<Tile> = windows.iter().copied().map(Tile::new).collect();
        layouts.arrange(
            layout,
            &Request {
                work_area: area,
                output: area,
                tiles: &tiles,
                focused: Some(0),
                params: &Params::default(),
                memory,
                gaps: Gaps {
                    inner: gap,
                    outer: 0,
                },
            },
        )
    };
    let steps: &[&[u64]] = if info.has_memory {
        &OPENING
    } else {
        &[&WINDOWS]
    };
    let mut memory = Memory::default();
    let mut last = None;
    for windows in steps {
        let mut arranged = arrange(windows, &memory);
        if let Some(new) = arranged.memory.take() {
            memory = new;
        }
        last = Some(arranged);
    }
    let arranged = last?;
    if arranged.rects.is_empty() || arranged.problem.is_some() {
        return None;
    }
    Some((arranged.rects, arranged.top.unwrap_or(0)))
}

/// Paints the picture of `layout` into `area`: the window [`layout_picture`] singles out in
/// `strong`, the others in `weak`. `false`, having painted nothing, if there is none.
#[must_use]
pub fn paint(
    canvas: &mut Canvas<'_>,
    layout: LayoutId,
    area: Rect,
    gap: u16,
    [strong, weak]: [Color32; 2],
) -> bool {
    let Some((rects, front)) = layout_picture(layout, area, gap) else {
        return false;
    };
    let mut order: Vec<usize> = (0..rects.len()).filter(|at| *at != front).collect();
    order.push(front);
    for at in order {
        if let Some(rect) = rects.get(at)
            && let (Ok(x), Ok(y)) = (u32::try_from(rect.x), u32::try_from(rect.y))
        {
            let color = if at == front { strong } else { weak };
            canvas.fill_rect(x, y, rect.width, rect.height, color);
        }
    }
    true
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
        for info in layouts().infos() {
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
        for info in layouts().infos().filter(|info| !info.floating) {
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
