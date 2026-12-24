//! Tests of the damage arithmetic and the row copy, hostile inputs included.

use super::*;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const fn buf(x: i32, y: i32, w: i32, h: i32) -> RawDamage {
    RawDamage::Buffer { x, y, w, h }
}

const fn surf(x: i32, y: i32, w: i32, h: i32) -> RawDamage {
    RawDamage::Surface { x, y, w, h }
}

const fn rect(x: u32, y: u32, w: u32, h: u32) -> BufRect {
    BufRect { x, y, w, h }
}

#[test]
fn no_damage_means_copy_everything() {
    assert_eq!(resolve_damage(&[], 100, 50, 1, true), None);
}

#[test]
fn buffer_damage_is_taken_as_is_and_surface_damage_is_scaled() {
    assert_eq!(
        resolve_damage(&[buf(3, 4, 10, 20)], 100, 50, 2, true),
        Some(vec![rect(3, 4, 10, 20)])
    );
    assert_eq!(
        resolve_damage(&[surf(3, 4, 10, 20)], 100, 50, 2, true),
        Some(vec![rect(6, 8, 20, 40)])
    );
    assert_eq!(
        resolve_damage(&[surf(3, 4, 10, 20)], 100, 50, 1, true),
        Some(vec![rect(3, 4, 10, 20)])
    );
    // A scale of zero is treated as one, never as "nothing".
    assert_eq!(
        resolve_damage(&[surf(3, 4, 10, 20)], 100, 50, 0, true),
        Some(vec![rect(3, 4, 10, 20)])
    );
}

#[test]
fn surface_damage_on_a_transformed_or_cropped_buffer_copies_everything() {
    assert_eq!(resolve_damage(&[surf(0, 0, 1, 1)], 100, 50, 1, false), None);
    assert_eq!(
        resolve_damage(&[buf(0, 0, 1, 1), surf(0, 0, 1, 1)], 100, 50, 1, false),
        None
    );
    // Buffer damage does not depend on the mapping.
    assert_eq!(
        resolve_damage(&[buf(1, 2, 3, 4)], 100, 50, 1, false),
        Some(vec![rect(1, 2, 3, 4)])
    );
}

#[test]
fn hostile_rectangles_are_clamped_to_the_buffer() {
    let (w, h) = (100, 50);
    // Negative origin: only the part inside remains.
    assert_eq!(
        resolve_damage(&[buf(-10, -5, 30, 20)], w, h, 1, true),
        Some(vec![rect(0, 0, 20, 15)])
    );
    // The classic "everything" request.
    assert_eq!(
        resolve_damage(&[buf(0, 0, i32::MAX, i32::MAX)], w, h, 1, true),
        Some(vec![rect(0, 0, 100, 50)])
    );
    // Origin + size overflows an i32; scaled surface damage overflows it again.
    assert_eq!(
        resolve_damage(
            &[buf(i32::MAX, i32::MAX, i32::MAX, i32::MAX)],
            w,
            h,
            1,
            true
        ),
        Some(vec![])
    );
    assert_eq!(
        resolve_damage(&[surf(i32::MAX - 1, 0, i32::MAX, 1)], w, h, u32::MAX, true),
        Some(vec![])
    );
    assert_eq!(
        resolve_damage(
            &[surf(i32::MIN, i32::MIN, i32::MAX, i32::MAX)],
            w,
            h,
            3,
            true
        ),
        Some(vec![])
    );
    assert_eq!(
        resolve_damage(
            &[
                surf(i32::MIN, i32::MIN, i32::MAX, i32::MAX),
                surf(-1, -1, 2, 2)
            ],
            w,
            h,
            3,
            true
        ),
        Some(vec![rect(0, 0, 3, 3)])
    );
    // Exactly at and one past the edges.
    assert_eq!(
        resolve_damage(&[buf(99, 49, 1, 1)], w, h, 1, true),
        Some(vec![rect(99, 49, 1, 1)])
    );
    assert_eq!(
        resolve_damage(&[buf(100, 0, 1, 1)], w, h, 1, true),
        Some(vec![])
    );
    assert_eq!(
        resolve_damage(&[buf(0, 50, 1, 1)], w, h, 1, true),
        Some(vec![])
    );
    assert_eq!(
        resolve_damage(&[buf(99, 49, 5, 5)], w, h, 1, true),
        Some(vec![rect(99, 49, 1, 1)])
    );
}

