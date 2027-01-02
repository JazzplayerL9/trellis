use super::*;
use crate::types::Params;

const AREA: Rect = Rect {
    x: 10,
    y: 20,
    width: 1000,
    height: 400,
};

/// A desk that remembers, as a host does.
struct Desk {
    layout: Zones,
    ids: Vec<u64>,
    memory: Memory,
}

impl Desk {
    fn new(layout: Zones, ids: &[u64]) -> Self {
        Self {
            layout,
            ids: ids.to_vec(),
            memory: Memory::default(),
        }
    }

    fn with<T>(&self, focused: u64, ask: impl FnOnce(&Input<'_>) -> T) -> T {
        let tiles: Vec<Tile> = self.ids.iter().copied().map(Tile::new).collect();
        ask(&Input {
            area: AREA,
            output: AREA,
            tiles: &tiles,
            focused: self.ids.iter().position(|id| *id == focused),
            params: &Params::default(),
            memory: &self.memory,
        })
    }

    /// `x`, `y`, `width` and `height` of each window, in tiling order.
    fn now(&mut self) -> Result<Vec<(i32, i32, u32, u32)>, LayoutError> {
        let placed = self.with(0, |input| self.layout.arrange(input))?;
        self.memory = placed.memory.unwrap_or_else(|| self.memory.clone());
        let plain = |rect: Rect| (rect.x - 10, rect.y - 20, rect.width, rect.height);
        Ok(placed.rects.into_iter().map(plain).collect())
    }

    fn take(&mut self, change: Option<Change>) -> bool {
        let Some(change) = change else {
            return false;
        };
        self.ids = change.order.unwrap_or_default();
        self.memory = change.memory.unwrap_or_default();
        true
    }

    fn drop_at(&mut self, id: u64, to: (i32, i32)) -> bool {
        let at = self.ids.iter().position(|own| *own == id).unwrap_or(99);
        let change = self.with(0, |input| self.layout.drop_at(input, at, to));
        self.take(change)
    }

    fn tell(&mut self, id: u64, text: &str) -> Result<bool, LayoutError> {
        let change = self.with(id, |input| self.layout.message(input, text))?;
        Ok(self.take(change))
    }
}

const LEFT: (i32, i32, u32, u32) = (0, 0, 250, 400);
const MIDDLE: (i32, i32, u32, u32) = (250, 0, 500, 400);
const RIGHT: (i32, i32, u32, u32) = (750, 0, 250, 400);

#[test]
fn windows_take_empty_zones_and_keep_them() -> Result<(), LayoutError> {
    let mut desk = Desk::new(Zones::default(), &[1]);
    assert_eq!(desk.now()?, [LEFT], "the others stay free");
    desk.ids = vec![1, 2, 3];
    assert_eq!(desk.now()?, [LEFT, MIDDLE, RIGHT]);
    desk.ids = vec![1, 3];
    assert_eq!(desk.now()?, [LEFT, RIGHT], "nothing moves up");
    // It opens behind the last and takes the free one. That is no trade.
    desk.ids = vec![1, 3, 4];
    for _ in 0..2 {
        assert_eq!(desk.now()?, [LEFT, RIGHT, MIDDLE]);
    }
    desk.ids = vec![4, 3, 1];
    assert_eq!(desk.now()?, [LEFT, RIGHT, MIDDLE], "4 and 1 traded");
    // Another tab of a group is seen.
    desk.ids = vec![4, 7, 1];
    assert_eq!(desk.now()?, [LEFT, RIGHT, MIDDLE]);
    Ok(())
}

#[test]
fn with_no_zone_left_windows_share_one() -> Result<(), LayoutError> {
    let mut desk = Desk::new(Zones::default(), &[1, 2, 3]);
    desk.now()?;
    // Opened from 2.
    desk.ids = vec![1, 2, 4, 3];
    let halves = [(250, 0, 250, 400), (500, 0, 250, 400)];
    assert_eq!(desk.now()?, [LEFT, halves[0], halves[1], RIGHT]);
    desk.ids = vec![1, 4, 3];
    assert_eq!(desk.now()?, [LEFT, MIDDLE, RIGHT]);
    // In a tall one they are below each other.
    desk.ids = vec![1, 4, 3, 5];
    assert_eq!(
        desk.now()?.get(2..),
        Some(&[(750, 0, 250, 200), (750, 200, 250, 200)][..])
    );
    Ok(())
}

#[test]
fn a_window_lands_in_the_zone_it_is_let_go_of_in() -> Result<(), LayoutError> {
    let mut desk = Desk::new(Zones::default(), &[1]);
    desk.now()?;
    assert!(desk.drop_at(1, (900, 100)), "an empty one");
    assert_eq!(desk.now()?, [RIGHT]);
    assert!(!desk.drop_at(1, (900, 100)), "its own");
    assert!(!desk.drop_at(1, (5, 100)), "nowhere");
    desk.ids = vec![1, 2, 3];
    assert_eq!(desk.now()?, [RIGHT, LEFT, MIDDLE]);
    // The middle of a window: they trade.
    assert!(desk.drop_at(2, (510, 220)));
    assert_eq!(desk.now()?, [RIGHT, MIDDLE, LEFT]);
    // Near its left edge: it shares the zone, in front of it.
    assert!(desk.drop_at(3, (270, 220)));
    assert_eq!(desk.now()?, [RIGHT, (500, 0, 250, 400), (250, 0, 250, 400)]);
    assert!(desk.drop_at(3, (750, 220)), "behind it, in the same zone");
    assert_eq!(desk.now()?, [RIGHT, (250, 0, 250, 400), (500, 0, 250, 400)]);
    Ok(())
}

#[test]
fn a_key_takes_a_window_to_an_empty_zone_only() -> Result<(), LayoutError> {
    let mut desk = Desk::new(Zones::default(), &[1, 2]);
    desk.now()?;
    assert!(!desk.tell(1, "move right")?, "the host trades the two");
    assert!(!desk.tell(2, "move up")?, "there is none");
    assert!(desk.tell(2, "move right")?);
    assert_eq!(desk.now()?, [LEFT, RIGHT]);
    assert!(desk.tell(1, "move right")?);
    assert_eq!(desk.now()?, [MIDDLE, RIGHT]);
    assert!(desk.tell(1, "turn").is_err());
    Ok(())
}

#[test]
fn a_smaller_set_loses_no_window() -> Result<(), Box<dyn std::error::Error>> {
    let half = |x| Zone {
        x,
        y: 0.0,
        w: 50.0,
        h: 100.0,
    };
    let id = LayoutId::literal("halves");
    let mut desk = Desk::new(Zones::default(), &[1, 2, 3]);
    desk.now()?;
    desk.layout = Zones::new(id, "Halves", vec![half(0.0), half(50.0)])?;
    assert_eq!(
        desk.now()?,
        [(0, 0, 500, 400), (500, 0, 250, 400), (750, 0, 250, 400)]
    );
    assert!(!desk.layout.info().needs_focus);
    let over = Zones::new(id, "Over", vec![half(0.0), half(25.0)])?;
    assert!(over.info().needs_focus, "the one in use is on top");
    for wrong in [
        vec![],
        vec![half(60.0)],
        vec![half(f32::NAN)],
        vec![half(0.0); MAX_ZONES + 1],
    ] {
        assert!(Zones::new(id, "Wrong", wrong).is_err());
    }
    Ok(())
}

#[test]
fn a_memory_that_makes_no_sense_loses_no_window() -> Result<(), LayoutError> {
    let list = |ids: &[u64]| Value::List(ids.iter().copied().map(Value::Window).collect());
    let mut desk = Desk::new(Zones::default(), &[1, 2, 3]);
    let zones = Value::List(vec![list(&[1, 1, 2]), Value::Bool(true), list(&[2, 9])]);
    desk.memory = Memory(
        [
            ("zones".to_owned(), zones),
            ("order".to_owned(), list(&[8, 1])),
        ]
        .into(),
    );
    assert_eq!(desk.now()?.len(), 3);
    assert_eq!(desk.now()?.last(), Some(&RIGHT), "3 stands where 9 was");
    Ok(())
}
