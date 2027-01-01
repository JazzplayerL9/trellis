//! Which places of a screen must be painted again, and which still show the right thing.
//!
//! A terminal that changes one character used to cost the composition of the whole screen, and
//! so did every step of the mouse pointer. Now each output remembers what it showed last
//! ([`Shown`]) and compares it with what it is to show next. What differs is painted; if
//! nothing does, no frame is made at all.
//!
//! # Rules
//! - **The list of what is drawn decides, not who asked for the redraw.** Nobody has to report
//!   damage, so nobody can forget to: a window that moved, a border that changed colour and a
//!   clock that ticked are all found by comparing.
//! - A thing that changed in any way other than its pixels is painted where it was and where
//!   it is. If only its pixels changed, the rectangles its buffer names are painted.
//! - Screens take turns with a few buffers, so the buffer painted into is some frames old.
//!   [`Repaint::places`] adds what changed since then. If that is not known, everything is
//!   painted.
//! - **Everything is painted on any doubt:** a first frame, another size, another base
//!   picture, a failed frame ([`Repaint::forget`]), and always while the session is locked:
//!   nothing under a lock may depend on this bookkeeping.
//! - The places handed out never overlap. Translucent things would be blended twice there.
//!
//! # Research (Rule #0)
//! - **Smithay 0.7** (`backend::renderer::damage::OutputDamageTracker`, MIT): the same
//!   comparison of elements with the last frame's, by id, geometry, alpha, order and commit
//!   count; a history of damage by buffer age; no frame if nothing is damaged. It works on
//!   render elements that Trellis does not have, so the idea is taken and no code.
//! - **wlroots** (`types/wlr_damage_ring.c`, MIT): each buffer of the swapchain keeps the
//!   damage it has not been given yet; an unknown buffer gets everything; a list of more than
//!   20 rectangles is replaced by the one around them.

use std::collections::VecDeque;

use smithay::utils::{Buffer as BufferCoord, Rectangle};
use trellis_proto::Rect;
use trellis_proto::config::RgbaColor;

use crate::cursor::CursorShape;
use crate::look::paint::{BorderPaint, ShadowPaint};
use crate::look::shape::{RoundedRect, clip_bounds, intersect};
use crate::wayland_headless::{
    BufRect, CapturedShmBuffer, PixelSource, SceneNode, SceneSurface, SurfaceContent,
};

/// Most places painted separately in one frame; more are joined.
const MAX_PLACES: usize = 8;
/// How many frames back the changes are remembered: more than a swapchain has buffers.
const MAX_AGE: usize = 6;
/// Physical pixels around a changed rectangle of a stretched buffer that its filtering can
/// reach.
const FILTER_REACH: u32 = 2;

/// The pointer image on screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShownCursor {
    /// Its shape.
    pub shape: CursorShape,
    /// Where it is, physical pixels.
    pub rect: Rect,
}

/// What a frame shows besides the scene.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Surroundings {
    /// The whole output, physical pixels.
    pub output: Rect,
    /// The session is locked.
    pub locked: bool,
    /// Which picture lies under everything; another number is another picture.
    pub base: u64,
    /// The Privacy Blackout frame: its thickness and colour.
    pub ring: Option<(u32, RgbaColor)>,
    /// The pointer.
    pub cursor: Option<ShownCursor>,
}

/// The pixels a surface had.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pixels {
    /// A `wl_shm` frame: which one, and how many updates it had seen.
    Shm {
        instance: u64,
        seq: u64,
        size: (u32, u32),
    },
    /// A GPU buffer, by the commit that brought it.
    Gpu(u64),
}

/// One surface as it was drawn.
#[derive(Debug, Clone, PartialEq)]
struct ShownSurface {
    id: PixelSource,
    dst: Rect,
    src: Option<Rectangle<f64, BufferCoord>>,
    pixels: Pixels,
}

/// How a node was drawn, apart from its surfaces.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Manner {
    backing: Option<Rect>,
    shadow: Option<ShadowPaint>,
    clip: RoundedRect,
    alpha: f32,
    border: Option<BorderPaint>,
}

/// One node of the scene as it was drawn.
#[derive(Debug, Clone, PartialEq)]
struct ShownNode {
    manner: Manner,
    surfaces: Vec<ShownSurface>,
}

/// Everything one frame shows, kept to compare the next one with.
#[derive(Debug, Clone, PartialEq)]
pub struct Shown {
    around: Surroundings,
    nodes: Vec<ShownNode>,
}

/// What one output showed last, and what changed in its last few frames.
#[derive(Debug, Default)]
pub struct Repaint {
    last: Option<Shown>,
    /// What each of the last frames changed, newest first.
    history: VecDeque<Vec<Rect>>,
}

