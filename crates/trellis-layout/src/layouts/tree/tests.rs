use super::*;
use crate::layouts::testing::{AREA, place, rect};
use crate::layouts::{DWINDLE, Spiral};

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// A workspace that remembers, as the host does.
struct Desk {
    memory: Memory,
    params: Params,
    area: Rect,
    tiles: Vec<Tile>,
}

impl Desk {
    fn new() -> Self {
        Self {
            memory: Memory::default(),
            params: Params {
                master_share: 0.5,
                ..Params::default()
            },
            area: AREA,
            tiles: Vec::new(),
        }
    }

    fn input(&self) -> Input<'_> {
        Input {
            area: self.area,
            output: self.area,
            tiles: &self.tiles,
            focused: None,
            params: &self.params,
            memory: &self.memory,
        }
    }

    fn arrange(&mut self) -> Result<Vec<Rect>, LayoutError> {
        let placement = TreeLayout.arrange(&self.input())?;
        if let Some(memory) = placement.memory {
            self.memory = memory;
        }
        Ok(placement.rects)
    }

    fn show(&mut self, ids: &[u64]) -> Result<Vec<Rect>, LayoutError> {
        self.tiles = ids.iter().copied().map(Tile::new).collect();
        self.arrange()
    }

    fn pull(&mut self, at: usize, edges: Edges, by: (i32, i32)) -> bool {
        let change = TreeLayout.resize(&self.input(), at, edges, by);
        let memory = change.and_then(|change| change.memory);
        memory.map(|memory| self.memory = memory).is_some()
    }
}

impl Desk {
    /// Lets go of window `id` at `to`. Gives the order and where each window is then.
    fn drop(&mut self, id: u64, to: (i32, i32)) -> Result<Option<Vec<(u64, Rect)>>, LayoutError> {
        let at = self.tiles.iter().position(|tile| tile.id == id);
        let change = at.and_then(|at| TreeLayout.drop_at(&self.input(), at, to));
        let Some((order, memory)) = change.and_then(|change| change.order.zip(change.memory))
        else {
            return Ok(None);
        };
        self.memory = memory.clone();
        let rects = self.show(&order)?;
        assert_eq!(self.memory, memory, "nothing to repair");
        Ok(Some(order.into_iter().zip(rects).collect()))
    }
}

impl Desk {
    /// The command `text` with window `id` focused.
    fn tell(&mut self, id: u64, text: &str) -> Result<(), LayoutError> {
        let mut input = self.input();
        input.focused = self.tiles.iter().position(|tile| tile.id == id);
        let change = TreeLayout.message(&input, text)?;
        if let Some((order, memory)) = change.and_then(|change| change.order.zip(change.memory)) {
            self.memory = memory.clone();
            self.show(&order)?;
            assert_eq!(self.memory, memory, "nothing to repair");
        }
        Ok(())
    }

    fn now(&mut self) -> Result<Vec<(u64, Rect)>, LayoutError> {
        let rects = self.arrange()?;
        Ok(self.tiles.iter().map(|tile| tile.id).zip(rects).collect())
    }
}

const RIGHT: Edges = Edges {
    left: false,
    right: true,
    top: false,
    bottom: false,
};

#[test]
fn from_nothing_it_looks_like_dwindle() -> TestResult {
    let params = Params::default();
    assert_ne!(TREE, DWINDLE);
    for count in 0..=5 {
        let tree = place(&TreeLayout, count, &params, None)?;
        let dwindle = place(&Spiral { winding: false }, count, &params, None)?;
        assert_eq!(tree.rects, dwindle.rects, "{count}");
    }
    Ok(())
}

#[test]
fn a_new_window_halves_the_one_before_it_and_moves_no_other() -> TestResult {
    let mut desk = Desk::new();
    desk.show(&[1, 2])?;
    // Beside the first, a tall tile: below it.
    let rects = desk.show(&[1, 3, 2])?;
    assert_eq!(
        rects,
        [
            rect(0, 0, 500, 300),
            rect(0, 300, 500, 300),
            rect(500, 0, 500, 600)
        ]
    );
    // The new one comes first: it takes the first half.
    let rects = desk.show(&[4, 1, 3, 2])?;
    assert_eq!(
        rects.get(..2),
        Some([rect(0, 0, 250, 300), rect(250, 0, 250, 300)].as_slice())
    );
    Ok(())
}

