//! Declarative TOML configuration, semantic validation, and JSON Schema export.
//!
//! Trellis keeps all hot-reloadable user preferences in a single declarative TOML document
//! (`~/.config/trellis/config.toml`). Before a new configuration is applied to the live
//! desktop, [`TrellisConfig::parse_and_validate`] runs strict semantic checks (color
//! syntax, numeric bounds, regex validity, tag bounds) so a typo by a human or an AI agent
//! can never leave the compositor or shell in an inconsistent state.

use regex::Regex;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::error::ProtoError;

/// Minimum supported master-area fraction in master-stack tiling.
pub const MIN_MFACT: f32 = 0.1;
/// Maximum supported master-area fraction in master-stack tiling.
pub const MAX_MFACT: f32 = 0.9;
/// Minimum supported number of master windows.
pub const MIN_NMASTER: u8 = 1;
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

/// Top-level declarative configuration for Trellis Desktop (`~/.config/trellis/config.toml`).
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
    /// Ordered list of regex window matching rules evaluated on window creation and reload.
    pub rules: Vec<WindowRuleConfig>,
    /// Applications launched automatically inside `systemd --user` scopes on login.
    pub autostart: Vec<AutostartEntry>,
    /// Co-developer workshop hooks (`[workshop]`), such as the `Super+N` quick-note command.
    pub workshop: WorkshopConfig,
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
                    app_id_regex: None,
                    title_regex: Some("(?i-u)picture[- ]in[- ]picture".to_owned()),
                    tag: None,
                    floating: Some(true),
                    sticky: Some(true),
                    scratchpad: None,
                },
                WindowRuleConfig {
                    name: "trellis-launcher".to_owned(),
                    app_id_regex: Some("^trellis-launcher$".to_owned()),
                    title_regex: None,
                    tag: None,
                    floating: Some(true),
                    sticky: None,
                    scratchpad: None,
                },
                WindowRuleConfig {
                    name: "trellis-note".to_owned(),
                    app_id_regex: Some("^trellis-note$".to_owned()),
                    title_regex: None,
                    tag: None,
                    floating: Some(true),
                    sticky: None,
                    scratchpad: None,
                },
                WindowRuleConfig {
                    name: "trellis-safe-shell".to_owned(),
                    app_id_regex: Some("^trellis-safe-shell$".to_owned()),
                    title_regex: None,
                    tag: None,
                    floating: Some(true),
                    sticky: None,
                    scratchpad: None,
                },
            ],
            autostart: Vec::new(),
            workshop: WorkshopConfig::default(),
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

        for (idx, rule) in self.rules.iter().enumerate() {
            rule.validate(idx)?;
        }
        for (idx, entry) in self.autostart.iter().enumerate() {
            entry.validate(idx)?;
        }
        self.workshop.validate()?;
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
    /// Compositor border color for the focused window.
    pub border_focused: String,
    /// Compositor border color for unfocused windows.
    pub border_unfocused: String,
    /// Highlight color for urgent/attention-requesting windows and error badges.
    pub urgent: String,
    /// Compositor-rendered border and badge color when Privacy Blackout Mode is active.
    pub privacy_indicator: String,
    /// Window border thickness in logical pixels (`0..=32`).
    pub border_px: u16,
    /// Base UI font family for shell surfaces (note popup, lock screen), resolved through
    /// fontconfig: a family name (`"Inter"`, `"Noto Sans"`) or a generic alias
    /// (`"sans-serif"`, the default, which follows the system's own default sans). Must be
    /// non-blank, at most [`MAX_FONT_FAMILY_CHARS`] characters, with no control characters.
    /// If nothing can be loaded the shell falls back to its built-in pixel font.
    pub font_family: String,
    /// Base UI font size in points (`8.0..=36.0`).
    pub font_size_pt: f32,
}

impl Default for ThemeConfig {
    fn default() -> Self {
        // Calm forest/cedar palette inspired by natural wood & moss tones.
        Self {
            background: "#1c201d".to_owned(),
            foreground: "#e6ebe4".to_owned(),
            muted: "#8f9b8e".to_owned(),
            accent: "#7ea87b".to_owned(),
            border_focused: "#7ea87b".to_owned(),
            border_unfocused: "#363d37".to_owned(),
            urgent: "#d97757".to_owned(),
            privacy_indicator: "#c45c5c".to_owned(),
            border_px: 2,
            font_family: "sans-serif".to_owned(),
            font_size_pt: 13.0,
        }
    }
}

