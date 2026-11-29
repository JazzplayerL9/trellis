//! # `trellis-comp` — Minimal `dwl`-Style Compositor Core & Native Privacy Gate
//!
//! `trellis-comp` implements the window-management semantics and security boundaries of
//! Trellis Desktop. Following our **Boring Compositor, Malleable Shell** principle, the
//! core window-management logic is intentionally small, deterministic, and decoupled from
//! shell UI rendering.
//!
//! ## Architecture of This Crate
//! - [`tags`]: 9-bitmask per-monitor tag arithmetic (`1..=9`, multi-tag views, never-empty
//!   selected-tag invariant).
//! - [`layout`]: Pure, overflow-safe `dwl` geometry solver (master-stack with `nmaster` /
//!   `mfact`, monocle, floating, inner/outer gaps, and dialog centering).
//! - [`rules`]: Compiled regex TOML window rules + automatic dialog/modal/PiP floating.
//! - [`privacy`]: Compositor-authoritative [`privacy::PrivacyGate`] tracking independent
//!   user-hotkey and screen-lock triggers, post-blackout clipboard masking, and per-protocol
//!   client gating.
//! - [`workspace`]: Complete multi-output [`workspace::CompositorCore`] state machine
//!   supporting smart dock/undock origin recall, named scratchpads, terminal window
//!   swallowing, urgency indicators, and [`trellis_proto::WmState`] export.
//! - [`wayland_headless`]: Smithay Wayland frontend shared by every backend (`--headless`
//!   tests, `--nested` `winit`, bare-metal `--drm`), plus the `XWayland` bridge
//!   ([`XWaylandRuntime`]) that maps legacy X11 apps into the same tiling core.
//!
//! ## Current Status
//! The pure-Rust `dwl` core, rules engine, swallowing/scratchpads, smart dock/undock, and
//! `PrivacyGate` are implemented and heavily tested (including `cargo mutants`). The Smithay
//! frontend runs live on bare metal (`--drm`) and nested (`--nested`), with `XWayland` support
//! verified by isolated headless tests. See `STATUS.md` for what is verified on hardware.
//!
pub mod actions;
#[cfg(any(feature = "nested", feature = "drm-libseat"))]
pub mod gles_composite;
pub mod headless_render;
pub mod layout;
pub mod persistence;
pub mod privacy;
pub mod reload;
pub mod rules;
pub mod runtime_config;
#[cfg(feature = "drm-libseat")]
pub mod session_wrapper;
pub mod supervisor_bridge;
pub mod tags;
#[cfg(feature = "drm-libseat")]
pub mod wayland_drm;
pub mod wayland_headless;
#[cfg(feature = "nested")]
pub mod wayland_nested;
pub mod workspace;
mod xwayland_bridge;

pub use actions::{
    ActionOutcome, CompositorAction, EvdevKeyTracker, KeyModifiers, KeySymbol, evdev_to_key_symbol,
    resolve_keybind,
};
pub use privacy::{GatedProtocol, PrivacyGate};
pub use rules::WindowKind;
pub use tags::TagMask;
pub use wayland_headless::{
    CapturedShmBuffer, HeadlessError, HeadlessWaylandServer, HeadlessWaylandState,
};
pub use workspace::{CompositorCore, NewWindowSpec, OutputInsets};
pub use xwayland_bridge::XWaylandRuntime;
