//! What was copied before, as a list to choose from (`trellis-shell --clipboard`).
//!
//! `trellis-comp` starts it for `Super+V`. The entries come from the clipboard keeper
//! (`trellis-clip`) over a socket that is this process's standard input
//! ([`trellis_proto::clipboard_list`]): one line of each, and a small copy of a picture. What
//! the user chooses goes back the same way; the keeper does it. This process never has the
//! clipboard itself, and started by hand it has nothing to show and says so.
//!
//! - [`model`]: the entries, what was typed, and where the user is. Pure.
//! - [`view`]: sizes and drawing. Pure.
//! - `app`: the Wayland surface, keyboard, pointer and socket.
//!
//! # Look and behaviour
//! A panel at the pointer in the colors of the power menu, the newest entry on top, text in
//! the fixed-width font. Arrows, `PageUp`, `PageDown`, `Home`, `End` and the wheel move;
//! `Enter` or a click takes an entry; typing shows only the entries with every word typed;
//! `Delete` drops one and `Shift+Delete` or the button drops all. `Escape` and a click outside
//! close it. Taking an entry makes it the clipboard and pastes nothing. What the shortcut does
//! while the list is open is the compositor's (`trellis-comp`, `clipboard_list`).
//!
//! # What it keeps to itself
//! The process writes no core dump and cannot be read by a debugger
//! ([`trellis_sandbox::harden::harden_process`]), talks to the compositor only over the connection it
//! was started with, logs nothing about entries, and ends when the
//! list closes. Its surface is left out of screenshots by the compositor.
//!
//! # Research (Rule #0), upstream source read 2026-12-30
//! **Klipper** (plasma-workspace `139ed4b`; GPL, behaviour only): opens at the pointer, the
//! newest on top, typing searches, `Delete` drops an entry, pictures are shown small, files by
//! name. **cliphist** (`9dc71f4`, GPL-3, behaviour only) prints one shortened line per entry
//! for a menu program, with white space joined; here it is shown, as commands differ in it.
//! No code was copied.

mod app;
pub mod model;
pub mod view;

pub use app::{ClipboardListError, run_clipboard_list};
