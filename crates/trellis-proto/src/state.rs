//! Reactive State Graph types and bounded structured health telemetry.
//!
//! All local UI surfaces (`trellis-shell`, Rhai widgets, promoted Living Apps) and AI
//! tooling observe the desktop through the same typed State Graph snapshots and deltas.
//! When Privacy Blackout Mode is active, `trellis-supervisor` revokes AI subscriptions
//! while keeping local UI subscriptions flowing uninterrupted.

use std::collections::{BTreeMap, VecDeque};

use chrono::{DateTime, Utc};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::config::TrellisConfig;
use crate::layout_id::LayoutId;
use crate::power::{AudioState, PowerState};

/// Default maximum number of health diagnostics kept in memory by [`HealthRingBuffer`].
pub const DEFAULT_HEALTH_CAPACITY: usize = 256;

/// Logical 2D rectangle in compositor output coordinates.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub struct Rect {
    /// Left edge X coordinate in logical pixels.
    pub x: i32,
    /// Top edge Y coordinate in logical pixels.
    pub y: i32,
    /// Width in logical pixels.
    pub width: u32,
    /// Height in logical pixels.
    pub height: u32,
}

/// How far "show desktop" has cleared an output (`Super+Ctrl+D` steps through these in order).
///
/// It is a view of the output, like its tag selection, and not a state of any window: every
/// window keeps its tags, geometry, layout slot, fullscreen state and stacking order, and is
/// simply not shown, as if it were on another tag.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ShowDesktop {
    /// The windows are shown as always.
    #[default]
    Off,
    /// No window is shown, so that the widgets can be seen; widgets the user had hidden are
    /// shown for as long as this lasts.
    Widgets,
    /// Neither windows nor widgets are shown: the wallpaper and the bar only.
    Wallpaper,
}

impl ShowDesktop {
    /// The step that `Super+Ctrl+D` goes to from this one.
    #[must_use]
    pub const fn next(self) -> Self {
        match self {
            Self::Off => Self::Widgets,
            Self::Widgets => Self::Wallpaper,
            Self::Wallpaper => Self::Off,
        }
    }

    /// Whether the windows of the output are out of view.
    #[must_use]
    pub const fn hides_windows(self) -> bool {
        !matches!(self, Self::Off)
    }

    /// Whether the widgets of the output are out of view too.
    #[must_use]
    pub const fn hides_widgets(self) -> bool {
        matches!(self, Self::Wallpaper)
    }

    /// Whether this is [`Self::Off`] (for `skip_serializing_if`).
    #[must_use]
    pub const fn is_off(&self) -> bool {
        matches!(self, Self::Off)
    }
}

/// Read-only summary of a mapped window exposed over the State Graph.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WindowSummary {
    /// Stable compositor-assigned window identifier.
    pub id: u64,
    /// Wayland `app_id` or `XWayland` class.
    pub app_id: String,
    /// Current window title.
    pub title: String,
    /// Name of the output currently hosting this window.
    pub output: String,
    /// 9-bit tag bitmask (`bit 0` = tag 1 .. `bit 8` = tag 9).
    pub tag_mask: u16,
    /// Whether the window is floating rather than tiled: by itself or by the floating layout.
    pub floating: bool,
    /// Whether the window is currently fullscreen.
    pub fullscreen: bool,
    /// Whether the window currently requests user attention.
    pub urgent: bool,
    /// Current logical geometry.
    pub geometry: Rect,
    /// Process id of the client that owns the window, when the compositor knows it: the Wayland
    /// client's socket credentials, or `_NET_WM_PID` for X11 windows. Tools use it to work out
    /// what a window *is* (its binary, working directory and open files) instead of guessing
    /// from titles. It is a hint, not a security boundary: an X11 client can set any
    /// `_NET_WM_PID`. Added in protocol 0.1.1; absent from older compositors.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
}

