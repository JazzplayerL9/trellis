//! Declarative TOML configuration, semantic validation, and JSON Schema export.
//!
//! Trellis keeps all hot-reloadable user preferences in a single declarative TOML document
//! (`~/.config/trellis/trellis.toml`, or `config.toml` beside it). Before a new configuration
//! is applied to the live desktop, [`TrellisConfig::parse_and_validate`] runs strict semantic
//! checks (color syntax, numeric bounds, regex validity, tag bounds) so a typo by a human or
//! an AI agent can never leave the compositor or shell in an inconsistent state.

use std::collections::BTreeMap;

use regex::Regex;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::ai_actions::AiActionsConfig;
pub use crate::clipboard_config::ClipboardConfig;
use crate::daylight::DaylightConfig;
use crate::error::ProtoError;
use crate::keyboard::KeyboardLayouts;
pub use crate::launcher_config::{
    DEFAULT_LAUNCHER_LINES, LauncherConfig, LauncherPosition, MAX_LAUNCHER_ARG_BYTES,
    MAX_LAUNCHER_ARGS, MAX_LAUNCHER_LINES,
};
use crate::layout_id::LayoutId;
pub use crate::notifications_config::{NotificationPosition, NotificationsConfig};
pub use crate::power_config::{CriticalAction, PowerConfig};
pub use crate::session_config::SessionConfig;
use crate::window_place::{FloatPlace, Length, TileSlot};

/// Minimum supported master-area fraction in master-stack tiling.
pub const MIN_MFACT: f32 = 0.1;
/// Maximum supported master-area fraction in master-stack tiling.
pub const MAX_MFACT: f32 = 0.9;
/// Minimum supported number of master windows.
pub const MIN_NMASTER: u8 = 0;
/// The most columns beside the master area (`tiling.column_count`).
pub const MAX_COLUMN_COUNT: u8 = 8;
/// The most entries of `tiling.layout_cycle`.
pub const MAX_LAYOUT_CYCLE: usize = 64;
/// Maximum supported number of master windows.
pub const MAX_NMASTER: u8 = 16;
/// Minimum supported status bar height in logical pixels.
pub const MIN_BAR_HEIGHT_PX: u16 = 16;
/// Maximum supported status bar height in logical pixels.
pub const MAX_BAR_HEIGHT_PX: u16 = 128;
/// Maximum supported window border width in logical pixels.
pub const MAX_BORDER_PX: u16 = 32;
/// Maximum supported inner or outer tiling gap in logical pixels.
pub const MAX_GAP_PX: u16 = 128;
/// Longest accepted font family name, in characters (`theme.font_family`, `bar.font_family`).
pub const MAX_FONT_FAMILY_CHARS: usize = 128;
/// Minimum 1-based tag number (`dwl` uses tags `1..=9`).
pub const MIN_TAG_NUMBER: u8 = 1;
/// Maximum 1-based tag number (`dwl` uses tags `1..=9`).
pub const MAX_TAG_NUMBER: u8 = 9;

/// Parsed 8-bit RGBA color produced from a validated hex string (`#RRGGBB` or `#RRGGBBAA`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub struct RgbaColor {
    /// Red channel (`0..=255`).
    pub r: u8,
    /// Green channel (`0..=255`).
    pub g: u8,
    /// Blue channel (`0..=255`).
    pub b: u8,
    /// Alpha channel (`0..=255`, defaults to `255` when omitted in `#RRGGBB`).
    pub a: u8,
}

impl RgbaColor {
    /// Parses a `#RRGGBB` or `#RRGGBBAA` hexadecimal color string.
    ///
    /// # Errors
    /// Returns [`ProtoError::Validation`] if the string does not begin with `#`, has an
    /// invalid byte length, or contains non-hexadecimal ASCII digits.
    pub fn parse_hex(field: &str, input: &str) -> Result<Self, ProtoError> {
        let Some(hex) = input.strip_prefix('#') else {
            return Err(ProtoError::Validation {
                field: field.to_owned(),
                reason: format!(
                    "color `{input}` must start with `#` (expected `#RRGGBB` or `#RRGGBBAA`)"
                ),
            });
        };

        let bytes = hex.as_bytes();
        if bytes.len() != 6 && bytes.len() != 8 {
            return Err(ProtoError::Validation {
                field: field.to_owned(),
                reason: format!(
                    "color `{input}` must have 6 or 8 hex digits after `#`, found {}",
                    bytes.len()
                ),
            });
        }

        let r = parse_hex_pair(field, input, bytes.first(), bytes.get(1))?;
        let g = parse_hex_pair(field, input, bytes.get(2), bytes.get(3))?;
        let b = parse_hex_pair(field, input, bytes.get(4), bytes.get(5))?;
        let a = if bytes.len() == 8 {
            parse_hex_pair(field, input, bytes.get(6), bytes.get(7))?
        } else {
            255
        };

        Ok(Self { r, g, b, a })
    }
}

fn parse_hex_pair(
    field: &str,
    full_input: &str,
    hi: Option<&u8>,
    lo: Option<&u8>,
) -> Result<u8, ProtoError> {
    let (Some(&h), Some(&l)) = (hi, lo) else {
        return Err(ProtoError::Validation {
            field: field.to_owned(),
            reason: format!("color `{full_input}` is truncated"),
        });
    };
    let h_val = hex_nibble(h).ok_or_else(|| ProtoError::Validation {
        field: field.to_owned(),
        reason: format!("color `{full_input}` contains invalid hex digit"),
    })?;
    let l_val = hex_nibble(l).ok_or_else(|| ProtoError::Validation {
        field: field.to_owned(),
        reason: format!("color `{full_input}` contains invalid hex digit"),
    })?;
    Ok((h_val << 4) | l_val)
}

const fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// Top-level declarative configuration for Trellis Desktop (`~/.config/trellis/trellis.toml`).
///
/// Every subsection implements `Default`, so an empty TOML file produces a clean,
/// valid baseline configuration inspired by calm natural palettes and `dwl` defaults.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct TrellisConfig {
    /// Unified theme tokens propagated to compositor borders, `egui` shell, and Living Apps.
    pub theme: ThemeConfig,
    /// Display scaling preferences (`[display]`).
    pub display: DisplayConfig,
    /// Status bar geometry, placement, and module toggles.
    pub bar: BarConfig,
    /// `dwl`-style tiling defaults, gaps, focus model, and ergonomics.
    pub tiling: TilingConfig,
    /// Declarative `libinput` and keyboard behavior settings.
    pub input: InputConfig,
    /// Privacy Blackout presentation and hygiene preferences.
    pub privacy: PrivacyConfig,
    /// What happens when the battery runs low (`[power]`).
    pub power: PowerConfig,
    /// Ordered list of regex window matching rules evaluated on window creation and reload.
    pub rules: Vec<WindowRuleConfig>,
    /// Applications launched automatically inside `systemd --user` scopes on login, in
    /// addition to XDG autostart (see [`SessionConfig`]).
    pub autostart: Vec<AutostartEntry>,
    /// What the login session starts besides the compositor (`[session]`): XDG autostart,
    /// the skip list, and the polkit agent.
    pub session: SessionConfig,
    /// Co-developer workshop hooks (`[workshop]`), such as the `Super+N` quick-note command.
    pub workshop: WorkshopConfig,
    /// The AI loop's providers and their fallback order (`[ai]`), read by `trellis-ai`.
    pub ai: AiConfig,
    /// Desktop widgets (`[conjure]`).
    pub conjure: crate::conjure::ConjureConfig,
    /// What `Super+R` runs (`[launcher]`): the themed bemenu launcher or a custom command.
    pub launcher: LauncherConfig,
    /// Desktop notification popups (`[notifications]`), shown by `trellis-shell`.
    pub notifications: NotificationsConfig,
    /// A warmer screen from sunset to sunrise (`[night_light]`); off by default.
    pub night_light: crate::night_light::NightLightConfig,
    /// The user's own keyboard shortcuts (`[keys]`).
    pub keys: crate::keys::KeysConfig,
    /// What is kept of what was copied (`[clipboard]`).
    pub clipboard: ClipboardConfig,
}

impl Default for TrellisConfig {
    fn default() -> Self {
        Self {
            theme: ThemeConfig::default(),
            display: DisplayConfig::default(),
            bar: BarConfig::default(),
            tiling: TilingConfig::default(),
            input: InputConfig::default(),
            privacy: PrivacyConfig::default(),
            rules: vec![
                WindowRuleConfig {
                    name: "picture-in-picture".to_owned(),
                    title_regex: Some("(?i-u)picture[- ]in[- ]picture".to_owned()),
                    floating: Some(true),
                    sticky: Some(true),
                    ..WindowRuleConfig::default()
                },
                WindowRuleConfig {
                    name: "trellis-launcher".to_owned(),
                    app_id_regex: Some("^trellis-launcher$".to_owned()),
                    floating: Some(true),
                    ..WindowRuleConfig::default()
                },
                WindowRuleConfig {
                    name: "trellis-note".to_owned(),
                    app_id_regex: Some("^trellis-note$".to_owned()),
                    floating: Some(true),
                    ..WindowRuleConfig::default()
                },
                WindowRuleConfig {
                    name: "trellis-safe-shell".to_owned(),
                    app_id_regex: Some("^trellis-safe-shell$".to_owned()),
                    floating: Some(true),
                    ..WindowRuleConfig::default()
                },
                // Password prompts from the session's polkit agent are small dialogs: tiling
                // one would squash every other window to make room for it.
                WindowRuleConfig {
                    name: "polkit-agent".to_owned(),
                    app_id_regex: Some(POLKIT_AGENT_APP_ID_REGEX.to_owned()),
                    floating: Some(true),
                    ..WindowRuleConfig::default()
                },
            ],
            autostart: Vec::new(),
            session: SessionConfig::default(),
            workshop: WorkshopConfig::default(),
            ai: AiConfig::default(),
            conjure: crate::conjure::ConjureConfig::default(),
            launcher: LauncherConfig::default(),
            power: PowerConfig::default(),
            notifications: NotificationsConfig::default(),
            night_light: crate::night_light::NightLightConfig::default(),
            keys: crate::keys::KeysConfig::default(),
            clipboard: ClipboardConfig::default(),
        }
    }
}

impl TrellisConfig {
    /// Parses a TOML string and runs full semantic validation before returning the config.
    ///
    /// # Errors
    /// Returns [`ProtoError::TomlParse`] for syntax/type issues or [`ProtoError::Validation`]
    /// if any color, range, tag number, or regex violates desktop invariants.
    pub fn parse_and_validate(toml_str: &str) -> Result<Self, ProtoError> {
        let cfg: Self = toml::from_str(toml_str)?;
        cfg.validate()?;
        Ok(cfg)
    }

    /// Validates all semantic invariants on an in-memory configuration.
    ///
    /// # Errors
    /// Returns [`ProtoError::Validation`] pointing to the first offending field.
    pub fn validate(&self) -> Result<(), ProtoError> {
        self.theme.validate()?;
        self.display.validate()?;
        self.bar.validate()?;
        self.tiling.validate()?;
        self.input.validate()?;
        self.privacy.validate()?;
        self.power.validate()?;

        for (idx, rule) in self.rules.iter().enumerate() {
            rule.validate(idx)?;
        }
        for (idx, entry) in self.autostart.iter().enumerate() {
            entry.validate(idx)?;
            if self
                .autostart
                .iter()
                .take(idx)
                .any(|earlier| earlier.name == entry.name)
            {
                return Err(ProtoError::Validation {
                    field: format!("autostart[{idx}].name"),
                    reason: format!("duplicate autostart name `{}`", entry.name),
                });
            }
        }
        self.session.validate()?;
        self.workshop.validate()?;
        self.ai.validate()?;
        self.conjure.validate()?;
        self.launcher.validate()?;
        self.notifications.validate()?;
        self.clipboard.validate()?;
        self.night_light.validate()?;
        self.keys.validate()?;
        Ok(())
    }

    /// Serializes this configuration to formatted TOML.
    ///
    /// # Errors
    /// Returns [`ProtoError::TomlSerialize`] if serialization fails.
    pub fn to_toml_string(&self) -> Result<String, ProtoError> {
        Ok(toml::to_string_pretty(self)?)
    }

    /// Generates the JSON Schema for [`TrellisConfig`].
    ///
    /// This schema is exposed directly to AI agents and editor tooling so proposed config
    /// edits conform to exact field names and value types.
    #[must_use]
    pub fn json_schema() -> schemars::Schema {
        schemars::schema_for!(Self)
    }
}

