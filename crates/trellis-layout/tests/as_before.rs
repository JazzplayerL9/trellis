//! The layouts that moved here from `trellis-comp` put windows where they were before.
//!
//! `before` is the solver `trellis-comp` had until this crate existed, kept here as the
//! reference. It knew about gaps itself: it took the outer gap off the work area, the inner gap
//! off what was left and gave the master its share of *that*. The gap rule of this crate gives
//! the master block its share of the area including half a gap on each side. Both agree where
//! the share is one half; elsewhere the divider moves by `inner * (2 * share - 1)` at most,
//! which is under a pixel with the default settings. Heights and the stack's columns agree to
//! a pixel everywhere.

use trellis_layout::{Gaps, Memory, Params, Registry, Request, Tile};
use trellis_proto::{LayoutId, Rect};

/// The tile solver as it was (`crates/trellis-comp/src/layout.rs` before this crate).
fn before(work_area: Rect, count: usize, masters: u8, share: f32, gaps: Gaps) -> Vec<Rect> {
    fn inset(rect: Rect, margin: u32) -> Rect {
        let m = i32::try_from(margin).unwrap_or(i32::MAX);
        Rect {
            x: rect.x.saturating_add(m),
            y: rect.y.saturating_add(m),
            width: rect.width.saturating_sub(margin.saturating_mul(2)),
            height: rect.height.saturating_sub(margin.saturating_mul(2)),
        }
    }
    fn column(area: Rect, count: usize, gap: u32) -> Vec<Rect> {
        let n = u32::try_from(count).unwrap_or(u32::MAX).max(1);
        let usable = area
            .height
            .saturating_sub(gap.saturating_mul(n.saturating_sub(1)));
        let (base, extra) = (usable / n, usable % n);
        let mut y = area.y;
        (0..n)
            .take(count)
            .map(|index| {
                let height = base.saturating_add(u32::from(index < extra));
                let rect = Rect { y, height, ..area };
                y = y.saturating_add(i32::try_from(height.saturating_add(gap)).unwrap_or(i32::MAX));
                rect
            })
            .collect()
    }
    let padded = inset(work_area, u32::from(gaps.outer));
    let inner = u32::from(gaps.inner);
    let master_count = count.min(usize::from(masters.max(1)));
    let stack_count = count.saturating_sub(master_count);
    if stack_count == 0 {
        return column(padded, master_count, inner);
    }
    let usable = padded.width.saturating_sub(inner);
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "the old solver, word for word"
    )]
    let master_width = ((f64::from(usable) * f64::from(share)).round() as u32).min(usable);
    let master = Rect {
        width: master_width,
        ..padded
    };
    let stack = Rect {
        x: padded
            .x
            .saturating_add(i32::try_from(master_width.saturating_add(inner)).unwrap_or(i32::MAX)),
        width: usable.saturating_sub(master_width),
        ..padded
    };
    let mut out = column(master, master_count, inner);
    out.extend(column(stack, stack_count, inner));
    out
}

fn now(
    layout: LayoutId,
    work_area: Rect,
    count: u64,
    masters: u8,
    share: f32,
    gaps: Gaps,
) -> Vec<Rect> {
    let tiles: Vec<Tile> = (1..=count).map(Tile::new).collect();
    let params = Params {
        master_share: share,
        master_count: masters,
        ..Params::default()
    };
    let arranged = Registry::builtin().arrange(
        layout,
        &Request {
            work_area,
            output: work_area,
            tiles: &tiles,
            focused: None,
            params: &params,
            memory: &Memory::default(),
            gaps,
        },
    );
    assert_eq!(arranged.problem, None);
    arranged.rects
}

/// The largest difference between two rectangles, over all four edges.
fn furthest_edge(one: Rect, other: Rect) -> i64 {
    let edges = |r: Rect| {
        [
            i64::from(r.x),
            i64::from(r.y),
            i64::from(r.x) + i64::from(r.width),
            i64::from(r.y) + i64::from(r.height),
        ]
    };
    edges(one)
        .into_iter()
        .zip(edges(other))
        .map(|(a, b)| (a - b).abs())
        .max()
        .unwrap_or(0)
}

