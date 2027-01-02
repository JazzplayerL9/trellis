//! What goes into a layout and what comes out of it.
//!
//! Everything here is a copy: a layout cannot reach the window manager, only read an [`Input`]
//! and answer with a [`Placement`] or, for a drag or a command, a [`Change`] it would like.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use trellis_proto::{LayoutId, Rect};

use crate::geometry::Axis;

/// One tiled window, as a layout sees it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Tile {
    /// The window manager's id of the window. A layout only hands it back in a [`Change`].
    pub id: u64,
    /// Least width and height the window can take, `0` for none, with the gap around it where
    /// the layout has gaps. A layout gives it that much if it can, as the built-in ones do.
    pub min: (u32, u32),
    /// Greatest width and height the window can use, `0` for none, with the gap like [`Self::min`]
    /// and never below it. A layout may give the rest to others; what it gives all the same stays
    /// free around the window.
    pub max: (u32, u32),
    /// Its share among the windows it shares a column or a row with; `1.0` is an equal share.
    /// What is not a positive number counts as `1.0`.
    pub weight: f32,
}

impl Tile {
    /// A window without size limits and with an equal share.
    #[must_use]
    pub const fn new(id: u64) -> Self {
        Self {
            id,
            min: (0, 0),
            max: (0, 0),
            weight: 1.0,
        }
    }

    /// The same with x and y exchanged, for a layout that arranges a transposed area.
    #[must_use]
    pub const fn transposed(self) -> Self {
        Self {
            min: (self.min.1, self.min.0),
            max: (self.max.1, self.max.0),
            ..self
        }
    }
}

/// What a layout does with room it does not need.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum Fill {
    /// The windows that are there take all of the area.
    #[default]
    Expand,
    /// Master windows keep their usual size although nothing is beside them, in the middle.
    Keep,
}

/// A value of a layout's own option or memory.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Value {
    /// Yes or no.
    Bool(bool),
    /// A whole number.
    Int(i64),
    /// A number with a fraction.
    Number(f64),
    /// Text.
    Text(String),
    /// A window, by [`Tile::id`]. Of its own kind so that a host can find the windows in a
    /// memory it does not understand: to forget what is about none that is left.
    Window(u64),
    /// Values in order.
    List(Vec<Self>),
    /// Values by name.
    Map(BTreeMap<String, Self>),
}

impl Value {
    /// Roughly how many bytes this value takes when it is written down; see
    /// [`Memory::MAX_BYTES`].
    #[must_use]
    pub fn weight(&self) -> usize {
        match self {
            Self::Bool(_) => 1,
            Self::Int(_) | Self::Number(_) | Self::Window(_) => 8,
            Self::Text(text) => text.len().saturating_add(2),
            Self::List(items) => items
                .iter()
                .fold(2_usize, |sum, item| sum.saturating_add(item.weight())),
            Self::Map(entries) => entries.iter().fold(2_usize, |sum, (key, value)| {
                sum.saturating_add(key.len())
                    .saturating_add(2)
                    .saturating_add(value.weight())
            }),
        }
    }

    /// This with other ids for its windows; `None` if a number in it is infinite or none at all,
    /// which a file could not hold.
    fn renamed(&self, name: &dyn Fn(u64) -> u64) -> Option<Self> {
        Some(match self {
            Self::Window(id) => Self::Window(name(*id)),
            Self::Number(number) if !number.is_finite() => return None,
            Self::List(items) => Self::List(
                items
                    .iter()
                    .map(|item| item.renamed(name))
                    .collect::<Option<_>>()?,
            ),
            Self::Map(entries) => {
                let entries = entries.iter();
                let entry =
                    |(key, value): (&String, &Self)| Some((key.clone(), value.renamed(name)?));
                Self::Map(entries.map(entry).collect::<Option<_>>()?)
            }
            Self::Bool(_) | Self::Int(_) | Self::Number(_) | Self::Text(_) => self.clone(),
        })
    }

