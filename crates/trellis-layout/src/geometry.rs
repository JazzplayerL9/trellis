//! Cutting a rectangle into pieces without holes: the arithmetic every layout is built from.
//!
//! Two promises hold for every function here, and the layouts rely on them:
//! - **No holes.** Pieces are cut at whole pixels from shared borders, and the last piece ends
//!   where the rectangle ends, so rounding never leaves a strip that belongs to no window.
//! - **No empty piece** while the rectangle itself is not empty. When there are more pieces than
//!   pixels, the pieces that would be empty get one pixel and overlap their neighbour. That is
//!   the only case in which pieces overlap.
//!
//! All arithmetic saturates: a rectangle at the far end of the coordinate space, a share that is
//! not a number or a count of zero give a usable answer, never a panic.

use trellis_proto::Rect;

use crate::types::Tile;

/// The direction pieces follow one another in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Axis {
    /// Side by side, from left to right: the width is shared.
    Horizontal,
    /// One above the other, from top to bottom: the height is shared.
    Vertical,
}

/// Whole pixels of a length: rounded down, not-a-number is 0, huge values stop at the ends.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "a float cast saturates and maps NaN to 0, which is what is wanted"
)]
const fn to_px(value: f64) -> u32 {
    value.floor() as u32
}

/// A coordinate moved by a length, stopping at the end of the coordinate space.
fn offset(start: i32, by: u32) -> i32 {
    start.saturating_add(i32::try_from(by).unwrap_or(i32::MAX))
}

/// The weight a layout works with: what is not a positive number counts as 1, and nothing is
/// more than ten thousand times another, so one window cannot starve the rest.
fn clean_weight(weight: f32) -> f64 {
    if weight.is_finite() && weight > 0.0 {
        f64::from(weight).clamp(0.01, 100.0)
    } else {
        1.0
    }
}

/// Shares `length` pixels among windows by weight: `(offset, length)` of every piece, in order.
///
/// Every piece gets `length * weight / sum` rounded down; the pixels that are left over, fewer
/// than there are pieces, go to the first pieces, one each. Equal weights therefore give pieces
/// that differ by at most one pixel, the longer ones first. While there are at least as many
/// pixels as pieces, every piece has one (taken from the longest); with fewer, the pieces that
/// would be empty get one pixel inside the length (see the module docs).
#[must_use]
pub fn shares(length: u32, weights: &[f32]) -> Vec<(u32, u32)> {
    let sum: f64 = weights.iter().copied().map(clean_weight).sum();
    let mut left = length;
    let mut lengths: Vec<u32> = weights
        .iter()
        .map(|weight| {
            let piece = to_px(f64::from(length) * clean_weight(*weight) / sum).min(left);
            left = left.saturating_sub(piece);
            piece
        })
        .collect();
    for piece in &mut lengths {
        if left == 0 {
            break;
        }
        *piece = piece.saturating_add(1);
        left = left.saturating_sub(1);
    }
    if u32::try_from(lengths.len()).is_ok_and(|count| count <= length) {
        // Room for all: a piece that got nothing takes a pixel from the longest.
        while let Some(empty) = lengths.iter().position(|piece| *piece == 0) {
            let longest = lengths
                .iter()
                .enumerate()
                .max_by_key(|(_, piece)| **piece)
                .map(|(index, _)| index);
            let Some(longest) = longest.and_then(|index| lengths.get_mut(index)) else {
                break;
            };
            if *longest < 2 {
                break;
            }
            *longest = longest.saturating_sub(1);
            if let Some(piece) = lengths.get_mut(empty) {
                *piece = 1;
            }
        }
    }
    let mut start = 0_u32;
    lengths
        .into_iter()
        .map(|piece| {
            let at = start;
            start = start.saturating_add(piece);
            if piece == 0 && length > 0 {
                (at.min(length.saturating_sub(1)), 1)
            } else {
                (at, piece)
            }
        })
        .collect()
}

/// How long a piece may be along one axis.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct Span {
    /// At least this.
    pub least: u32,
    /// At most this, `0` for no limit.
    pub most: u32,
}

impl Span {
    /// No shorter than `least`, as long as it gets.
    #[must_use]
    pub const fn at_least(least: u32) -> Self {
        Self { least, most: 0 }
    }