const SCREENS: [Rect; 4] = [
    Rect {
        x: 0,
        y: 28,
        width: 1920,
        height: 1052,
    },
    Rect {
        x: 0,
        y: 32,
        width: 1920,
        height: 1168,
    },
    Rect {
        x: 1920,
        y: 0,
        width: 2561,
        height: 1439,
    },
    Rect {
        x: 0,
        y: 0,
        width: 1366,
        height: 741,
    },
];

#[test]
fn tile_is_within_a_pixel_of_before_with_the_default_settings_and_at_one_half() {
    let default_gaps = Gaps {
        inner: 8,
        outer: 10,
    };
    for (share, gaps) in [
        (0.55_f32, default_gaps),
        (0.5, default_gaps),
        (0.5, Gaps { inner: 0, outer: 0 }),
        (
            0.5,
            Gaps {
                inner: 10,
                outer: 0,
            },
        ),
        (
            0.5,
            Gaps {
                inner: 9,
                outer: 13,
            },
        ),
        (0.55, Gaps { inner: 0, outer: 4 }),
    ] {
        for screen in SCREENS {
            for masters in 1..=3_u8 {
                for count in 1..=9_u64 {
                    let old = before(
                        screen,
                        usize::try_from(count).unwrap_or(0),
                        masters,
                        share,
                        gaps,
                    );
                    let new = now(LayoutId::TILE, screen, count, masters, share, gaps);
                    assert_eq!(old.len(), new.len());
                    for (index, (a, b)) in old.iter().zip(&new).enumerate() {
                        assert!(
                            furthest_edge(*a, *b) <= 1,
                            "{count} windows, {masters} masters, share {share}, {gaps:?}, \
                             {screen:?}: window {index} was {a:?}, is {b:?}"
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn at_other_shares_only_the_divider_moves_and_by_less_than_the_gap() {
    for share in [0.1_f32, 0.25, 0.7, 0.9] {
        for inner in [0_u16, 8, 20] {
            let gaps = Gaps { inner, outer: 10 };
            // How far the rule says the divider moves, plus rounding.
            let allowed = (f64::from(inner) * 2.0_f64.mul_add(f64::from(share), -1.0))
                .abs()
                .ceil()
                + 1.0;
            for screen in SCREENS {
                for count in 2..=6_u64 {
                    let old = before(screen, usize::try_from(count).unwrap_or(0), 1, share, gaps);
                    let new = now(LayoutId::TILE, screen, count, 1, share, gaps);
                    for (a, b) in old.iter().zip(&new) {
                        #[allow(clippy::cast_precision_loss, reason = "a few pixels")]
                        let moved = furthest_edge(*a, *b) as f64;
                        assert!(
                            moved <= allowed,
                            "share {share}, inner {inner}: {a:?} {b:?}"
                        );
                        // Up and down nothing moves by more than a pixel.
                        assert!((a.y - b.y).abs() <= 1);
                        assert!(a.height.abs_diff(b.height) <= 1);
                    }
                    // The outer edges stay where they were.
                    let (first_old, first_new) = (old.first(), new.first());
                    assert_eq!(first_old.map(|r| r.x), first_new.map(|r| r.x));
                    let right = |r: &Rect| i64::from(r.x) + i64::from(r.width);
                    assert_eq!(old.last().map(right), new.last().map(right));
                }
            }
        }
    }
}

#[test]
fn monocle_is_exactly_as_before() {
    for gaps in [
        Gaps {
            inner: 8,
            outer: 10,
        },
        Gaps { inner: 9, outer: 4 },
        Gaps {
            inner: 30,
            outer: 0,
        },
        Gaps { inner: 0, outer: 0 },
    ] {
        for screen in SCREENS {
            let outer = u32::from(gaps.outer);
            let padded = Rect {
                x: screen.x + i32::from(gaps.outer),
                y: screen.y + i32::from(gaps.outer),
                width: screen.width - 2 * outer,
                height: screen.height - 2 * outer,
            };
            assert_eq!(
                now(LayoutId::MONOCLE, screen, 3, 1, 0.55, gaps),
                vec![padded; 3],
                "{gaps:?}"
            );
        }
    }
}

#[test]
fn floating_places_nothing_as_before() {
    assert_eq!(
        now(
            LayoutId::FLOATING,
            Rect::default(),
            3,
            1,
            0.55,
            Gaps::default()
        ),
        []
    );
}
