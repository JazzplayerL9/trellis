//! What must hold for every built-in layout: with 0 to 9 windows, in large, odd and tiny areas
//! and with every setting, each window gets a rectangle of at least one pixel inside the area;
//! where the rule has no overlap, windows do not overlap and leave no hole.

use trellis_layout::{Fill, Gaps, Info, Memory, Params, Registry, Request, Tile};
use trellis_proto::Rect;

type TestResult = Result<(), String>;

const fn rect(x: i32, y: i32, width: u32, height: u32) -> Rect {
    Rect {
        x,
        y,
        width,
        height,
    }
}

/// Areas with room for nine windows.
const ROOMY: [Rect; 4] = [
    rect(0, 28, 1920, 1052),
    rect(-1280, 13, 1279, 997),
    rect(7, 5, 1001, 601),
    rect(0, 0, 331, 257),
];

/// Areas with less room than windows.
const TINY: [Rect; 6] = [
    rect(0, 0, 37, 23),
    rect(3, 3, 5, 3),
    rect(0, 0, 1, 1),
    rect(0, 0, 3, 1000),
    rect(0, 0, 1000, 2),
    rect(-5, -5, 2, 2),
];

fn settings() -> Vec<Params> {
    let base = Params::default();
    let mut all = Vec::new();
    for master_share in [0.1, 0.33, 0.55, 0.9] {
        for master_count in [0, 1, 2, 16] {
            for column_count in [1, 3] {
                for fill in [Fill::Expand, Fill::Keep] {
                    all.push(Params {
                        master_share,
                        master_count,
                        column_count,
                        fill,
                        ..base.clone()
                    });
                }
            }
        }
    }
    all
}

fn end(start: i32, length: u32) -> i64 {
    i64::from(start) + i64::from(length)
}

fn inside(inner: Rect, outer: Rect) -> bool {
    inner.x >= outer.x
        && inner.y >= outer.y
        && end(inner.x, inner.width) <= end(outer.x, outer.width)
        && end(inner.y, inner.height) <= end(outer.y, outer.height)
}

fn overlap(one: Rect, other: Rect) -> bool {
    i64::from(one.x) < end(other.x, other.width)
        && i64::from(other.x) < end(one.x, one.width)
        && i64::from(one.y) < end(other.y, other.height)
        && i64::from(other.y) < end(one.y, one.height)
}

fn pixels(rect: Rect) -> u64 {
    u64::from(rect.width) * u64::from(rect.height)
}

/// Whether windows may lie over each other in this layout.
const fn stacks(info: &Info) -> bool {
    info.single || info.needs_focus
}

struct Case<'a> {
    info: &'a Info,
    area: Rect,
    count: u64,
    params: &'a Params,
    focused: Option<usize>,
    gaps: Gaps,
}

fn arrange(registry: &Registry, case: &Case<'_>) -> Result<Vec<Rect>, String> {
    let tiles: Vec<Tile> = (1..=case.count).map(Tile::new).collect();
    let arranged = registry.arrange(
        case.info.id,
        &Request {
            work_area: case.area,
            output: case.area,
            tiles: &tiles,
            focused: case.focused,
            params: case.params,
            memory: &Memory::default(),
            gaps: case.gaps,
        },
    );
    let what = format!(
        "{} with {} windows in {:?}, {:?}, focus {:?}, {:?}",
        case.info.id, case.count, case.area, case.params, case.focused, case.gaps
    );
    if let Some(problem) = arranged.problem {
        return Err(format!("{what}: {problem}"));
    }
    if arranged.layout != case.info.id {
        return Err(format!("{what}: arranged as {}", arranged.layout));
    }
    if arranged.rects.len() != tiles.len() {
        return Err(format!("{what}: {} rectangles", arranged.rects.len()));
    }
    for placed in &arranged.rects {
        if placed.width == 0 || placed.height == 0 {
            return Err(format!("{what}: an empty rectangle {placed:?}"));
        }
        if !inside(*placed, case.area) {
            return Err(format!("{what}: {placed:?} leaves the area"));
        }
    }
    if arranged.top.is_some_and(|top| top >= tiles.len()) {
        return Err(format!("{what}: the top window {:?} is none", arranged.top));
    }
    Ok(arranged.rects)
}

fn focuses(count: u64) -> Vec<Option<usize>> {
    let last = usize::try_from(count).unwrap_or(0).saturating_sub(1);
    if count == 0 {
        vec![None]
    } else {
        vec![None, Some(0), Some(last), Some(last / 2)]
    }
}

