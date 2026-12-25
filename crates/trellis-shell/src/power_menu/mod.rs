//! The power menu (`trellis-shell --power-menu`): Lock, Sleep, Restart, Shut down, Log out.
//!
//! `trellis-comp` starts it for the power button or `Super+Escape` and decides everything that
//! matters; this process shows a list and says what the user picked, over its stdin and stdout
//! ([`trellis_proto::power_menu`]). Started by hand it has nobody to talk to, so whatever is
//! picked only prints a line. It exits when it is cancelled, when the compositor closes the
//! pipe, and when its surface is closed.
//!
//! - [`model`]: the pages, the selection and what each key does. Pure.
//! - [`view`]: how a page is laid out and drawn. Pure.
//! - `app`: the Wayland surface, keyboard, pointer and pipes.
//!
//! # Look and behaviour
//! It looks like the `Super+R` launcher: centered, 0.4 of the screen wide, rows as tall as the
//! bar, and a border, prompt and selected row in the accent color
//! (`trellis_comp::launcher`).
//!
//! No accident may close a program:
//! - The selection starts on Lock, and on Cancel when a question is asked.
//! - Holding a key does not repeat it, so one press never answers two pages.
//! - A row appearing under a resting pointer is not selected; the pointer has to move first.
//! - Clicks in the first half second of a page do nothing, so a double click picks only once.
//! - There are no single-letter shortcuts, so typing on into a menu that just opened does
//!   nothing.
//!
//! # Research (Rule #5)
//! - **`bemenu`** (GPL-3.0-or-later program, LGPL-3.0-or-later library; run by the launcher, only
//!   its look is followed): layout and colors as `trellis_comp::launcher` sets them.
//! - **wlr-layer-shell-unstable-v1** (MIT, public protocol): an `overlay` surface with `exclusive`
//!   keyboard is above fullscreen windows and gets every key.
//! - **smithay-client-toolkit** (MIT, dependency): the surface, seat and buffer handling, used as
//!   in the chat panel ([`crate::chat`]).
//!
//! No code was copied.

mod app;
pub mod model;
pub mod view;

pub use app::{PowerMenuError, run_power_menu};