    /// The text, if this is one.
    #[must_use]
    pub fn as_text(&self) -> Option<&str> {
        match self {
            Self::Text(text) => Some(text),
            _ => None,
        }
    }

    /// The whole number, if this is one.
    #[must_use]
    pub const fn as_int(&self) -> Option<i64> {
        match self {
            Self::Int(number) => Some(*number),
            _ => None,
        }
    }
}

/// What a layout remembers between two calls, for one output, set of tags and layout: a split
/// tree, a scroll position.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Memory(pub BTreeMap<String, Value>);

impl Memory {
    /// The most a host keeps ([`Self::weight`]): 16 KiB. A layout that answers with more keeps
    /// its old memory.
    pub const MAX_BYTES: usize = 16 * 1024;

    /// Roughly how many bytes the memory takes when it is written down.
    #[must_use]
    pub fn weight(&self) -> usize {
        self.0.iter().fold(2_usize, |sum, (key, value)| {
            sum.saturating_add(key.len())
                .saturating_add(2)
                .saturating_add(value.weight())
        })
    }

    /// Whether a window that `is_there` is in it.
    #[must_use]
    pub fn is_about(&self, is_there: impl Fn(u64) -> bool) -> bool {
        let mut left: Vec<&Value> = self.0.values().collect();
        while let Some(value) = left.pop() {
            match value {
                Value::Window(id) if is_there(*id) => return true,
                Value::List(items) => left.extend(items),
                Value::Map(entries) => left.extend(entries.values()),
                _ => {}
            }
        }
        false
    }

    /// The same about windows with other ids: what `name` makes of each. So a host can keep it in
    /// a file and find the windows again that come back with new ids. `None` if it holds a number
    /// that is none, which a file cannot.
    #[must_use]
    pub fn renamed(&self, name: impl Fn(u64) -> u64) -> Option<Self> {
        let entries = self.0.iter();
        let entry = |(key, value): (&String, &Value)| Some((key.clone(), value.renamed(&name)?));
        entries.map(entry).collect::<Option<_>>().map(Self)
    }

    /// Whether a host keeps it: at most [`Self::MAX_BYTES`].
    #[must_use]
    pub fn fits(&self) -> bool {
        self.weight() <= Self::MAX_BYTES
    }
}

/// The parameters of one workspace (an output and the tags it shows).
#[derive(Debug, Clone, PartialEq)]
pub struct Params {
    /// Share of the area the master windows take, `0.1..=0.9`.
    pub master_share: f32,
    /// How many windows are masters, `0..=16`.
    pub master_count: u8,
    /// How many columns the other windows are spread over, `1..=8`.
    pub column_count: u8,
    /// What to do with room that is not needed.
    pub fill: Fill,
    /// The layout's own options, for example `long = "row"` for the corner layouts.
    pub options: BTreeMap<String, Value>,
}

impl Params {
    /// Least and greatest [`Self::master_share`].
    pub const SHARE_RANGE: (f32, f32) = (0.1, 0.9);
    /// Greatest [`Self::master_count`].
    pub const MAX_MASTERS: u8 = 16;
    /// Greatest [`Self::column_count`].
    pub const MAX_COLUMNS: u8 = 8;

    /// The same parameters inside their limits; a share that is not a number becomes the default.
    #[must_use]
    pub fn sanitized(&self) -> Self {
        let share = if self.master_share.is_finite() {
            self.master_share
        } else {
            Self::default().master_share
        };
        Self {
            master_share: share.clamp(Self::SHARE_RANGE.0, Self::SHARE_RANGE.1),
            master_count: self.master_count.min(Self::MAX_MASTERS),
            column_count: self.column_count.clamp(1, Self::MAX_COLUMNS),
            fill: self.fill,
            options: self.options.clone(),
        }
    }