/// State of a single physical or virtual Wayland output (monitor).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct OutputState {
    /// Output connector or logical name (e.g., `"eDP-1"`, `"DP-2"`, `"headless-0"`).
    pub name: String,
    /// Full output geometry in compositor layout space.
    pub geometry: Rect,
    /// Currently visible 9-bit tag bitmask on this output.
    pub selected_tags: u16,
    /// Bitmask of tags that have at least one mapped window on this output.
    pub occupied_tags: u16,
    /// Bitmask of tags that have at least one urgent window on this output.
    pub urgent_tags: u16,
    /// Id of the active layout on this output. An open name since protocol 0.2.0 (before: one
    /// of `tile`, `monocle`, `floating`).
    pub layout: LayoutId,
    /// A few ASCII characters that stand for the active layout, for example `[]=`. Empty from a
    /// compositor older than protocol 0.2.0; use [`Self::layout_label`].
    #[serde(default)]
    pub layout_symbol: String,
    /// Active window title on this output, if any.
    pub focused_title: Option<String>,
    /// Active window `app_id` on this output, if any.
    pub focused_app_id: Option<String>,
    /// Whether the output shows its desktop instead of its windows (`Super+Ctrl+D`). Use
    /// [`Self::window_tags`] to ask which windows are on view. Added in protocol 0.1.9; `Off`
    /// from older compositors.
    #[serde(default, skip_serializing_if = "ShowDesktop::is_off")]
    pub show_desktop: ShowDesktop,
}

impl OutputState {
    /// The tags whose windows are on view: [`Self::selected_tags`], or none while the output
    /// shows its desktop. The bar keeps showing `selected_tags`, which do not change.
    #[must_use]
    pub const fn window_tags(&self) -> u16 {
        if self.show_desktop.hides_windows() {
            0
        } else {
            self.selected_tags
        }
    }
}

impl OutputState {
    /// What to write where the active layout cannot be drawn: its symbol, or its id if the
    /// compositor sent no symbol.
    #[must_use]
    pub fn layout_label(&self) -> &str {
        if self.layout_symbol.is_empty() {
            self.layout.as_str()
        } else {
            &self.layout_symbol
        }
    }
}

impl Default for OutputState {
    fn default() -> Self {
        Self {
            name: "default".to_owned(),
            geometry: Rect {
                x: 0,
                y: 0,
                width: 1920,
                height: 1080,
            },
            selected_tags: 0b0000_0001,
            occupied_tags: 0,
            urgent_tags: 0,
            layout: LayoutId::TILE,
            layout_symbol: "[]=".to_owned(),
            focused_title: None,
            focused_app_id: None,
            show_desktop: ShowDesktop::Off,
        }
    }
}

/// Complete window-manager slice of the reactive State Graph (`wm.*`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WmState {
    /// Name of the currently focused output, if any.
    pub focused_output: Option<String>,
    /// Currently focused window identifier, if any.
    pub focused_window_id: Option<u64>,
    /// Per-output state snapshots.
    pub outputs: Vec<OutputState>,
    /// Summary of all mapped windows across outputs.
    pub windows: Vec<WindowSummary>,
    /// Windows that wait behind another tab of their group, which is in [`Self::windows`] and has
    /// the place they would be seen at. They can be shown by giving them the focus. Added in
    /// protocol 0.2.2; empty from older compositors.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hidden_tabs: Vec<WindowSummary>,
    /// The shortcut of each layout that has one, as people read it (`Super+T`), from the
    /// compositor's table in effect. Added in protocol 0.2.1; empty from older compositors.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub layout_keys: BTreeMap<LayoutId, String>,
    /// The number of the scene that is on, if it wants do-not-disturb: another one for each start.
    /// Added in protocol 0.2.3; `None` from older compositors.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scene_quiet: Option<u64>,
}

impl WmState {
    /// The fullscreen window that covers `output` now, if there is one: it is on a tag shown
    /// there, and the output is not showing its desktop. While it does, the bar and every `top` layer surface that takes no keyboard are
    /// hidden behind it. The compositor shows at most one such window per output.
    #[must_use]
    pub fn fullscreen_window_on(&self, output: &str) -> Option<u64> {
        let shown = self.outputs.iter().find(|o| o.name == output)?;
        self.windows
            .iter()
            .find(|w| w.fullscreen && w.output == output && (w.tag_mask & shown.window_tags()) != 0)
            .map(|w| w.id)
    }
}

/// What caused Privacy Blackout Mode to be active.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PrivacyTrigger {
    /// User toggled Privacy Blackout via the hardcoded compositor keybind.
    UserHotkey,
    /// Screen locker (`ext-session-lock-v1`) automatically engaged Privacy Blackout.
    ScreenLock,
}

