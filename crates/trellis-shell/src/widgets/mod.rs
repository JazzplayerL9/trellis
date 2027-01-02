//! Desktop widgets (`trellis-shell --widgets`): small scripts shown on the desktop itself.
//!
//! The user asks the desktop's AI for one ("a widget that shows the battery and a countdown to
//! 5 PM"), or drops a `.rhai` file into `~/.config/trellis/sprouts/`. One resident process
//! shows all of them.
//!
//! | module | owns |
//! | :-- | :-- |
//! | [`app`] | the process: event loop, surfaces, pointer, menu |
//! | `handlers` | Wayland protocol events |
//! | [`desk`] | the widgets without Wayland: loading, running scripts when due, clicks |
//! | [`card`] | a whole widget: frame, contents, name and menu |
//! | [`scene`], [`paint`] | from a script's elements to pixels |
//! | [`place`] | free places, keeping widgets on the screen |
//! | [`tool`], [`preview`] | what the desktop's AI asks for, and pictures of the result |
//! | [`previews`] | small pictures for the drawer ([`crate::gallery`]) |
//! | [`aside`] | making way for a window that covers the screen |
//! | [`opened`] | the widget that is used inside the drawer |
//! | [`system`] | CPU, memory and temperature readings |
//! | `steady` | a clock that cannot jump forward |
//!
//! Scripts, their limits, the archive and the folder belong to [`trellis_rhai_host`].
//!
//! # Trust
//! Scripts are untrusted, whoever wrote them. They run in the sandbox of
//! [`trellis_rhai_host::sandbox`] in a process of their own, separate from the bar, and can only
//! describe elements. The shell draws those inside a frame it owns, at most
//! [`card::MAX_CONTENT_HEIGHT`] tall, names the widget whenever the pointer is on it, and offers
//! no text input, so a widget can neither read a password nor pass for the thing that should.
//!
//! # Research (Rule #5); see `ATTRIBUTION.md`
//! - **KDE Plasma** and **eww** (behaviour only): widgets on the desktop layer under the
//!   windows, a handle with the name and actions that appears under the pointer, places kept
//!   per screen. eww shows that `zwlr_layer_surface_v1` on `bottom` with margins from one corner
//!   is enough for free placement.
//! - **`wlr-layer-shell-unstable-v1`**: `bottom` for the desktop and `top` for floating
//!   ones, `set_layer` to change between them, exclusive zone 0 to keep clear of the bar.
//! - **Conky** redraws everything on a fixed interval; here a script states its interval or
//!   gets one from what it reads, and an unchanged result touches nothing.

pub mod alerts;
pub mod app;
pub mod aside;
pub mod card;
pub mod desk;
mod handlers;
pub mod opened;
pub mod paint;
pub mod picture;
pub mod place;
pub mod preview;
pub mod previews;
mod processes;
pub mod scene;
mod steady;
pub mod system;
pub mod tool;

pub use app::run_widgets;
pub use tool::{limit_process, run_widget_tool};

use thiserror::Error;

/// Why the widget process could not run.
#[derive(Debug, Error)]
pub enum WidgetsError {
    /// There is no home directory to keep widgets in.
    #[error("no home directory")]
    NoHome,
    /// The lock or the runtime directory.
    #[error("the widgets' lock or limits: {0}")]
    Lock(#[from] std::io::Error),
    /// The archive.
    #[error("the widget archive: {0}")]
    Store(#[from] trellis_rhai_host::RhaiHostError),
    /// Connecting to the compositor.
    #[error("connecting to Wayland: {0}")]
    Connect(String),
    /// The compositor lacks something the widgets need.
    #[error("the compositor lacks {0}")]
    MissingGlobal(String),
    /// The event loop or the connection broke.
    #[error("the widgets' event loop: {0}")]
    Loop(String),
}