    /// The text of option `key`, if it is set and a text.
    #[must_use]
    pub fn option_text(&self, key: &str) -> Option<&str> {
        self.options.get(key).and_then(Value::as_text)
    }

    /// The whole number of option `key`, if it is set and one.
    #[must_use]
    pub fn option_int(&self, key: &str) -> Option<i64> {
        self.options.get(key).and_then(Value::as_int)
    }
}

impl Default for Params {
    /// One master with 55 % of the area, one column for the others, all room used.
    fn default() -> Self {
        Self {
            master_share: 0.55,
            master_count: 1,
            column_count: 1,
            fill: Fill::Expand,
            options: BTreeMap::new(),
        }
    }
}

/// Everything a layout may know when it arranges.
#[derive(Debug, Clone, Copy)]
pub struct Input<'a> {
    /// The area to tile, without gaps: the host adds those afterwards
    /// ([`crate::Gaps`]). Never empty when it comes from [`crate::Registry::arrange`].
    pub area: Rect,
    /// The whole output, bar included.
    pub output: Rect,
    /// The tiled windows on screen, in tiling order.
    pub tiles: &'a [Tile],
    /// Index into `tiles` of the window with the keyboard, if it is one of them.
    pub focused: Option<usize>,
    /// The parameters of this workspace, inside their limits.
    pub params: &'a Params,
    /// What this layout remembered last time, for this workspace.
    pub memory: &'a Memory,
}

/// A layout's answer.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Placement {
    /// One rectangle per tile, in the same order, inside [`Input::area`] (or
    /// [`Input::output`] for a layout without gaps). Empty only from a layout that places
    /// nothing ([`Info::floating`]).
    pub rects: Vec<Rect>,
    /// Index of the tile drawn above the others, for layouts whose windows overlap.
    pub top: Option<usize>,
    /// New memory, if it changed.
    pub memory: Option<Memory>,
}

/// The edges of a tile that a drag moves.
#[allow(
    clippy::struct_excessive_bools,
    reason = "each is a separate fact about a layout or an edge, not a state"
)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct Edges {
    /// The left edge moves.
    pub left: bool,
    /// The right edge moves.
    pub right: bool,
    /// The top edge moves.
    pub top: bool,
    /// The bottom edge moves.
    pub bottom: bool,
}

/// What a drag, a key or a message asks to change. The host applies what it accepts and
/// arranges again. Reserved: the built-in layouts ask for nothing yet.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Change {
    /// A new [`Params::master_share`].
    pub master_share: Option<f32>,
    /// New weights, by window id.
    pub weights: Vec<(u64, f32)>,
    /// A new tiling order, as window ids.
    pub order: Option<Vec<u64>>,
    /// New memory.
    pub memory: Option<Memory>,
}

/// Where a layout has its master area, and so which way [`Params::master_share`] moves the border
/// between it and the others.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MasterAt {
    /// On the left: more moves the border right.
    Left,
    /// On the right.
    Right,
    /// At the top.
    Top,
    /// At the bottom.
    Bottom,
    /// In the middle, growing to both sides, once there are two others; before that on the left.
    Middle,
}

/// What a layout says about itself.
#[allow(
    clippy::struct_excessive_bools,
    reason = "each is a separate fact about a layout or an edge, not a state"
)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Info {
    /// What settings and requests call it.
    pub id: LayoutId,
    /// What a person reads in a menu: a short name, and after a colon what it does.
    pub name: String,
    /// A few ASCII characters for a bar that cannot draw a picture, like `dwm`'s `[]=`.
    pub symbol: String,
    /// The result depends on which window has the keyboard, so the host arranges again when
    /// that changes.
    pub needs_focus: bool,
    /// The layout uses [`Memory`].
    pub has_memory: bool,
    /// The layout places nothing: every window keeps its own rectangle.
    pub floating: bool,
    /// The host puts gaps around and between the rectangles. Without: the layout gets the work
    /// area as it is and its rectangles are used as they are.
    pub gaps: bool,
    /// Every window has the same rectangle, so one is seen at a time: nothing to swap or to
    /// resize between them.
    pub single: bool,
    /// The tile on top covers the whole output, bar included, like a fullscreen window.
    pub covers_output: bool,
    /// Where the master area is; `None` if [`Params::master_share`] means nothing here.
    pub master: Option<MasterAt>,
    /// The direction in which windows that lie in one row or column share it by
    /// [`Tile::weight`]; `None` if weights mean nothing here.
    pub shares: Option<Axis>,
}