/// Authoritative Privacy Blackout status owned by `trellis-comp`.
///
/// Note that blackout timestamps and durations are intentionally NOT exposed here to avoid
/// leaking timing metadata into AI context after resuming from Privacy Mode.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PrivacyState {
    /// Whether Privacy Blackout Mode is currently engaged.
    pub active: bool,
    /// Active trigger when `active` is `true`.
    pub trigger: Option<PrivacyTrigger>,
    /// Whether clipboard reads remain masked until the next user copy event.
    pub clipboard_masked: bool,
    /// Whether the session is locked. Independent of `active`: with
    /// `privacy.blackout_on_screen_lock = false` a lock does not black out, and a user blackout
    /// can outlast a lock. The shell holds notifications back while this is set. Added in
    /// protocol 0.1.2; `false` from older compositors.
    #[serde(default)]
    pub session_locked: bool,
}

impl PrivacyState {
    /// Whether what is the user's own must not be shown or changed: Privacy Blackout, or a
    /// locked session, which need not be one.
    #[must_use]
    pub const fn hides_content(&self) -> bool {
        self.active || self.session_locked
    }
}

/// Active AI backend mode surfaced in the status bar pill (`ai.*`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AiProviderMode {
    /// No AI provider is set up.
    #[default]
    Offline,
    /// Local model endpoint (`ollama` / `llama.cpp`).
    Local,
    /// Cloud streaming provider with local fallback configured.
    Cloud,
}

/// Current voice pipeline state surfaced in the status bar pill.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum VoiceState {
    /// Microphone disconnected / voice disabled.
    #[default]
    Off,
    /// Passive local wake-word listening over `PipeWire`.
    WakeWordArmed,
    /// Active Workshop continuous voice dialogue.
    WorkshopActive,
    /// The user is talking to the AI with the microphone open (push to talk).
    Listening,
    /// Severed by Privacy Blackout Mode.
    BlackoutSevered,
}

/// Live AI & voice status metadata displayed in the built-in status bar pill (`ai.*`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AiStatusState {
    /// Active provider mode.
    pub provider_mode: AiProviderMode,
    /// Human-readable active model label (e.g., `"local:qwen3"` or `"unconfigured"`).
    pub model_label: String,
    /// Current voice pipeline state.
    pub voice_state: VoiceState,
    /// Optional remaining quota percentage (`0..=100`) when reported by a provider.
    pub quota_remaining_pct: Option<u8>,
    /// What the chat does while its window is closed.
    #[serde(default)]
    pub chat: crate::chat_presence::ChatPresence,
}

/// Severity level for structured desktop health events (`health.*`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum HealthSeverity {
    /// Informational lifecycle milestone (e.g., config hot-reloaded cleanly).
    Info,
    /// Recoverable anomaly (e.g., invalid config rejected; previous config retained).
    Warning,
    /// Component error or crash (e.g., widget panic, IPC failure, shell restart).
    Error,
}

/// Structured diagnostic event emitted into the supervisor's bounded health buffer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct HealthEvent {
    /// Monotonic sequence number assigned by `trellis-supervisor`.
    pub seq: u64,
    /// UTC timestamp (serialized as RFC 3339 string) when the event was recorded.
    #[schemars(with = "String")]
    pub timestamp: DateTime<Utc>,
    /// Subsystem that produced this event (e.g., `"config"`, `"comp"`, `"shell"`).
    pub source: String,
    /// Severity level.
    pub severity: HealthSeverity,
    /// Concise human- and AI-readable diagnostic message.
    pub message: String,
}

/// Bounded ring buffer of [`HealthEvent`]s that never grows unbounded in memory.
///
/// Even under a runaway error loop, memory usage stays capped at `capacity` entries,
/// evicting the oldest event first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HealthRingBuffer {
    capacity: usize,
    next_seq: u64,
    entries: VecDeque<HealthEvent>,
}

impl HealthRingBuffer {
    /// Creates a new bounded ring buffer. A requested `capacity` of `0` is clamped to `1`
    /// so at least the most recent diagnostic is always retained.
    #[must_use]
    pub fn new(capacity: usize) -> Self {
        let safe_cap = capacity.max(1);
        Self {
            capacity: safe_cap,
            next_seq: 1,
            entries: VecDeque::with_capacity(safe_cap),
        }
    }

    /// Returns the configured maximum number of retained events.
    #[must_use]
    pub const fn capacity(&self) -> usize {
        self.capacity
    }