#[test]
fn what_is_beside_a_closed_window_takes_its_room() -> TestResult {
    let mut desk = Desk::new();
    desk.show(&[1, 2])?;
    desk.show(&[1, 3, 2])?;
    assert_eq!(
        desk.show(&[3, 2])?,
        [rect(0, 0, 500, 600), rect(500, 0, 500, 600)]
    );
    assert_eq!(desk.show(&[3])?, [AREA]);
    assert_eq!(desk.show(&[])?, []);
    assert_eq!(desk.memory, Memory::default());
    Ok(())
}

#[test]
fn swapping_and_changing_tabs_keep_the_shape() -> TestResult {
    let mut desk = Desk::new();
    desk.show(&[1, 2])?;
    let shape = desk.show(&[1, 3, 2])?;
    assert_eq!(desk.show(&[2, 3, 1])?, shape, "two traded places");
    assert_eq!(desk.show(&[2, 9, 1])?, shape, "another tab of the second");
    assert_eq!(desk.show(&[8, 9, 7])?, shape, "two at once");
    Ok(())
}

#[test]
fn a_border_follows_the_drag_and_comes_back() -> TestResult {
    let mut desk = Desk::new();
    desk.show(&[1, 2])?;
    desk.show(&[1, 2, 3])?;
    let before = desk.memory.clone();
    assert!(desk.pull(0, RIGHT, (100, 0)));
    let widths: Vec<u32> = desk.arrange()?.iter().map(|rect| rect.width).collect();
    assert_eq!(widths, [600, 400, 400]);
    assert!(desk.pull(0, RIGHT, (-100, 0)));
    assert_eq!(desk.memory, before);
    // At the edge of the screen it is the other border, and it goes the way it is pulled.
    assert!(desk.pull(1, RIGHT, (-50, 0)));
    assert_eq!(desk.arrange()?.first().map(|rect| rect.width), Some(450));
    // Never to nothing.
    assert!(desk.pull(0, RIGHT, (-5000, 0)));
    assert_eq!(desk.arrange()?.first().map(|rect| rect.width), Some(100));
    // Up and down only where something is above or below.
    let down = Edges {
        bottom: true,
        ..Edges::default()
    };
    assert!(!desk.pull(0, down, (0, 40)));
    assert!(desk.pull(1, down, (0, 40)));
    assert_eq!(desk.arrange()?.get(1).map(|rect| rect.height), Some(340));
    Ok(())
}

#[test]
fn commands_even_it_out_and_move_the_main_border() -> TestResult {
    let mut desk = Desk::new();
    desk.params.master_share = 0.6;
    desk.show(&[1, 2, 3])?;
    let say = |desk: &mut Desk, text: &str| -> Result<bool, LayoutError> {
        let change = TreeLayout.message(&desk.input(), text)?;
        let memory = change.and_then(|change| change.memory);
        Ok(memory.map(|memory| desk.memory = memory).is_some())
    };
    assert!(say(&mut desk, "main +0.1")?);
    assert_eq!(desk.arrange()?.first().map(|rect| rect.width), Some(700));
    assert!(say(&mut desk, "even")?);
    assert_eq!(desk.arrange()?.first().map(|rect| rect.width), Some(500));
    assert!(!say(&mut desk, "even")?, "it is");
    for text in ["", "main", "main wide", "main NaN", "sideways"] {
        assert!(say(&mut desk, text).is_err(), "{text}");
    }
    Ok(())
}

#[test]
fn a_cut_moves_for_a_large_window_and_back() -> TestResult {
    let mut desk = Desk::new();
    let even = desk.show(&[1, 2])?;
    if let Some(tile) = desk.tiles.last_mut() {
        tile.min = (700, 0);
    }
    assert_eq!(desk.arrange()?.first().map(|rect| rect.width), Some(300));
    assert_eq!(desk.show(&[1, 2])?, even);
    // Both too large: by what each needs.
    for (tile, least) in desk.tiles.iter_mut().zip([900, 300]) {
        tile.min = (least, 0);
    }
    assert_eq!(desk.arrange()?.first().map(|rect| rect.width), Some(750));
    Ok(())
}