impl Info {
    /// A layout with gaps whose result depends on nothing but the windows and the area.
    #[must_use]
    pub fn new(id: LayoutId, name: &str, symbol: &str) -> Self {
        Self {
            id,
            name: name.to_owned(),
            symbol: symbol.to_owned(),
            needs_focus: false,
            has_memory: false,
            floating: false,
            gaps: true,
            single: false,
            covers_output: false,
            master: None,
            shares: None,
        }
    }

    /// The same with [`Self::master`] set.
    #[must_use]
    pub const fn with_master(mut self, at: MasterAt) -> Self {
        self.master = Some(at);
        self
    }

    /// The same with [`Self::shares`] set.
    #[must_use]
    pub const fn with_shares(mut self, along: Axis) -> Self {
        self.shares = Some(along);
        self
    }

    /// [`Self::name`] without the explanation after its colon: `Fair` of `Fair: a grid, column
    /// after column`.
    #[must_use]
    pub fn short_name(&self) -> &str {
        self.name
            .split_once(':')
            .map_or(self.name.as_str(), |(short, _)| short)
            .trim()
    }

    /// The same with [`Self::needs_focus`] set.
    #[must_use]
    pub const fn with_focus(mut self) -> Self {
        self.needs_focus = true;
        self
    }

    /// The same with [`Self::has_memory`] set.
    #[must_use]
    pub const fn with_memory(mut self) -> Self {
        self.has_memory = true;
        self
    }

    /// The same with [`Self::single`] set.
    #[must_use]
    pub const fn with_single(mut self) -> Self {
        self.single = true;
        self
    }

    /// The same with [`Self::floating`] set.
    #[must_use]
    pub const fn with_floating(mut self) -> Self {
        self.floating = true;
        self
    }

    /// The same without gaps and with [`Self::covers_output`] set.
    #[must_use]
    pub const fn with_whole_output(mut self) -> Self {
        self.gaps = false;
        self.covers_output = true;
        self
    }
}