impl ShownSurface {
    fn new(surface: &SceneSurface<'_>) -> Self {
        let (src, pixels) = match &surface.content {
            SurfaceContent::Shm(buf) => (
                None,
                Pixels::Shm {
                    instance: buf.instance,
                    seq: buf.damage.seq(),
                    size: (buf.width, buf.height),
                },
            ),
            SurfaceContent::Dmabuf { src, commit, .. } => (*src, Pixels::Gpu(*commit)),
        };
        Self {
            id: surface.id.clone(),
            dst: surface.dst,
            src,
            pixels,
        }
    }

    /// The same surface in the same place, whatever its pixels.
    fn same_place(&self, other: &Self) -> bool {
        self.id == other.id && self.dst == other.dst && self.src == other.src
    }
}

impl ShownNode {
    fn new(node: &SceneNode<'_>) -> Self {
        Self {
            manner: Manner {
                backing: node.backing,
                shadow: node.shadow,
                clip: node.clip,
                alpha: node.alpha,
                border: node.border,
            },
            surfaces: node.surfaces.iter().map(ShownSurface::new).collect(),
        }
    }

    /// Drawn the same way in the same place, whatever the pixels of its surfaces.
    fn same_place(&self, other: &Self) -> bool {
        self.manner == other.manner
            && self.surfaces.len() == other.surfaces.len()
            && self
                .surfaces
                .iter()
                .zip(&other.surfaces)
                .all(|(a, b)| a.same_place(b))
    }

    /// Every place it paints.
    fn places(&self) -> impl Iterator<Item = Rect> + '_ {
        let clip = clip_bounds(self.manner.clip);
        self.manner
            .backing
            .into_iter()
            .chain(self.manner.shadow.map(|shadow| shadow.bounds()))
            .chain(self.manner.border.map(|border| border.rect))
            .chain(
                self.surfaces
                    .iter()
                    .filter_map(move |surface| intersect(surface.dst, clip)),
            )
    }
}

