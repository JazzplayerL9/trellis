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
//! | `tiles` | the windows, in tiling order; each has `weight`, `min_w`, `min_h`, `focused` and `window`, its name for the memory |
//! | `count` | how many there are |
//! | `focused` | the place in `tiles` of the window with the keyboard, or `-1` |
//! | `master_share`, `master_count`, `column_count` | what the user has set for the workspace |
//! | `fill` | `"expand"` or `"keep"`: what masters without other windows do |
//! | `memory` | what the script returned as `memory` the last time, for this workspace; `#{}` at first |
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
//! `fn info()` is optional: `#{ name, symbol, master, shares, needs_focus, memory }`. `master` (`"left"`,
//! `"right"`, `"top"`, `"bottom"`, `"middle"`) says where the master area is, so that the mouse
//! can change its size; `shares` (`"rows"`, `"columns"`) how windows beside each other share, so
//! that their sizes can be changed.
//!
//! # A script that remembers
//! With `memory: true` in its `info`, `arrange` may return `#{ rects: [...], memory: #{...} }`, and
//! gets that back the next time. It is kept for each workspace, also over a reload and in a scene.
//! Numbers, texts, `true` and `false`, lists and maps can be in it, and windows as
//! `ctx.tiles[0].window`; never their place in `tiles`, which changes. Windows come and go between
//! two calls, so compare the memory with `ctx.tiles`. Two more functions are then possible; both
//! return `#{ memory: ... }`, and if they like `order`, the windows in a new order:
//! - `fn message(ctx, text)`: a key was pressed. The texts are `turn`, `even`, `main 0.05` or
//!   `main -0.05`, `side left` and `move left` (or `right`, `up`, `down`). If it returns nothing,
//!   the window manager does what it does in every layout.
//! - `fn resize(ctx, at, edges, dx, dy)`: the edges `edges.left`, `right`, `top`, `bottom` of
//!   window `at` are dragged by that many pixels, counted from the start of the drag.
//!
//! `examples/layouts/hinge.rhai` has both.
//!
//! Keep windows themselves, as in `#{ big: t.window }`, and not their numbers in text: a window gets
//! another number when Trellis is reloaded, and only the first is brought up to date. A memory of
//! more than 16 KiB makes the answer invalid. `resize` is first asked with no movement at all,
//! to see whether there is a border: answer with the memory as it is.
//!
//! A function in a call on `ctx`, as in `ctx.tiles.map(|t| ...)`, cannot use `ctx` itself: put what
//! it needs into a variable before.
//!
//! # What a script cannot do
//! It sees numbers only: no titles, no names of programs, no files, no network, no clock, no
//! other script. It keeps nothing between two calls but its memory, of at most 16 KiB. It has [`MAX_OPERATIONS`] steps and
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
mod values;
pub mod zone_file;

pub use script::{MAX_LATE, MAX_OPERATIONS, MAX_SCRIPT_BYTES, MAX_TIME, ScriptLayout};
