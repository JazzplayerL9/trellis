//! The bar's system tray.
//!
//! The crate `trellis-tray` (all of it, under its names from before) and [`menu_ui`], the popup
//! menu's layout, drawing, pointer and keyboard handling. The menu's Wayland surface lives in
//! [`crate::layer_shell`].

pub mod menu_ui;

pub use trellis_tray::*;