impl Shown {
    /// What a frame with this `scene` shows.
    #[must_use]
    pub fn new(scene: &[SceneNode<'_>], around: Surroundings) -> Self {
        Self {
            around,
            nodes: scene.iter().map(ShownNode::new).collect(),
        }
    }

    /// The places where this frame, drawn from `scene`, differs from `before`.
    fn changes(&self, scene: &[SceneNode<'_>], before: &Self) -> Vec<Rect> {
        let whole = vec![self.around.output];
        let (now, then) = (&self.around, &before.around);
        if now.locked
            || then.locked
            || now.output != then.output
            || now.base != then.base
            || now.ring != then.ring
        {
            return whole;
        }
        let mut places = Vec::new();
        if now.cursor != then.cursor {
            places.extend(
                [now.cursor, then.cursor]
                    .into_iter()
                    .flatten()
                    .map(|c| c.rect),
            );
        }
        let same = |(a, b): &(&ShownNode, &ShownNode)| a.same_place(b);
        let head = self
            .nodes
            .iter()
            .zip(&before.nodes)
            .take_while(same)
            .count();
        let tail = self
            .nodes
            .iter()
            .skip(head)
            .rev()
            .zip(before.nodes.iter().skip(head).rev())
            .take_while(same)
            .count();
        let middle = |nodes: &[ShownNode]| {
            let end = nodes.len().saturating_sub(tail);
            nodes
                .iter()
                .take(end)
                .skip(head)
                .flat_map(ShownNode::places)
                .collect::<Vec<_>>()
        };
        places.extend(middle(&self.nodes));
        places.extend(middle(&before.nodes));
        // What stayed in its place: only new pixels.
        let pairs = |nodes: usize| (0..head).chain(nodes.saturating_sub(tail)..nodes);
        for (at, was) in pairs(self.nodes.len()).zip(pairs(before.nodes.len())) {
            let (Some(node), Some(old)) = (scene.get(at), before.nodes.get(was)) else {
                return whole;
            };
            for (surface, old) in node.surfaces.iter().zip(&old.surfaces) {
                new_pixels(surface, old, clip_bounds(node.clip), &mut places);
            }
        }
        places
    }
}

/// Adds the places where `surface` has other pixels than `old`, which was in the same place.
fn new_pixels(surface: &SceneSurface<'_>, old: &ShownSurface, clip: Rect, places: &mut Vec<Rect>) {
    let Some(visible) = intersect(surface.dst, clip) else {
        return;
    };
    match (&surface.content, old.pixels) {
        (
            SurfaceContent::Shm(buf),
            Pixels::Shm {
                instance,
                seq,
                size,
            },
        ) if instance == buf.instance && size == (buf.width, buf.height) => {
            match buf.damage.since(seq) {
                Some(rects) => places.extend(
                    rects
                        .into_iter()
                        .filter_map(|rect| intersect(on_screen(rect, buf, surface.dst), visible)),
                ),
                None => places.push(visible),
            }
        }
        (SurfaceContent::Dmabuf { commit, .. }, Pixels::Gpu(before)) if *commit == before => {}
        _ => places.push(visible),
    }
}

/// Where `rect` of a buffer that fills `dst` is on screen, rounded outwards.
fn on_screen(rect: BufRect, buf: &CapturedShmBuffer, dst: Rect) -> Rect {
    // `start .. start + len` of `from` pixels, stretched to `to` pixels.
    let span = |start: u32, len: u32, from: u32, to: u32| -> (u32, u32) {
        let from = u64::from(from.max(1));
        let end = u64::from(start).saturating_add(u64::from(len));
        let reach = if from == u64::from(to) {
            0
        } else {
            FILTER_REACH
        };
        let first = u64::from(start).saturating_mul(u64::from(to)) / from;
        let last = end.saturating_mul(u64::from(to)).div_ceil(from);
        let first = u32::try_from(first).unwrap_or(to).saturating_sub(reach);
        let last = u32::try_from(last)
            .unwrap_or(to)
            .saturating_add(reach)
            .min(to);
        (first, last.saturating_sub(first))
    };
    let (x, width) = span(rect.x, rect.w, buf.width, dst.width);
    let (y, height) = span(rect.y, rect.h, buf.height, dst.height);
    Rect {
        x: dst.x.saturating_add_unsigned(x),
        y: dst.y.saturating_add_unsigned(y),
        width,
        height,
    }
}

/// Its pixels.
#[must_use]
pub fn area(rect: Rect) -> u64 {
    u64::from(rect.width).saturating_mul(u64::from(rect.height))
}

/// The smallest rectangle around both.
fn around(a: Rect, b: Rect) -> Rect {
    let end = |start: i32, len: u32| start.saturating_add_unsigned(len);
    let (x, y) = (a.x.min(b.x), a.y.min(b.y));
    let right = end(a.x, a.width).max(end(b.x, b.width));
    let bottom = end(a.y, a.height).max(end(b.y, b.height));
    Rect {
        x,
        y,
        width: right.saturating_sub(x).unsigned_abs(),
        height: bottom.saturating_sub(y).unsigned_abs(),
    }
}

/// `places` inside `output`, joined until none overlap and there are at most [`MAX_PLACES`].
fn joined(places: impl IntoIterator<Item = Rect>, output: Rect) -> Vec<Rect> {
    let mut out: Vec<Rect> = Vec::new();
    for place in places {
        let Some(mut place) = intersect(place, output) else {
            continue;
        };
        loop {
            // Whatever it overlaps becomes part of it, which may make it overlap more.
            while let Some(at) = out.iter().position(|o| intersect(*o, place).is_some()) {
                place = around(out.swap_remove(at), place);
            }
            if out.len() < MAX_PLACES {
                break;
            }
            // Too many: join it with the one that wastes the least.
            let nearest = (0..out.len()).min_by_key(|&at| {
                out.get(at).map_or(u64::MAX, |o| {
                    area(around(*o, place)).saturating_sub(area(*o))
                })
            });
            let Some(at) = nearest else { break };
            place = around(out.swap_remove(at), place);
        }
        out.push(place);
    }
    out
}

impl Repaint {
    /// Where `next`, drawn from `scene`, differs from what the output shows now. Empty: a
    /// frame would change nothing.
    #[must_use]
    pub fn changes(&self, next: &Shown, scene: &[SceneNode<'_>]) -> Vec<Rect> {
        let output = next.around.output;
        self.last.as_ref().map_or_else(
            || vec![output],
            |last| joined(next.changes(scene, last), output),
        )
    }

    /// What must be painted into a buffer that holds the frame of `age` frames ago (`0`:
    /// unknown) so that it shows the next frame, which differs from the last in `changes`.
    #[must_use]
    pub fn places(&self, changes: &[Rect], age: u8, output: Rect) -> Vec<Rect> {
        let missed = usize::from(age).checked_sub(1);
        match missed {
            Some(missed) if missed <= self.history.len() => joined(
                changes
                    .iter()
                    .chain(self.history.iter().take(missed).flatten())
                    .copied(),
                output,
            ),
            _ => vec![output],
        }
    }

    /// `next` was handed to the output; it differed from the frame before in `changes`.
    pub fn shown(&mut self, next: Shown, changes: Vec<Rect>) {
        self.last = Some(next);
        self.history.push_front(changes);
        self.history.truncate(MAX_AGE);
    }

    /// Nothing is known about what the output shows: the next frame is painted whole.
    pub fn forget(&mut self) {
        self.last = None;
        self.history.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn rect(x: i32, y: i32, width: u32, height: u32) -> Rect {
        Rect {
            x,
            y,
            width,
            height,
        }
    }

    const OUTPUT: Rect = rect(0, 0, 300, 200);

    const fn nothing_around() -> Surroundings {
        Surroundings {
            output: OUTPUT,
            locked: false,
            base: 1,
            ring: None,
            cursor: None,
        }
    }

    #[test]
    fn places_never_overlap_and_stay_few_and_inside() {
        // A fixed sequence of pseudo-random rectangles.
        let mut seed = 7_u32;
        let mut next = |below: u32| {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            (seed >> 16) % below
        };
        for _ in 0..200 {
            let places: Vec<Rect> = (0..next(30))
                .map(|_| {
                    let x = i32::try_from(next(340)).unwrap_or(0) - 20;
                    let y = i32::try_from(next(240)).unwrap_or(0) - 20;
                    rect(x, y, next(40) + 1, next(40) + 1)
                })
                .collect();
            let out = joined(places.clone(), OUTPUT);
            assert!(out.len() <= MAX_PLACES, "{out:?}");
            for (i, a) in out.iter().enumerate() {
                assert_eq!(intersect(*a, OUTPUT), Some(*a));
                assert!(out.iter().skip(i + 1).all(|b| intersect(*a, *b).is_none()));
            }
            for place in places.iter().filter_map(|p| intersect(*p, OUTPUT)) {
                assert!(
                    out.iter().any(|o| intersect(*o, place) == Some(place)),
                    "{place:?} is missing in {out:?}"
                );
            }
        }
    }

    #[test]
    fn an_older_buffer_gets_what_it_missed_and_an_unknown_one_everything() {
        let mut repaint = Repaint::default();
        let (a, b, c) = (rect(0, 0, 5, 5), rect(20, 0, 5, 5), rect(40, 0, 5, 5));
        let frame = || Shown::new(&[], nothing_around());
        assert_eq!(repaint.changes(&frame(), &[]), [OUTPUT]);
        repaint.shown(frame(), vec![a]);
        repaint.shown(frame(), vec![b]);
        assert_eq!(repaint.changes(&frame(), &[]), []);
        assert_eq!(repaint.places(&[c], 0, OUTPUT), [OUTPUT]);
        assert_eq!(repaint.places(&[c], 1, OUTPUT), [c]);
        assert_eq!(repaint.places(&[c], 2, OUTPUT), [c, b]);
        assert_eq!(repaint.places(&[c], 3, OUTPUT), [c, b, a]);
        assert_eq!(repaint.places(&[c], 4, OUTPUT), [OUTPUT]);
        repaint.forget();
        assert_eq!(repaint.changes(&frame(), &[]), [OUTPUT]);
        assert_eq!(repaint.places(&[c], 2, OUTPUT), [OUTPUT]);
    }

    #[test]
    fn what_lies_around_the_scene_changes_everything_and_the_pointer_two_places() {
        let before = nothing_around();
        let changed = |now: Surroundings| {
            let mut repaint = Repaint::default();
            repaint.shown(Shown::new(&[], before), vec![OUTPUT]);
            repaint.changes(&Shown::new(&[], now), &[])
        };
        let red = RgbaColor {
            r: 255,
            g: 0,
            b: 0,
            a: 255,
        };
        assert_eq!(changed(before), []);
        assert_eq!(changed(Surroundings { base: 2, ..before }), [OUTPUT]);
        let ring = Some((3, red));
        assert_eq!(changed(Surroundings { ring, ..before }), [OUTPUT]);
        // While locked, even the same frame is painted whole.
        let locked = Surroundings {
            locked: true,
            ..before
        };
        assert_eq!(changed(locked), [OUTPUT]);
        let mut repaint = Repaint::default();
        repaint.shown(Shown::new(&[], locked), vec![OUTPUT]);
        assert_eq!(repaint.changes(&Shown::new(&[], locked), &[]), [OUTPUT]);

        let cursor = |x| {
            Some(ShownCursor {
                shape: CursorShape::default(),
                rect: rect(x, 10, 16, 16),
            })
        };
        let at = |x| Surroundings {
            cursor: cursor(x),
            ..before
        };
        repaint.shown(Shown::new(&[], at(10)), vec![OUTPUT]);
        assert_eq!(
            repaint.changes(&Shown::new(&[], at(100)), &[]),
            [rect(100, 10, 16, 16), rect(10, 10, 16, 16)]
        );
        // A small step is one place.
        assert_eq!(
            repaint.changes(&Shown::new(&[], at(12)), &[]),
            [rect(10, 10, 18, 16)]
        );
    }
}
