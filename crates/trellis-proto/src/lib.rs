//! # `trellis-proto` — Shared Protocol, Schema & State Graph Types
//!
//! `trellis-proto` is the foundational contract crate shared by every component of
//! **Trellis Desktop** (`trellis-comp`, `trellis-supervisor`, `trellis-shell`, and future
//! AI/MCP/craft daemons).
//!
//! ## What This Crate Owns
//! - **Declarative Configuration ([`config`]):** Strongly-typed TOML configuration
//!   (`TrellisConfig`), strict semantic validation, and JSON Schema export (`schemars`) so
//!   both human editors and AI agents receive deterministic feedback before invalid config
//!   can reach a live desktop.
//! - **Reactive State Graph Types ([`state`]):** Immutable snapshots, incremental deltas,
//!   privacy state, AI status metadata, and a bounded [`state::HealthRingBuffer`] for
//!   structured diagnostics.
//! - **Bounded IPC Framing ([`ipc`]):** Client role identification and size-capped
//!   newline-delimited JSON encoding/decoding used over local Unix domain sockets.
//! - **Layout names ([`layout_id`]):** the open id of a tiling layout; the layouts themselves are
//!   the `trellis-layout` crate.
//! - **Stay awake ([`stay_awake`]):** the levels, trigger words, file paths and status format
//!   shared by the compositor, `trellis-awake` and the bar.
//! - **Look limits ([`look_config`]):** bounds and checks for the `[theme]` keys behind rounded
//!   corners, shadows, wallpaper and animations.
//! - **Day and night ([`daylight`], [`zone_place`]):** which of the `[theme]`'s day and night
//!   values apply now, from the sun at the time zone's city.
//! - **Night light ([`night_light`]):** the `[night_light]` section, a colour temperature as
//!   channel factors and a gamma ramp, its course over an evening, and `trellis-night`'s words.
//! - **Screen-capture conventions ([`capture`]):** where the trusted capture socket lives and
//!   how window ids are encoded in `ext-foreign-toplevel-list-v1` identifiers.
//! - **AI event stream ([`ai_events`]):** the versioned JSON lines of `trellis-ai ask --events`,
//!   with a bounded reader; **[`ai_voice_config`]** is the `[ai.voice]` section and
//!   **[`ai_memory_config`]** the `[ai.memory]` one.
//! - **How the AI answers ([`ai_workflow_config`]):** the `[ai.workflow]` section, its profiles.
//! - **The chat in the bar ([`chat_presence`]):** what the AI does while its window is closed, and
//!   who may know the words.
//! - **Chat panel signals ([`chat_signal`]):** the datagrams the compositor toggles the chat
//!   panel with, and where its socket lives.
//! - **Claude Code runs ([`claude_cli`]):** what every headless run of the `claude` program shares.
//! - **Voice pipe ([`speech`]):** the lines between the chat panel and `trellis-speak`.
//! - **Settings pages ([`settings_field`]):** name, limits and default of each setting, from its JSON
//!   schema.
//! - **Desktop Entry `Exec=` expansion ([`desktop_exec`]):** one argv tokenizer and field-code
//!   expander for every launcher (`Super+R`, session autostart).
//!
//! - **AI actions ([`ai_actions`]):** the closed list of things the desktop's AI may do, the
//!   `[ai.actions]` permission groups, and the audit-log entry.
//! - **Power menu ([`power_menu`]):** the lines between the compositor and its power menu.
//! - **Own shortcuts ([`keys`]):** the `[keys]` section and how a chord is written.
//! - **Clipboard ([`clipboard`], [`clipboard_list`], [`clipboard_config`]):** what the compositor
//!   tells the clipboard keeper, what the keeper and the window with its list say to each other,
//!   and the settings.
//! - **List of shortcuts ([`key_sheet`]):** what the compositor hands to the window that shows them.
//! - **Installed applications ([`desktop_apps`]):** finding an application by desktop-file id.
//!
//! ## What This Crate Intentionally Does NOT Own
//! - No sockets, threads, or Wayland protocol bindings, and no I/O outside [`runtime_paths`],
//!   [`desktop_apps`] and [`zone_place`]. Keeping `trellis-proto` pure
//!   and deterministic makes it trivial to unit-test, fuzz, and mutation-test with
//!   `cargo mutants`.

pub mod ai_actions;
pub mod ai_conversation;
pub mod ai_events;
pub mod ai_memory_config;
pub mod ai_voice_config;
pub mod ai_web_config;
pub mod ai_workflow_config;
pub mod capture;
pub mod chat_presence;
pub mod chat_signal;
pub mod claude_cli;
pub mod clean_text;
pub mod clipboard;
pub mod clipboard_config;
pub mod clipboard_list;
pub mod clock;
pub mod config;
pub mod confirm;
pub mod conjure;
pub mod contracts;
pub mod current_project;
pub mod daylight;
pub mod desktop_apps;
pub mod desktop_exec;
pub mod documents;
pub mod end_program;
pub mod error;
pub mod file_change;
pub mod ipc;
pub mod key_sheet;
pub mod keyboard;
pub mod keys;
pub mod known_apps;
pub mod launcher_config;
pub mod layout_id;
pub mod layout_request;
#[cfg(feature = "tokio")]
pub mod line_reader;
pub mod look_config;
pub mod night_light;
pub mod notifications_config;
pub mod power;
pub mod power_config;
pub mod power_menu;
pub mod printer_call;
pub mod private_windows;
pub mod programs;
pub mod runtime_paths;
pub mod scene;
pub mod scene_plan;
pub mod secrets;
pub mod session_config;
pub mod settings_field;
pub mod speech;
pub mod state;
pub mod stay_awake;
pub mod synced_folders;
pub mod system_report;
pub mod terminal_command;
pub mod terminals;
pub mod tool_lifecycle;
pub mod trusted_folders;
pub mod web;
pub mod widget_tool;
pub mod window_place;
pub mod workshop_call;
pub mod xdg;
pub mod zone_place;

pub use ai_actions::{
    ActionError, ActionErrorCode, ActionGroup, ActionLogEntry, ActionReport, ActionRequest,
    ActionResult, AiActionsConfig, DesktopAction,
};
pub use config::{
    DEFAULT_CLOCK_FORMAT, DEFAULT_WORKSHOP_NOTE_COMMAND, DisplayConfig, TrellisConfig,
    WorkshopConfig, format_clock, is_twelve_hour_clock, is_valid_clock_format,
};
pub use contracts::{CURRENT_PROTOCOL_VERSION, CompositorBackend, ConfigStore, ProtocolVersion};
pub use error::ProtoError;
pub use ipc::{ClientRole, IpcRequest, IpcResponse, MAX_IPC_FRAME_BYTES, SupervisorEvent};
pub use layout_id::{LayoutId, LayoutIdError};
pub use power::{
    AudioState, BatteryStatus, MAX_AUDIO_VOLUME_PCT, MAX_BATTERY_PCT, PowerProfile, PowerState,
    SleepLockDirective, SleepLockEvent, SleepLockMachine, SleepLockPhase,
};
pub use state::{
    AiProviderMode, AiStatusState, HealthEvent, HealthRingBuffer, HealthSeverity, OutputState,
    PrivacyState, PrivacyTrigger, Rect, ShowDesktop, StateDelta, StateSnapshot, VoiceState,
    WindowSummary, WmState,
};
pub use tool_lifecycle::{ConceptCard, ToolRecord, ToolRegistry, ToolStage, ToolSurfaceMode};