    /// Returns the number of events currently stored.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns `true` if no health events are currently stored.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Appends a new diagnostic event, evicting the oldest entry if at capacity, and returns
    /// a clone of the stamped event.
    pub fn push(
        &mut self,
        source: impl Into<String>,
        severity: HealthSeverity,
        message: impl Into<String>,
    ) -> HealthEvent {
        let event = HealthEvent {
            seq: self.next_seq,
            timestamp: Utc::now(),
            source: source.into(),
            severity,
            message: message.into(),
        };
        self.next_seq = self.next_seq.saturating_add(1);
        if self.entries.len() == self.capacity {
            let _ = self.entries.pop_front();
        }
        self.entries.push_back(event.clone());
        event
    }

    /// Returns all currently retained events ordered from oldest to newest.
    #[must_use]
    pub fn snapshot(&self) -> Vec<HealthEvent> {
        self.entries.iter().cloned().collect()
    }

    /// Drops all retained events while preserving monotonic sequence numbering.
    pub fn clear(&mut self) {
        self.entries.clear();
    }
}

impl Default for HealthRingBuffer {
    fn default() -> Self {
        Self::new(DEFAULT_HEALTH_CAPACITY)
    }
}

/// Full State Graph snapshot delivered to newly connected IPC clients.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct StateSnapshot {
    /// Currently active validated desktop configuration.
    pub config: TrellisConfig,
    /// Current window-manager state (`wm.*`).
    pub wm: WmState,
    /// Authoritative Privacy Blackout status.
    pub privacy: PrivacyState,
    /// Current AI & voice status pill metadata (`ai.*`).
    pub ai: AiStatusState,
    /// Current `PipeWire` audio summary (`audio.*`).
    #[serde(default)]
    pub audio: AudioState,
    /// Current `UPower` / `power-profiles-daemon` power summary (`power.*`).
    #[serde(default)]
    pub power: PowerState,
    /// Recent structured health diagnostics (`health.*`).
    pub recent_health: Vec<HealthEvent>,
}

