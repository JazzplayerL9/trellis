//! # `trellis-comp` — Minimal `dwl`-Style Compositor Core & Native Privacy Gate
//!
//! `trellis-comp` implements the window-management semantics and security boundaries of
//! Trellis Desktop. Following our **Boring Compositor, Malleable Shell** principle, the
//! core window-management logic is intentionally small, deterministic, and decoupled from
//! shell UI rendering.
//!
//! ## Architecture of This Crate
//! **Pure window-management core** (no Wayland, heavily unit- and mutation-tested):
//! - [`tags`]: 9-bitmask per-monitor tag arithmetic (`1..=9`, multi-tag views, never-empty
//!   selected-tag invariant).
//! - [`layout`]: where a floating window without a place goes. The tiling layouts, their
//!   registry and the gap rule are the `trellis-layout` crate, which works without Trellis.
//! - [`rules`]: Compiled regex TOML window rules + automatic dialog/modal/PiP floating.
//! - [`privacy`]: Compositor-authoritative [`privacy::PrivacyGate`]: independent user-hotkey
//!   and (latched) screen-lock triggers, post-blackout clipboard masking, and a per-protocol
//!   policy for gated protocols (screen capture and the window list are exposed; the rest
//!   are not yet).
//! - [`workspace`]: Multi-output [`workspace::CompositorCore`] state machine: per-tag focus
//!   memory and layouts, fullscreen, dock/undock recall, scratchpads, swallowing, urgency, restore
//!   placement, and [`trellis_proto::WmState`] export.
//! - [`transaction`]: Layout transactions: tiled windows change geometry on screen together,
//!   once every resized client has answered or after a 200 ms timeout (sway-style).
//! - [`actions`]: What a shortcut can do ([`CompositorAction`]); which keys do it is in
//!   [`key_table`].
//! - [`hold_gesture`]: Whether a shortcut is tapped again while its modifiers are still held
//!   (`Super+Ctrl+D`, which then steps through the views of the desktop; the `show_desktop`
//!   submodule of [`workspace`] has what those are).
//! - [`layer_geometry`]: Pure `wlr-layer-shell` sizing, placement and exclusive zones for
//!   layer surfaces other than the Trellis bar (launcher menus, popups, other bars).
//! - [`open_document`]: Which documents the AI may open, and with what.
//! - [`launcher`]: What `Super+R` runs (themed `j4-dmenu-desktop` + `bemenu`, a custom
//!   `[launcher] command`, or the terminal fallback), built purely from the config.
//! - [`look`]: Rounded corners, gradient borders, shadows, the backdrop or wallpaper, and window
//!   animations: the formulas and timeline both render paths share.
//! - [`capture`]: Screen-capture policy (blackout/lock refusal), frame request rules, and
//!   `wl_shm` pixel encoding, with the research notes behind the trusted-socket design.
//!
//! **Wayland frontend and backends:**
//! - [`wayland_headless`]: Smithay frontend shared by every backend (`--headless` tests,
//!   `--nested`, `--drm`): protocols, focus/input, popups, session lock, reload checkpoints,
//!   and the screen-capture protocols served on the trusted capture socket.
//! - `xwayland_bridge` (exported as [`XWaylandRuntime`]): rootless `Xwayland` + `X11Wm`.
//! - `wayland_drm` (`--drm`), `wayland_nested` (`--nested`), `gles_composite` (GPU passes),
//!   and [`headless_render`] (CPU frames, bar, previews).
//! - `session_wrapper` (`--session`): holds the Wayland socket across reloads and runs
//!   session [`autostart`] (XDG autostart, `[[autostart]]`, the polkit agent) in
//!   `systemd --user` scopes that survive reloads.
//! - [`ai_actions`]: carrying out the AI's desktop actions handed over by the supervisor.
//! - [`scenes`]: starting a named set of programs, each on its workspace (`trellis-scene`).
//! - [`stay_awake`]: app idle inhibitors, the manual stay-awake toggle (`trellis-awake`,
//!   `Super+Shift+A` / `Super+Ctrl+A`) and the logind sleep block behind its `sleep` level.
//! - [`night_light`]: a warmer screen at night (`[night_light]`, `trellis-night`,
//!   `Super+Shift+N`), set in the display's gamma table by `--drm`.
//! - [`scroll`]: touchpad and wheel events as clients need them, with the end of a scroll.
//! - [`screen_power`]: when the displays go dark, what wakes them, and whether they wake
//!   locked; [`awake_battery`] turns the `sleep` level off before a laptop runs flat, and
//!   [`awake_reload`] keeps its logind lock held while the compositor reloads.
//!
//! - [`power_button`]: what a press of the power button does; [`power_key_lock`] keeps logind from
//!   powering off meanwhile, [`logind`] makes the calls, [`power_losses`] names what an action
//!   would close, and the `power_menu` submodule of [`wayland_headless`] runs the menu.
//! - [`screensaver_bus`]: programs that ask over D-Bus to keep the screen on.
//! - [`locked_hint`]: tells logind whether the session is locked.
//! - [`key_table`]: every keyboard shortcut, as one table that is resolved, shown and checked.
//! - [`window_keys`]: what the keys do that choose and move windows;
//!   [`direction`] is the geometry behind the arrow keys and [`hold_cycle`] the order behind
//!   `Super+Tab`, both pure and usable by themselves.
//!
//! **Cheap redraws:** `wl_shm` commits copy and upload only their damage (the
//! `shm_store` / `buffer_ingest` submodules of `wayland_headless`, `shm_upload` in
//! `gles_composite`), the `--drm` loop sleeps until something needs it (`wayland_drm`'s `wake`
//! submodule), windows that are not on screen ask for no frame (`frame_pacing`), and
//! [`perf_stats`] counts what all of it costs (`TRELLIS_PERF_LOG=1`).
//!
//! **Session plumbing:** [`reload`] (checkpoint file format and safety), [`persistence`]
//! (shpool terminals, relaunch rules), [`shpool_config`] (the session's environment for them), [`terminal_app`] (launcher programs in such terminals),
//! [`reload_guard`] (never ending a running program unasked), [`runtime_config`] (live `trellis.toml` polling),
//! [`supervisor_bridge`] (non-blocking state publishing to `trellis-supervisor`, and the way
//! AI actions come back).
//!
//! ## Current Status
//! The core is implemented and heavily tested (including `cargo mutants`). The Smithay
//! frontend runs live on bare metal (`--drm`) and nested (`--nested`); `XWayland`, popups,
//! the session lock and in-session reloads are covered by isolated headless tests. See
//! `STATUS.md` for what has been verified on real hardware.
//!
pub mod actions;
pub mod ai_actions;
pub mod app_keys;
mod app_start;
pub mod autostart;
pub mod awake_battery;
pub mod awake_reload;
pub mod battery;
pub mod capture;
pub mod clipboard_process;
pub mod config_notice;
pub mod crash_recovery;
pub mod cursor;
pub mod direction;
#[cfg(any(feature = "nested", feature = "drm-libseat"))]
pub mod gles_composite;
pub mod hang_watch;
pub mod headless_render;
pub mod hold_cycle;
pub mod hold_gesture;
pub mod key_table;
pub mod launcher;
pub mod layer_geometry;
pub mod layout;
pub mod locked_hint;
pub mod logind;
pub mod look;
pub mod low_battery;
pub mod media_keys;
pub mod night_light;
pub mod notice_board;
pub mod open_document;
pub mod perf_stats;
pub mod persistence;
pub mod power_button;
pub mod power_key_lock;
pub mod power_losses;
pub mod privacy;
pub mod realtime;
pub mod reload;
pub mod reload_guard;
pub mod rules;
pub mod runtime_config;
pub mod scenes;
pub mod screen_power;
pub mod screensaver_bus;
pub mod scroll;
#[cfg(feature = "drm-libseat")]
pub mod session_wrapper;
pub mod shpool_config;
pub mod stay_awake;
pub mod supervisor_bridge;
pub mod tags;
pub mod terminal_app;
pub mod touch_gesture;
pub mod tracked;
pub mod transaction;
#[cfg(feature = "drm-libseat")]
pub mod wayland_drm;
pub mod wayland_headless;
#[cfg(feature = "nested")]
pub mod wayland_nested;
pub mod window_keys;
pub mod workspace;
mod xwayland_bridge;

pub use actions::{
    ActionOutcome, CompositorAction, EvdevKeyTracker, KeyModifiers, KeySymbol,
    MAX_NOTE_TITLE_CHARS, NOTE_POPUP_APP_ID, NoteTarget, evdev_to_key_symbol, note_popup_args,
    resolve_keybind,
};
pub use privacy::{GatedProtocol, PrivacyGate};
pub use rules::WindowKind;
pub use tags::TagMask;
pub use wayland_headless::{
    CaptureRendering, CaptureTarget, CapturedShmBuffer, HeadlessError, HeadlessWaylandServer,
    HeadlessWaylandState, PointerLoss,
};
pub use workspace::{CompositorCore, NewWindowSpec, OutputInsets};
pub use xwayland_bridge::XWaylandRuntime;