/// Unified color, typography, and border tokens shared across the desktop.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct ThemeConfig {
    /// Background surface color for the status bar and shell panels (`#RRGGBB[AA]`).
    pub background: String,
    /// Primary foreground text color (`#RRGGBB[AA]`).
    pub foreground: String,
    /// Secondary muted text color (`#RRGGBB[AA]`).
    pub muted: String,
    /// Primary accent color (active tags, focused highlights, interactive controls).
    pub accent: String,
    /// `accent` from sunset to sunrise (`#RRGGBB[AA]`). Unset: `accent` day and night.
    pub accent_night: Option<String>,
    /// Compositor border color for the focused window.
    pub border_focused: String,
    /// `border_focused` from sunset to sunrise (`#RRGGBB[AA]`); its gradient then ends in a
    /// lighter tint of it. Unset: `border_focused` day and night.
    pub border_focused_night: Option<String>,
    /// Compositor border color for unfocused windows.
    pub border_unfocused: String,
    /// Highlight color for urgent/attention-requesting windows and error badges.
    pub urgent: String,
    /// Compositor-rendered border and badge color when Privacy Blackout Mode is active.
    pub privacy_indicator: String,
    /// Window border thickness in logical pixels (`0..=32`).
    pub border_px: u16,
    /// Window corner radius in logical pixels (`0..=48`; `0` for square corners). Fullscreen
    /// windows are always square.
    pub corner_radius_px: u16,
    /// Draw the focused window's border as a subtle diagonal gradient that starts at
    /// `border_focused`. `false` draws it in that one color.
    pub border_gradient: bool,
    /// Color the focused border's gradient ends at (`#RRGGBB[AA]`). Unset: a lighter tint of
    /// `border_focused`.
    pub border_focused_end: Option<String>,
    /// Draw a soft shadow under floating windows and popup menus.
    pub shadow: bool,
    /// How far the shadow reaches, in logical pixels (`0..=96`).
    pub shadow_size_px: u16,
    /// Shadow color; its alpha is the shadow's strength next to the window (`#RRGGBBAA`).
    pub shadow_color: String,
    /// Picture behind the windows (PNG or JPEG; absolute or `~/...`), scaled to cover the
    /// output. Unset, or if it cannot be read: a gradient made from `background` and `accent`.
    pub wallpaper: Option<String>,
    /// Picture behind the windows from sunset to sunrise; the two fade into each other within a
    /// minute. Unset: `wallpaper` day and night. If the pictures show the same scene and one is
    /// a cropped version of the other (same width or same height), they are lined up.
    pub wallpaper_night: Option<String>,
    /// Animate windows opening, closing, moving and resizing, and tag switches.
    pub animations: bool,
    /// Length of those animations in milliseconds (`0..=500`; `0` is the same as
    /// `animations = false`).
    pub animation_ms: u16,
    /// Base UI font family for shell surfaces (note popup, lock screen), resolved through
    /// fontconfig: a family name (`"Inter"`, `"Noto Sans"`) or a generic alias
    /// (`"sans-serif"`, the default, which follows the system's own default sans). Must be
    /// non-blank, at most [`MAX_FONT_FAMILY_CHARS`] characters, with no control characters.
    /// If nothing can be loaded the shell falls back to its built-in pixel font.
    pub font_family: String,
    /// Base UI font size in points (`8.0..=36.0`).
    pub font_size_pt: f32,
    /// What counts as day and night for the `*_night` keys (default: sunrise and sunset at the
    /// time zone's city).
    #[serde(skip_serializing_if = "crate::daylight::is_default")]
    pub daylight: DaylightConfig,
}

impl Default for ThemeConfig {
    fn default() -> Self {
        // Calm forest/cedar palette inspired by natural wood & moss tones.
        Self {
            background: "#1c201d".to_owned(),
            foreground: "#e6ebe4".to_owned(),
            muted: "#8f9b8e".to_owned(),
            accent: "#7ea87b".to_owned(),
            accent_night: None,
            border_focused: "#7ea87b".to_owned(),
            border_focused_night: None,
            border_unfocused: "#363d37".to_owned(),
            urgent: "#d97757".to_owned(),
            privacy_indicator: "#c45c5c".to_owned(),
            border_px: 2,
            corner_radius_px: 10,
            border_gradient: true,
            border_focused_end: None,
            shadow: true,
            shadow_size_px: 28,
            shadow_color: "#00000080".to_owned(),
            wallpaper: None,
            wallpaper_night: None,
            animations: true,
            animation_ms: 160,
            font_family: "sans-serif".to_owned(),
            font_size_pt: 13.0,
            daylight: DaylightConfig::default(),
        }
    }
}

impl ThemeConfig {
    /// Validates all hex colors, border thickness, look keys, and font size bounds.
    ///
    /// # Errors
    /// Returns [`ProtoError::Validation`] if any theme token is invalid.
    pub fn validate(&self) -> Result<(), ProtoError> {
        let _ = RgbaColor::parse_hex("theme.background", &self.background)?;
        let _ = RgbaColor::parse_hex("theme.foreground", &self.foreground)?;
        let _ = RgbaColor::parse_hex("theme.muted", &self.muted)?;
        let _ = RgbaColor::parse_hex("theme.accent", &self.accent)?;
        let _ = RgbaColor::parse_hex("theme.border_focused", &self.border_focused)?;
        let _ = RgbaColor::parse_hex("theme.border_unfocused", &self.border_unfocused)?;
        let _ = RgbaColor::parse_hex("theme.urgent", &self.urgent)?;
        let _ = RgbaColor::parse_hex("theme.privacy_indicator", &self.privacy_indicator)?;

        if self.border_px > MAX_BORDER_PX {
            return Err(ProtoError::Validation {
                field: "theme.border_px".to_owned(),
                reason: format!(
                    "border_px {} exceeds maximum {MAX_BORDER_PX}",
                    self.border_px
                ),
            });
        }
        crate::look_config::validate_look(self)?;
        validate_font_family("theme.font_family", &self.font_family)?;
        if !self.font_size_pt.is_finite() || self.font_size_pt < 8.0 || self.font_size_pt > 36.0 {
            return Err(ProtoError::Validation {
                field: "theme.font_size_pt".to_owned(),
                reason: format!(
                    "font_size_pt {} must be finite and within 8.0..=36.0",
                    self.font_size_pt
                ),
            });
        }
        Ok(())
    }
}

/// Checks a font family name before it reaches fontconfig.
///
/// Rejects blank names, names longer than [`MAX_FONT_FAMILY_CHARS`] characters, and any
/// control character (a NUL or newline could otherwise split the lookup). Fontconfig pattern
/// syntax (`:`, `,`, `-`) is allowed here because the shell escapes it before matching.
///
/// # Errors
/// Returns [`ProtoError::Validation`] naming `field` when the name is unusable.
pub fn validate_font_family(field: &str, family: &str) -> Result<(), ProtoError> {
    let reason = if family.trim().is_empty() {
        Some("font_family must not be empty".to_owned())
    } else if family.chars().count() > MAX_FONT_FAMILY_CHARS {
        Some(format!(
            "font_family must be at most {MAX_FONT_FAMILY_CHARS} characters"
        ))
    } else if family.chars().any(char::is_control) {
        Some("font_family must not contain control characters".to_owned())
    } else {
        None
    };
    reason.map_or(Ok(()), |reason| {
        Err(ProtoError::Validation {
            field: field.to_owned(),
            reason,
        })
    })
}

/// Screen edge where the status bar anchors via `wlr-layer-shell-v1`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum BarEdge {
    /// Anchored to the top edge of the output.
    Top,
    /// Anchored to the bottom edge of the output.
    Bottom,
}

/// Built-in status bar module identifiers that can be switched off in TOML. Their order has no effect.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum BarModule {
    /// 1–9 tag strip and active `dwl` layout symbol.
    Tags,
    /// Focused window title.
    WindowTitle,
    /// Built-in AI provider, voice state, and quota pill.
    AiStatus,
    /// Local system clock formatted via [`BarConfig::clock_format`].
    Clock,
    /// System tray (`StatusNotifierItem` icons: `nm-applet --indicator`, `KeePassXC`, ...),
    /// drawn just left of the clock.
    Tray,
}

/// How the status bar's right-hand widgets (AI, volume, battery, stay awake, tools) look.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum BarStyle {
    /// An icon beside each value, with the words in hover tooltips (the default).
    #[default]
    Icons,
    /// Words only: `Volume 80%`, `Battery 83%`, `AI Claude`.
    Text,
    /// An icon in front of each of the [`Self::Text`] labels.
    IconsAndText,
}

/// Declarative display scaling settings.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct DisplayConfig {
    /// Optional integer `HiDPI` scale override (`1..=4`); omit (`None`) for automatic DPI scaling.
    pub scale: Option<u32>,
}

impl DisplayConfig {
    /// Validates optional display scaling override bounds (`1..=4`).
    ///
    /// # Errors
    /// Returns [`ProtoError::Validation`] if `scale` is set outside `1..=4`.
    pub fn validate(&self) -> Result<(), ProtoError> {
        if let Some(scale) = self.scale
            && !(1..=4).contains(&scale)
        {
            return Err(ProtoError::Validation {
                field: "display.scale".to_owned(),
                reason: format!("scale {scale} must be within 1..=4"),
            });
        }
        Ok(())
    }
}

/// Declarative configuration for the `trellis-shell` status bar.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct BarConfig {
    /// Whether the status bar is visible.
    pub enabled: bool,
    /// Screen edge where the status bar is docked.
    pub edge: BarEdge,
    /// Status bar height in logical pixels (`16..=128`).
    pub height_px: u16,
    /// Font family for status bar text, resolved through fontconfig like
    /// [`ThemeConfig::font_family`] (e.g., `"Inter"`, `"JetBrains Mono"`, `"monospace"`).
    /// Defaults to `"sans-serif"`; same validation rules as the theme family.
    pub font_family: String,
    /// Font size in points for status bar text (`6.0..=36.0`; defaults to `11.0`).
    pub font_size_pt: f32,
    /// Icons, words, or both for the right-hand widgets (`"icons"` by default, `"text"`,
    /// `"icons_and_text"`).
    pub style: BarStyle,
    /// Enabled built-in status bar modules.
    pub modules: Vec<BarModule>,
    /// `chrono` format string used when [`BarModule::Clock`] is present.
    pub clock_format: String,
}

impl Default for BarConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            edge: BarEdge::Top,
            height_px: 28,
            font_family: "sans-serif".to_owned(),
            font_size_pt: 11.0,
            style: BarStyle::Icons,
            modules: vec![
                BarModule::Tags,
                BarModule::WindowTitle,
                BarModule::AiStatus,
                BarModule::Tray,
                BarModule::Clock,
            ],
            clock_format: "%a %b %d  %H:%M".to_owned(),
        }
    }
}

impl BarConfig {
    /// Returns `true` if `module` is included in [`Self::modules`].
    #[must_use]
    pub fn has_module(&self, module: BarModule) -> bool {
        self.modules.contains(&module)
    }

    /// Validates bar dimensions, font bounds, and non-empty clock formatting.
    ///
    /// # Errors
    /// Returns [`ProtoError::Validation`] if `height_px`, `font_size_pt`, `font_family`, or
    /// `clock_format` is invalid.
    pub fn validate(&self) -> Result<(), ProtoError> {
        if self.height_px < MIN_BAR_HEIGHT_PX || self.height_px > MAX_BAR_HEIGHT_PX {
            return Err(ProtoError::Validation {
                field: "bar.height_px".to_owned(),
                reason: format!(
                    "height_px {} must be within {MIN_BAR_HEIGHT_PX}..={MAX_BAR_HEIGHT_PX}",
                    self.height_px
                ),
            });
        }
        validate_font_family("bar.font_family", &self.font_family)?;
        if !self.font_size_pt.is_finite() || self.font_size_pt < 6.0 || self.font_size_pt > 36.0 {
            return Err(ProtoError::Validation {
                field: "bar.font_size_pt".to_owned(),
                reason: format!(
                    "font_size_pt {} must be finite and within 6.0..=36.0",
                    self.font_size_pt
                ),
            });
        }
        if self.has_module(BarModule::Clock) && self.clock_format.trim().is_empty() {
            return Err(ProtoError::Validation {
                field: "bar.clock_format".to_owned(),
                reason: "clock_format cannot be empty when the clock module is enabled".to_owned(),
            });
        }
        if !is_valid_clock_format(&self.clock_format) {
            return Err(ProtoError::Validation {
                field: "bar.clock_format".to_owned(),
                reason: format!(
                    "clock_format {:?} is not a valid chrono strftime format",
                    self.clock_format
                ),
            });
        }
        Ok(())
    }
}

/// Pointer-to-keyboard focus policy in `trellis-comp`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FocusPolicy {
    /// Moving the pointer into a window focuses it automatically (`dwl` default).
    FocusFollowsMouse,
    /// Clicking inside a window is required to change keyboard focus.
    ClickToFocus,
}

/// Where a new tiled window goes in the tiling order (`tiling.new_window`).
///
/// Modelled on Hyprland's master layout (`master:new_status`, `new_on_top`, `new_on_active`),
/// reduced to the three choices people use. Windows that are not tiled when they open (dialogs,
/// rule-floated windows, scratchpads), an app that takes its terminal's place, and windows put
/// back after a reload are not affected.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum NewWindowPlacement {
    /// After all other windows (the last place in the stack).
    #[default]
    End,
    /// Before all other windows: it becomes the master, as in `dwl` and Awesome.
    Master,
    /// Right after the focused window, when that one is tiled on the same output and tag; else
    /// as [`Self::End`].
    AfterFocused,
}

/// What master windows do while no other window is beside them (`tiling.master_fill`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MasterFill {
    /// Take all the room.
    #[default]
    Expand,
    /// Keep the width of the master area, in the middle.
    Keep,
}

