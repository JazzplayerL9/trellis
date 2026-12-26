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
//! - [`status_icons`]: The bar's vector icons, the state tables that pick them, and the full
//!   words for their tooltips.
//! - [`ipc_client`]: Reconnecting asynchronous client for `trellis-supervisor` that merges
//!   [`trellis_proto::StateDelta`] updates into shared state and triggers event-driven
//!   repaints only when desktop state actually changes.
//! - [`text`]: the shared font engine (fontconfig lookup, `harfrust` shaping, `skrifa` +
//!   `vello_cpu` anti-aliased glyphs) every `wl_shm` surface draws its text with, falling
//!   back to [`pixel_font`] when no font loads; [`canvas`] holds the bounds-checked pixel
//!   primitives (opaque fills, blended pixels, anti-aliased rounded pills) it draws into.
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
//! - [`widgets`]: desktop widgets (`--widgets`), a resident process that runs sandboxed scripts
//!   and draws them on the desktop.

pub mod bar;
pub mod bar_loop;
pub mod canvas;
pub mod chat;
pub mod controls;
pub mod gallery;
pub mod ipc_client;
pub mod launcher;
pub mod layer_shell;
pub mod lock_screen;
pub mod note_popup;
pub mod notify;
pub mod osd;
pub mod pam;
pub mod pixel_font;
pub mod power_menu;
pub mod status_icons;
pub mod stay_awake;
pub mod text;
pub mod theme;
pub mod tray;
pub mod wayland_connect;
pub mod widgets;

pub use layer_shell::{LayerShellClient, LayerShellError};
pub use lock_screen::{
    AuthVisualState, LockScreenError, SessionLockOptions, run_default_screen_locker,
    run_session_locker,
};
pub use theme::{LiveTheme, ResolvedTheme};
