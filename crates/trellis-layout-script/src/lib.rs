//! Tiling layouts written as small scripts, for any window manager that uses `trellis-layout`.
//!
//! # What this crate owns
//! - [`ScriptLayout`]: one script as a [`trellis_layout::Layout`], with its limits.
//! - [`zone_file`]: a set of fixed zones as a file, for [`trellis_layout::layouts::zones`].
//! - [`folder`]: a folder of both, and noticing that it has changed.
//!
//! # What it does not own
//! No windows, no display server, and no decision about which folder: the window manager says
//! that. What a script answers is checked by [`trellis_layout::Registry::arrange`] like the
//! answer of any layout, and `tile` takes over if it is of no use.
//!
//! # A script
//! One file is one layout; `shelf.rhai` is the layout `shelf`. It has a function `arrange`, which
//! returns one rectangle for each window:
//!
//! ```
//! use trellis_layout::Registry;
//! use trellis_layout_script::ScriptLayout;
//! use trellis_proto::LayoutId;
//!
//! let script = "fn arrange(ctx) { ctx.area.columns(ctx.tiles) }";
//! let layout = ScriptLayout::new(LayoutId::literal("strips"), script)?;
//! let mut registry = Registry::builtin();
//! registry.register(std::sync::Arc::new(layout)).map_err(|error| error.to_string())?;
//! # Ok::<(), String>(())
//! ```
//!
//! | In `ctx` | |
//! |---|---|
//! | `area` | the rectangle to fill; gaps are added afterwards |
//! | `output` | the whole screen |
//! | `tiles` | the windows, in tiling order; each has `weight`, `min_w`, `min_h`, `focused` |
//! | `count` | how many there are |
//! | `focused` | the place in `tiles` of the window with the keyboard, or `-1` |
//! | `master_share`, `master_count`, `column_count` | what the user has set for the workspace |
//! | `fill` | `"expand"` or `"keep"`: what masters without other windows do |
//!
//! | A rectangle `r` has | |
//! |---|---|
//! | `r.x`, `r.y`, `r.w`, `r.h` | |
//! | `r.left(share)`, `right`, `top`, `bottom` | the part on that side, `share` from 0 to 1 |
//! | `r.without_left(share)`, … | what is left of `r` without that part |
//! | `r.columns(tiles)`, `r.rows(tiles)` | one piece for each of these windows, by weight and least size |
//! | `r.columns(3)`, `r.rows(3)` | equal pieces |
//! | `r.cell(i, columns, rows)` | cell `i` of a grid, row after row |
//! | `r.centered(w, h)` | a rectangle of at most that size in its middle |
//! | `rect(x, y, w, h)` | a new one |
//!
//! `arrange` may also return `#{ rects: [...], top: 0 }`: `top` is drawn above the others.
//!
//! `fn info()` is optional: `#{ name, symbol, master, shares, needs_focus }`. `master` (`"left"`,
//! `"right"`, `"top"`, `"bottom"`, `"middle"`) says where the master area is, so that the mouse
//! can change its size; `shares` (`"rows"`, `"columns"`) how windows beside each other share, so
//! that their sizes can be changed.
//!
//! # What a script cannot do
//! It sees numbers only: no titles, no names of programs, no files, no network, no clock, no
//! other script. It keeps nothing between two calls. It has [`MAX_OPERATIONS`] steps and
//! [`MAX_TIME`]; one that needs longer [`MAX_LATE`] times is not asked again until its file
//! changes. Before it is offered at all it is tried with one to eight windows.
//!
//! # Research (Rules #0 and #5; see `ATTRIBUTION.md`)
//! - **Awesome** (GPL-2, behaviour only): a layout is a function `arrange` from windows and an
//!   area to rectangles, in a file of the user; a failed one changes nothing.
//! - **Hyprland** (BSD-3, no code copied): registered layouts get helpers to cut rectangles, a
//!   time limit, and a built-in layout takes over from a failed one.

pub mod folder;
mod rects;
mod script;
pub mod zone_file;

pub use script::{MAX_LATE, MAX_OPERATIONS, MAX_SCRIPT_BYTES, MAX_TIME, ScriptLayout};