/// `dwl`-inspired tiling layout and ergonomic settings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct TilingConfig {
    /// Default fraction of output width occupied by the master stack (`0.1..=0.9`).
    pub mfact: f32,
    /// Default number of windows in the master stack (`0..=16`). With 0 there is no master
    /// area and the other windows have all the room.
    pub nmaster: u8,
    /// In how many columns (rows, for the layouts that stack them) the windows beside the
    /// master area stand (`1..=8`).
    pub column_count: u8,
    /// What the master windows do while there are no others: take all the room, or keep their
    /// usual width in the middle.
    pub master_fill: MasterFill,
    /// The layouts the next and previous layout keys walk through, in this order. Empty: all
    /// of them. A name the compositor does not have is skipped.
    pub layout_cycle: Vec<LayoutId>,
    /// The layout a workspace starts in, unless [`Self::tag_layouts`] names another for it. A
    /// layout id such as `tile`, `monocle` or `floating`; one the compositor does not have is
    /// reported in its log and `tile` is used.
    pub default_layout: LayoutId,
    /// The layout single workspaces start in, by tag number (`"1"` to `"9"`), for example
    /// `3 = "monocle"`. A layout chosen later with a key is remembered until the session ends
    /// and wins over this.
    pub tag_layouts: BTreeMap<String, LayoutId>,
    /// Inner gap between tiled windows in logical pixels (`0..=128`).
    pub inner_gap_px: u16,
    /// Outer gap between tiled windows and output edges in logical pixels (`0..=128`).
    pub outer_gap_px: u16,
    /// Only its default is accepted: [`InputConfig::focus_follows_mouse`] is the switch.
    pub focus_policy: FocusPolicy,
    /// Whether the pointer moves to the middle of a window that was chosen with a key, unless
    /// it is over that window already.
    pub warp_pointer: bool,
    /// Whether GUI applications launched from a terminal temporarily swallow that terminal tile.
    pub enable_window_swallowing: bool,
    /// Whether a new window opened from a group becomes a tab of it.
    pub group_new_windows: bool,
    /// Where a new tiled window goes: `end` (the default), `master` or `after_focused`.
    pub new_window: NewWindowPlacement,
}

impl Default for TilingConfig {
    fn default() -> Self {
        Self {
            mfact: 0.55,
            nmaster: 1,
            column_count: 1,
            master_fill: MasterFill::Expand,
            layout_cycle: Vec::new(),
            default_layout: LayoutId::TILE,
            tag_layouts: BTreeMap::new(),
            inner_gap_px: 8,
            outer_gap_px: 10,
            focus_policy: FocusPolicy::FocusFollowsMouse,
            warp_pointer: false,
            enable_window_swallowing: true,
            group_new_windows: true,
            new_window: NewWindowPlacement::End,
        }
    }
}

impl TilingConfig {
    /// The layout a workspace that shows `tag_mask` starts in: its own
    /// ([`Self::own_layout_for_tags`]), else [`Self::default_layout`].
    #[must_use]
    pub fn layout_for_tags(&self, tag_mask: u16) -> LayoutId {
        self.own_layout_for_tags(tag_mask)
            .unwrap_or(self.default_layout)
    }

    /// The entry of [`Self::tag_layouts`] for a workspace that shows `tag_mask`, if exactly one
    /// tag is shown and it has one.
    #[must_use]
    pub fn own_layout_for_tags(&self, tag_mask: u16) -> Option<LayoutId> {
        let single = tag_mask.is_power_of_two() && tag_mask.trailing_zeros() < 9;
        single
            .then(|| tag_mask.trailing_zeros().saturating_add(1).to_string())
            .and_then(|tag| self.tag_layouts.get(&tag).copied())
    }

    /// Validates `mfact`, `nmaster`, and gap pixel limits.
    ///
    /// # Errors
    /// Returns [`ProtoError::Validation`] if any tiling parameter falls outside safe bounds.
    pub fn validate(&self) -> Result<(), ProtoError> {
        if self.focus_policy != FocusPolicy::FocusFollowsMouse {
            return Err(ProtoError::Validation {
                field: "tiling.focus_policy".to_owned(),
                reason: "to focus windows by click only, set `focus_follows_mouse = false` under \
                         `[input]` and take this line out"
                    .to_owned(),
            });
        }
        if !self.mfact.is_finite() || self.mfact < MIN_MFACT || self.mfact > MAX_MFACT {
            return Err(ProtoError::Validation {
                field: "tiling.mfact".to_owned(),
                reason: format!(
                    "mfact {} must be finite and within {MIN_MFACT}..={MAX_MFACT}",
                    self.mfact
                ),
            });
        }
        if !(MIN_NMASTER..=MAX_NMASTER).contains(&self.nmaster) {
            return Err(ProtoError::Validation {
                field: "tiling.nmaster".to_owned(),
                reason: format!(
                    "nmaster {} must be within {MIN_NMASTER}..={MAX_NMASTER}",
                    self.nmaster
                ),
            });
        }
        if self.column_count < 1 || self.column_count > MAX_COLUMN_COUNT {
            return Err(ProtoError::Validation {
                field: "tiling.column_count".to_owned(),
                reason: format!(
                    "column_count {} must be within 1..={MAX_COLUMN_COUNT}",
                    self.column_count
                ),
            });
        }
        if self.layout_cycle.len() > MAX_LAYOUT_CYCLE {
            return Err(ProtoError::Validation {
                field: "tiling.layout_cycle".to_owned(),
                reason: format!("at most {MAX_LAYOUT_CYCLE} layouts"),
            });
        }
        for tag in self.tag_layouts.keys() {
            if !matches!(tag.parse::<u8>(), Ok(1..=9)) || tag.len() != 1 {
                return Err(ProtoError::Validation {
                    field: format!("tiling.tag_layouts.{tag}"),
                    reason: "the key is a tag number from 1 to 9".to_owned(),
                });
            }
        }
        if self.inner_gap_px > MAX_GAP_PX {
            return Err(ProtoError::Validation {
                field: "tiling.inner_gap_px".to_owned(),
                reason: format!(
                    "inner_gap_px {} exceeds maximum {MAX_GAP_PX}",
                    self.inner_gap_px
                ),
            });
        }
        if self.outer_gap_px > MAX_GAP_PX {
            return Err(ProtoError::Validation {
                field: "tiling.outer_gap_px".to_owned(),
                reason: format!(
                    "outer_gap_px {} exceeds maximum {MAX_GAP_PX}",
                    self.outer_gap_px
                ),
            });
        }
        Ok(())
    }
}

/// How a clickpad decides which button a physical press is (libinput click method).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TouchpadClickMethod {
    /// The device's own libinput default (button areas on most non-Apple clickpads), which is
    /// also what GNOME/KDE use unless configured otherwise.
    #[default]
    Default,
    /// Bottom-right corner press = right click, bottom-middle = middle click.
    ButtonAreas,
    /// Number of fingers decides: two fingers pressed = right click, three = middle click.
    Clickfinger,
}

/// Declarative keyboard, pointer, and touchpad gesture settings.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct InputConfig {
    /// Keyboard layouts, each with its variant in brackets: `"us"`, `"us(dvorak), de"`; four at
    /// most. Empty: the system's (see [`crate::keyboard`]).
    pub xkb_layout: String,
    /// XKB options, such as `"ctrl:nocaps"` or, to switch between layouts,
    /// `"grp:alt_shift_toggle"`. Empty: the system's.
    pub xkb_options: String,
    /// Key repeat rate in keys per second (`1..=200`).
    pub repeat_rate: u16,
    /// Key repeat initial delay in milliseconds (`100..=2000`).
    pub repeat_delay_ms: u16,
    /// Enable tap-to-click on touchpads.
    pub touchpad_tap_to_click: bool,
    /// Enable natural (reverse) scrolling on touchpads.
    pub touchpad_natural_scroll: bool,
    /// Clickpad click method (`"default"`, `"button_areas"`, or `"clickfinger"`).
    pub touchpad_click_method: TouchpadClickMethod,
    /// Three fingers sideways on the touchpad go to the workspace before or after this one.
    pub three_finger_tag_swipe: bool,
    /// Automatically focus windows when the pointer enters them (sloppy focus-follows-mouse).
    pub focus_follows_mouse: bool,
    /// The power button opens the power menu. `false` leaves the button to `systemd-logind`,
    /// which normally shuts down at once.
    pub power_button_menu: bool,
    /// A window moved with the mouse sticks to the edges of the free area when it is less than
    /// this many pixels away (`0..=100`; `0` turns that off).
    pub drag_snap_px: u16,
}

impl Default for InputConfig {
    fn default() -> Self {
        Self {
            xkb_layout: String::new(),
            xkb_options: String::new(),
            repeat_rate: 25,
            repeat_delay_ms: 400,
            touchpad_tap_to_click: true,
            touchpad_natural_scroll: true,
            touchpad_click_method: TouchpadClickMethod::Default,
            three_finger_tag_swipe: true,
            focus_follows_mouse: true,
            power_button_menu: true,
            drag_snap_px: 10,
        }
    }
}

impl InputConfig {
    /// Validates keyboard layout presence and repeat bounds.
    ///
    /// # Errors
    /// Returns [`ProtoError::Validation`] if a layout or option cannot be one, or repeat timings
    /// are invalid.
    pub fn validate(&self) -> Result<(), ProtoError> {
        KeyboardLayouts::parse(&self.xkb_layout, &self.xkb_options).map_err(|why| {
            ProtoError::Validation {
                field: "input.xkb_layout or input.xkb_options".to_owned(),
                reason: why,
            }
        })?;
        if self.repeat_rate == 0 || self.repeat_rate > 200 {
            return Err(ProtoError::Validation {
                field: "input.repeat_rate".to_owned(),
                reason: format!("repeat_rate {} must be within 1..=200", self.repeat_rate),
            });
        }
        if self.repeat_delay_ms < 100 || self.repeat_delay_ms > 2000 {
            return Err(ProtoError::Validation {
                field: "input.repeat_delay_ms".to_owned(),
                reason: format!(
                    "repeat_delay_ms {} must be within 100..=2000",
                    self.repeat_delay_ms
                ),
            });
        }
        if self.drag_snap_px > 100 {
            return Err(ProtoError::Validation {
                field: "input.drag_snap_px".to_owned(),
                reason: format!("drag_snap_px {} must be within 0..=100", self.drag_snap_px),
            });
        }
        Ok(())
    }
}

/// Privacy Blackout presentation and hygiene configuration.
///
/// Note: Whether Privacy Blackout is *currently active* is owned exclusively by
/// `trellis-comp` and is intentionally NOT stored in hot-reloadable TOML so no config
/// rewrite can turn Privacy Mode off.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct PrivacyConfig {
    /// Automatically engage Privacy Blackout whenever `ext-session-lock-v1` is active.
    pub blackout_on_screen_lock: bool,
    /// Mask clipboard reads from AI clients after leaving Privacy Mode until the next copy.
    pub mask_clipboard_after_blackout: bool,
    /// Thickness of the compositor-rendered privacy frame border in pixels (`1..=16`).
    pub indicator_border_px: u16,
    /// Seconds of user inactivity before automatic `ext-session-lock-v1` engagement (`0..=86_400`; `0` disables).
    pub idle_lock_timeout_secs: u64,
    /// Seconds without input on the lock screen before the displays power off (`0..=86_400`;
    /// `0` disables). Any input wakes them.
    pub screen_off_locked_secs: u64,
    /// Seconds without input before the displays power off while unlocked (`0..=86_400`;
    /// `0`, the default, disables: an idle desktop locks first, then goes dark). Going dark
    /// this way also locks the session, even when `idle_lock_timeout_secs` is longer or `0`.
    pub screen_off_idle_secs: u64,
    /// Seconds without input before the displays power off while manual stay-awake is on
    /// (`0..=86_400`, default `600`; `0` disables). They wake unlocked. A playing video (an
    /// app's idle inhibitor) keeps them on.
    pub screen_off_awake_secs: u64,
    /// Battery charge in percent (`0..=100`, default `15`; `0` disables) at which Trellis warns
    /// while stay-awake blocks sleep and the battery is discharging.
    pub awake_battery_warn_pct: u8,
    /// Battery charge in percent (`0..=100`, default `10`; `0` disables) at which stay-awake
    /// turns itself off while it blocks sleep and the battery is discharging, so the laptop can
    /// sleep again. Must not exceed `awake_battery_warn_pct` when both are set.
    pub awake_battery_release_pct: u8,
    /// More programs whose windows are black in every screenshot and shared screen and whose
    /// titles the AI does not get, by `app_id`. Password managers always are
    /// ([`crate::private_windows`]).
    pub private_windows: Vec<String>,
    /// The finger the lock screen checks for fingerprint unlock (an fprintd name such as
    /// `"right-index-finger"`). Unset: fprintd's "any finger", which readers that cannot
    /// search every stored print (Match-on-Chip sensors such as ELAN `04f3:0c4c`) silently
    /// narrow to the first enrolled finger.
    pub fingerprint_finger: Option<String>,
    /// Stay-awake level the compositor starts a login with (`"off"`, the default; `"idle"`
    /// or `"on"`: no idle lock; `"sleep"`: also block suspend and lid-close
    /// sleep; `"screen"`: also keep the screen on). Applied at login only: a live edit does not override `trellis-awake` or the
    /// keybinding, and an in-session reload keeps the level that was on.
    pub stay_awake_default: crate::stay_awake::StayAwakeLevel,
}

