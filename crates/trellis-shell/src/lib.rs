//! # `trellis-shell` — the desktop shell
//!
//! `trellis-shell` is the disposable, hot-reloadable user interface layer of Trellis
//! Desktop. It runs strictly out-of-process from `trellis-comp` so shell or widget changes
//! can reload rapidly—or crash and recover—without ever taking down open user windows.
//!
//! Every surface is drawn by the processor into `wl_shm` buffers. `eframe` and `wgpu` are only
//! built with the `preview` feature, for the bar in an ordinary window (`src/preview.rs`).
//!
//! ## Modules
//! - [`theme`]: Converts validated [`trellis_proto::config::ThemeConfig`] tokens into
//!   `egui::Color32` values and applies them live to `egui::Context`.
//! - [`bar`]: Pure immediate-mode status bar renderer displaying 1–9 tags, active `dwl`
//!   layout symbol, focused window title, Privacy Blackout badge, AI Status & Quota pill,
//!   health alert badge, and clock.
//! - [`bar_loop`]: the event loop of the `--layer-shell` bar; it sleeps until something it shows
//!   changes.
//! - [`desktop_source`]: who tells the bar about the desktop. So far the supervisor alone.
//! - [`status_icons`]: The bar's vector icons, the state tables that pick them, and the full
//!   words for their tooltips.
//! - [`ipc_client`]: Reconnecting asynchronous client for `trellis-supervisor` that merges
//!   [`trellis_proto::StateDelta`] updates into shared state and triggers event-driven
//!   repaints only when desktop state actually changes.
//! - [`text`], [`canvas`] and [`pixel_font`]: drawing, from the crate `trellis-draw`.
//! - [`lock_screen`], [`pam`] and [`wayland_connect`]: from the crate `trellis-lock`;
//!   `trellis-shell --lock` and `trellis-safe-shell --lock` run it in their own process.
//! - [`tray`]: the system tray (`StatusNotifierItem` watcher + host on a `zbus` thread, icon
//!   decoding and theme lookup, dbusmenu parsing and the popup menu's layout and input);
//!   the bar draws it and hosts the menu's overlay surface ([`layer_shell`]).
//! - [`notify`]: the desktop notification service (`org.freedesktop.Notifications` on its own
//!   `zbus` thread, timers, history, do-not-disturb, popup cards); [`osd`]: the
//!   volume/brightness overlay. [`layer_shell`] hosts both surfaces and the bar's bell.
//! - [`note_popup`]: `Super+N` quick-note popup (`--note`) that hands a one-line remark about
//!   the previously focused window to `trellis-workshop`.
//! - [`chat`]: `Super+Space` chat panel (`--chat`), a resident process that asks `trellis-ai`
//!   and shows, and optionally speaks, its replies.
//! - [`gallery`]: the `Super+Shift+D` drawer (`--drawer`), the home of the user's widgets.
//! - [`controls`]: programs the bar's pills start.
//! - [`power_menu`]: the power button's menu (`--power-menu`), started by `trellis-comp`.
//! - [`clipboard_list`]: what was copied before (`--clipboard`, `Super+V`), started by `trellis-comp`.
//! - [`key_sheet`]: the list of keyboard shortcuts (`--keys`, `Super+S`), started by `trellis-comp`.
//! - [`overlay_window`]: the window of such a program, without what it shows.
//! - [`widgets`]: desktop widgets (`--widgets`), a resident process that runs sandboxed scripts
//!   and draws them on the desktop.
//! - [`zone_editor`]: the editor for zones (`--zones`, `Super+Shift+Z`), started by `trellis-comp`.

pub mod bar;
pub mod bar_loop;
pub mod chat;
pub mod clipboard_list;
pub mod controls;
pub mod desktop_source;
pub mod gallery;
pub mod ipc_client;
pub mod key_sheet;
pub mod launcher;
pub mod layer_shell;
pub mod night_light;
pub mod note_popup;
pub mod notify;
pub mod osd;
pub mod overlay_window;
mod paste;
pub mod power_menu;
pub mod seen;
pub mod status_icons;
pub mod stay_awake;
pub mod theme;
pub mod tray;
pub mod widgets;
pub mod zone_editor;

/// The drawing of every surface lives in `trellis-draw`; these are its modules under their names
/// from before.
pub use trellis_draw::{canvas, pixel_font, text};
/// The lock screen lives in `trellis-lock`, with what every Wayland client of ours needs.
pub use trellis_lock::{lock_screen, pam, wayland_connect};

pub use layer_shell::{LayerShellClient, LayerShellError};
pub use lock_screen::{
    AuthVisualState, LockScreenError, SessionLockOptions, run_default_screen_locker,
    run_session_locker,
};
pub use theme::{LiveTheme, ResolvedTheme};
