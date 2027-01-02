//! How the desktop looks: rounded corners, borders, shadows, the backdrop, and motion.
//!
//! Trellis draws frames on two paths: the CPU compositor (headless tests, CPU captures,
//! previews) and GLES (real hardware). Everything here is written once and used by both, or
//! written as one formula with a Rust and a GLSL copy that a test compares:
//! - [`shape`]: rounded rectangles, border rings and shadow falloff as signed distances, and
//!   the rectangles a renderer has to touch for them.
//! - [`paint`]: those shapes, and clipped/scaled/faded surfaces, on a CPU framebuffer.
//! - `shaders`: the same on the GPU.
//! - [`motion`]: easing and the timeline of window animations, driven by an injected clock.
//! - [`tabs`]: the strip above a window group.
//! - [`backdrop`]: the generated gradient or the `[theme] wallpaper` picture.
//!
//! The Wayland side (which window is where, in which order) is the `scene` and `motion_state`
//! submodules of [`crate::wayland_headless`].
//!
//! # Research (Rule #5; see `ATTRIBUTION.md`), read 2026-12-23
//! What the setups people call beautiful have in common is small and consistent: gaps, one
//! corner radius, a thin accent border that may be a gradient, a soft shadow, short motion.
//! - **Hyprland** (`example/hyprland.conf` v0.50.0, BSD-3-Clause): `rounding = 10`, inner gaps
//!   5 and outer 20, `border_size = 2`, `popin 87%` for windows opening and closing, an
//!   `easeOutQuint` curve for windows, and a plain fade of about 0.2 s between workspaces.
//! - **niri** (wiki, Animations and Layout pages; ideas only, GPL): windows open and close in
//!   150 ms with ease-out curves; the example shadow is offset downwards (`y=5`), 30 px soft,
//!   `#00000070`; gradients are per window. It cuts the shadow out from behind windows whose
//!   corner radius it knows, so nothing dark shows through translucent ones: so does Trellis.
//! - **`SwayFX`** (README, MIT): `corner_radius`, `shadow_blur_radius`, `shadow_color`,
//!   `shadow_offset`; shadows on client-decorated windows are off by default because they do
//!   not fit. Trellis likewise gives no shadow to a popup that brings its own.
//!
//! Differences: a border is the outer edge of the window's own rectangle and the client gets
//! what is inside it (`wayland_headless::content`), so gaps stay what they are set to; shadows are only for floating windows and popups; and
//! a workspace switch adds a short slide to the fade so the direction is readable. No
//! animation repeats, and no frame is drawn once the last one has settled.

pub mod backdrop;
pub mod motion;
pub mod paint;
#[cfg(any(feature = "nested", feature = "drm-libseat"))]
pub mod shaders;
pub mod shape;
pub mod tabs;

use trellis_proto::Rect;
use trellis_proto::config::{RgbaColor, ThemeConfig};

use paint::{BorderPaint, ShadowPaint};
use shape::RoundedRect;

/// A window's state as far as its decoration is concerned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameState {
    /// Has keyboard focus.
    Focused,
    /// Anything else.
    Unfocused,
    /// Asks for attention.
    Urgent,
}

/// `[theme]` resolved to physical pixels and parsed colors for one output scale.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowLook {
    radius: u32,
    border: u32,
    focused: RgbaColor,
    focused_end: RgbaColor,
    unfocused: RgbaColor,
    urgent: RgbaColor,
    /// Shadow reach and color, or `None` when shadows are off.
    shadow: Option<(u32, RgbaColor)>,
}

const fn opaque(r: u8, g: u8, b: u8) -> RgbaColor {
    RgbaColor { r, g, b, a: 255 }
}

/// `from` moved `percent` of the way to `to`, per channel; keeps `from`'s alpha.
#[must_use]
pub fn mix(from: RgbaColor, to: RgbaColor, percent: u8) -> RgbaColor {
    let p = u16::from(percent.min(100));
    let channel = |a: u8, b: u8| {
        let v = (u16::from(a) * (100 - p) + u16::from(b) * p + 50) / 100;
        u8::try_from(v).unwrap_or(u8::MAX)
    };
    RgbaColor {
        r: channel(from.r, to.r),
        g: channel(from.g, to.g),
        b: channel(from.b, to.b),
        a: from.a,
    }
}