#[test]
fn memory_that_makes_no_sense_counts_as_none() -> TestResult {
    let window = Value::Window;
    let text = |text: &str| Value::Text(text.to_owned());
    let fresh = Desk::new().show(&[1, 2, 3])?;
    for list in [
        vec![],
        vec![text(COLUMNS)],
        vec![window(1), window(2)],
        vec![text(COLUMNS), Value::Number(0.5), window(1)],
        vec![text("heaps"), Value::Number(0.5), window(1), window(2)],
        vec![text(ROWS), Value::Number(f64::NAN), window(1), window(2)],
        vec![text(ROWS), Value::Number(0.3), window(1), window(1)],
        vec![Value::Number(0.3), window(1)],
        vec![text(ROWS), window(1), window(2)],
    ] {
        let mut desk = Desk::new();
        let label = format!("{list:?}");
        desk.memory.0.insert(KEY.to_owned(), Value::List(list));
        assert_eq!(desk.show(&[1, 2, 3])?, fresh, "{label}");
    }
    // A share out of its limits is brought inside them.
    let mut desk = Desk::new();
    let list = vec![text(COLUMNS), Value::Number(7.0), window(1), window(2)];
    desk.memory.0.insert(KEY.to_owned(), Value::List(list));
    assert_eq!(
        desk.show(&[1, 2])?.first().map(|rect| rect.width),
        Some(900)
    );
    Ok(())
}

/// Numbers that look random and are the same each time.
struct Dice(u64);

impl Dice {
    fn below(&mut self, limit: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        usize::try_from(self.0 >> 33).unwrap_or(0) % limit.max(1)
    }
}

#[test]
fn whatever_happens_the_leaves_are_the_tiling_order_without_holes() -> TestResult {
    let mut dice = Dice(7);
    for (area, most) in [(rect(-7, 28, 1920, 1052), 40), (rect(0, 0, 333, 251), 12)] {
        let mut desk = Desk::new();
        desk.area = area;
        let mut ids: Vec<u64> = Vec::new();
        let mut next = 1;
        for step in 0..3000 {
            let at = dice.below(ids.len().saturating_add(1));
            match dice.below(6) {
                0..=2 if ids.len() < most => {
                    ids.insert(at, next);
                    next += 1;
                }
                0..=3 if at < ids.len() => {
                    ids.remove(at);
                }
                4 if at < ids.len() => {
                    let other = dice.below(ids.len());
                    ids.swap(at, other);
                }
                _ if at < ids.len() => {
                    let by = i32::try_from(dice.below(400)).unwrap_or(0) - 200;
                    desk.pull(at, RIGHT, (by, 0));
                }
                _ => {}
            }
            let rects = desk.show(&ids)?;
            let label = format!("step {step}: {ids:?} {rects:?}");
            let mut leaves = Vec::new();
            if let Some(root) = Tree::remembered(&desk.memory).root {
                root.leaves(&mut leaves);
            }
            assert_eq!(leaves, ids, "{label}");
            assert!(
                rects.iter().all(|rect| rect.width > 0 && rect.height > 0),
                "{label}"
            );
            // No overlap and no hole: as many pixels as the area, and none twice.
            let pixels = |rect: &Rect| u64::from(rect.width) * u64::from(rect.height);
            if !rects.is_empty() && rects.iter().all(|rect| rect.width > 1 && rect.height > 1) {
                assert_eq!(
                    rects.iter().map(pixels).sum::<u64>(),
                    pixels(&area),
                    "{label}"
                );
                for (index, one) in rects.iter().enumerate() {
                    for other in rects.iter().skip(index + 1) {
                        assert_eq!(crate::geometry::clipped(*one, *other), None, "{label}");
                    }
                }
            }
        }
    }
    Ok(())
}

/// Three windows: 1 on the left, 2 above 3 on the right.
fn three() -> Result<Desk, LayoutError> {
    let mut desk = Desk::new();
    desk.show(&[1, 2, 3])?;
    Ok(desk)
}

