//! What scripts can do with rectangles, on top of [`trellis_layout::geometry`].

use rhai::{Array, Dynamic, Engine, EvalAltResult, FLOAT, INT};
use trellis_layout::geometry::{Axis, centered, column, row, share_px, split, stack_fitting};
use trellis_layout::geometry::{stack_equal, stack_tiles};
use trellis_layout::{Info, Tile};
use trellis_proto::Rect;

use crate::values::ScriptWindow;

/// More pieces than windows fit on any screen.
const MAX_PIECES: INT = 256;

type Answer<T> = Result<T, Box<EvalAltResult>>;

/// A window as a script sees it.
#[derive(Debug, Clone, Copy)]
pub struct ScriptTile {
    pub tile: Tile,
    pub focused: bool,
}

/// A number written with or without a point.
fn number(value: &Dynamic) -> Answer<FLOAT> {
    value
        .as_float()
        .or_else(|_| {
            value
                .as_int()
                .map(|whole| f64::from(i32::try_from(whole).unwrap_or(i32::MAX)))
        })
        .map_err(|_| "a number is expected here".into())
        .and_then(|number: FLOAT| {
            if number.is_finite() {
                Ok(number)
            } else {
                Err("this number is not finite".into())
            }
        })
}

/// `value` as a whole number of pixels.
#[allow(
    clippy::cast_possible_truncation,
    reason = "a cast from float to int saturates"
)]
fn pixels(value: &Dynamic) -> Answer<i32> {
    Ok(number(value)?.round() as i32)
}

fn length(value: &Dynamic) -> Answer<u32> {
    u32::try_from(pixels(value)?).map_err(|_| "a width or height is negative".into())
}

/// Cuts `area` at `share`. Unlike a layout's own cut one side may be empty, for shares of 0 and 1.
#[allow(
    clippy::cast_possible_truncation,
    reason = "a share needs no more than this"
)]
fn cut(area: Rect, axis: Axis, share: &Dynamic) -> Answer<(Rect, Rect)> {
    let share = number(share)?.clamp(0.0, 1.0);
    let length = match axis {
        Axis::Horizontal => area.width,
        Axis::Vertical => area.height,
    };
    let first = if share <= 0.0 {
        0
    } else if share >= 1.0 {
        length
    } else {
        share_px(length, share as f32)
    };
    Ok(split(area, axis, first))
}

/// The other side: `1 - share`.
fn rest(share: &Dynamic) -> Answer<Dynamic> {
    Ok(Dynamic::from_float(1.0 - number(share)?))
}

fn whole(value: INT, least: INT, name: &str) -> Answer<usize> {
    if (least..=MAX_PIECES).contains(&value) {
        usize::try_from(value).map_err(|_| "too large".into())
    } else {
        Err(format!("{name} is {value}, not {least} to {MAX_PIECES}").into())
    }
}

/// One piece for each of `tiles`. By weight only if the layout says along which axis windows
/// share: only then can the user change the weights.
fn pieces(area: Rect, axis: Axis, tiles: &Array, info: &Info) -> Answer<Array> {
    let tiles: Vec<Tile> = tiles
        .iter()
        .map(|tile| {
            tile.clone()
                .try_cast::<ScriptTile>()
                .map(|tile| tile.tile)
                .ok_or_else(|| "a list of windows (ctx.tiles or a part of it) is expected".into())
        })
        .collect::<Answer<_>>()?;
    let rects = if info.shares == Some(axis) {
        stack_tiles(area, axis, &tiles)
    } else {
        stack_fitting(area, axis, &tiles)
    };
    Ok(rects.into_iter().map(Dynamic::from).collect())
}

fn equal(area: Rect, axis: Axis, count: INT) -> Answer<Array> {
    let count = whole(count, 0, "the number of pieces")?;
    let rects = stack_equal(area, axis, count);
    Ok(rects.into_iter().map(Dynamic::from).collect())
}

fn cell(area: Rect, at: INT, columns: INT, rows: INT) -> Answer<Rect> {
    let columns = whole(columns, 1, "the number of columns")?;
    let rows = whole(rows, 1, "the number of rows")?;
    let at = usize::try_from(at).map_err(|_| "the cell is negative")?;
    if at >= columns.saturating_mul(rows) {
        return Err(format!("there is no cell {at} in {columns} x {rows}").into());
    }
    Ok(row(column(area, at % columns, columns), at / columns, rows))
}

/// Gives `engine` the two types and their functions. `info` is what the layout says about
/// itself.
pub fn register(engine: &mut Engine, info: &Info) {
    use Axis::{Horizontal, Vertical};

    engine
        .register_type_with_name::<Rect>("Rect")
        .register_get("x", |r: &mut Rect| INT::from(r.x))
        .register_get("y", |r: &mut Rect| INT::from(r.y))
        .register_get("w", |r: &mut Rect| INT::from(r.width))
        .register_get("h", |r: &mut Rect| INT::from(r.height))
        .register_fn(
            "rect",
            |x: Dynamic, y: Dynamic, w: Dynamic, h: Dynamic| -> Answer<Rect> {
                Ok(Rect {
                    x: pixels(&x)?,
                    y: pixels(&y)?,
                    width: length(&w)?,
                    height: length(&h)?,
                })
            },
        )
        .register_fn("centered", |r: &mut Rect, w: Dynamic, h: Dynamic| {
            Ok::<_, Box<EvalAltResult>>(centered(*r, length(&w)?, length(&h)?))
        })
        .register_fn("cell", |r: &mut Rect, at: INT, columns: INT, rows: INT| {
            cell(*r, at, columns, rows)
        })
        .register_fn("columns", |r: &mut Rect, count: INT| {
            equal(*r, Horizontal, count)
        })
        .register_fn("rows", |r: &mut Rect, count: INT| {
            equal(*r, Vertical, count)
        });
    let of = info.clone();
    engine.register_fn("columns", move |r: &mut Rect, tiles: Array| {
        pieces(*r, Horizontal, &tiles, &of)
    });
    let of = info.clone();
    engine.register_fn("rows", move |r: &mut Rect, tiles: Array| {
        pieces(*r, Vertical, &tiles, &of)
    });
    for (axis, first, last) in [(Horizontal, "left", "right"), (Vertical, "top", "bottom")] {
        engine
            .register_fn(first, move |r: &mut Rect, share: Dynamic| {
                cut(*r, axis, &share).map(|(first, _)| first)
            })
            .register_fn(
                format!("without_{first}"),
                move |r: &mut Rect, share: Dynamic| cut(*r, axis, &share).map(|(_, last)| last),
            )
            .register_fn(last, move |r: &mut Rect, share: Dynamic| {
                cut(*r, axis, &rest(&share)?).map(|(_, last)| last)
            })
            .register_fn(
                format!("without_{last}"),
                move |r: &mut Rect, share: Dynamic| {
                    cut(*r, axis, &rest(&share)?).map(|(first, _)| first)
                },
            );
    }
    engine
        .register_type_with_name::<ScriptTile>("Window")
        .register_get("weight", |t: &mut ScriptTile| FLOAT::from(t.tile.weight))
        .register_get("min_w", |t: &mut ScriptTile| INT::from(t.tile.min.0))
        .register_get("min_h", |t: &mut ScriptTile| INT::from(t.tile.min.1))
        .register_get("window", |t: &mut ScriptTile| ScriptWindow(t.tile.id))
        .register_get("focused", |t: &mut ScriptTile| t.focused);
}