    /// What a piece needs that holds this one and `other` one after the other.
    #[must_use]
    pub const fn then(self, other: Self) -> Self {
        Self {
            least: self.least.saturating_add(other.least),
            most: if self.most == 0 || other.most == 0 {
                0
            } else {
                self.most.saturating_add(other.most)
            },
        }
    }

    /// What a piece needs that holds this one and `other` side by side across the axis. It can
    /// use as much as the longer of them.
    #[must_use]
    pub fn beside(self, other: Self) -> Self {
        Self {
            least: self.least.max(other.least),
            most: if self.most == 0 || other.most == 0 {
                0
            } else {
                self.most.max(other.most)
            },
        }
    }

    /// `length` brought inside the limits; the least counts more.
    #[must_use]
    pub fn clamp(self, length: u32) -> u32 {
        let most = if self.most == 0 { length } else { self.most };
        length.min(most).max(self.least)
    }
}

/// [`shares`], but every piece keeps to its entry in `spans`.
///
/// Pieces outside their limits get just the limit, and the others share what is left, again and
/// again until all fit. Where some are too short and others too long, those that are off by more
/// in all are settled first: the rule for flexible lengths of CSS Flexbox (section 9.7), which
/// for least lengths alone is niri's.
///
/// If the least lengths do not all fit into `length`, it is shared as if there were no limits.
/// If the greatest do not fill it, they do not count: there is no hole, and the host puts a
/// window that cannot fill its place in the middle of it.
#[must_use]
pub fn shares_within(length: u32, weights: &[f32], spans: &[Span]) -> Vec<(u32, u32)> {
    let needed: u64 = spans.iter().map(|span| u64::from(span.least)).sum();
    let roomy = u32::try_from(spans.len()).is_ok_and(|count| count <= length);
    if needed > u64::from(length) || spans.len() != weights.len() || !roomy {
        return shares(length, weights);
    }
    let usable: u64 = spans.iter().map(|s| u64::from(s.clamp(s.most))).sum();
    let capped = usable >= u64::from(length) || spans.iter().any(|span| span.most == 0);
    let spans: Vec<Span> = spans
        .iter()
        .map(|span| {
            if capped {
                *span
            } else {
                Span::at_least(span.least)
            }
        })
        .collect();
    let mut fixed: Vec<Option<u32>> = vec![None; weights.len()];
    loop {
        let taken = fixed.iter().flatten().copied().fold(0, u32::saturating_add);
        let open: Vec<f32> = weights
            .iter()
            .zip(&fixed)
            .filter(|(_, fixed)| fixed.is_none())
            .map(|(weight, _)| *weight)
            .collect();
        let mut pieces = shares(length.saturating_sub(taken), &open).into_iter();
        let lengths: Vec<u32> = fixed
            .iter()
            .map(|piece| piece.unwrap_or_else(|| pieces.next().map_or(0, |(_, length)| length)))
            .collect();
        let off = |length: u32, span: &Span| i64::from(span.clamp(length)) - i64::from(length);
        let in_all: i64 = lengths.iter().zip(&spans).map(|(l, s)| off(*l, s)).sum();
        let mut settled = false;
        for ((piece, length), span) in fixed.iter_mut().zip(&lengths).zip(&spans) {
            let off = off(*length, span);
            if piece.is_none() && off != 0 && (in_all == 0 || off.signum() == in_all.signum()) {
                *piece = Some(span.clamp(*length));
                settled = true;
            }
        }
        if !settled {
            let mut start = 0_u32;
            return lengths
                .into_iter()
                .map(|length| {
                    let at = start;
                    start = start.saturating_add(length);
                    (at, length)
                })
                .collect();
        }
    }
}

/// [`shares`] with `count` equal weights.
#[must_use]
pub fn equal_shares(length: u32, count: usize) -> Vec<(u32, u32)> {
    shares(length, &vec![1.0; count])
}

/// The pixels of `length` that the share `share` (0 to 1) stands for, rounded to the nearest and
/// kept so that both sides have at least one pixel when `length` is two or more. A length of
/// one is one.
#[must_use]
pub fn share_px(length: u32, share: f32) -> u32 {
    let share = if share.is_finite() {
        f64::from(share).clamp(0.0, 1.0)
    } else {
        0.5
    };
    let px = to_px(f64::from(length).mul_add(share, 0.5));
    if length >= 2 {
        px.clamp(1, length.saturating_sub(1))
    } else {
        length
    }
}