/// The finger names fprintd accepts (`fprintd-verify -f`, `net.reactivated.Fprint`).
pub const FPRINT_FINGERS: [&str; 10] = [
    "left-thumb",
    "left-index-finger",
    "left-middle-finger",
    "left-ring-finger",
    "left-little-finger",
    "right-thumb",
    "right-index-finger",
    "right-middle-finger",
    "right-ring-finger",
    "right-little-finger",
];

impl Default for PrivacyConfig {
    fn default() -> Self {
        Self {
            blackout_on_screen_lock: true,
            mask_clipboard_after_blackout: true,
            indicator_border_px: 3,
            idle_lock_timeout_secs: 300,
            screen_off_locked_secs: 30,
            screen_off_idle_secs: 0,
            screen_off_awake_secs: 600,
            awake_battery_warn_pct: 15,
            awake_battery_release_pct: 10,
            private_windows: Vec::new(),
            fingerprint_finger: None,
            stay_awake_default: crate::stay_awake::StayAwakeLevel::Off,
        }
    }
}

impl PrivacyConfig {
    /// Validates the indicator border, the timeouts and the battery thresholds.
    ///
    /// # Errors
    /// Returns [`ProtoError::Validation`] if `indicator_border_px` is `0` or exceeds `16`, a
    /// timeout exceeds `86_400`, a battery threshold exceeds `100`, or the battery release
    /// threshold is above a nonzero warning threshold.
    pub fn validate(&self) -> Result<(), ProtoError> {
        if self.indicator_border_px == 0 || self.indicator_border_px > 16 {
            return Err(ProtoError::Validation {
                field: "privacy.indicator_border_px".to_owned(),
                reason: format!(
                    "indicator_border_px {} must be within 1..=16",
                    self.indicator_border_px
                ),
            });
        }
        if let Some(finger) = &self.fingerprint_finger
            && !FPRINT_FINGERS.contains(&finger.as_str())
        {
            return Err(ProtoError::Validation {
                field: "privacy.fingerprint_finger".to_owned(),
                reason: format!(
                    "{finger:?} is not a finger name; use one of {}",
                    FPRINT_FINGERS.join(", ")
                ),
            });
        }
        for (field, secs) in [
            (
                "privacy.screen_off_locked_secs",
                self.screen_off_locked_secs,
            ),
            ("privacy.screen_off_idle_secs", self.screen_off_idle_secs),
            ("privacy.screen_off_awake_secs", self.screen_off_awake_secs),
        ] {
            if secs > 86_400 {
                return Err(ProtoError::Validation {
                    field: field.to_owned(),
                    reason: format!("{secs} must not exceed 86400 seconds"),
                });
            }
        }
        if self.idle_lock_timeout_secs > 86_400 {
            return Err(ProtoError::Validation {
                field: "privacy.idle_lock_timeout_secs".to_owned(),
                reason: format!(
                    "idle_lock_timeout_secs {} must not exceed 86400 seconds",
                    self.idle_lock_timeout_secs
                ),
            });
        }
        self.validate_awake_battery()
    }

    /// Checks the stay-awake battery thresholds.
    fn validate_awake_battery(&self) -> Result<(), ProtoError> {
        let (warn, release) = (self.awake_battery_warn_pct, self.awake_battery_release_pct);
        for (field, pct) in [
            ("privacy.awake_battery_warn_pct", warn),
            ("privacy.awake_battery_release_pct", release),
        ] {
            if pct > 100 {
                return Err(ProtoError::Validation {
                    field: field.to_owned(),
                    reason: format!("{pct} must not exceed 100 percent"),
                });
            }
        }
        if warn > 0 && release > warn {
            return Err(ProtoError::Validation {
                field: "privacy.awake_battery_release_pct".to_owned(),
                reason: format!("{release} must not exceed awake_battery_warn_pct ({warn})"),
            });
        }
        Ok(())
    }
}

/// Declarative regex rule evaluated against newly mapped or updated windows.
///
/// What a rule says holds when a window opens; after that the window is the user's.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WindowRuleConfig {
    /// Human-readable rule identifier (for diagnostics and AI diffs).
    pub name: String,
    /// Optional regex matched against Wayland `app_id` (or `XWayland` class).
    pub app_id_regex: Option<String>,
    /// Optional regex matched against window title.
    pub title_regex: Option<String>,
    /// Optional 1-based tag (`1..=9`) to assign matching windows.
    pub tag: Option<u8>,
    /// Optional override forcing floating (`true`) or tiled (`false`).
    pub floating: Option<bool>,
    /// Optional override pinning the window across all tags (`true`).
    pub sticky: Option<bool>,
    /// Optional named scratchpad bucket (e.g., `"terminal"` or `"btop2"`).
    pub scratchpad: Option<String>,
    /// Width and height of a floating window, each in pixels (`400`) or as a part of the
    /// screen (`"40%"`). A tiled window takes it when it is made to float.
    pub size: Option<[Length; 2]>,
    /// Where a floating window opens: `"bottom-right"`, `"center"`, … or `[x, y]`.
    pub place: Option<FloatPlace>,
    /// Which tile a window gets: `"master"` (the large one) or `"side"`.
    pub slot: Option<TileSlot>,
    /// Its share of the row or column it is tiled in; `1.0` is an equal one, `2.0` twice that.
    pub share: Option<f32>,
    /// `true`: it becomes a tab of a window of the same rule on its workspace. `false`: it
    /// never joins a group by itself.
    pub tabs: Option<bool>,
    /// The screen it opens on, by its connector (`"HDMI-A-1"`). Without that screen it opens on
    /// the one in use, and moves over when the screen is connected.
    pub output: Option<String>,
}

/// Least and greatest [`WindowRuleConfig::share`].
pub const RULE_SHARE_RANGE: std::ops::RangeInclusive<f32> = 0.01..=10.0;

impl WindowRuleConfig {
    fn validate_placement(&self, index: usize) -> Result<(), ProtoError> {
        let refuse = |field: &str, reason: String| {
            Err(ProtoError::Validation {
                field: format!("rules[{index}].{field}"),
                reason,
            })
        };
        for length in self.size.iter().flatten() {
            if length.of(1000).is_none_or(|pixels| pixels == 0) {
                return refuse(
                    "size",
                    "each side is a number of pixels (400) or a part from \"1%\" to \"100%\""
                        .to_owned(),
                );
            }
        }
        if let Some(share) = self.share
            && !RULE_SHARE_RANGE.contains(&share)
        {
            let (least, most) = (RULE_SHARE_RANGE.start(), RULE_SHARE_RANGE.end());
            return refuse("share", format!("{share} must be within {least}..={most}"));
        }
        if self
            .output
            .as_ref()
            .is_some_and(|name| name.trim().is_empty())
        {
            return refuse("output", "the name of a screen cannot be blank".to_owned());
        }
        Ok(())
    }

    /// Validates rule identity, matcher presence, regex syntax, and tag bounds.
    ///
    /// # Errors
    /// Returns [`ProtoError::Validation`] if the rule is malformed or matches nothing.
    pub fn validate(&self, index: usize) -> Result<(), ProtoError> {
        if self.name.trim().is_empty() {
            return Err(ProtoError::Validation {
                field: format!("rules[{index}].name"),
                reason: "window rule name cannot be empty".to_owned(),
            });
        }
        if self.app_id_regex.is_none() && self.title_regex.is_none() {
            return Err(ProtoError::Validation {
                field: format!("rules[{index}]"),
                reason: "window rule must specify at least one of `app_id_regex` or `title_regex`"
                    .to_owned(),
            });
        }
        if let Some(ref pat) = self.app_id_regex {
            Regex::new(pat).map_err(|err| ProtoError::Validation {
                field: format!("rules[{index}].app_id_regex"),
                reason: format!("invalid regex `{pat}`: {err}"),
            })?;
        }
        if let Some(ref pat) = self.title_regex {
            Regex::new(pat).map_err(|err| ProtoError::Validation {
                field: format!("rules[{index}].title_regex"),
                reason: format!("invalid regex `{pat}`: {err}"),
            })?;
        }
        if let Some(tag) = self.tag
            && !(MIN_TAG_NUMBER..=MAX_TAG_NUMBER).contains(&tag)
        {
            return Err(ProtoError::Validation {
                field: format!("rules[{index}].tag"),
                reason: format!("tag {tag} must be within {MIN_TAG_NUMBER}..={MAX_TAG_NUMBER}"),
            });
        }
        if let Some(ref sp) = self.scratchpad
            && sp.trim().is_empty()
        {
            return Err(ProtoError::Validation {
                field: format!("rules[{index}].scratchpad"),
                reason: "scratchpad name cannot be blank".to_owned(),
            });
        }
        self.validate_placement(index)
    }
}

/// Wayland `app_id`s of the known polkit agents' password dialogs (KDE, GNOME, `LXQt`, MATE),
/// floated by the default `polkit-agent` window rule.
pub const POLKIT_AGENT_APP_ID_REGEX: &str = r"^(org\.kde\.polkit-kde-authentication-agent-1|polkit-gnome-authentication-agent-1|lxqt-policykit-agent|polkit-mate-authentication-agent-1)$";

/// Longest accepted [`AutostartEntry::name`].
pub const MAX_AUTOSTART_NAME_BYTES: usize = 128;

/// Application launched automatically on session startup inside a `systemd --user` scope.
///
/// Started once per login by `trellis-comp --session`, together with XDG autostart entries,
/// under the same reload rules (see `trellis-comp`'s `autostart` module).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AutostartEntry {
    /// Logical name, unique among `[[autostart]]` entries; the systemd scope is
    /// `app-trellis-<name, escaped>-<random>.scope`.
    pub name: String,
    /// Executable path or binary name.
    pub command: String,
    /// Optional CLI arguments passed to `command`.
    #[serde(default)]
    pub args: Vec<String>,
}

impl AutostartEntry {
    /// Validates that autostart `name` and `command` are non-empty, and that `name` has no
    /// control characters and is at most [`MAX_AUTOSTART_NAME_BYTES`].
    ///
    /// # Errors
    /// Returns [`ProtoError::Validation`] if either string is blank or `name` is malformed.
    pub fn validate(&self, index: usize) -> Result<(), ProtoError> {
        if self.name.trim().is_empty() {
            return Err(ProtoError::Validation {
                field: format!("autostart[{index}].name"),
                reason: "autostart entry name cannot be empty".to_owned(),
            });
        }
        if self.name.chars().any(char::is_control) || self.name.len() > MAX_AUTOSTART_NAME_BYTES {
            return Err(ProtoError::Validation {
                field: format!("autostart[{index}].name"),
                reason: format!(
                    "autostart entry name must have no control characters and at most \
                     {MAX_AUTOSTART_NAME_BYTES} bytes"
                ),
            });
        }
        if self.command.trim().is_empty() {
            return Err(ProtoError::Validation {
                field: format!("autostart[{index}].command"),
                reason: "autostart entry command cannot be empty".to_owned(),
            });
        }
        Ok(())
    }
}

/// Default program the `Super+N` quick-note popup runs (`trellis-workshop note ...`).
pub const DEFAULT_WORKSHOP_NOTE_COMMAND: &str = "trellis-workshop";

/// Maximum length in bytes of [`WorkshopConfig::note_command`].
pub const MAX_WORKSHOP_COMMAND_BYTES: usize = 4096;

/// Co-developer workshop hooks (`[workshop]`).
///
/// Today this only names the program the `Super+N` quick-note popup hands a remark to. The
/// popup runs it directly as `<note_command> note [--window-id <ID>] -- <TEXT>` (an argv
/// vector, never a shell), so the value is a single program name or path, not a command line.
/// The `TRELLIS_WORKSHOP_CMD` environment variable, when set and non-blank, overrides it for
/// one process tree (tests, or trying a development build) without editing this file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct WorkshopConfig {
    /// Program name (looked up on `PATH`) or absolute path run for each quick note.
    pub note_command: String,
}

impl Default for WorkshopConfig {
    fn default() -> Self {
        Self {
            note_command: DEFAULT_WORKSHOP_NOTE_COMMAND.to_owned(),
        }
    }
}

impl WorkshopConfig {
    /// Validates that `note_command` names exactly one runnable program.
    ///
    /// Rejected: blank values, values with surrounding whitespace (they would be looked up
    /// literally, so `" trellis-workshop"` silently never runs), control characters (including
    /// NUL, which `execve` cannot carry, and newlines), a leading `-` (would read as an
    /// option to anything that wraps the command), and values over
    /// [`MAX_WORKSHOP_COMMAND_BYTES`].
    ///
    /// # Errors
    /// Returns [`ProtoError::Validation`] on `workshop.note_command` for any rejected value.
    pub fn validate(&self) -> Result<(), ProtoError> {
        let cmd = &self.note_command;
        let reason = if cmd.trim().is_empty() {
            Some("note_command cannot be empty".to_owned())
        } else if cmd.trim() != cmd {
            Some("note_command must not have leading or trailing whitespace".to_owned())
        } else if cmd.chars().any(char::is_control) {
            Some("note_command must not contain control characters".to_owned())
        } else if cmd.starts_with('-') {
            Some("note_command must not start with `-`".to_owned())
        } else if cmd.len() > MAX_WORKSHOP_COMMAND_BYTES {
            Some(format!(
                "note_command is {} bytes; the limit is {MAX_WORKSHOP_COMMAND_BYTES}",
                cmd.len()
            ))
        } else {
            None
        };
        reason.map_or(Ok(()), |reason| {
            Err(ProtoError::Validation {
                field: "workshop.note_command".to_owned(),
                reason,
            })
        })
    }
}

