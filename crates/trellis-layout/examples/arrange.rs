//! Draws a layout as text: `cargo run -p trellis-layout --example arrange -- tile 4`.
//!
//! Arguments: the layout (default `tile`; `list` names them all), the number of windows
//! (default 4), the master share in percent (default 55), the master count (default 1) and the
//! column count (default 1). Every window is drawn with its own digit.
//!
//! `sheet 5` instead prints every layout's rectangles for five windows on a 1920 by 1080 screen
//! as lines of `layout symbol window x y width height top`, for a script that draws pictures.

#![allow(clippy::print_stdout, reason = "an example that prints")]

use trellis_layout::{Gaps, Memory, Params, Registry, Request, Tile};
use trellis_proto::Rect;

/// Characters across and lines down; a character is about twice as high as wide.
const COLUMNS: u32 = 64;
const LINES: u32 = 20;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let arg = |at: usize| args.get(at).map(String::as_str);
    let number = |at: usize, default: u8| {
        arg(at)
            .and_then(|text| text.parse().ok())
            .unwrap_or(default)
    };

    let registry = Registry::builtin();
    let name = arg(0).unwrap_or("tile");
    if name == "sheet" {
        sheet(&registry, number(1, 5));
        return;
    }
    let Some(id) = registry.resolve(name) else {
        println!("Layouts:");
        for info in registry.infos() {
            println!("  {:<16} {:<5} {}", info.id, info.symbol, info.name);
        }
        return;
    };

    // One character is one "pixel" of 10 by 20, so the picture has the shape of a screen.
    let screen = Rect {
        x: 0,
        y: 0,
        width: COLUMNS * 10,
        height: LINES * 20,
    };
    let windows: Vec<Tile> = (1..=u64::from(number(1, 4))).map(Tile::new).collect();
    let params = Params {
        master_share: f32::from(number(2, 55)) / 100.0,
        master_count: number(3, 1),
        column_count: number(4, 1),
        ..Params::default()
    };
    let arranged = registry.arrange(
        id,
        &Request {
            work_area: screen,
            output: screen,
            tiles: &windows,
            focused: Some(0),
            params: &params,
            memory: &Memory::default(),
            gaps: Gaps {
                inner: 10,
                outer: 0,
            },
        },
    );
    if let Some(problem) = &arranged.problem {
        println!("{problem}");
    }
    if arranged.rects.is_empty() {
        println!("`{id}` places no windows.");
        return;
    }

    // Bottom to top: the window on top is drawn last.
    let mut order: Vec<usize> = (0..arranged.rects.len()).collect();
    if let Some(top) = arranged.top {
        order.retain(|index| *index != top);
        order.push(top);
    }
    for line in 0..LINES {
        let mut text = String::new();
        for column in 0..COLUMNS {
            let (x, y) = (i64::from(column) * 10 + 5, i64::from(line) * 20 + 10);
            let inside = |rect: &Rect| {
                x >= i64::from(rect.x)
                    && x < i64::from(rect.x) + i64::from(rect.width)
                    && y >= i64::from(rect.y)
                    && y < i64::from(rect.y) + i64::from(rect.height)
            };
            let window = order
                .iter()
                .rev()
                .find(|index| arranged.rects.get(**index).is_some_and(inside));
            text.push(window.map_or(' ', |index| {
                char::from_digit(u32::try_from(index % 9 + 1).unwrap_or(0), 10).unwrap_or('#')
            }));
        }
        println!("{text}");
    }
}

/// Prints every layout's rectangles for `count` windows, the second one focused.
fn sheet(registry: &Registry, count: u8) {
    let screen = Rect {
        x: 0,
        y: 0,
        width: 1920,
        height: 1080,
    };
    let windows: Vec<Tile> = (1..=u64::from(count)).map(Tile::new).collect();
    for info in registry.infos() {
        let arranged = registry.arrange(
            info.id,
            &Request {
                work_area: screen,
                output: screen,
                tiles: &windows,
                focused: Some(1),
                params: &Params::default(),
                memory: &Memory::default(),
                gaps: Gaps {
                    inner: 12,
                    outer: 12,
                },
            },
        );
        for (index, rect) in arranged.rects.iter().enumerate() {
            println!(
                "{} {} {} {} {} {} {} {}",
                info.id,
                info.symbol,
                index + 1,
                rect.x,
                rect.y,
                rect.width,
                rect.height,
                u8::from(arranged.top == Some(index))
            );
        }
        if arranged.rects.is_empty() {
            println!("{} {} 0 0 0 0 0 0", info.id, info.symbol);
        }
    }
}