impl ThemeConfig {
    /// Validates all hex colors, border thickness, and font size bounds.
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

/// Built-in status bar module identifiers that can be toggled and reordered in TOML.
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
            modules: vec![
                BarModule::Tags,
                BarModule::WindowTitle,
                BarModule::AiStatus,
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

/// `dwl`-inspired tiling layout and ergonomic settings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct TilingConfig {
    /// Default fraction of output width occupied by the master stack (`0.1..=0.9`).
    pub mfact: f32,
    /// Default number of windows in the master stack (`1..=16`).
    pub nmaster: u8,
    /// Inner gap between tiled windows in logical pixels (`0..=128`).
    pub inner_gap_px: u16,
    /// Outer gap between tiled windows and output edges in logical pixels (`0..=128`).
    pub outer_gap_px: u16,
    /// Focus activation policy.
    pub focus_policy: FocusPolicy,
    /// Whether keyboard focus navigation warps the pointer to the target window center.
    pub warp_pointer: bool,
    /// Whether GUI applications launched from a terminal temporarily swallow that terminal tile.
    pub enable_window_swallowing: bool,
}

impl Default for TilingConfig {
    fn default() -> Self {
        Self {
            mfact: 0.55,
            nmaster: 1,
            inner_gap_px: 6,
            outer_gap_px: 6,
            focus_policy: FocusPolicy::FocusFollowsMouse,
            warp_pointer: false,
            enable_window_swallowing: true,
        }
    }
}

impl TilingConfig {
    /// Validates `mfact`, `nmaster`, and gap pixel limits.
    ///
    /// # Errors
    /// Returns [`ProtoError::Validation`] if any tiling parameter falls outside safe bounds.
    pub fn validate(&self) -> Result<(), ProtoError> {
        if !self.mfact.is_finite() || self.mfact < MIN_MFACT || self.mfact > MAX_MFACT {
            return Err(ProtoError::Validation {
                field: "tiling.mfact".to_owned(),
                reason: format!(
                    "mfact {} must be finite and within {MIN_MFACT}..={MAX_MFACT}",
                    self.mfact
                ),
            });
        }
        if self.nmaster < MIN_NMASTER || self.nmaster > MAX_NMASTER {
            return Err(ProtoError::Validation {
                field: "tiling.nmaster".to_owned(),
                reason: format!(
                    "nmaster {} must be within {MIN_NMASTER}..={MAX_NMASTER}",
                    self.nmaster
                ),
            });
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
    /// XKB layout string (e.g., `"us"` or `"us,de"`).
    pub xkb_layout: String,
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
    /// Enable 3-finger horizontal touchpad swipe for tag navigation.
    pub three_finger_tag_swipe: bool,
    /// Automatically focus windows when the pointer enters them (sloppy focus-follows-mouse).
    pub focus_follows_mouse: bool,
}

impl Default for InputConfig {
    fn default() -> Self {
        Self {
            xkb_layout: "us".to_owned(),
            repeat_rate: 25,
            repeat_delay_ms: 400,
            touchpad_tap_to_click: true,
            touchpad_natural_scroll: true,
            touchpad_click_method: TouchpadClickMethod::Default,
            three_finger_tag_swipe: true,
            focus_follows_mouse: true,
        }
    }
}

impl InputConfig {
    /// Validates keyboard layout presence and repeat bounds.
    ///
    /// # Errors
    /// Returns [`ProtoError::Validation`] if `xkb_layout` is empty or repeat timings are invalid.
    pub fn validate(&self) -> Result<(), ProtoError> {
        if self.xkb_layout.trim().is_empty() {
            return Err(ProtoError::Validation {
                field: "input.xkb_layout".to_owned(),
                reason: "xkb_layout cannot be empty".to_owned(),
            });
        }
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
    /// `0`, the default, disables: an idle desktop locks first, then goes dark).
    pub screen_off_idle_secs: u64,
    /// The finger the lock screen checks for fingerprint unlock (an fprintd name such as
    /// `"right-index-finger"`). Unset: fprintd's "any finger", which readers that cannot
    /// search every stored print (Match-on-Chip sensors such as ELAN `04f3:0c4c`) silently
    /// narrow to the first enrolled finger.
    pub fingerprint_finger: Option<String>,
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
            fingerprint_finger: None,
        }
    }
}

impl PrivacyConfig {
    /// Validates privacy indicator border thickness and idle auto-lock timeout bounds.
    ///
    /// # Errors
    /// Returns [`ProtoError::Validation`] if `indicator_border_px` is `0` or exceeds `16`, or
    /// if `idle_lock_timeout_secs` exceeds `86_400`.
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
        Ok(())
    }
}

/// Declarative regex rule evaluated against newly mapped or updated windows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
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
}

impl WindowRuleConfig {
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
        Ok(())
    }
}

/// Application launched automatically on session startup inside a `systemd --user` scope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AutostartEntry {
    /// Logical name used for the systemd scope (`app-trellis-<name>.scope`).
    pub name: String,
    /// Executable path or binary name.
    pub command: String,
    /// Optional CLI arguments passed to `command`.
    #[serde(default)]
    pub args: Vec<String>,
}

impl AutostartEntry {
    /// Validates that autostart `name` and `command` are non-empty.
    ///
    /// # Errors
    /// Returns [`ProtoError::Validation`] if either string is blank.
    pub fn validate(&self, index: usize) -> Result<(), ProtoError> {
        if self.name.trim().is_empty() {
            return Err(ProtoError::Validation {
                field: format!("autostart[{index}].name"),
                reason: "autostart entry name cannot be empty".to_owned(),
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

        for bad_nmaster in [0, 17] {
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
        c.input.xkb_layout = " ".to_owned();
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
    fn window_rules_and_autostart_reject_malformed_entries() {
        let base_rule = WindowRuleConfig {
            name: "valid".to_owned(),
            app_id_regex: Some("^foot$".to_owned()),
            title_regex: None,
            tag: Some(1),
            floating: None,
            sticky: None,
            scratchpad: None,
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
        ] {
            assert!(json.contains(section), "schema missing `{section}`");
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
}