/// An AI provider `trellis-ai` can ask (`[ai] providers`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AiProvider {
    /// Claude, through the Claude Code CLI (`claude`).
    Claude,
    /// Gemini, through the Antigravity CLI (`agy`). A plain chat: it cannot see or control the
    /// desktop ([`Self::sees_desktop`]).
    Gemini,
    /// A local model behind an OpenAI-compatible server (llama.cpp's `llama-server`).
    Local,
}

impl AiProvider {
    /// Every provider.
    pub const ALL: [Self; 3] = [Self::Claude, Self::Gemini, Self::Local];

    /// Who is asked, in order, if the user names nobody: one company, then this computer. A
    /// second company would get questions meant for the first without the user having chosen it.
    pub const DEFAULT_ORDER: [Self; 2] = [Self::Claude, Self::Local];

    /// The name used in config files and on the command line (`claude`, `gemini`, `local`).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Gemini => "gemini",
            Self::Local => "local",
        }
    }

    /// Whether it is given the desktop's tools (window list, screenshots, allowed actions).
    /// Gemini is a plain chat: its CLI has a web search that cannot be turned off, which could
    /// carry what it saw to a stranger.
    #[must_use]
    pub const fn sees_desktop(self) -> bool {
        match self {
            Self::Claude | Self::Local => true,
            Self::Gemini => false,
        }
    }
}

impl std::fmt::Display for AiProvider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl std::str::FromStr for AiProvider {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|p| p.as_str() == s)
            .ok_or_else(|| format!("unknown AI provider `{s}` (expected claude, gemini or local)"))
    }
}

/// Default endpoint of the local provider: `llama-server`'s default address.
pub const DEFAULT_LOCAL_AI_ENDPOINT: &str = "http://127.0.0.1:8080";

/// Maximum length in bytes of an AI model name.
pub const MAX_AI_MODEL_BYTES: usize = 256;

/// Maximum length in bytes of the local provider's endpoint.
pub const MAX_AI_ENDPOINT_BYTES: usize = 256;

/// Maximum tool rounds the local provider allows in one ask.
pub const MAX_LOCAL_AI_TOOL_ROUNDS: u8 = 32;

/// Highest accepted `[ai] idle_minutes`: a day.
pub const MAX_AI_IDLE_MINUTES: u16 = 24 * 60;

/// The AI loop's providers (`[ai]`).
///
/// `providers` is the fallback chain: `trellis-ai ask` tries them in order and moves on only
/// while one is *unavailable* (not installed, not running, signed out or out of quota) before
/// it has said anything, so the user never gets two answers. `trellis-ai ask --provider NAME`
/// overrides the chain for one ask. Nobody outside the list is ever asked, and a second company
/// is in it only if the user wrote it there ([`AiProvider::DEFAULT_ORDER`]).
///
/// ```toml
/// [ai]
/// providers = ["claude", "gemini", "local"]
/// idle_minutes = 30
///
/// [ai.claude]
/// model = "opus"
///
/// [ai.local]
/// endpoint = "http://127.0.0.1:8080"
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct AiConfig {
    /// Providers in fallback order; at least one, each at most once.
    pub providers: Vec<AiProvider>,
    /// After this many minutes without a question or an answer the next question starts a new
    /// conversation; the user can still go on with the old one. 0: never.
    pub idle_minutes: u16,
    /// Claude Code settings (`[ai.claude]`).
    pub claude: ClaudeAiConfig,
    /// Antigravity (`agy`) settings (`[ai.gemini]`).
    pub gemini: AiModelConfig,
    /// Local model settings (`[ai.local]`).
    pub local: LocalAiConfig,
    /// What the AI may do on the desktop (`[ai.actions]`).
    pub actions: AiActionsConfig,
    /// Speaking replies aloud (`[ai.voice]`).
    pub voice: crate::ai_voice_config::AiVoiceConfig,
    /// How it answers for each way of asking (`[ai.workflow]`).
    pub workflow: crate::ai_workflow_config::AiWorkflowConfig,
    /// What it remembers between conversations (`[ai.memory]`).
    pub memory: crate::ai_memory_config::AiMemoryConfig,
    /// Whether it may look things up on the web (`[ai.web]`).
    pub web: crate::ai_web_config::AiWebConfig,
}

impl Default for AiConfig {
    fn default() -> Self {
        Self {
            providers: AiProvider::DEFAULT_ORDER.to_vec(),
            idle_minutes: 30,
            claude: ClaudeAiConfig::default(),
            gemini: AiModelConfig::default(),
            local: LocalAiConfig::default(),
            actions: AiActionsConfig::default(),
            voice: crate::ai_voice_config::AiVoiceConfig::default(),
            workflow: crate::ai_workflow_config::AiWorkflowConfig::default(),
            memory: crate::ai_memory_config::AiMemoryConfig::default(),
            web: crate::ai_web_config::AiWebConfig::default(),
        }
    }
}

impl AiConfig {
    /// The model configured for `provider`, if any.
    #[must_use]
    pub fn model(&self, provider: AiProvider) -> Option<&str> {
        match provider {
            AiProvider::Claude => self.claude.model.as_deref(),
            AiProvider::Gemini => self.gemini.model.as_deref(),
            AiProvider::Local => self.local.model.as_deref(),
        }
    }

    /// Validates the chain, every model name, the local endpoint and the voice command.
    ///
    /// # Errors
    /// Returns [`ProtoError::Validation`] for an empty chain, a provider listed twice, or an
    /// invalid model, endpoint or voice command (see [`validate_ai_model`],
    /// [`validate_ai_endpoint`] and [`crate::ai_voice_config::AiVoiceConfig::validate`]).
    pub fn validate(&self) -> Result<(), ProtoError> {
        let invalid = |field: &str, reason: String| ProtoError::Validation {
            field: field.to_owned(),
            reason,
        };
        if self.providers.is_empty() {
            return Err(invalid(
                "ai.providers",
                "list at least one provider".to_owned(),
            ));
        }
        for (idx, provider) in self.providers.iter().enumerate() {
            if self.providers.iter().take(idx).any(|p| p == provider) {
                return Err(invalid(
                    "ai.providers",
                    format!("`{provider}` is listed more than once"),
                ));
            }
        }
        if self.idle_minutes > MAX_AI_IDLE_MINUTES {
            return Err(invalid(
                "ai.idle_minutes",
                format!("must be at most {MAX_AI_IDLE_MINUTES}; 0 means never"),
            ));
        }
        for (field, model) in [
            ("ai.claude.model", &self.claude.model),
            ("ai.gemini.model", &self.gemini.model),
            ("ai.local.model", &self.local.model),
        ] {
            if let Some(model) = model {
                validate_ai_model(model).map_err(|reason| invalid(field, reason))?;
            }
        }
        validate_ai_endpoint(&self.local.endpoint)
            .map_err(|reason| invalid("ai.local.endpoint", reason))?;
        if self.local.max_tool_rounds == 0 || self.local.max_tool_rounds > MAX_LOCAL_AI_TOOL_ROUNDS
        {
            return Err(invalid(
                "ai.local.max_tool_rounds",
                format!("must be between 1 and {MAX_LOCAL_AI_TOOL_ROUNDS}"),
            ));
        }
        if let Some(bad) = self
            .claude
            .accept_tools
            .iter()
            .find(|name| !crate::claude_cli::is_tool_name(name))
        {
            return Err(invalid(
                "ai.claude.accept_tools",
                format!("`{bad}` is not a tool's name"),
            ));
        }
        self.voice.validate()?;
        self.memory.validate()?;
        self.actions.validate()
    }
}

/// The Claude provider (`[ai.claude]`).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct ClaudeAiConfig {
    /// Model alias or id passed to `--model`; `None` keeps Claude Code's default.
    pub model: Option<String>,
    /// Tools a Claude Code update added that Trellis should put up with. Trellis stops a run
    /// that has a tool it did not allow ([`crate::claude_cli::ToolCheck`]) and names it; list
    /// it here only if you know what it does.
    pub accept_tools: Vec<String>,
}

/// A provider's model choice (`[ai.gemini]`).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct AiModelConfig {
    /// Model alias or id passed to the provider's `--model`; `None` keeps its default.
    pub model: Option<String>,
}

/// The local provider (`[ai.local]`): an OpenAI-compatible chat server on this machine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct LocalAiConfig {
    /// Base URL, `http://HOST:PORT` (plain HTTP: the server is expected on this machine or the
    /// local network). `/v1/chat/completions` is appended.
    pub endpoint: String,
    /// Model name sent with each request; `None` lets the server use the one it loaded.
    pub model: Option<String>,
    /// Most tool-call rounds in one ask before the loop gives up.
    pub max_tool_rounds: u8,
}

impl Default for LocalAiConfig {
    fn default() -> Self {
        Self {
            endpoint: DEFAULT_LOCAL_AI_ENDPOINT.to_owned(),
            model: None,
            max_tool_rounds: 8,
        }
    }
}

/// Checks that `model` can be passed as one argument: not blank, no surrounding whitespace,
/// no control characters, no leading `-` (it would read as a flag), at most
/// [`MAX_AI_MODEL_BYTES`].
///
/// # Errors
/// A sentence naming the problem.
pub fn validate_ai_model(model: &str) -> Result<(), String> {
    if model.trim().is_empty() {
        Err("model cannot be blank; remove the key to use the default".to_owned())
    } else if model.trim() != model {
        Err("model must not have leading or trailing whitespace".to_owned())
    } else if model.chars().any(char::is_control) {
        Err("model must not contain control characters".to_owned())
    } else if model.starts_with('-') {
        Err("model must not start with `-`".to_owned())
    } else if model.len() > MAX_AI_MODEL_BYTES {
        Err(format!(
            "model is {} bytes; the limit is {MAX_AI_MODEL_BYTES}",
            model.len()
        ))
    } else {
        Ok(())
    }
}

/// Checks that `endpoint` is `http://HOST:PORT`, optionally with a trailing `/`.
///
/// The host is letters, digits, `.` and `-`, or a bracketed IPv6 address; the port is 1 to
/// 65535. Paths, queries, credentials and `https` are refused (the local provider speaks
/// plain HTTP only).
///
/// # Errors
/// A sentence naming the problem.
pub fn validate_ai_endpoint(endpoint: &str) -> Result<(), String> {
    if endpoint.len() > MAX_AI_ENDPOINT_BYTES {
        return Err(format!(
            "endpoint is {} bytes; the limit is {MAX_AI_ENDPOINT_BYTES}",
            endpoint.len()
        ));
    }
    let Some(rest) = endpoint.strip_prefix("http://") else {
        return Err("endpoint must start with `http://` (https is not supported)".to_owned());
    };
    let authority = rest.strip_suffix('/').unwrap_or(rest);
    let Some((host, port)) = authority.rsplit_once(':') else {
        return Err("endpoint must name a port, as in `http://127.0.0.1:8080`".to_owned());
    };
    let host_ok = host.strip_prefix('[').map_or_else(
        || {
            !host.is_empty()
                && !host.starts_with('-')
                && host
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')
        },
        |inner| {
            inner
                .strip_suffix(']')
                .is_some_and(|ip| ip.parse::<std::net::Ipv6Addr>().is_ok())
        },
    );
    if !host_ok {
        return Err(format!("`{host}` is not a host name or address"));
    }
    match port.parse::<u16>() {
        Ok(p) if p > 0 && port.chars().all(|c| c.is_ascii_digit()) => Ok(()),
        _ => Err(format!("`{port}` is not a port between 1 and 65535")),
    }
}

/// Whether `endpoint` (see [`validate_ai_endpoint`]) is on this machine.
///
/// That is: its host is in `127.0.0.0/8`, is `::1`, or is the name `localhost`. Anything
/// else, and anything that cannot be read, is another machine: the local provider speaks
/// plain HTTP to whatever host is configured, so "local" alone does not mean that text
/// stays here.
#[must_use]
pub fn ai_endpoint_is_this_machine(endpoint: &str) -> bool {
    let Some(rest) = endpoint.strip_prefix("http://") else {
        return false;
    };
    let authority = rest.strip_suffix('/').unwrap_or(rest);
    let Some((host, _)) = authority.rsplit_once(':') else {
        return false;
    };
    if let Some(inner) = host.strip_prefix('[') {
        return inner
            .strip_suffix(']')
            .and_then(|ip| ip.parse::<std::net::Ipv6Addr>().ok())
            .is_some_and(|ip| ip.is_loopback());
    }
    host.eq_ignore_ascii_case("localhost")
        || host
            .parse::<std::net::Ipv4Addr>()
            .is_ok_and(|ip| ip.is_loopback())
}

