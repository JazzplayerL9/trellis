//! Tiling layouts as pure functions: windows and an area go in, rectangles come out.
//!
//! # What this crate owns
//! - The [`Layout`] trait: what a layout is asked and what it may answer ([`Input`],
//!   [`Placement`], [`Change`]).
//! - The [`Registry`]: the layouts a window manager offers, by [`LayoutId`], in the order a
//!   "next layout" key walks through them ([`Registry::step`]).
//! - The host's rules, in [`host`]: the gap rule ([`Gaps`]), and [`Registry::arrange`], which
//!   never trusts an answer and falls back to `tile`.
//! - The built-in [`layouts`], each a rule written down in its module.
//! - The arithmetic they share, in [`geometry`]: cutting rectangles without holes.
//!
//! # What it does not own
//! No display server, no windows, no focus, no clock, no settings file and no state between two
//! calls: only numbers go in and come out. Which windows are tiled, where the work area is and
//! what the user chose is the window manager's business (in Trellis: `trellis-comp`). Drawing a
//! layout's picture is the business of whoever has a canvas. The only dependency is
//! `trellis-proto`, for its [`Rect`](trellis_proto::Rect) and [`LayoutId`].
//!
//! # Using it alone
//! Any window manager, a test or a script host can use the crate without the rest of Trellis.
//! `cargo run -p trellis-layout --example arrange -- tile 4` draws a layout as text.
//!
//! ```
//! use trellis_layout::{Gaps, Memory, Params, Registry, Request, Tile};
//! use trellis_proto::{LayoutId, Rect};
//!
//! let screen = Rect { x: 0, y: 0, width: 1920, height: 1080 };
//! let windows = [Tile::new(1), Tile::new(2), Tile::new(3)];
//! let arranged = Registry::builtin().arrange(
//!     LayoutId::TILE,
//!     &Request {
//!         work_area: screen,
//!         output: screen,
//!         tiles: &windows,
//!         focused: Some(0),
//!         params: &Params::default(),
//!         memory: &Memory::default(),
//!         gaps: Gaps { inner: 8, outer: 10 },
//!     },
//! );
//! assert_eq!(arranged.problem, None);
//! // The master: 10 px from the screen's edge, 8 px from the two windows beside it.
//! assert_eq!(arranged.rects[0], Rect { x: 10, y: 10, width: 1041, height: 1060 });
//! assert_eq!(arranged.rects[1].x, 10 + 1041 + 8);
//! ```
//!
//! # Adding a layout
//! Implement [`Layout`] and [`Registry::register`] it. Tile the [`Input::area`] without gaps,
//! with the helpers of [`geometry`], and return one rectangle per window. What the layout has
//! to remember goes out and comes back as [`Memory`]; a layout keeps no state of its own, so
//! one instance serves every workspace.
//!
//! # Not built yet
//! The trait already has the room for them, so they can come without breaking layouts: a
//! weight per window set by the user (the layouts read [`Tile::weight`], the host passes `1.0`),
//! least and greatest sizes ([`Tile::min`], [`Tile::max`] are not read), layouts that answer to
//! drags and commands ([`Layout::resize`], [`Layout::message`]), layouts with memory, and
//! layouts written as scripts.
//!
//! # Research (Rules #0 and #5; see `ATTRIBUTION.md`)
//! The rules were written down on 2026-12-30 from how these desktops behave. Awesome, niri and
//! `KWin` are GPL: only behaviour was taken, as rules in our own words, and none of their source
//! was opened while this crate was written.
//! - **Awesome** (GPL-2, behaviour only): a layout is a function from windows and an area to
//!   rectangles; the host adds the gaps afterwards; a failed layout changes nothing.
//! - **Hyprland** (BSD-3): a registered layout gets helpers to cut rectangles, a bad answer
//!   falls back to a built-in layout, and layouts take messages. No code was copied.
//! - **`dwm` / `dwl`** (MIT / GPL-3, behaviour only): master and stack, `monocle`, the symbols
//!   `[]=`, `[M]` and `><>`.
//! - **sway** (MIT) was read for comparison; nothing of it is used here.

pub mod geometry;
pub mod host;
pub mod layouts;
mod registry;
mod types;

pub use geometry::Axis;
pub use host::{Arranged, Gaps, Request};
pub use registry::{Layout, Registry};
pub use trellis_proto::LayoutId;
pub use types::{
    Change, Edges, Fill, Info, Input, LayoutError, MasterAt, Memory, Params, Placement, Tile, Value,
};