impl WindowLook {
    /// Resolves `theme` for an output with integer `scale`. Colors that do not parse (a
    /// validated config has none) fall back to the default palette.
    #[must_use]
    pub fn from_theme(theme: &ThemeConfig, scale: u32) -> Self {
        let scale = scale.max(1);
        let color = |hex: &str, fallback| RgbaColor::parse_hex("theme", hex).unwrap_or(fallback);
        let focused = color(&theme.border_focused, opaque(0x7e, 0xa8, 0x7b));
        let foreground = color(&theme.foreground, opaque(0xe6, 0xeb, 0xe4));
        let focused_end = if theme.border_gradient {
            theme
                .border_focused_end
                .as_deref()
                .map_or_else(|| mix(focused, foreground, 45), |hex| color(hex, focused))
        } else {
            focused
        };
        let size = u32::from(theme.shadow_size_px).saturating_mul(scale);
        let shadow_color = color(
            &theme.shadow_color,
            RgbaColor {
                r: 0,
                g: 0,
                b: 0,
                a: 0x80,
            },
        );
        Self {
            radius: u32::from(theme.corner_radius_px).saturating_mul(scale),
            border: u32::from(theme.border_px).saturating_mul(scale),
            focused,
            focused_end,
            unfocused: color(&theme.border_unfocused, opaque(0x36, 0x3d, 0x37)),
            urgent: color(&theme.urgent, opaque(0xd9, 0x77, 0x57)),
            shadow: (theme.shadow && size > 0 && shadow_color.a > 0)
                .then_some((size, shadow_color)),
        }
    }

    /// Corner radius in physical pixels.
    #[must_use]
    pub const fn radius(&self) -> u32 {
        self.radius
    }

    /// The look of menus: the same with half the corner radius, which small menus and
    /// tooltips with little padding can take without losing content.
    #[must_use]
    pub const fn for_popup(mut self) -> Self {
        self.radius /= 2;
        self
    }

    /// The border drawn along the inside edge of physical `rect`, or `None` if borders are off
    /// or `rect` is empty.
    #[must_use]
    pub fn border(&self, rect: Rect, state: FrameState, alpha: f32) -> Option<BorderPaint> {
        if self.border == 0 || rect.width == 0 || rect.height == 0 {
            return None;
        }
        let (start, end) = match state {
            FrameState::Focused => (self.focused, self.focused_end),
            FrameState::Unfocused => (self.unfocused, self.unfocused),
            FrameState::Urgent => (self.urgent, self.urgent),
        };
        let thickness = self.border.min(rect.width / 2).min(rect.height / 2).max(1);
        Some(BorderPaint {
            rect,
            radius: self.radius,
            thickness,
            start,
            end,
            alpha,
        })
    }

    /// The outline of the place a dragged tile goes to: the focused border, but thicker, and
    /// there even where borders are off.
    #[must_use]
    pub fn landing(&self, rect: Rect, scale: u32) -> Option<BorderPaint> {
        let thick = Self {
            border: self
                .border
                .saturating_mul(2)
                .max(scale.max(1).saturating_mul(4)),
            ..*self
        };
        thick.border(rect, FrameState::Focused, 1.0)
    }

    /// The inside of [`Self::landing`], lightly tinted: a border as thick as the place.
    #[must_use]
    pub fn landing_tint(&self, rect: Rect) -> Option<BorderPaint> {
        let full = Self {
            border: u32::MAX,
            ..*self
        };
        full.border(rect, FrameState::Focused, 0.2)
    }

    /// The outline of the place another tile gets by that: thin and faint, so that it is clear
    /// which one is dragged.
    #[must_use]
    pub fn landing_of_others(&self, rect: Rect, scale: u32) -> Option<BorderPaint> {
        let thin = Self {
            border: self.border.max(scale.max(1).saturating_mul(2)),
            ..*self
        };
        thin.border(rect, FrameState::Focused, 0.6)
    }

    /// The shape a window's surfaces are clipped to inside physical `rect`.
    ///
    /// Content never shows through the border: it ends at the border's inner edge, corners
    /// included. Under an opaque border the clip sits in the middle of the border instead,
    /// which looks the same but leaves no fringe where the two antialiased edges meet.
    #[must_use]
    pub fn content_clip(&self, rect: Rect, border: Option<&BorderPaint>) -> RoundedRect {
        let outer = RoundedRect::new(rect, self.radius);
        match border {
            Some(b) if outer.radius > 0.0 && b.start.a == 255 && b.end.a == 255 => {
                outer.inset(shape::px(b.thickness / 2))
            }
            Some(b) => outer.inset(shape::px(b.thickness)),
            None => outer,
        }
    }