/// Default status-bar clock format used when `bar.clock_format` is empty or invalid.
pub const DEFAULT_CLOCK_FORMAT: &str = "%a %b %d  %H:%M";

/// Returns `true` if `fmt` is a `chrono` strftime string that can be rendered without error.
///
/// `chrono`'s `DelayedFormat` reports unknown specifiers (`%Q`) or a dangling `%` as a
/// `fmt::Error`, which makes `.to_string()` **panic**. Validating with `StrftimeItems` up
/// front keeps a typo in `trellis.toml` from crashing the compositor or bar.
#[must_use]
pub fn is_valid_clock_format(fmt: &str) -> bool {
    use chrono::format::{Item, StrftimeItems};
    StrftimeItems::new(fmt).all(|item| !matches!(item, Item::Error))
}

/// Whether the clock `fmt` counts to twelve (`%I`, `%l`, `%p`). Other times on the desktop follow
/// it. An unusable `fmt` stands for [`DEFAULT_CLOCK_FORMAT`], as in [`format_clock`].
#[must_use]
pub fn is_twelve_hour_clock(fmt: &str) -> bool {
    use chrono::format::{Fixed, Item, Numeric, StrftimeItems};
    is_valid_clock_format(fmt)
        && StrftimeItems::new(fmt).any(|item| {
            matches!(
                item,
                Item::Numeric(Numeric::Hour12, _)
                    | Item::Fixed(Fixed::LowerAmPm | Fixed::UpperAmPm)
            )
        })
}

