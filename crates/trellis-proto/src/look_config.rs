//! Bounds and checks for the "look" keys of `[theme]`: rounded corners, gradient borders,
//! shadows, wallpaper and animations.
//!
//! The fields live on [`crate::config::ThemeConfig`]; this module holds their limits and
//! validation so `config.rs` does not grow with them. Every key has a default, so a config
//! file written before they existed keeps working and picks the look up.

use crate::config::{RgbaColor, ThemeConfig};
use crate::error::ProtoError;

/// Largest accepted `theme.corner_radius_px`, logical pixels.
pub const MAX_CORNER_RADIUS_PX: u16 = 48;
/// Largest accepted `theme.shadow_size_px`, logical pixels.
pub const MAX_SHADOW_SIZE_PX: u16 = 96;
/// Longest accepted `theme.animation_ms`. Longer motion makes the desktop feel slow and
/// keeps the GPU drawing.
pub const MAX_ANIMATION_MS: u16 = 500;
/// Longest accepted `theme.wallpaper`, bytes.
pub const MAX_WALLPAPER_PATH_BYTES: usize = 4096;
/// File extensions `theme.wallpaper` may have (compared case-insensitively).
pub const WALLPAPER_EXTENSIONS: [&str; 3] = ["png", "jpg", "jpeg"];

fn invalid(field: &str, reason: String) -> ProtoError {
    ProtoError::Validation {
        field: field.to_owned(),
        reason,
    }
}

fn at_most(field: &str, value: u16, max: u16) -> Result<(), ProtoError> {
    if value > max {
        return Err(invalid(field, format!("{value} exceeds maximum {max}")));
    }
    Ok(())
}

/// Checks the form of the wallpaper path in `field`. Whether the file exists is not checked: a missing or broken
/// file only means the compositor keeps its generated backdrop.
///
/// # Errors
/// Returns [`ProtoError::Validation`] unless `path` is absolute or starts with `~/`, has no
/// control characters, is at most [`MAX_WALLPAPER_PATH_BYTES`] long, and ends in one of
/// [`WALLPAPER_EXTENSIONS`].
pub fn validate_wallpaper(field: &str, path: &str) -> Result<(), ProtoError> {
    if path.len() > MAX_WALLPAPER_PATH_BYTES {
        return Err(invalid(
            field,
            format!("path is longer than {MAX_WALLPAPER_PATH_BYTES} bytes"),
        ));
    }
    if path.chars().any(char::is_control) {
        return Err(invalid(
            field,
            "path must not contain control characters".to_owned(),
        ));
    }
    if !path.starts_with('/') && !path.starts_with("~/") {
        return Err(invalid(
            field,
            format!("`{path}` must be absolute or start with `~/`"),
        ));
    }
    let known = std::path::Path::new(path)
        .extension()
        .and_then(std::ffi::OsStr::to_str)
        .is_some_and(|ext| {
            WALLPAPER_EXTENSIONS
                .iter()
                .any(|k| ext.eq_ignore_ascii_case(k))
        });
    if !known {
        return Err(invalid(
            field,
            format!("`{path}` must be a .png, .jpg or .jpeg file"),
        ));
    }
    Ok(())
}