    /// The shadow under a shape at physical `rect` with this look's corners.
    #[must_use]
    pub fn shadow(&self, rect: Rect, alpha: f32) -> Option<ShadowPaint> {
        self.shadow
            .filter(|_| rect.width > 0 && rect.height > 0)
            .map(|(size, color)| ShadowPaint {
                rect,
                radius: self.radius,
                size,
                // Light from above: the shadow falls a little downwards.
                offset_y: size / 5,
                color,
                alpha,
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RECT: Rect = Rect {
        x: 10,
        y: 20,
        width: 300,
        height: 200,
    };

    #[test]
    fn look_scales_to_physical_pixels() {
        let theme = ThemeConfig::default();
        let look = WindowLook::from_theme(&theme, 2);
        assert_eq!(look.radius(), 20);
        let border = look.border(RECT, FrameState::Focused, 1.0);
        assert_eq!(border.map(|b| b.thickness), Some(4));
        let shadow = look.shadow(RECT, 1.0);
        assert_eq!(shadow.map(|s| (s.size, s.offset_y)), Some((56, 11)));
    }

    #[test]
    fn gradient_ends_follow_the_config() {
        let mut theme = ThemeConfig::default();
        let ends = |theme: &ThemeConfig, state| {
            WindowLook::from_theme(theme, 1)
                .border(RECT, state, 1.0)
                .map(|b| (b.start, b.end))
        };
        let green = opaque(0x7e, 0xa8, 0x7b);
        let auto = ends(&theme, FrameState::Focused);
        assert_eq!(auto.map(|e| e.0), Some(green));
        assert_ne!(auto.map(|e| e.1), Some(green));
        let gray = opaque(0x36, 0x3d, 0x37);
        assert_eq!(ends(&theme, FrameState::Unfocused), Some((gray, gray)));
        theme.border_focused_end = Some("#112233".to_owned());
        assert_eq!(
            ends(&theme, FrameState::Focused),
            Some((green, opaque(0x11, 0x22, 0x33)))
        );
        theme.border_gradient = false;
        assert_eq!(ends(&theme, FrameState::Focused), Some((green, green)));
    }

    #[test]
    fn switched_off_parts_are_none() {
        let theme = ThemeConfig {
            border_px: 0,
            shadow: false,
            ..ThemeConfig::default()
        };
        let look = WindowLook::from_theme(&theme, 1);
        assert_eq!(look.border(RECT, FrameState::Focused, 1.0), None);
        assert_eq!(look.shadow(RECT, 1.0), None);
        // Without a border, content is clipped at the window's own edge.
        assert_eq!(look.content_clip(RECT, None), RoundedRect::new(RECT, 10));
        let zero = ThemeConfig {
            shadow_size_px: 0,
            ..ThemeConfig::default()
        };
        assert_eq!(WindowLook::from_theme(&zero, 1).shadow(RECT, 1.0), None);
    }

    #[test]
    fn the_landing_outline_is_there_without_borders() {
        let theme = ThemeConfig {
            border_px: 0,
            ..ThemeConfig::default()
        };
        let rect = Rect {
            x: 0,
            y: 0,
            width: 100,
            height: 100,
        };
        let look = WindowLook::from_theme(&theme, 2);
        assert_eq!(look.border(rect, FrameState::Focused, 1.0), None);
        assert_eq!(look.landing(rect, 2).map(|b| b.thickness), Some(8));
        assert_eq!(look.landing_tint(rect).map(|b| b.thickness), Some(50));
        let other = look.landing_of_others(rect, 2);
        assert!(other.is_some_and(|b| b.thickness == 4 && b.alpha < 1.0));
    }

    #[test]
    fn content_ends_where_the_border_begins() {
        let mut theme = ThemeConfig {
            border_px: 4,
            ..ThemeConfig::default()
        };
        let clip = |theme: &ThemeConfig| {
            let look = WindowLook::from_theme(theme, 1);
            let border = look.border(RECT, FrameState::Unfocused, 1.0);
            look.content_clip(RECT, border.as_ref())
        };
        let outer = RoundedRect::new(RECT, 10);
        // Hidden under an opaque border, cut at the inner edge of one that lets it through.
        assert_eq!(clip(&theme), outer.inset(2.0));
        theme.border_unfocused = "#363d3780".to_owned();
        assert_eq!(clip(&theme), outer.inset(4.0));
    }

    #[test]
    fn mix_hits_both_ends_and_rounds() {
        let (a, b) = (opaque(0, 100, 200), opaque(255, 0, 200));
        assert_eq!(mix(a, b, 0), a);
        assert_eq!(mix(a, b, 100), b);
        assert_eq!(mix(a, b, 200), b);
        assert_eq!(mix(a, b, 50), opaque(128, 50, 200));
    }
}