/// Incremental State Graph update broadcast to subscribed clients.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", content = "payload", rename_all = "snake_case")]
pub enum StateDelta {
    /// Validated configuration was hot-reloaded.
    ConfigUpdated(Box<TrellisConfig>),
    /// Window manager state changed.
    WmUpdated(WmState),
    /// Authoritative Privacy Blackout state changed.
    PrivacyUpdated(PrivacyState),
    /// AI/voice status pill metadata changed.
    AiStatusUpdated(AiStatusState),
    /// `PipeWire` audio state changed.
    AudioUpdated(AudioState),
    /// `UPower` / power-profile state changed.
    PowerUpdated(PowerState),
    /// A new health diagnostic was recorded.
    HealthRecorded(HealthEvent),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_shortcuts_travel_and_may_be_missing() -> Result<(), serde_json::Error> {
        let mut wm = WmState::default();
        let old = serde_json::to_string(&wm)?;
        assert!(!old.contains("layout_keys"), "nothing new without any");
        assert!(!old.contains("hidden_tabs"), "nothing new without any");
        assert_eq!(serde_json::from_str::<WmState>(&old)?, wm);
        wm.layout_keys.insert(LayoutId::TILE, "Super+T".to_owned());
        let json = serde_json::to_string(&wm)?;
        assert!(
            json.contains(r#""layout_keys":{"tile":"Super+T"}"#),
            "{json}"
        );
        assert_eq!(serde_json::from_str::<WmState>(&json)?, wm);
        Ok(())
    }

    #[test]
    fn a_state_from_before_open_layout_names_still_reads() -> Result<(), serde_json::Error> {
        // What protocol 0.1.8 sent: a closed name, no symbol and no list of layouts.
        let old = r#"{"focused_output":"eDP-1","focused_window_id":null,"outputs":[{"name":"eDP-1",
            "geometry":{"x":0,"y":0,"width":1920,"height":1200},"selected_tags":1,
            "occupied_tags":0,"urgent_tags":0,"layout":"monocle","focused_title":null,
            "focused_app_id":null}],"windows":[]}"#;
        let wm: WmState = serde_json::from_str(old)?;
        let out = wm.outputs.first();
        assert_eq!(out.map(|o| o.layout), Some(LayoutId::MONOCLE));
        assert_eq!(out.map(OutputState::layout_label), Some("monocle"));

        // And what is sent now still has `layout` as a plain string for tools that read it.
        let mut now = OutputState::default();
        assert_eq!(now.layout_label(), "[]=");
        now.layout = LayoutId::FLOATING;
        let json = serde_json::to_value(&now)?;
        assert_eq!(json.get("layout"), Some(&serde_json::json!("floating")));
        Ok(())
    }

    #[test]
    fn show_desktop_steps_in_order_and_says_what_is_out_of_view() {
        use ShowDesktop::{Off, Wallpaper, Widgets};
        assert_eq!(
            [Off.next(), Widgets.next(), Wallpaper.next()],
            [Widgets, Wallpaper, Off]
        );
        for (step, windows, widgets) in [
            (Off, false, false),
            (Widgets, true, false),
            (Wallpaper, true, true),
        ] {
            assert_eq!(step.hides_windows(), windows, "{step:?}");
            assert_eq!(step.hides_widgets(), widgets, "{step:?}");
            assert_eq!(step.is_off(), step == Off, "{step:?}");
        }
    }

    #[test]
    fn an_output_showing_its_desktop_has_no_window_on_view() -> Result<(), serde_json::Error> {
        let window: WindowSummary = serde_json::from_value(serde_json::json!({
            "id": 7, "app_id": "", "title": "", "output": "default", "tag_mask": 1,
            "floating": false, "fullscreen": true, "urgent": false,
            "geometry": { "x": 0, "y": 0, "width": 1920, "height": 1080 },
        }))?;
        let mut wm = WmState {
            outputs: vec![OutputState::default()],
            windows: vec![window],
            ..WmState::default()
        };
        assert_eq!(wm.outputs.first().map(OutputState::window_tags), Some(1));
        assert_eq!(wm.fullscreen_window_on("default"), Some(7));
        for step in [ShowDesktop::Widgets, ShowDesktop::Wallpaper] {
            for out in &mut wm.outputs {
                out.show_desktop = step;
            }
            assert_eq!(wm.outputs.first().map(OutputState::window_tags), Some(0));
            // The tags the bar shows stay.
            assert_eq!(wm.outputs.first().map(|o| o.selected_tags), Some(1));
            assert_eq!(wm.fullscreen_window_on("default"), None, "{step:?}");
        }
        Ok(())
    }

    #[test]
    fn show_desktop_is_left_out_of_the_wire_while_off_and_read_as_off_when_missing()
    -> Result<(), serde_json::Error> {
        let mut out = OutputState::default();
        let plain = serde_json::to_value(&out)?;
        assert!(plain.get("show_desktop").is_none(), "{plain}");
        // What an older compositor sends.
        let old: OutputState = serde_json::from_value(plain)?;
        assert_eq!(old.show_desktop, ShowDesktop::Off);
        out.show_desktop = ShowDesktop::Wallpaper;
        let sent = serde_json::to_value(&out)?;
        assert_eq!(
            sent.get("show_desktop"),
            Some(&serde_json::json!("wallpaper"))
        );
        assert_eq!(serde_json::from_value::<OutputState>(sent)?, out);
        Ok(())
    }

    #[test]
    fn health_ring_buffer_evicts_oldest_and_keeps_monotonic_sequences() {
        let mut ring = HealthRingBuffer::new(2);
        assert!(ring.is_empty());
        assert_eq!(ring.capacity(), 2);

        let e1 = ring.push("config", HealthSeverity::Info, "loaded");
        let e2 = ring.push("config", HealthSeverity::Warning, "rejected bad toml");
        let e3 = ring.push("shell", HealthSeverity::Error, "restarted");

        assert_eq!(e1.seq, 1);
        assert_eq!(e2.seq, 2);
        assert_eq!(e3.seq, 3);
        assert_eq!(ring.len(), 2);

        let snap = ring.snapshot();
        assert_eq!(snap.len(), 2);
        assert_eq!(snap.first().map(|e| e.seq), Some(2));
        assert_eq!(snap.get(1).map(|e| e.seq), Some(3));

        ring.clear();
        assert!(ring.is_empty());
        let e4 = ring.push("comp", HealthSeverity::Info, "recovered");
        assert_eq!(e4.seq, 4);
    }

    #[test]
    fn health_ring_buffer_clamps_zero_capacity_to_one() {
        let mut ring = HealthRingBuffer::new(0);
        assert_eq!(ring.capacity(), 1);
        let _ = ring.push("a", HealthSeverity::Info, "first");
        let _ = ring.push("b", HealthSeverity::Error, "second");
        let snap = ring.snapshot();
        assert_eq!(snap.len(), 1);
        assert_eq!(snap.first().map(|e| e.message.as_str()), Some("second"));
    }
}