/// Why a layout has no usable answer.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LayoutError {
    /// A second layout was registered under an id that is taken.
    #[error("a layout named `{0}` is registered already")]
    DuplicateId(LayoutId),
    /// No layout has this id.
    #[error("there is no layout named `{0}`")]
    Unknown(LayoutId),
    /// The layout leaves a command to the window manager, which does what it does in most layouts.
    #[error("the layout leaves `{0}` to the window manager")]
    NotMine(String),
    /// The answer has another number of rectangles than there are windows.
    #[error("the layout answered with {got} rectangles for {expected} windows")]
    WrongCount {
        /// How many windows there are.
        expected: usize,
        /// How many rectangles came back.
        got: usize,
    },
    /// A rectangle has no width or no height.
    #[error("the rectangle of window {index} is empty")]
    EmptyRect {
        /// Index of the tile.
        index: usize,
    },
    /// A rectangle lies outside the output altogether.
    #[error("the rectangle of window {index} is not on the screen")]
    OffScreen {
        /// Index of the tile.
        index: usize,
    },
    /// The layout itself refused, in its own words (a script's error, a bad message).
    #[error("{0}")]
    Refused(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parameters_are_brought_inside_their_limits() {
        let wild = Params {
            master_share: f32::NAN,
            master_count: 200,
            column_count: 0,
            fill: Fill::Keep,
            options: BTreeMap::new(),
        };
        let clean = wild.sanitized();
        assert!((clean.master_share - 0.55).abs() < f32::EPSILON);
        assert_eq!(
            (clean.master_count, clean.column_count, clean.fill),
            (16, 1, Fill::Keep)
        );
        let edges = Params {
            master_share: 0.95,
            master_count: 0,
            column_count: 9,
            ..Params::default()
        }
        .sanitized();
        assert!((edges.master_share - 0.9).abs() < f32::EPSILON);
        assert_eq!((edges.master_count, edges.column_count), (0, 8));
        let low = Params {
            master_share: -4.0,
            ..Params::default()
        }
        .sanitized();
        assert!((low.master_share - 0.1).abs() < f32::EPSILON);
        assert_eq!(Params::default().sanitized(), Params::default());
    }

    #[test]
    fn options_are_read_by_kind() {
        let mut params = Params::default();
        params
            .options
            .insert("long".to_owned(), Value::Text("row".to_owned()));
        params
            .options
            .insert("min_others".to_owned(), Value::Int(3));
        assert_eq!(params.option_text("long"), Some("row"));
        assert_eq!(params.option_int("long"), None);
        assert_eq!(params.option_int("min_others"), Some(3));
        assert_eq!(params.option_text("min_others"), None);
        assert_eq!(params.option_text("absent"), None);
    }

    #[test]
    fn memory_is_weighed_so_a_host_can_refuse_too_much() {
        let mut memory = Memory::default();
        assert_eq!(memory.weight(), 2);
        assert!(memory.fits());
        memory.0.insert("on".to_owned(), Value::Bool(true));
        assert_eq!(memory.weight(), 2 + 2 + 2 + 1);
        memory.0.insert(
            "tree".to_owned(),
            Value::List(vec![Value::Int(1), Value::Number(0.5)]),
        );
        assert_eq!(memory.weight(), 7 + 4 + 2 + 2 + 16);
        let mut map = BTreeMap::new();
        map.insert("k".to_owned(), Value::Text("abc".to_owned()));
        assert_eq!(Value::Map(map).weight(), 2 + 1 + 2 + 5);
        memory
            .0
            .insert("big".to_owned(), Value::Text("x".repeat(Memory::MAX_BYTES)));
        assert!(!memory.fits());
    }

    #[test]
    fn a_host_finds_the_windows_in_any_memory() {
        let mut memory = Memory::default();
        assert!(!memory.is_about(|_| true));
        let inner = BTreeMap::from([("w".to_owned(), Value::Window(7))]);
        let list = Value::List(vec![Value::Int(3), Value::Map(inner)]);
        memory.0.insert("deep".to_owned(), list);
        assert!(memory.is_about(|id| id == 7));
        assert!(!memory.is_about(|id| id == 3), "a number is no window");
        let other = memory.renamed(|id| id + 1).unwrap_or_default();
        assert!(other.is_about(|id| id == 8) && !other.is_about(|id| id == 7));
        assert_eq!(other.renamed(|id| id - 1), Some(memory.clone()));
        memory.0.insert("bad".to_owned(), Value::Number(f64::NAN));
        assert_eq!(memory.renamed(|id| id), None);
    }

    #[test]
    fn info_starts_plain_and_each_trait_is_set_by_name() {
        let plain = Info::new(LayoutId::TILE, "Tile", "[]=");
        assert_eq!(
            (plain.name.as_str(), plain.symbol.as_str()),
            ("Tile", "[]=")
        );
        assert!(plain.gaps);
        assert!(
            !plain.needs_focus
                && !plain.has_memory
                && !plain.floating
                && !plain.single
                && !plain.covers_output
        );
        assert!(plain.clone().with_focus().needs_focus);
        assert!(plain.clone().with_single().single);
        assert!(plain.clone().with_floating().floating);
        let whole = plain.with_whole_output();
        assert!(whole.covers_output && !whole.gaps);
    }
}