/// [`split`] for two pieces that both hold windows: neither is empty. An area of fewer than two
/// pixels along `axis` cannot be cut, so both pieces are the whole of it and overlap.
#[must_use]
pub fn split_both(area: Rect, axis: Axis, first: u32) -> (Rect, Rect) {
    let length = match axis {
        Axis::Horizontal => area.width,
        Axis::Vertical => area.height,
    };
    if length < 2 {
        return (area, area);
    }
    split(area, axis, first.clamp(1, length.saturating_sub(1)))
}

/// Cuts `area` in two along `axis`: the first piece is `first` pixels long (at most the whole
/// length), the second is what is left and may be empty.
#[must_use]
pub fn split(area: Rect, axis: Axis, first: u32) -> (Rect, Rect) {
    match axis {
        Axis::Horizontal => {
            let first = first.min(area.width);
            (
                Rect {
                    width: first,
                    ..area
                },
                Rect {
                    x: offset(area.x, first),
                    width: area.width.saturating_sub(first),
                    ..area
                },
            )
        }
        Axis::Vertical => {
            let first = first.min(area.height);
            (
                Rect {
                    height: first,
                    ..area
                },
                Rect {
                    y: offset(area.y, first),
                    height: area.height.saturating_sub(first),
                    ..area
                },
            )
        }
    }
}

/// Cuts `area` along `axis` into one piece per weight ([`shares`]).
#[must_use]
pub fn stack(area: Rect, axis: Axis, weights: &[f32]) -> Vec<Rect> {
    shares(length_along(area, axis), weights)
        .into_iter()
        .map(|piece| piece_of(area, axis, piece))
        .collect()
}

const fn length_along(area: Rect, axis: Axis) -> u32 {
    match axis {
        Axis::Horizontal => area.width,
        Axis::Vertical => area.height,
    }
}

/// The part of `area` that begins `start` pixels along `axis` and is `length` long.
fn piece_of(area: Rect, axis: Axis, (start, length): (u32, u32)) -> Rect {
    match axis {
        Axis::Horizontal => Rect {
            x: offset(area.x, start),
            width: length,
            ..area
        },
        Axis::Vertical => Rect {
            y: offset(area.y, start),
            height: length,
            ..area
        },
    }
}

/// Cuts `area` along `axis` into one piece per tile, by weight and by the sizes it can have.
#[must_use]
pub fn stack_tiles<'a>(
    area: Rect,
    axis: Axis,
    tiles: impl IntoIterator<Item = &'a Tile>,
) -> Vec<Rect> {
    let (weights, spans): (Vec<f32>, Vec<Span>) = tiles
        .into_iter()
        .map(|tile| (tile.weight, span_along(tile, axis)))
        .unzip();
    stack_within(area, axis, &weights, &spans)
}

const fn span_along(tile: &Tile, axis: Axis) -> Span {
    let (least, most) = match axis {
        Axis::Horizontal => (tile.min.0, tile.max.0),
        Axis::Vertical => (tile.min.1, tile.max.1),
    };
    Span { least, most }
}

/// Cuts `area` along `axis` into equal pieces, one per tile, by the sizes it can have.
#[must_use]
pub fn stack_fitting<'a>(
    area: Rect,
    axis: Axis,
    tiles: impl IntoIterator<Item = &'a Tile>,
) -> Vec<Rect> {
    let spans: Vec<Span> = tiles
        .into_iter()
        .map(|tile| span_along(tile, axis))
        .collect();
    stack_within(area, axis, &vec![1.0; spans.len()], &spans)
}