/// Validates every look key of `theme`.
///
/// # Errors
/// Returns [`ProtoError::Validation`] naming the first offending field.
pub fn validate_look(theme: &ThemeConfig) -> Result<(), ProtoError> {
    at_most(
        "theme.corner_radius_px",
        theme.corner_radius_px,
        MAX_CORNER_RADIUS_PX,
    )?;
    at_most(
        "theme.shadow_size_px",
        theme.shadow_size_px,
        MAX_SHADOW_SIZE_PX,
    )?;
    at_most("theme.animation_ms", theme.animation_ms, MAX_ANIMATION_MS)?;
    let _ = RgbaColor::parse_hex("theme.shadow_color", &theme.shadow_color)?;
    for (field, color) in [
        ("theme.border_focused_end", &theme.border_focused_end),
        ("theme.accent_night", &theme.accent_night),
        ("theme.border_focused_night", &theme.border_focused_night),
    ] {
        if let Some(color) = color {
            let _ = RgbaColor::parse_hex(field, color)?;
        }
    }
    for (field, path) in [
        ("theme.wallpaper", &theme.wallpaper),
        ("theme.wallpaper_night", &theme.wallpaper_night),
    ] {
        if let Some(path) = path {
            validate_wallpaper(field, path)?;
        }
    }
    theme.daylight.schedule()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::TrellisConfig;

    fn rejected_field(toml: &str) -> Option<String> {
        match TrellisConfig::parse_and_validate(toml) {
            Err(ProtoError::Validation { field, .. }) => Some(field),
            _ => None,
        }
    }

    #[test]
    fn a_config_without_look_keys_gets_the_defaults() -> Result<(), ProtoError> {
        let cfg = TrellisConfig::parse_and_validate("[theme]\nborder_px = 2\n")?;
        assert_eq!(cfg.theme, ThemeConfig::default());
        assert_eq!(cfg.theme.corner_radius_px, 10);
        assert!(cfg.theme.border_gradient && cfg.theme.shadow && cfg.theme.animations);
        assert_eq!(cfg.theme.animation_ms, 160);
        assert_eq!(cfg.theme.wallpaper, None);
        Ok(())
    }

    #[test]
    fn look_bounds_are_exact() -> Result<(), ProtoError> {
        for (key, max) in [
            ("corner_radius_px", MAX_CORNER_RADIUS_PX),
            ("shadow_size_px", MAX_SHADOW_SIZE_PX),
            ("animation_ms", MAX_ANIMATION_MS),
        ] {
            for ok in [0, max] {
                TrellisConfig::parse_and_validate(&format!("[theme]\n{key} = {ok}\n"))?;
            }
            assert_eq!(
                rejected_field(&format!("[theme]\n{key} = {}\n", max + 1)),
                Some(format!("theme.{key}"))
            );
        }
        Ok(())
    }

    #[test]
    fn look_colors_must_be_hex() -> Result<(), ProtoError> {
        for key in [
            "shadow_color",
            "border_focused_end",
            "accent_night",
            "border_focused_night",
        ] {
            TrellisConfig::parse_and_validate(&format!("[theme]\n{key} = \"#01020380\"\n"))?;
            assert_eq!(
                rejected_field(&format!("[theme]\n{key} = \"black\"\n")),
                Some(format!("theme.{key}"))
            );
        }
        Ok(())
    }

    #[test]
    fn wallpaper_paths_are_checked_for_form() -> Result<(), ProtoError> {
        for ok in ["/a/b.png", "~/Pictures/hills.JPG", "/x y/z.jpeg"] {
            validate_wallpaper("theme.wallpaper", ok)?;
        }
        let long = format!("/{}.png", "a".repeat(MAX_WALLPAPER_PATH_BYTES));
        for bad in [
            "",
            "relative.png",
            "~other/a.png",
            "/a.gif",
            "/png",
            "/a\n.png",
            &long,
        ] {
            assert!(
                validate_wallpaper("theme.wallpaper", bad).is_err(),
                "accepted {bad:?}"
            );
        }
        for key in ["wallpaper", "wallpaper_night"] {
            assert_eq!(
                rejected_field(&format!("[theme]\n{key} = \"/a.gif\"\n")),
                Some(format!("theme.{key}"))
            );
        }
        Ok(())
    }

    #[test]
    fn look_keys_survive_a_toml_round_trip() -> Result<(), ProtoError> {
        let mut cfg = TrellisConfig::default();
        cfg.theme.wallpaper = Some("~/w.png".to_owned());
        cfg.theme.border_focused_end = Some("#112233".to_owned());
        cfg.theme.animations = false;
        cfg.theme.wallpaper_night = Some("~/n.png".to_owned());
        cfg.theme.accent_night = Some("#f2a65a".to_owned());
        cfg.theme.border_focused_night = Some("#f2a65a".to_owned());
        cfg.theme.daylight.latitude = Some(51.5);
        cfg.theme.daylight.longitude = Some(0.0);
        let back = TrellisConfig::parse_and_validate(&cfg.to_toml_string()?)?;
        assert_eq!(back, cfg);
        Ok(())
    }
}