/// Formats `time` with `fmt`, never panicking.
///
/// Falls back to [`DEFAULT_CLOCK_FORMAT`] when `fmt` is empty or invalid, so a bad config can
/// at worst show the default clock rather than take down the session.
#[must_use]
pub fn format_clock<Tz>(time: &chrono::DateTime<Tz>, fmt: &str) -> String
where
    Tz: chrono::TimeZone,
    Tz::Offset: std::fmt::Display,
{
    use std::fmt::Write as _;
    let effective = if fmt.trim().is_empty() || !is_valid_clock_format(fmt) {
        DEFAULT_CLOCK_FORMAT
    } else {
        fmt
    };
    let mut out = String::new();
    if write!(out, "{}", time.format(effective)).is_err() {
        out.clear();
    }
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_clock_format_says_whether_the_user_counts_to_twelve() {
        for twelve in ["%-I:%M %p", "%a %b %d  %l:%M%P", "%r", "%I:%M"] {
            assert!(super::is_twelve_hour_clock(twelve), "{twelve}");
        }
        for not in [
            super::DEFAULT_CLOCK_FORMAT,
            "%T",
            "",
            "%A",
            "%I %Q",
            "at 5 pm",
        ] {
            assert!(!super::is_twelve_hour_clock(not), "{not}");
        }
    }

    #[test]
    fn new_window_placement_defaults_to_end_and_rejects_unknown_words()
    -> Result<(), Box<dyn std::error::Error>> {
        let old: TrellisConfig = toml::from_str("[tiling]\nmfact = 0.5\n")?;
        assert_eq!(old.tiling.new_window, NewWindowPlacement::End);
        assert_eq!(NewWindowPlacement::default(), NewWindowPlacement::End);
        for (word, want) in [
            ("end", NewWindowPlacement::End),
            ("master", NewWindowPlacement::Master),
            ("after_focused", NewWindowPlacement::AfterFocused),
        ] {
            let text = format!("[tiling]\nnew_window = \"{word}\"\n");
            let cfg: TrellisConfig = toml::from_str(&text)?;
            assert_eq!(cfg.tiling.new_window, want, "{word}");
            // What is written out is read back as the same choice.
            let again = toml::to_string(&cfg)?;
            assert!(
                again.contains(&format!("new_window = \"{word}\"")),
                "{again}"
            );
        }
        for bad in ["\"Master\"", "\"top\"", "\"\"", "1"] {
            let text = format!("[tiling]\nnew_window = {bad}\n");
            assert!(toml::from_str::<TrellisConfig>(&text).is_err(), "{bad}");
        }
        Ok(())
    }

    #[test]
    fn bar_style_defaults_to_icons_and_rejects_unknown_words() -> Result<(), toml::de::Error> {
        // A config written before the key existed gets the icons.
        let old: TrellisConfig = toml::from_str("[bar]\nheight_px = 28\n")?;
        assert_eq!(old.bar.style, BarStyle::Icons);
        assert_eq!(BarConfig::default().style, BarStyle::Icons);
        for (word, style) in [
            ("icons", BarStyle::Icons),
            ("text", BarStyle::Text),
            ("icons_and_text", BarStyle::IconsAndText),
        ] {
            let cfg: TrellisConfig = toml::from_str(&format!("[bar]\nstyle = \"{word}\"\n"))?;
            assert_eq!(cfg.bar.style, style);
        }
        for bad in ["\"Icons\"", "\"emoji\"", "\"\"", "1"] {
            assert!(
                toml::from_str::<TrellisConfig>(&format!("[bar]\nstyle = {bad}\n")).is_err(),
                "{bad} is rejected"
            );
        }
        Ok(())
    }

    #[test]
    fn tray_module_is_on_by_default_and_can_be_turned_off() -> Result<(), toml::de::Error> {
        assert!(BarConfig::default().has_module(BarModule::Tray));
        let cfg: TrellisConfig =
            toml::from_str("[bar]\nmodules = [\"tags\", \"tray\", \"clock\"]\n")?;
        assert_eq!(
            cfg.bar.modules,
            vec![BarModule::Tags, BarModule::Tray, BarModule::Clock]
        );
        let cfg: TrellisConfig = toml::from_str("[bar]\nmodules = [\"clock\"]\n")?;
        assert!(!cfg.bar.has_module(BarModule::Tray));
        Ok(())
    }

    #[test]
    fn the_power_button_opens_the_menu_unless_turned_off() -> Result<(), toml::de::Error> {
        assert!(toml::from_str::<TrellisConfig>("")?.input.power_button_menu);
        let off: TrellisConfig = toml::from_str("[input]\npower_button_menu = false\n")?;
        assert!(!off.input.power_button_menu);
        let snap: TrellisConfig = toml::from_str("[input]\ndrag_snap_px = 100\n")?;
        assert!(snap.input.validate().is_ok());
        let far: TrellisConfig = toml::from_str("[input]\ndrag_snap_px = 101\n")?;
        assert!(far.input.validate().is_err());
        Ok(())
    }

    #[test]
    fn touchpad_click_method_defaults_to_device_and_parses_overrides() -> Result<(), toml::de::Error>
    {
        assert_eq!(
            InputConfig::default().touchpad_click_method,
            TouchpadClickMethod::Default
        );
        let cfg: TrellisConfig =
            toml::from_str("[input]\ntouchpad_click_method = \"clickfinger\"\n")?;
        assert_eq!(
            cfg.input.touchpad_click_method,
            TouchpadClickMethod::Clickfinger
        );
        let cfg: TrellisConfig =
            toml::from_str("[input]\ntouchpad_click_method = \"button_areas\"\n")?;
        assert_eq!(
            cfg.input.touchpad_click_method,
            TouchpadClickMethod::ButtonAreas
        );
        assert!(
            toml::from_str::<TrellisConfig>("[input]\ntouchpad_click_method = \"bogus\"\n")
                .is_err()
        );
        Ok(())
    }

    #[test]
    fn invalid_clock_format_is_rejected_and_never_panics_when_formatted()
    -> Result<(), chrono::ParseError> {
        assert!(super::is_valid_clock_format("%H:%M"));
        assert!(super::is_valid_clock_format(super::DEFAULT_CLOCK_FORMAT));
        assert!(!super::is_valid_clock_format("%Q"));
        assert!(!super::is_valid_clock_format("%H:%"));

        let mut c = TrellisConfig::default();
        c.bar.clock_format = "%Q".to_owned();
        assert!(
            c.validate().is_err(),
            "invalid strftime must fail validation"
        );

        let t = chrono::DateTime::parse_from_rfc3339("2026-11-29T07:10:00-07:00")?;
        assert_eq!(super::format_clock(&t, "%H:%M"), "07:10");
        assert_eq!(super::format_clock(&t, "%Q"), "Sun Nov 29  07:10");
        assert_eq!(super::format_clock(&t, "%H:%"), "Sun Nov 29  07:10");
        assert_eq!(super::format_clock(&t, ""), "Sun Nov 29  07:10");
        Ok(())
    }

    use super::*;

    #[test]
    fn default_config_roundtrips_and_validates() -> Result<(), ProtoError> {
        let cfg = TrellisConfig::default();
        cfg.validate()?;
        let toml_out = cfg.to_toml_string()?;
        let reparsed = TrellisConfig::parse_and_validate(&toml_out)?;
        assert_eq!(cfg, reparsed);
        Ok(())
    }

    #[test]
    fn empty_toml_yields_valid_defaults() -> Result<(), ProtoError> {
        let cfg = TrellisConfig::parse_and_validate("")?;
        assert_eq!(cfg, TrellisConfig::default());
        Ok(())
    }

    #[test]
    fn unknown_toml_field_is_rejected() {
        let res = TrellisConfig::parse_and_validate("nonexistent_key = true\n");
        assert!(matches!(res, Err(ProtoError::TomlParse(_))));
    }

    #[test]
    fn rgba_hex_parser_handles_valid_and_adversarial_inputs() -> Result<(), ProtoError> {
        assert_eq!(
            RgbaColor::parse_hex("c", "#000000")?,
            RgbaColor {
                r: 0,
                g: 0,
                b: 0,
                a: 255
            }
        );
        assert_eq!(
            RgbaColor::parse_hex("c", "#aBcDeF80")?,
            RgbaColor {
                r: 0xab,
                g: 0xcd,
                b: 0xef,
                a: 0x80
            }
        );
        assert_eq!(
            RgbaColor::parse_hex("c", "#FFFFFFFF")?,
            RgbaColor {
                r: 255,
                g: 255,
                b: 255,
                a: 255
            }
        );

        for bad in [
            "",
            "112233",
            "#12345",
            "#1234567",
            "#123456789",
            "#GGGGGG",
            "#12345Z",
        ] {
            assert!(
                RgbaColor::parse_hex("c", bad).is_err(),
                "expected `{bad}` to fail hex parsing"
            );
        }
        Ok(())
    }

    #[test]
    fn layouts_per_tag_come_from_the_settings_and_old_files_still_load() -> Result<(), ProtoError> {
        // A file written before layouts could be chosen: only the keys of that time.
        let old = TrellisConfig::parse_and_validate("[tiling]\nmfact = 0.6\nnmaster = 2\n")?;
        assert_eq!(old.tiling.default_layout, LayoutId::TILE);
        assert!(old.tiling.tag_layouts.is_empty());
        assert_eq!(old.tiling.layout_for_tags(0b1), LayoutId::TILE);

        let cfg = TrellisConfig::parse_and_validate(
            "[tiling]\ndefault_layout = \"Monocle\"\n[tiling.tag_layouts]\n1 = \"tile\"\n9 = \"floating\"\n",
        )?;
        assert_eq!(cfg.tiling.default_layout, LayoutId::MONOCLE);
        assert_eq!(cfg.tiling.layout_for_tags(0b1), LayoutId::TILE);
        assert_eq!(cfg.tiling.layout_for_tags(0b10), LayoutId::MONOCLE);
        assert_eq!(cfg.tiling.layout_for_tags(1 << 8), LayoutId::FLOATING);
        // Two tags at once, no tag, and a bit that is no tag: the default.
        assert_eq!(cfg.tiling.layout_for_tags(0b11), LayoutId::MONOCLE);
        assert_eq!(cfg.tiling.layout_for_tags(0), LayoutId::MONOCLE);
        assert_eq!(cfg.tiling.layout_for_tags(1 << 9), LayoutId::MONOCLE);

        for bad_key in ["0", "10", "01", "one", "-1"] {
            let text = format!("[tiling.tag_layouts]\n\"{bad_key}\" = \"tile\"\n");
            assert!(
                matches!(
                    TrellisConfig::parse_and_validate(&text),
                    Err(ProtoError::Validation { ref field, .. })
                        if *field == format!("tiling.tag_layouts.{bad_key}")
                ),
                "{bad_key}"
            );
        }
        for bad_name in ["", "two words", "../x"] {
            let text = format!("[tiling]\ndefault_layout = \"{bad_name}\"\n");
            assert!(
                matches!(
                    TrellisConfig::parse_and_validate(&text),
                    Err(ProtoError::TomlParse(_))
                ),
                "{bad_name}"
            );
        }
        // What is written back is read again.
        let text = toml::to_string(&cfg)?;
        assert_eq!(TrellisConfig::parse_and_validate(&text)?.tiling, cfg.tiling);
        Ok(())
    }

    #[test]
    fn columns_fill_and_the_cycle_come_from_the_settings() -> Result<(), ProtoError> {
        let cfg = TrellisConfig::parse_and_validate(
            "[tiling]\nnmaster = 0\ncolumn_count = 3\nmaster_fill = \"keep\"\nlayout_cycle = [\"tile\", \"Fair\", \"corner-nw\"]\n",
        )?;
        assert_eq!(cfg.tiling.nmaster, 0);
        assert_eq!(cfg.tiling.column_count, 3);
        assert_eq!(cfg.tiling.master_fill, MasterFill::Keep);
        let cycle: Vec<&str> = cfg
            .tiling
            .layout_cycle
            .iter()
            .map(LayoutId::as_str)
            .collect();
        assert_eq!(cycle, ["tile", "fair", "corner_nw"]);
        let old = TrellisConfig::parse_and_validate("[tiling]\nnmaster = 2\n")?;
        assert_eq!(
            (old.tiling.column_count, old.tiling.master_fill),
            (1, MasterFill::Expand)
        );
        assert_eq!(old.tiling.layout_cycle, Vec::<LayoutId>::new());
        for bad in [
            "column_count = 0",
            "column_count = 9",
            "master_fill = \"wide\"",
        ] {
            assert!(
                TrellisConfig::parse_and_validate(&format!("[tiling]\n{bad}\n")).is_err(),
                "{bad}"
            );
        }
        Ok(())
    }

    #[test]
    fn tiling_bounds_enforce_exact_edges() {
        let mut cfg = TrellisConfig::default();
        cfg.tiling.mfact = MIN_MFACT;
        cfg.tiling.nmaster = MIN_NMASTER;
        cfg.tiling.inner_gap_px = MAX_GAP_PX;
        cfg.tiling.outer_gap_px = MAX_GAP_PX;
        assert!(cfg.validate().is_ok());

        cfg.tiling.mfact = MAX_MFACT;
        cfg.tiling.nmaster = MAX_NMASTER;
        assert!(cfg.validate().is_ok());

        for bad_mfact in [0.09, 0.91, f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let mut c = TrellisConfig::default();
            c.tiling.mfact = bad_mfact;
            assert!(matches!(
                c.validate(),
                Err(ProtoError::Validation { field, .. }) if field == "tiling.mfact"
            ));
        }

        for bad_nmaster in [17, 255] {
            let mut c = TrellisConfig::default();
            c.tiling.nmaster = bad_nmaster;
            assert!(matches!(
                c.validate(),
                Err(ProtoError::Validation { field, .. }) if field == "tiling.nmaster"
            ));
        }

        let mut c = TrellisConfig::default();
        c.tiling.inner_gap_px = MAX_GAP_PX + 1;
        assert!(c.validate().is_err());

        let mut c = TrellisConfig::default();
        c.tiling.outer_gap_px = MAX_GAP_PX + 1;
        assert!(c.validate().is_err());
    }

    #[test]
    fn theme_bar_input_and_privacy_bounds_are_enforced() {
        let mut c = TrellisConfig::default();
        c.theme.border_px = MAX_BORDER_PX + 1;
        assert!(c.validate().is_err());

        let mut c = TrellisConfig::default();
        c.theme.font_size_pt = 7.9;
        assert!(c.validate().is_err());
        c.theme.font_size_pt = 36.1;
        assert!(c.validate().is_err());
        c.theme.font_size_pt = f32::NAN;
        assert!(c.validate().is_err());

        let mut c = TrellisConfig::default();
        c.theme.font_family = "  ".to_owned();
        assert!(c.validate().is_err(), "blank theme family");
        c.theme.font_family = "Noto\nSans".to_owned();
        assert!(c.validate().is_err(), "control character in theme family");
        c.theme.font_family = "x".repeat(MAX_FONT_FAMILY_CHARS + 1);
        assert!(c.validate().is_err(), "overlong theme family");
        c.theme.font_family = "é".repeat(MAX_FONT_FAMILY_CHARS);
        assert!(c.validate().is_ok(), "the cap counts characters, not bytes");
        c.theme.font_family = "Noto Sans:bold, DejaVu-Sans".to_owned();
        assert!(c.validate().is_ok(), "pattern punctuation is escaped later");

        let mut c = TrellisConfig::default();
        c.bar.font_family = String::new();
        assert!(c.validate().is_err(), "empty bar family");
        c.bar.font_family = "Inter\0".to_owned();
        assert!(c.validate().is_err(), "NUL in bar family");
        c.bar.font_family = "x".repeat(MAX_FONT_FAMILY_CHARS);
        assert!(c.validate().is_ok());

        let mut c = TrellisConfig::default();
        c.bar.height_px = MIN_BAR_HEIGHT_PX - 1;
        assert!(c.validate().is_err());
        c.bar.height_px = MAX_BAR_HEIGHT_PX + 1;
        assert!(c.validate().is_err());

        let mut c = TrellisConfig::default();
        c.bar.clock_format = "   ".to_owned();
        assert!(c.validate().is_err());
        c.bar.modules.retain(|m| *m != BarModule::Clock);
        assert!(c.validate().is_ok());

        let mut c = TrellisConfig::default();
        c.input.xkb_layout = "us(".to_owned();
        assert!(c.validate().is_err());

        let mut c = TrellisConfig::default();
        c.input.repeat_rate = 0;
        assert!(c.validate().is_err());
        c.input.repeat_rate = 201;
        assert!(c.validate().is_err());

        let mut c = TrellisConfig::default();
        c.input.repeat_delay_ms = 99;
        assert!(c.validate().is_err());
        c.input.repeat_delay_ms = 2001;
        assert!(c.validate().is_err());

        let mut c = TrellisConfig::default();
        c.privacy.indicator_border_px = 0;
        assert!(c.validate().is_err());
        c.privacy.indicator_border_px = 17;
        assert!(c.validate().is_err());
    }

    #[test]
    fn a_window_rule_says_where_a_window_goes() -> Result<(), ProtoError> {
        let text = r#"
            [[rules]]
            name = "calculator"
            app_id_regex = "calc"
            floating = true
            size = [400, "50%"]
            place = "bottom-right"

            [[rules]]
            name = "terminals"
            app_id_regex = "^foot$"
            slot = "side"
            share = 2.0
            tabs = true
            place = [20, 40]
            output = "HDMI-A-1"
        "#;
        let config = TrellisConfig::parse_and_validate(text)?;
        let [calculator, terminals] = config.rules.as_slice() else {
            return Err(ProtoError::Validation {
                field: "rules".to_owned(),
                reason: "two expected".to_owned(),
            });
        };
        assert_eq!(
            calculator.size,
            Some([Length::Pixels(400), Length::Percent("50%".to_owned())])
        );
        assert_eq!(terminals.slot, Some(TileSlot::Side));
        assert_eq!(terminals.place, Some(FloatPlace::At([20, 40])));
        assert_eq!(terminals.tabs, Some(true));

        let wrong = text.replace("bottom-right", "down there");
        let error = TrellisConfig::parse_and_validate(&wrong)
            .err()
            .map(|err| err.to_string())
            .unwrap_or_default();
        assert!(error.contains("bottom-right"), "names the choices: {error}");
        Ok(())
    }

    #[test]
    fn window_rules_and_autostart_reject_malformed_entries() {
        let base_rule = WindowRuleConfig {
            name: "valid".to_owned(),
            app_id_regex: Some("^foot$".to_owned()),
            tag: Some(1),
            ..WindowRuleConfig::default()
        };
        assert!(base_rule.validate(0).is_ok());

        let mut bad_regex = base_rule.clone();
        bad_regex.app_id_regex = Some("[unclosed".to_owned());
        assert!(bad_regex.validate(0).is_err());

        let mut bad_title_regex = base_rule.clone();
        bad_title_regex.title_regex = Some("(unclosed".to_owned());
        assert!(bad_title_regex.validate(0).is_err());

        let mut no_matcher = base_rule.clone();
        no_matcher.app_id_regex = None;
        assert!(no_matcher.validate(0).is_err());

        let mut bad_tag_low = base_rule.clone();
        bad_tag_low.tag = Some(0);
        assert!(bad_tag_low.validate(0).is_err());

        let mut bad_tag_high = base_rule.clone();
        bad_tag_high.tag = Some(10);
        assert!(bad_tag_high.validate(0).is_err());

        let mut blank_name = base_rule.clone();
        blank_name.name = "  ".to_owned();
        assert!(blank_name.validate(0).is_err());

        let mut blank_scratchpad = base_rule;
        blank_scratchpad.scratchpad = Some(" ".to_owned());
        assert!(blank_scratchpad.validate(0).is_err());

        for wrong in [
            "size = [0, 300]",
            "size = [\"40\", 300]",
            "share = 0.0",
            "share = nan",
            "output = \" \"",
        ] {
            let text = format!("[[rules]]\nname = \"r\"\napp_id_regex = \"a\"\n{wrong}");
            assert!(TrellisConfig::parse_and_validate(&text).is_err(), "{wrong}");
        }

        let bad_auto = AutostartEntry {
            name: String::new(),
            command: "foot".to_owned(),
            args: vec![],
        };
        assert!(bad_auto.validate(0).is_err());

        let bad_cmd = AutostartEntry {
            name: "term".to_owned(),
            command: "   ".to_owned(),
            args: vec![],
        };
        assert!(bad_cmd.validate(0).is_err());
    }

    #[test]
    fn json_schema_contains_top_level_sections() -> Result<(), serde_json::Error> {
        let schema = TrellisConfig::json_schema();
        let json = serde_json::to_string(&schema)?;
        for section in [
            "theme",
            "bar",
            "tiling",
            "input",
            "privacy",
            "rules",
            "autostart",
            "workshop",
            "note_command",
            "ai",
            "providers",
            "endpoint",
            "launcher",
            "position",
        ] {
            assert!(json.contains(section), "schema missing `{section}`");
        }
        Ok(())
    }

    #[test]
    fn stay_awake_default_is_off_and_accepts_only_known_levels() -> Result<(), ProtoError> {
        use crate::stay_awake::StayAwakeLevel;
        assert_eq!(
            TrellisConfig::default().privacy.stay_awake_default,
            StayAwakeLevel::Off
        );
        for (word, want) in [
            ("off", StayAwakeLevel::Off),
            ("idle", StayAwakeLevel::Idle),
            ("on", StayAwakeLevel::Idle),
            ("sleep", StayAwakeLevel::Sleep),
        ] {
            let cfg = TrellisConfig::parse_and_validate(&format!(
                "[privacy]\nstay_awake_default = \"{word}\"\n"
            ))?;
            assert_eq!(cfg.privacy.stay_awake_default, want, "{word}");
        }
        for bad in ["\"always\"", "\"Sleep\"", "true", "1", "\"\""] {
            assert!(
                matches!(
                    TrellisConfig::parse_and_validate(&format!(
                        "[privacy]\nstay_awake_default = {bad}\n"
                    )),
                    Err(ProtoError::TomlParse(_))
                ),
                "{bad} must be rejected"
            );
        }
        Ok(())
    }

    #[test]
    fn fingerprint_finger_must_be_an_fprintd_name() {
        let mut cfg = PrivacyConfig::default();
        assert_eq!(cfg.fingerprint_finger, None);
        cfg.fingerprint_finger = Some("right-index-finger".to_owned());
        assert!(cfg.validate().is_ok());
        cfg.fingerprint_finger = Some("right index".to_owned());
        assert!(matches!(
            cfg.validate(),
            Err(ProtoError::Validation { field, .. }) if field == "privacy.fingerprint_finger"
        ));
    }

    #[test]
    fn screen_off_timeouts_default_sensibly_and_are_bounded() {
        let mut cfg = PrivacyConfig::default();
        assert_eq!(
            (cfg.screen_off_locked_secs, cfg.screen_off_idle_secs),
            (30, 0)
        );
        cfg.screen_off_idle_secs = 86_400;
        assert!(cfg.validate().is_ok());
        cfg.screen_off_locked_secs = 86_401;
        assert!(matches!(
            cfg.validate(),
            Err(ProtoError::Validation { field, .. }) if field == "privacy.screen_off_locked_secs"
        ));
        cfg.screen_off_locked_secs = 0;
        cfg.screen_off_idle_secs = 86_401;
        assert!(matches!(
            cfg.validate(),
            Err(ProtoError::Validation { field, .. }) if field == "privacy.screen_off_idle_secs"
        ));
    }

    #[test]
    fn awake_screen_off_and_battery_settings_default_parse_and_are_bounded()
    -> Result<(), ProtoError> {
        let cfg = PrivacyConfig::default();
        assert_eq!(cfg.screen_off_awake_secs, 600);
        assert_eq!(
            (cfg.awake_battery_warn_pct, cfg.awake_battery_release_pct),
            (15, 10)
        );
        let parse = |text: &str| TrellisConfig::parse_and_validate(&format!("[privacy]\n{text}\n"));
        let cfg = parse(
            "screen_off_awake_secs = 0\nawake_battery_warn_pct = 100\nawake_battery_release_pct = 100",
        )?;
        assert_eq!(cfg.privacy.screen_off_awake_secs, 0);
        assert_eq!(cfg.privacy.awake_battery_release_pct, 100);
        for ok in [
            "screen_off_awake_secs = 86400",
            "awake_battery_warn_pct = 10",
            "awake_battery_warn_pct = 0",
            "awake_battery_release_pct = 0",
            "awake_battery_warn_pct = 0\nawake_battery_release_pct = 50",
        ] {
            assert!(parse(ok).is_ok(), "{ok}");
        }
        for (bad, want) in [
            (
                "screen_off_awake_secs = 86401",
                "privacy.screen_off_awake_secs",
            ),
            (
                "awake_battery_warn_pct = 101",
                "privacy.awake_battery_warn_pct",
            ),
            (
                "awake_battery_warn_pct = 0\nawake_battery_release_pct = 101",
                "privacy.awake_battery_release_pct",
            ),
            (
                "awake_battery_warn_pct = 9",
                "privacy.awake_battery_release_pct",
            ),
        ] {
            assert!(
                matches!(parse(bad), Err(ProtoError::Validation { field, .. }) if field == want),
                "{bad}"
            );
        }
        assert!(matches!(
            parse("awake_battery_warn_pct = -1"),
            Err(ProtoError::TomlParse(_))
        ));
        Ok(())
    }

    #[test]
    fn privacy_idle_lock_timeout_validation_accepts_bounds_and_rejects_excessive() {
        let mut cfg = PrivacyConfig::default();
        assert_eq!(cfg.idle_lock_timeout_secs, 300);
        assert!(cfg.validate().is_ok());

        cfg.idle_lock_timeout_secs = 0;
        assert!(cfg.validate().is_ok());

        cfg.idle_lock_timeout_secs = 86_400;
        assert!(cfg.validate().is_ok());

        cfg.idle_lock_timeout_secs = 86_401;
        assert!(matches!(
            cfg.validate(),
            Err(ProtoError::Validation { field, .. }) if field == "privacy.idle_lock_timeout_secs"
        ));
    }

    #[test]
    fn workshop_note_command_defaults_parses_and_rejects_adversarial_values()
    -> Result<(), ProtoError> {
        let cfg = TrellisConfig::default();
        assert_eq!(cfg.workshop.note_command, DEFAULT_WORKSHOP_NOTE_COMMAND);
        assert_eq!(DEFAULT_WORKSHOP_NOTE_COMMAND, "trellis-workshop");

        let parsed = TrellisConfig::parse_and_validate(
            "[workshop]\nnote_command = \"/opt/dev/bin/trellis-workshop\"\n",
        )?;
        assert_eq!(
            parsed.workshop.note_command,
            "/opt/dev/bin/trellis-workshop"
        );

        // Paths with inner spaces are legal program paths (no shell ever splits them).
        let spaced = WorkshopConfig {
            note_command: "/home/me/My Tools/workshop".to_owned(),
        };
        assert!(spaced.validate().is_ok());

        let at_limit = WorkshopConfig {
            note_command: "w".repeat(MAX_WORKSHOP_COMMAND_BYTES),
        };
        assert!(at_limit.validate().is_ok());

        for bad in [
            String::new(),
            "   ".to_owned(),
            " trellis-workshop".to_owned(),
            "trellis-workshop\n".to_owned(),
            "trellis\0workshop".to_owned(),
            "trellis\tworkshop".to_owned(),
            "-trellis-workshop".to_owned(),
            "w".repeat(MAX_WORKSHOP_COMMAND_BYTES + 1),
        ] {
            let cfg = WorkshopConfig {
                note_command: bad.clone(),
            };
            assert!(
                matches!(
                    cfg.validate(),
                    Err(ProtoError::Validation { ref field, .. }) if field == "workshop.note_command"
                ),
                "expected {bad:?} to be rejected"
            );
            let whole = TrellisConfig {
                workshop: cfg,
                ..TrellisConfig::default()
            };
            assert!(
                whole.validate().is_err(),
                "top-level validate must run workshop checks"
            );
        }

        let unknown = TrellisConfig::parse_and_validate("[workshop]\nnote_cmd = \"x\"\n");
        assert!(matches!(unknown, Err(ProtoError::TomlParse(_))));
        Ok(())
    }

    #[test]
    fn default_rules_auto_float_the_quick_note_popup() {
        let cfg = TrellisConfig::default();
        let rule = cfg.rules.iter().find(|r| r.name == "trellis-note");
        assert_eq!(
            rule.and_then(|r| r.app_id_regex.as_deref()),
            Some("^trellis-note$")
        );
        assert_eq!(rule.and_then(|r| r.floating), Some(true));
    }

    #[test]
    fn ai_section_defaults_parses_and_rejects_bad_chains() -> Result<(), ProtoError> {
        let cfg = TrellisConfig::parse_and_validate("")?;
        assert_eq!(
            cfg.ai.providers,
            [AiProvider::Claude, AiProvider::Local],
            "no second company unasked"
        );
        assert_eq!(cfg.ai.local.endpoint, "http://127.0.0.1:8080");
        assert_eq!(cfg.ai.local.max_tool_rounds, 8);
        assert_eq!(cfg.ai.model(AiProvider::Claude), None);

        let cfg = TrellisConfig::parse_and_validate(
            "[ai]\nproviders = [\"local\", \"claude\"]\n[ai.claude]\nmodel = \"opus\"\n[ai.local]\nendpoint = \"http://[::1]:9000/\"\nmodel = \"groot\"\n",
        )?;
        assert_eq!(cfg.ai.providers, [AiProvider::Local, AiProvider::Claude]);
        assert_eq!(cfg.ai.model(AiProvider::Claude), Some("opus"));
        assert_eq!(cfg.ai.model(AiProvider::Gemini), None);
        assert_eq!(cfg.ai.model(AiProvider::Local), Some("groot"));

        let field_of = |text: &str| match TrellisConfig::parse_and_validate(text) {
            Err(ProtoError::Validation { field, .. }) => Some(field),
            _ => None,
        };
        assert_eq!(
            field_of("[ai]\nproviders = []\n").as_deref(),
            Some("ai.providers")
        );
        assert_eq!(
            field_of("[ai]\nproviders = [\"gemini\", \"gemini\"]\n").as_deref(),
            Some("ai.providers")
        );
        assert_eq!(
            field_of("[ai.gemini]\nmodel = \"--dangerously-skip-permissions\"\n").as_deref(),
            Some("ai.gemini.model")
        );
        assert_eq!(
            field_of("[ai.local]\nmax_tool_rounds = 0\n").as_deref(),
            Some("ai.local.max_tool_rounds")
        );
        assert_eq!(
            field_of("[ai.local]\nmax_tool_rounds = 33\n").as_deref(),
            Some("ai.local.max_tool_rounds")
        );
        assert!(field_of("[ai.local]\nmax_tool_rounds = 32\n").is_none());
        assert!(matches!(
            TrellisConfig::parse_and_validate("[ai]\nproviders = [\"openai\"]\n"),
            Err(ProtoError::TomlParse(_))
        ));
        assert!(matches!(
            TrellisConfig::parse_and_validate("[ai.local]\nurl = \"x\"\n"),
            Err(ProtoError::TomlParse(_))
        ));
        Ok(())
    }

    #[test]
    fn a_focus_policy_that_would_do_nothing_is_refused() {
        let refused =
            TrellisConfig::parse_and_validate("[tiling]\nfocus_policy = \"click_to_focus\"\n");
        assert!(
            matches!(refused, Err(ProtoError::Validation { reason, .. }) if reason.contains("focus_follows_mouse"))
        );
        let kept =
            TrellisConfig::parse_and_validate("[tiling]\nfocus_policy = \"focus_follows_mouse\"\n");
        assert!(kept.is_ok(), "files written before still work");
    }

    #[test]
    fn ai_provider_names_round_trip() {
        for provider in AiProvider::ALL {
            assert_eq!(provider.as_str().parse::<AiProvider>(), Ok(provider));
            assert_eq!(provider.to_string(), provider.as_str());
        }
        assert!("Claude".parse::<AiProvider>().is_err());
        assert!("".parse::<AiProvider>().is_err());
    }

    #[test]
    fn ai_model_names_must_be_one_safe_argument() {
        for good in ["opus", "gemini-4-neon-high", "Groot 19B", &"m".repeat(256)] {
            assert_eq!(validate_ai_model(good), Ok(()), "{good}");
        }
        for bad in ["", "  ", " opus", "opus\n", "a\0b", "-m", &"m".repeat(257)] {
            assert!(validate_ai_model(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn only_loopback_endpoints_are_this_machine() {
        for here in [
            "http://127.0.0.1:8080",
            "http://127.9.9.9:1/",
            "http://localhost:8080",
            "http://LocalHost:8080/",
            "http://[::1]:9000",
        ] {
            assert!(ai_endpoint_is_this_machine(here), "{here}");
        }
        for away in [
            "http://192.168.1.5:8080",
            "http://10.0.0.1:8080",
            "http://0.0.0.0:8080",
            "http://128.0.0.1:8080",
            "http://gpu-box:8080",
            "http://localhost.example.com:8080",
            "http://127.0.0.1.example.com:8080",
            "http://[::2]:8080",
            "http://[fe80::1]:8080",
            "http://[::ffff:127.0.0.1]:8080",
            "https://127.0.0.1:8080",
            "http://127.0.0.1",
            "127.0.0.1:8080",
            "",
        ] {
            assert!(!ai_endpoint_is_this_machine(away), "{away:?}");
        }
    }

    #[test]
    fn ai_endpoints_must_be_plain_http_host_and_port() {
        for good in [
            "http://127.0.0.1:8080",
            "http://127.0.0.1:8080/",
            "http://localhost:1",
            "http://llm.lan:65535",
            "http://[::1]:8080",
        ] {
            assert_eq!(validate_ai_endpoint(good), Ok(()), "{good}");
        }
        for bad in [
            "",
            "127.0.0.1:8080",
            "https://127.0.0.1:8080",
            "http://127.0.0.1",
            "http://127.0.0.1:0",
            "http://127.0.0.1:65536",
            "http://127.0.0.1:+80",
            "http://127.0.0.1:8080/v1",
            "http://user@host:8080",
            "http://:8080",
            "http://-x:8080",
            "http://[::1:8080",
            "http://[nope]:8080",
            "http://a b:8080",
        ] {
            assert!(validate_ai_endpoint(bad).is_err(), "{bad:?}");
        }
        // 7 + 246 + 3 = 256 bytes is the limit exactly; one more is refused.
        assert_eq!(
            validate_ai_endpoint(&format!("http://{}:80", "a".repeat(246))),
            Ok(())
        );
        assert!(validate_ai_endpoint(&format!("http://{}:80", "a".repeat(247))).is_err());
    }

    #[test]
    fn session_section_parses_validates_and_rejects_duplicate_autostart_names()
    -> Result<(), ProtoError> {
        let cfg = TrellisConfig::parse_and_validate(
            "[session]\nxdg_autostart = false\nautostart_skip = [\"baloo_file\"]\npolkit_agent = \"\"\n",
        )?;
        assert!(!cfg.session.xdg_autostart);
        assert_eq!(cfg.session.skip_ids(), ["baloo_file"]);
        assert_eq!(cfg.session.polkit_agent, "");
        assert_eq!(
            TrellisConfig::parse_and_validate("")?.session,
            SessionConfig::default()
        );
        assert!(TrellisConfig::parse_and_validate("[session]\nbogus = 1\n").is_err());
        assert!(
            TrellisConfig::parse_and_validate("[session]\npolkit_agent = \"agent\"\n").is_err()
        );

        let dup = "[[autostart]]\nname = \"a\"\ncommand = \"x\"\n[[autostart]]\nname = \"a\"\ncommand = \"y\"\n";
        assert!(
            matches!(TrellisConfig::parse_and_validate(dup), Err(ProtoError::Validation { field, .. }) if field == "autostart[1].name")
        );
        let distinct = dup.replacen(
            "name = \"a\"\ncommand = \"y\"",
            "name = \"b\"\ncommand = \"y\"",
            1,
        );
        assert_eq!(
            TrellisConfig::parse_and_validate(&distinct)?
                .autostart
                .len(),
            2
        );
        let ctl = AutostartEntry {
            name: "a\tb".to_owned(),
            command: "x".to_owned(),
            args: vec![],
        };
        assert!(ctl.validate(0).is_err());
        let long = AutostartEntry {
            name: "n".repeat(MAX_AUTOSTART_NAME_BYTES + 1),
            command: "x".to_owned(),
            args: vec![],
        };
        assert!(long.validate(0).is_err());
        Ok(())
    }

    #[test]
    fn default_rules_float_known_polkit_dialogs_only() -> Result<(), regex::Error> {
        let re = Regex::new(POLKIT_AGENT_APP_ID_REGEX)?;
        for id in [
            "org.kde.polkit-kde-authentication-agent-1",
            "polkit-gnome-authentication-agent-1",
            "lxqt-policykit-agent",
            "polkit-mate-authentication-agent-1",
        ] {
            assert!(re.is_match(id), "{id}");
        }
        for id in [
            "org.kde.polkit-kde-authentication-agent-10",
            "xorg.kde.polkit-kde-authentication-agent-1",
            "foot",
        ] {
            assert!(!re.is_match(id), "{id}");
        }
        let rule = TrellisConfig::default()
            .rules
            .into_iter()
            .find(|r| r.name == "polkit-agent");
        assert_eq!(rule.and_then(|r| r.floating), Some(true));
        Ok(())
    }
}