/// `first`, the length of the first of two pieces of `length`, moved until both fit.
///
/// It is moved as little as it takes for both to keep to their limits, with one pixel at the very
/// least. As it is if there is no room for the least of both; the greatest do not count if both
/// together could not fill `length`.
#[must_use]
pub fn first_within(length: u32, first: u32, own: Span, other: Span) -> u32 {
    let least = own.least.max(1);
    let Some(highest) = length
        .checked_sub(other.least.max(1))
        .filter(|highest| least <= *highest)
    else {
        return first;
    };
    let low = if other.most == 0 {
        least
    } else {
        least.max(length.saturating_sub(other.most)).min(highest)
    };
    let high = if own.most == 0 {
        highest
    } else {
        highest.min(own.most).max(least)
    };
    if low <= high {
        first.clamp(low, high)
    } else {
        first.clamp(least, highest)
    }
}

/// The least length along `axis` that is enough for all of `tiles` one after the other.
#[must_use]
pub fn least_for_all<'a>(axis: Axis, tiles: impl IntoIterator<Item = &'a Tile>) -> u32 {
    tiles
        .into_iter()
        .map(|tile| span_along(tile, axis).least)
        .fold(0, u32::saturating_add)
}

/// The length along `axis` that is enough for each of `tiles`, and the most that any can use.
#[must_use]
pub fn span_for<'a>(axis: Axis, tiles: impl IntoIterator<Item = &'a Tile>) -> Span {
    tiles
        .into_iter()
        .map(|tile| span_along(tile, axis))
        .reduce(Span::beside)
        .unwrap_or_default()
}

/// Cuts `area` along `axis` into one piece per weight ([`shares_within`]).
#[must_use]
pub fn stack_within(area: Rect, axis: Axis, weights: &[f32], spans: &[Span]) -> Vec<Rect> {
    shares_within(length_along(area, axis), weights, spans)
        .into_iter()
        .map(|piece| piece_of(area, axis, piece))
        .collect()
}

/// Cuts `area` along `axis` into `count` pieces of equal length.
#[must_use]
pub fn stack_equal(area: Rect, axis: Axis, count: usize) -> Vec<Rect> {
    stack(area, axis, &vec![1.0; count])
}

/// Column `index` of `count` equal columns of `area`; the last one for a larger index.
#[must_use]
pub fn column(area: Rect, index: usize, count: usize) -> Rect {
    let mut pieces = stack_equal(area, Axis::Horizontal, count.max(1));
    let index = index.min(pieces.len().saturating_sub(1));
    if index < pieces.len() {
        pieces.swap_remove(index)
    } else {
        area
    }
}

/// Row `index` of `count` equal rows of `area`; the last one for a larger index.
#[must_use]
pub fn row(area: Rect, index: usize, count: usize) -> Rect {
    transposed(column(transposed(area), index, count))
}

/// A rectangle of at most `width` by `height` in the middle of `area`.
#[must_use]
pub fn centered(area: Rect, width: u32, height: u32) -> Rect {
    let width = width.min(area.width);
    let height = height.min(area.height);
    Rect {
        x: offset(area.x, area.width.saturating_sub(width) / 2),
        y: offset(area.y, area.height.saturating_sub(height) / 2),
        width,
        height,
    }
}

/// `rect` with x and y exchanged. A layout written for columns works on rows by arranging the
/// transposed area and transposing every result back.
#[must_use]
pub const fn transposed(rect: Rect) -> Rect {
    Rect {
        x: rect.y,
        y: rect.x,
        width: rect.height,
        height: rect.width,
    }
}

/// `rect` mirrored left to right inside `within`: what was at its left edge is at its right.
#[must_use]
pub fn mirrored_x(rect: Rect, within: Rect) -> Rect {
    let from_left = i64::from(rect.x).saturating_sub(i64::from(within.x));
    let x = i64::from(within.x)
        .saturating_add(i64::from(within.width))
        .saturating_sub(from_left)
        .saturating_sub(i64::from(rect.width));
    Rect {
        x: i32::try_from(x).unwrap_or(within.x),
        ..rect
    }
}

/// `rect` mirrored top to bottom inside `within`.
#[must_use]
pub fn mirrored_y(rect: Rect, within: Rect) -> Rect {
    transposed(mirrored_x(transposed(rect), transposed(within)))
}