#[test]
fn empty_and_negative_sizes_are_dropped_not_copied() {
    assert_eq!(
        resolve_damage(&[buf(5, 5, 0, 10), buf(5, 5, 10, 0)], 100, 50, 1, true),
        Some(vec![])
    );
    assert_eq!(
        resolve_damage(
            &[buf(5, 5, -3, 10), buf(5, 5, 10, i32::MIN)],
            100,
            50,
            1,
            true
        ),
        Some(vec![])
    );
    // A zero-sized buffer has nothing to damage.
    assert_eq!(
        resolve_damage(&[buf(0, 0, 10, 10)], 0, 0, 1, true),
        Some(vec![])
    );
}

#[test]
fn many_rectangles_become_one_bounding_box() {
    let sixteen: Vec<RawDamage> = (0..16).map(|i| buf(i * 5, i, 2, 1)).collect();
    let resolved = resolve_damage(&sixteen, 200, 100, 1, true);
    assert_eq!(resolved.map(|r| r.len()), Some(16));

    let mut seventeen = sixteen;
    seventeen.push(buf(150, 90, 10, 5));
    assert_eq!(
        resolve_damage(&seventeen, 200, 100, 1, true),
        Some(vec![rect(0, 0, 160, 95)])
    );

    let flood: Vec<RawDamage> = (0..10_000)
        .map(|i| buf(i % 190, (i / 190) % 99, 3, 1))
        .collect();
    let resolved = resolve_damage(&flood, 200, 100, 1, true).unwrap_or_default();
    assert!(
        resolved.len() <= MAX_DAMAGE_RECTS,
        "{} rectangles kept",
        resolved.len()
    );
    assert_eq!(
        resolved.into_iter().reduce(BufRect::union),
        Some(rect(0, 0, 192, 53))
    );
}

#[test]
fn union_and_bytes_are_exact() {
    assert_eq!(rect(2, 3, 4, 5).union(rect(10, 1, 1, 1)), rect(2, 1, 9, 7));
    assert_eq!(rect(2, 3, 4, 5).union(rect(3, 4, 1, 1)), rect(2, 3, 4, 5));
    assert_eq!(rect(0, 0, 3, 2).bytes(), 24);
    assert_eq!(rect(0, 0, u32::MAX, u32::MAX).bytes(), u64::MAX);
    assert_eq!(BufRect::whole(4, 5), Some(rect(0, 0, 4, 5)));
    assert_eq!(BufRect::whole(0, 5), None);
    assert_eq!(BufRect::whole(4, 0), None);
}

#[test]
fn damage_history_answers_exactly_what_a_reader_missed() {
    let mut damage = BufferDamage::default();
    assert_eq!(damage.seq(), 0);
    assert_eq!(damage.since(0), Some(vec![]));
    // A number the frame has not had yet: take everything.
    assert_eq!(damage.since(1), None);

    damage.record(vec![rect(0, 0, 1, 1)]);
    damage.record(vec![rect(5, 5, 2, 2)]);
    damage.record(vec![]);
    assert_eq!(damage.seq(), 3);
    assert_eq!(damage.since(3), Some(vec![]));
    assert_eq!(damage.since(2), Some(vec![]));
    assert_eq!(damage.since(1), Some(vec![rect(5, 5, 2, 2)]));
    assert_eq!(
        damage.since(0),
        Some(vec![rect(0, 0, 1, 1), rect(5, 5, 2, 2)])
    );
    assert_eq!(damage.since(4), None);
    assert_eq!(damage.since(u64::MAX), None);
}

#[test]
fn damage_history_forgets_old_updates_and_then_says_everything() {
    let mut damage = BufferDamage::default();
    for i in 0..20_u32 {
        damage.record(vec![rect(i, 0, 1, 1)]);
    }
    assert_eq!(damage.seq(), 20);
    let history = u64::try_from(DAMAGE_HISTORY).unwrap_or(0);
    // The oldest update still known is number 13: a reader at 12 missed exactly 13..=20.
    let oldest_known = 20 - history;
    let missed = damage.since(oldest_known).unwrap_or_default();
    assert_eq!(missed.len(), DAMAGE_HISTORY);
    assert_eq!(missed.first(), Some(&rect(12, 0, 1, 1)));
    assert_eq!(missed.last(), Some(&rect(19, 0, 1, 1)));
    // One older: update 12 is forgotten, so nothing less than everything is safe.
    assert_eq!(damage.since(oldest_known - 1), None);
    assert_eq!(damage.since(0), None);
}

