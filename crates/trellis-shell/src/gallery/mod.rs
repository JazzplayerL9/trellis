//! The drawer (`Super+Shift+D`, `trellis-shell --drawer`): the home of the user's widgets.
//!
//! It has a box to ask the AI for a new widget, every widget once with a small live picture,
//! what can be done with each, the recently closed ones, and the ready-made ones. A widget is
//! one thing that answers two questions: is it in the user's tools, and is it on the screen?
//!
//! | module | owns |
//! | :-- | :-- |
//! | [`app`] | the process: event loop, surface, keyboard, pointer, the AI's run |
//! | `handlers` | Wayland protocol events |
//! | [`model`] | what is shown and what each control does, without drawing |
//! | [`view`] | layout, drawing, which control a click is on |
//! | [`wire`] | what the drawer and the widget process say to each other |
//! | [`ready`] | the widgets that come with Trellis |
//!
//! # Trust
//! This process never sees a script, let alone runs one. The resident widget process
//! ([`crate::widgets`]), which has the memory and time limits of its own service, runs them and
//! sends finished pixels; it carries out the user's changes too, by the same code as the
//! widgets' own menus. The names and descriptions it sends were written by an AI: they are
//! cleaned, kept to one place each, and never decide what a control does.
//!
//! # Cost
//! Closed, there is no process and nobody asks for pictures, so a widget off the screen runs
//! nothing. Open, it asks once a second for the pictures of what is scrolled into view and
//! draws only when an answer differs.
//!
//! # Research (Rule #5); see `ATTRIBUTION.md`
//! - **KDE Plasma's widget explorer** (behaviour only): a panel at the screen's left edge with a
//!   picture of every widget, which can also take one that is in use off the desktop.
//! - Aza Raskin, *Never Use a Warning When You Mean Undo* (A List Apart, 2007): deleting takes
//!   one click and can be undone for a day.
//!
//! # The tools this replaced
//! The old drawer had buttons for mute, volume and the power profile, a system overview with a
//! chart of the volume, and ran the user's scripts itself. The bar's pills and the media keys
//! do what the buttons did; the overview is the ready-made widget "System"; the scripts are the
//! user's kept widgets, and now run in the widget process only.

pub mod app;
mod handlers;
pub mod model;
pub mod ready;
pub mod view;
pub mod wire;

/// `trellis-shell --toggle-widgets` (`Super+Shift+W`): hides every widget of the display, or
/// brings them back. Returns what happened, in words.
///
/// # Errors
/// The I/O error if the widget process is not there.
pub fn toggle_widgets(wayland_socket: Option<&std::path::Path>) -> std::io::Result<String> {
    let display = wayland_socket.map_or_else(
        || std::env::var("WAYLAND_DISPLAY").unwrap_or_default(),
        |path| path.to_string_lossy().into_owned(),
    );
    let runtime_dir = trellis_proto::runtime_paths::runtime_base_dir()?;
    trellis_proto::runtime_paths::verify_private_dir(&runtime_dir)?;
    let socket = wire::socket_path(&runtime_dir, &display);
    let reply = wire::ask(&socket, &wire::Request::HideAll(None))?;
    Ok(reply
        .said
        .unwrap_or_else(|| "The widgets are not shown now anyway.".to_owned()))
}

pub use app::{DRAWER_NAMESPACE, DrawerError, run_drawer};