#[test]
fn a_dragged_window_takes_the_side_it_is_let_go_of_at() -> TestResult {
    let left = rect(0, 0, 500, 600);
    let whole_right = rect(500, 0, 500, 600);
    // 3 goes, so 2 has all of the right; then 3 takes a side of 1.
    for (to, one, three_at) in [
        ((60, 300), rect(250, 0, 250, 600), rect(0, 0, 250, 600)),
        ((440, 300), rect(0, 0, 250, 600), rect(250, 0, 250, 600)),
        ((250, 60), rect(0, 300, 500, 300), rect(0, 0, 500, 300)),
        ((250, 540), rect(0, 0, 500, 300), rect(0, 300, 500, 300)),
    ] {
        let now = three()?.drop(3, to)?.ok_or("nothing")?;
        for expected in [(1, one), (2, whole_right), (3, three_at)] {
            assert!(now.contains(&expected), "{to:?}: {now:?}");
        }
    }
    // The middle: they trade places, and the shape stays.
    let now = three()?.drop(3, (250, 300))?.ok_or("nothing")?;
    let places = [
        (3, left),
        (2, rect(500, 0, 500, 300)),
        (1, rect(500, 300, 500, 300)),
    ];
    assert_eq!(now, places);
    Ok(())
}

#[test]
fn at_the_edge_of_the_area_it_goes_beside_everything() -> TestResult {
    for (id, to, place) in [
        (3, (5, 300), rect(0, 0, 500, 600)),
        (3, (250, 595), rect(0, 300, 1000, 300)),
        (1, (995, 100), rect(500, 0, 500, 600)),
        (1, (750, 5), rect(0, 0, 1000, 300)),
    ] {
        let now = three()?.drop(id, to)?.ok_or("nothing")?;
        assert!(now.contains(&(id, place)), "{to:?}: {now:?}");
        let covered: u64 = now
            .iter()
            .map(|(_, at)| u64::from(at.width) * u64::from(at.height))
            .sum();
        assert_eq!(covered, 600_000, "{to:?}");
    }
    Ok(())
}

#[test]
fn a_turn_goes_round_by_quarters_and_each_part_keeps_its_share() -> TestResult {
    let mut desk = three()?;
    assert!(desk.pull(0, RIGHT, (100, 0)));
    let start = desk.now()?;
    let mut seen = Vec::new();
    for _ in 0..4 {
        desk.tell(1, "turn")?;
        let now = desk.now()?;
        seen.push(now.iter().find(|(id, _)| *id == 1).map(|(_, at)| *at));
    }
    let quarters = [
        rect(0, 0, 1000, 360),
        rect(400, 0, 600, 600),
        rect(0, 240, 1000, 360),
        rect(0, 0, 600, 600),
    ];
    assert_eq!(seen, quarters.map(Some));
    assert_eq!(desk.now()?, start);
    // Only the two that belong together turn.
    desk.tell(3, "turn")?;
    assert!(desk.now()?.contains(&(1, rect(0, 0, 600, 600))));
    Ok(())
}

#[test]
fn the_next_window_opens_on_the_chosen_side_and_only_that_one() -> TestResult {
    for (side, order, place) in [
        ("left", [1, 9, 2, 3], rect(500, 0, 250, 300)),
        ("right", [1, 2, 9, 3], rect(750, 0, 250, 300)),
        ("up", [1, 9, 2, 3], rect(500, 0, 500, 150)),
        ("down", [1, 2, 9, 3], rect(500, 150, 500, 150)),
    ] {
        let mut desk = three()?;
        desk.tell(2, &format!("side {side}"))?;
        let before = TreeLayout.next_before(&desk.memory);
        assert_eq!(before, Some(matches!(side, "left" | "up")));
        desk.show(&order)?;
        let now = desk.now()?;
        assert!(now.contains(&(9, place)), "{side}: {now:?}");
        assert_eq!(TreeLayout.next_before(&desk.memory), None, "used up");
    }
    let mut desk = three()?;
    desk.tell(2, "side up")?;
    desk.tell(2, "side up")?;
    assert_eq!(TreeLayout.next_before(&desk.memory), None, "taken back");
    assert!(desk.tell(2, "side there").is_err());
    Ok(())
}

#[test]
fn on_its_own_tile_or_outside_it_stays() -> TestResult {
    for to in [
        (750, 450),
        (505, 310),
        (995, 450),
        (-1, 300),
        (250, 600),
        (1000, 10),
    ] {
        assert_eq!(three()?.drop(3, to)?, None, "{to:?}");
    }
    let mut alone = Desk::new();
    alone.show(&[1])?;
    assert_eq!(alone.drop(1, (5, 5))?, None);
    Ok(())
}