#[test]
fn a_long_gap_in_history_is_merged_into_a_bounding_box() {
    let mut damage = BufferDamage::default();
    for i in 0..4_u32 {
        damage.record((0..5).map(|j| rect(i * 10, j * 10, 1, 1)).collect());
    }
    // 20 rectangles were missed: more than the limit.
    assert_eq!(damage.since(0), Some(vec![rect(0, 0, 31, 41)]));
}

#[test]
fn layouts_outside_the_pool_or_malformed_are_refused() {
    // 4x3 pixels, stride 20, offset 8: the last row ends at 8 + 2*20 + 16 = 64.
    assert!(PoolLayout::checked((4, 3), 20, 8, 64).is_ok());
    assert_eq!(
        PoolLayout::checked((4, 3), 20, 8, 63),
        Err(LayoutError::OutsidePool)
    );
    assert_eq!(
        PoolLayout::checked((4, 3), 20, 8, 0),
        Err(LayoutError::OutsidePool)
    );
    for (size, stride, offset) in [
        ((0, 3), 20, 0),
        ((4, 0), 20, 0),
        ((-4, 3), 20, 0),
        ((4, -3), 20, 0),
        ((4, 3), 15, 0),
        ((4, 3), -20, 0),
        ((4, 3), 20, -1),
    ] {
        assert_eq!(
            PoolLayout::checked(size, stride, offset, usize::MAX),
            Err(LayoutError::Malformed),
            "{size:?} stride {stride} offset {offset}"
        );
    }
    // A stride of exactly one row is the tightest allowed.
    assert!(PoolLayout::checked((4, 3), 16, 0, 48).is_ok());
    assert_eq!(
        PoolLayout::checked((4, 3), 16, 0, 47),
        Err(LayoutError::OutsidePool)
    );
}

#[test]
fn absurd_sizes_are_refused_before_anything_is_allocated() {
    let side = i32::try_from(MAX_SHM_DIMENSION).unwrap_or(i32::MAX);
    assert_eq!(
        PoolLayout::checked((side + 1, 1), (side + 1) * 4, 0, usize::MAX),
        Err(LayoutError::TooLarge)
    );
    assert_eq!(
        PoolLayout::checked((1, side + 1), 4, 0, usize::MAX),
        Err(LayoutError::TooLarge)
    );
    // Each side allowed, the area not.
    assert_eq!(
        PoolLayout::checked((side, side), side * 4, 0, usize::MAX),
        Err(LayoutError::TooLarge)
    );
    assert_eq!(
        PoolLayout::checked((i32::MAX, i32::MAX), i32::MAX, i32::MAX, usize::MAX),
        Err(LayoutError::Malformed)
    );
    let ok = PoolLayout::checked((side, 16), side * 4, 0, usize::MAX);
    assert_eq!(ok.map(|l| (l.width(), l.height())), Ok((16_384, 16)));
}

#[test]
fn rows_convert_bgra_to_rgba_and_force_alpha_only_when_opaque() {
    let mut row = [1, 2, 3, 4, 5, 6, 7, 8, 9];
    bgra_row_to_rgba(&mut row, false);
    // The ninth byte is not a whole pixel and is left alone.
    assert_eq!(row, [3, 2, 1, 4, 7, 6, 5, 8, 9]);
    let mut row = [1, 2, 3, 4, 5, 6, 7, 0];
    bgra_row_to_rgba(&mut row, true);
    assert_eq!(row, [3, 2, 1, 255, 7, 6, 5, 255]);
}

/// A pool with a 3x2 buffer at offset 5 and stride 14 (two bytes of padding per row), every
/// byte distinct.
fn pool() -> Vec<u8> {
    (0..40).collect()
}

#[allow(unsafe_code, reason = "the function under test is the unsafe boundary")]
fn copy(pool: &[u8], layout: PoolLayout, rgba: &mut [u8], rects: &[BufRect], opaque: bool) -> u64 {
    // SAFETY: `pool` is a live slice, and every test checks its layout against `pool.len()`.
    unsafe { copy_rows(pool.as_ptr(), layout, rgba, rects, opaque) }
}