/// The part of `rect` that lies inside `within`; `None` if nothing does.
#[must_use]
pub fn clipped(rect: Rect, within: Rect) -> Option<Rect> {
    let end = |start: i32, length: u32| i64::from(start).saturating_add(i64::from(length));
    let left = i64::from(rect.x).max(i64::from(within.x));
    let top = i64::from(rect.y).max(i64::from(within.y));
    let right = end(rect.x, rect.width).min(end(within.x, within.width));
    let bottom = end(rect.y, rect.height).min(end(within.y, within.height));
    if right <= left || bottom <= top {
        return None;
    }
    Some(Rect {
        x: i32::try_from(left).ok()?,
        y: i32::try_from(top).ok()?,
        width: u32::try_from(right.saturating_sub(left)).ok()?,
        height: u32::try_from(bottom.saturating_sub(top)).ok()?,
    })
}

/// The smallest rectangle that holds both.
#[must_use]
pub fn union(one: Rect, other: Rect) -> Rect {
    let end = |start: i32, length: u32| i64::from(start).saturating_add(i64::from(length));
    let left = one.x.min(other.x);
    let top = one.y.min(other.y);
    let right = end(one.x, one.width).max(end(other.x, other.width));
    let bottom = end(one.y, one.height).max(end(other.y, other.height));
    Rect {
        x: left,
        y: top,
        width: u32::try_from(right.saturating_sub(i64::from(left))).unwrap_or(u32::MAX),
        height: u32::try_from(bottom.saturating_sub(i64::from(top))).unwrap_or(u32::MAX),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const AREA: Rect = Rect {
        x: 10,
        y: 20,
        width: 1000,
        height: 601,
    };

    #[test]
    fn a_piece_gets_its_least_length_and_the_others_share_the_rest() {
        let lengths = |weights: &[f32], least: &[u32]| {
            let pieces = shares_within(
                1000,
                weights,
                &least
                    .iter()
                    .copied()
                    .map(Span::at_least)
                    .collect::<Vec<_>>(),
            );
            let mut at = 0;
            for (start, length) in &pieces {
                assert_eq!(*start, at, "{least:?}: a hole or an overlap");
                at += length;
            }
            assert_eq!(at, 1000, "{least:?}");
            pieces.iter().map(|(_, length)| *length).collect::<Vec<_>>()
        };
        assert_eq!(lengths(&[1.0; 4], &[0, 400, 0, 0]), [200, 400, 200, 200]);
        // Room for the first makes the second too small in its turn.
        assert_eq!(lengths(&[1.0; 4], &[400, 240, 0, 0]), [400, 240, 180, 180]);
        assert_eq!(lengths(&[1.0, 3.0], &[100, 100]), [250, 750]);
        assert_eq!(lengths(&[1.0, 9.0], &[300, 0]), [300, 700]);
        assert_eq!(lengths(&[1.0; 2], &[600, 400]), [600, 400]);
        // Not enough for all: nobody is favoured.
        assert_eq!(lengths(&[1.0; 2], &[600, 500]), [500, 500]);
    }

    #[test]
    fn a_piece_that_is_full_leaves_the_rest_to_the_others() {
        let lengths = |weights: &[f32], limits: &[(u32, u32)]| {
            let spans: Vec<Span> = limits
                .iter()
                .map(|&(least, most)| Span { least, most })
                .collect();
            let pieces = shares_within(1000, weights, &spans);
            assert_eq!(pieces.iter().map(|(_, length)| length).sum::<u32>(), 1000);
            pieces.iter().map(|(_, length)| *length).collect::<Vec<_>>()
        };
        assert_eq!(
            lengths(&[1.0; 3], &[(0, 200), (0, 0), (0, 0)]),
            [200, 400, 400]
        );
        // What the first leaves is too much for the second as well.
        assert_eq!(
            lengths(&[1.0; 3], &[(0, 200), (0, 350), (0, 0)]),
            [200, 350, 450]
        );
        // Too short and too long at once, more of it too long; then more of it too short.
        assert_eq!(
            lengths(&[1.0; 4], &[(300, 0), (0, 100), (0, 0), (0, 0)]),
            [300, 100, 300, 300]
        );
        assert_eq!(
            lengths(&[1.0; 4], &[(600, 0), (0, 200), (0, 0), (0, 0)]),
            [600, 134, 133, 133]
        );
        // Nobody can use it all: shared as without limits, but for the least.
        assert_eq!(lengths(&[1.0; 2], &[(0, 200), (0, 300)]), [500, 500]);
        assert_eq!(lengths(&[1.0; 2], &[(600, 600), (0, 300)]), [600, 400]);
        assert_eq!(lengths(&[1.0; 2], &[(0, 500), (0, 500)]), [500, 500]);
    }

    #[test]
    fn the_first_of_two_keeps_to_the_limits_of_both() {
        let first = |own: (u32, u32), other: (u32, u32)| {
            let span = |(least, most)| Span { least, most };
            first_within(1000, 550, span(own), span(other))
        };
        assert_eq!(first((0, 0), (0, 0)), 550);
        assert_eq!(first((0, 400), (0, 0)), 400);
        assert_eq!(first((0, 0), (0, 300)), 700);
        assert_eq!(first((0, 400), (0, 300)), 550, "a hole either way");
        assert_eq!(first((0, 400), (700, 0)), 300);
        assert_eq!(first((600, 0), (500, 0)), 550, "no room for both");
    }

    #[test]
    fn equal_shares_differ_by_one_pixel_at_most_and_leave_no_hole() {
        assert_eq!(equal_shares(1052, 3), [(0, 351), (351, 351), (702, 350)]);
        assert_eq!(equal_shares(10, 1), [(0, 10)]);
        assert_eq!(equal_shares(10, 0), []);
        for length in [1_u32, 2, 7, 100, 1001, 4096] {
            for count in 1..=12_usize {
                let pieces = equal_shares(length, count);
                assert_eq!(pieces.len(), count);
                let exact = u32::try_from(count).is_ok_and(|c| c <= length);
                if exact {
                    let mut at = 0;
                    for (start, len) in &pieces {
                        assert_eq!(*start, at, "{length}/{count}: a hole or an overlap");
                        at += len;
                    }
                    assert_eq!(at, length, "{length}/{count}: the end");
                    let (least, most) = pieces
                        .iter()
                        .fold((u32::MAX, 0), |(lo, hi), (_, l)| (lo.min(*l), hi.max(*l)));
                    assert!(most - least <= 1, "{length}/{count}: {least}..{most}");
                }
                for (start, len) in pieces {
                    assert!(len >= 1 && start + len <= length, "{length}/{count}");
                }
            }
        }
    }

    #[test]
    fn weights_share_in_proportion_and_bad_weights_count_as_one() {
        assert_eq!(shares(900, &[1.0, 2.0]), [(0, 300), (300, 600)]);
        assert_eq!(shares(900, &[2.0, 1.0]), [(0, 600), (600, 300)]);
        assert_eq!(
            shares(900, &[f32::NAN, -3.0, 0.0]),
            [(0, 300), (300, 300), (600, 300)]
        );
        assert_eq!(
            shares(300, &[f32::INFINITY, 1.0, 1.0]),
            [(0, 100), (100, 100), (200, 100)]
        );
        // One window cannot starve another: the smallest piece keeps a pixel.
        assert_eq!(shares(50, &[1e9, 1e-9]), [(0, 49), (49, 1)]);
        // Nothing to share: empty pieces, which the host refuses.
        assert_eq!(shares(0, &[1.0, 1.0]), [(0, 0), (0, 0)]);
        // More windows than pixels: every piece has one pixel inside the length.
        assert_eq!(equal_shares(2, 4), [(0, 1), (1, 1), (1, 1), (1, 1)]);
    }

    #[test]
    fn a_share_in_pixels_leaves_both_sides_something() {
        assert_eq!(share_px(1000, 0.55), 550);
        assert_eq!(share_px(1001, 0.5), 501);
        assert_eq!(share_px(1000, 0.0), 1);
        assert_eq!(share_px(1000, 1.0), 999);
        assert_eq!(share_px(1000, 7.0), 999);
        assert_eq!(share_px(1000, -1.0), 1);
        assert_eq!(share_px(1000, f32::NAN), 500);
        assert_eq!(share_px(2, 0.9), 1);
        assert_eq!(share_px(1, 0.9), 1);
        assert_eq!(share_px(1, 0.1), 1);
        assert_eq!(share_px(0, 0.5), 0);
        let narrow = Rect {
            x: 4,
            y: 0,
            width: 1,
            height: 9,
        };
        assert_eq!(split_both(narrow, Axis::Horizontal, 1), (narrow, narrow));
        let (first, second) = split_both(narrow, Axis::Vertical, 0);
        assert_eq!((first.height, second.y, second.height), (1, 1, 8));
    }

    #[test]
    fn split_and_stack_cut_at_shared_borders() {
        let (left, right) = split(AREA, Axis::Horizontal, 400);
        assert_eq!(
            (left.x, left.width, right.x, right.width),
            (10, 400, 410, 600)
        );
        assert_eq!((left.y, left.height), (20, 601));
        let (top, bottom) = split(AREA, Axis::Vertical, 9999);
        assert_eq!((top.height, bottom.y, bottom.height), (601, 621, 0));

        let rows = stack_equal(AREA, Axis::Vertical, 2);
        assert_eq!(
            rows,
            [
                Rect {
                    height: 301,
                    ..AREA
                },
                Rect {
                    y: 321,
                    height: 300,
                    ..AREA
                }
            ]
        );
        let columns = stack(AREA, Axis::Horizontal, &[3.0, 1.0]);
        assert_eq!(
            columns.iter().map(|r| (r.x, r.width)).collect::<Vec<_>>(),
            [(10, 750), (760, 250)]
        );
        assert_eq!(column(AREA, 1, 4).x, 260);
        assert_eq!(column(AREA, 99, 4).x, 760);
        assert_eq!(column(AREA, 0, 0), AREA);
        assert_eq!((row(AREA, 1, 2).y, row(AREA, 1, 2).height), (321, 300));
    }

    #[test]
    fn mirroring_and_transposing_come_back_to_the_start() {
        let piece = Rect {
            x: 10,
            y: 20,
            width: 300,
            height: 100,
        };
        let mirrored = mirrored_x(piece, AREA);
        assert_eq!((mirrored.x, mirrored.width), (710, 300));
        assert_eq!(mirrored_x(mirrored, AREA), piece);
        let flipped = mirrored_y(piece, AREA);
        assert_eq!((flipped.y, flipped.height), (521, 100));
        assert_eq!(mirrored_y(flipped, AREA), piece);
        assert_eq!(transposed(transposed(piece)), piece);
        assert_eq!(
            transposed(piece),
            Rect {
                x: 20,
                y: 10,
                width: 100,
                height: 300
            }
        );
    }

    #[test]
    fn centering_clipping_and_union() {
        assert_eq!(
            centered(AREA, 400, 201),
            Rect {
                x: 310,
                y: 220,
                width: 400,
                height: 201
            }
        );
        assert_eq!(centered(AREA, 5000, 5000), AREA);
        let outside = Rect {
            x: 2000,
            y: 0,
            width: 10,
            height: 10,
        };
        assert_eq!(clipped(outside, AREA), None);
        let touching = Rect {
            x: 1010,
            y: 20,
            width: 10,
            height: 10,
        };
        assert_eq!(
            clipped(touching, AREA),
            None,
            "sharing a border is not inside"
        );
        let half = Rect {
            x: 0,
            y: 0,
            width: 20,
            height: 30,
        };
        assert_eq!(
            clipped(half, AREA),
            Some(Rect {
                x: 10,
                y: 20,
                width: 10,
                height: 10
            })
        );
        assert_eq!(clipped(AREA, AREA), Some(AREA));
        assert_eq!(
            union(half, outside),
            Rect {
                x: 0,
                y: 0,
                width: 2010,
                height: 30
            }
        );
    }

    #[test]
    fn the_ends_of_the_coordinate_space_do_not_panic() {
        let far = Rect {
            x: i32::MAX,
            y: i32::MIN,
            width: u32::MAX,
            height: u32::MAX,
        };
        assert_eq!(stack_equal(far, Axis::Horizontal, 3).len(), 3);
        assert_eq!(stack_equal(far, Axis::Vertical, 3).len(), 3);
        let _ = split(far, Axis::Horizontal, u32::MAX);
        let _ = mirrored_x(far, far);
        let _ = mirrored_y(far, far);
        let _ = centered(far, 1, 1);
        let _ = clipped(far, far);
        let _ = union(far, AREA);
        assert_eq!(share_px(u32::MAX, 0.5), 2_147_483_648);
    }
}
