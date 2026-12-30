//! The list of keyboard shortcuts (`trellis-shell --keys`).
//!
//! `trellis-comp` starts it for `Super+S` or `Super+F1` and writes the shortcuts in effect to
//! its stdin ([`trellis_proto::key_sheet`]). This process only shows them; it has no list of its
//! own that could be wrong, so started by hand it says so and ends.
//!
//! - [`model`]: what was typed, which lines match, and the scroll position. Pure.
//! - [`view`]: columns, sizes and drawing. Pure.
//! - `app`: the Wayland surface, keyboard and pointer.
//!
//! # Look and behaviour
//! A panel in the middle of the screen in the colors of the power menu, with the groups in as
//! many columns as fit at the user's text size. Typing filters at once, by what a shortcut does,
//! its keys or its group; every word typed has to be found. The panel keeps its size meanwhile.
//! What does not fit scrolls: wheel, arrows, `PageUp`, `PageDown`, `Home`, `End`. `Escape`, a
//! click outside and the shortcut that opened it close it. The compositor ends it for any other
//! shortcut, which then runs, when the screen locks, and when the shortcuts change.
//!
//! The surface covers the whole output and is clear outside the panel, as the tray's menu does
//! it ([`crate::tray::menu_ui`]), so that a click outside is seen.
//!
//! # Research (Rule #0)
//! - **Awesome** (`lib/awful/hotkeys_popup/widget.lua`; GPL-2.0-or-later, behaviour only): made
//!   from the live bindings, grouped, headings and columns in the middle of the screen, a group
//!   that is too long goes on in the next column under its heading, bindings with one
//!   description share an entry, a click closes it, and another shortcut both closes it and
//!   runs. It turns pages with `PageUp`/`PageDown`; here the list scrolls, so that nothing is
//!   cut off at a page's end. The filter is new.
//!
//! No code was copied.

mod app;
pub mod model;
pub mod view;

pub use app::{KeySheetError, run_key_sheet};