#[test]
fn a_full_copy_skips_the_padding_and_swaps_channels() -> TestResult {
    let pool = pool();
    let layout = PoolLayout::checked((3, 2), 14, 5, pool.len()).map_err(|e| format!("{e:?}"))?;
    assert_eq!(layout.rgba_len(), 24);
    let mut rgba = vec![0; layout.rgba_len()];
    let whole = BufRect::whole(3, 2).ok_or("empty")?;
    assert_eq!(copy(&pool, layout, &mut rgba, &[whole], false), 24);
    assert_eq!(
        rgba,
        vec![
            7, 6, 5, 8, 11, 10, 9, 12, 15, 14, 13, 16, // row 0: pool bytes 5..17
            21, 20, 19, 22, 25, 24, 23, 26, 29, 28, 27, 30, // row 1: pool bytes 19..31
        ]
    );
    Ok(())
}

#[test]
fn a_partial_copy_touches_only_its_rectangle() -> TestResult {
    let pool = pool();
    let layout = PoolLayout::checked((3, 2), 14, 5, pool.len()).map_err(|e| format!("{e:?}"))?;
    let mut rgba = vec![0xee; layout.rgba_len()];
    // The middle pixel of the second row.
    assert_eq!(copy(&pool, layout, &mut rgba, &[rect(1, 1, 1, 1)], true), 4);
    let mut want = vec![0xee; 24];
    want.splice(16..20, [25, 24, 23, 255]);
    assert_eq!(rgba, want);
    Ok(())
}

#[test]
fn rectangles_outside_the_buffer_copy_nothing() -> TestResult {
    let pool = pool();
    let layout = PoolLayout::checked((3, 2), 14, 5, pool.len()).map_err(|e| format!("{e:?}"))?;
    let mut rgba = vec![0xee; layout.rgba_len()];
    let outside = [
        rect(3, 0, 1, 1),
        rect(0, 2, 1, 1),
        rect(2, 0, 2, 1),
        rect(u32::MAX, u32::MAX, u32::MAX, 1),
        rect(0, u32::MAX, 1, 2),
    ];
    assert_eq!(copy(&pool, layout, &mut rgba, &outside, false), 0);
    assert_eq!(rgba, vec![0xee; 24]);
    // A rectangle taller than the buffer copies the rows that exist.
    assert_eq!(
        copy(&pool, layout, &mut rgba, &[rect(0, 1, 3, 9)], false),
        12
    );
    // A destination that is too short is never written past its end.
    let mut short = vec![0xee; 20];
    assert_eq!(
        copy(&pool, layout, &mut short, &[rect(0, 0, 3, 2)], false),
        12
    );
    assert_eq!(short.get(12..), Some(&[0xee_u8; 8][..]));
    Ok(())
}

/// Random rectangles, in random order, on top of a stale copy: afterwards the copy equals a
/// fresh full copy wherever a rectangle covered it and the stale bytes everywhere else.
#[test]
fn random_partial_copies_equal_a_full_copy_inside_the_damage() -> TestResult {
    let (width, height, stride, offset) = (37_u32, 23_u32, 37 * 4 + 12, 9);
    let mut state = 0x9e37_79b9_7f4a_7c15_u64;
    let mut next = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    let pool_len = usize::try_from(offset + stride * 23)?;
    let pool: Vec<u8> = (0..pool_len).map(|_| next().to_le_bytes()[0]).collect();
    let layout =
        PoolLayout::checked((37, 23), stride, offset, pool.len()).map_err(|e| format!("{e:?}"))?;
    let mut fresh = vec![0; layout.rgba_len()];
    let whole = BufRect::whole(width, height).ok_or("empty")?;
    let _ = copy(&pool, layout, &mut fresh, &[whole], false);

    for _ in 0..200 {
        let raw: Vec<RawDamage> = (0..next() % 6)
            .map(|_| {
                let mut pick = |span: u64| i32::try_from(next() % span).unwrap_or(0) - 10;
                buf(pick(60), pick(45), pick(40), pick(30))
            })
            .collect();
        let rects = resolve_damage(&raw, width, height, 1, true).unwrap_or_else(|| vec![whole]);
        let mut partial = vec![0x5a; layout.rgba_len()];
        let _ = copy(&pool, layout, &mut partial, &rects, false);
        for y in 0..height {
            for x in 0..width {
                let covered = rects
                    .iter()
                    .any(|r| x >= r.x && x < r.x + r.w && y >= r.y && y < r.y + r.h);
                let at = usize::try_from((y * width + x) * 4)?;
                let got = partial.get(at..at + 4).ok_or("short")?;
                let want = if covered {
                    fresh.get(at..at + 4).ok_or("short")?
                } else {
                    &[0x5a_u8; 4][..]
                };
                if got != want {
                    return Err(format!("pixel ({x}, {y}) is wrong for damage {raw:?}").into());
                }
            }
        }
    }
    Ok(())
}