#[test]
fn every_layout_places_every_window_with_at_least_a_pixel_inside_the_area() -> TestResult {
    let registry = Registry::builtin();
    let mut cases = 0_u32;
    for info in registry.infos().filter(|info| !info.floating) {
        for area in ROOMY.into_iter().chain(TINY) {
            for count in 0..=9 {
                for params in &settings() {
                    for focused in focuses(count) {
                        for gaps in [
                            Gaps::default(),
                            Gaps { inner: 6, outer: 6 },
                            Gaps {
                                inner: 31,
                                outer: 0,
                            },
                        ] {
                            arrange(
                                &registry,
                                &Case {
                                    info,
                                    area,
                                    count,
                                    params,
                                    focused,
                                    gaps,
                                },
                            )?;
                            cases += 1;
                        }
                    }
                }
            }
        }
    }
    if cases < 100_000 {
        return Err(format!("only {cases} cases ran"));
    }
    Ok(())
}

#[test]
fn layouts_without_overlap_cover_the_area_exactly() -> TestResult {
    let registry = Registry::builtin();
    let mut checked = 0_u32;
    for info in registry.infos().filter(|i| !i.floating && !stacks(i)) {
        for area in ROOMY {
            for count in 1..=9 {
                for params in &settings() {
                    let rects = arrange(
                        &registry,
                        &Case {
                            info,
                            area,
                            count,
                            params,
                            focused: Some(0),
                            gaps: Gaps::default(),
                        },
                    )?;
                    let what = format!("{} with {count} windows in {area:?}, {params:?}", info.id);
                    for (index, one) in rects.iter().enumerate() {
                        for other in rects.iter().skip(index + 1) {
                            if overlap(*one, *other) {
                                return Err(format!("{what}: {one:?} overlaps {other:?}"));
                            }
                        }
                    }
                    // Keeping the size leaves room free on purpose.
                    let covered: u64 = rects.iter().copied().map(pixels).sum();
                    // An empty zone stays free.
                    let has_room = info.id.as_str() == "zones" && count < 3;
                    if params.fill == Fill::Expand && !has_room && covered != pixels(area) {
                        return Err(format!(
                            "{what}: {covered} of {} pixels covered: {rects:?}",
                            pixels(area)
                        ));
                    }
                    checked += 1;
                }
            }
        }
    }
    if checked < 10_000 {
        return Err(format!("only {checked} cases checked"));
    }
    Ok(())
}

#[test]
fn layouts_that_stack_show_the_focused_window_whole() -> TestResult {
    let registry = Registry::builtin();
    let params = Params::default();
    let area = rect(0, 28, 1920, 1052);
    let mut seen = 0;
    for info in registry.infos().filter(|info| stacks(info)) {
        for count in 2..=9_u64 {
            let focused = usize::try_from(count / 2).ok();
            let tiles: Vec<Tile> = (1..=count).map(Tile::new).collect();
            let arranged = registry.arrange(
                info.id,
                &Request {
                    work_area: area,
                    output: area,
                    tiles: &tiles,
                    focused,
                    params: &params,
                    memory: &Memory::default(),
                    gaps: Gaps::default(),
                },
            );
            if arranged.top != focused {
                return Err(format!(
                    "{} with {count} windows: {:?} is on top, not the focused {focused:?}",
                    info.id, arranged.top
                ));
            }
        }
        seen += 1;
    }
    // monocle, fullscreen and magnifier.
    if seen != 3 {
        return Err(format!("{seen} stacking layouts"));
    }
    Ok(())
}

#[test]
fn the_registry_holds_the_whole_family_with_tile_first_and_floating_last() -> TestResult {
    let registry = Registry::builtin();
    let ids: Vec<String> = registry.ids().map(|id| id.to_string()).collect();
    let expected = [
        "tile",
        "tile_left",
        "tile_bottom",
        "tile_top",
        "center",
        "fair",
        "fair_horizontal",
        "dwindle",
        "spiral",
        "tree",
        "zones",
        "corner_nw",
        "corner_ne",
        "corner_sw",
        "corner_se",
        "magnifier",
        "monocle",
        "fullscreen",
        "columns",
        "rows",
        "floating",
    ];
    if ids != expected {
        return Err(format!("{ids:?}"));
    }
    let mut symbols: Vec<&str> = registry.infos().map(|info| info.symbol.as_str()).collect();
    symbols.sort_unstable();
    symbols.dedup();
    if symbols.len() != expected.len() {
        return Err("two layouts share a symbol".to_owned());
    }
    for (name, id) in [
        ("centre", "center"),
        ("max", "monocle"),
        ("Tile-Left", "tile_left"),
    ] {
        if registry.resolve(name).map(|id| id.to_string()).as_deref() != Some(id) {
            return Err(format!("{name} is not {id}"));
        }
    }
    Ok(())
}
