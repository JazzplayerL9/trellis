//! A set of zones as a file, `NAME.toml`: the layout `NAME` ([`trellis_layout::layouts::zones`]).
//!
//! ```toml
//! name = "Wide screen: a large place and two small ones"   # may be left out
//!
//! [[zone]]                 # all in percent of the screen without the bar
//! x = 0
//! y = 0
//! w = 70
//! h = 100
//!
//! [[zone]]
//! x = 70
//! y = 0
//! w = 30
//! h = 50
//!
//! [[zone]]
//! x = 70
//! y = 50
//! w = 30
//! h = 50
//! ```

use serde::Deserialize;
use trellis_layout::layouts::{Zone, Zones};
use trellis_proto::LayoutId;

/// The longest name in a menu.
const MAX_NAME_CHARS: usize = 80;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ZoneFile {
    name: Option<String>,
    #[serde(default, rename = "zone")]
    zones: Vec<Area>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Area {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

/// The layout `id` from the text of its file, or what is wrong with it in words for the user.
///
/// # Errors
/// If it cannot be read, or its zones are not on the screen.
pub fn parse(id: LayoutId, text: &str) -> Result<Zones, String> {
    let file: ZoneFile = toml::from_str(text).map_err(|error| error.to_string())?;
    let name = file.name.unwrap_or_else(|| id.to_string());
    if name.trim().is_empty()
        || name.chars().count() > MAX_NAME_CHARS
        || name.chars().any(char::is_control)
    {
        return Err(format!(
            "its name needs 1 to {MAX_NAME_CHARS} characters in one line"
        ));
    }
    let zones = file.zones.into_iter();
    let zones = zones.map(|Area { x, y, w, h }| Zone { x, y, w, h });
    Zones::new(id, name.trim(), zones.collect())
}

/// The text of a file with these zones, which [`parse`] reads.
#[must_use]
pub fn write(name: &str, zones: &[Zone]) -> String {
    use std::fmt::Write as _;
    let mut text = format!("name = {}\n", toml::Value::String(name.to_owned()));
    // Both edges are rounded by themselves: zones that touched still do.
    let percent = |value: f32| (f64::from(value) * 100.0).round() / 100.0;
    let side = |from: f32, length: f32| {
        let (near, far) = (percent(from), percent(from + length));
        (near, ((far - near) * 100.0).round() / 100.0)
    };
    for zone in zones {
        let (x, w) = side(zone.x, zone.w);
        let (y, h) = side(zone.y, zone.h);
        // Writing to a `String` cannot fail.
        let _ = write!(text, "\n[[zone]]\nx = {x}\ny = {y}\nw = {w}\nh = {h}\n");
    }
    text
}

#[cfg(test)]
mod tests {
    use trellis_layout::Layout as _;

    use super::*;

    #[test]
    fn what_is_written_is_read_again() -> Result<(), String> {
        let id = LayoutId::literal("wide");
        let third = 100.0 / 3.0;
        let zone = |x, w| Zone {
            x,
            y: 0.0,
            w,
            h: 100.0,
        };
        let zones = [
            zone(0.0, third),
            zone(third, third),
            zone(2.0 * third, third),
        ];
        let text = write("Three \"equal\" ones", &zones);
        let read = parse(id, &text)?;
        assert_eq!(read.name(), "Three \"equal\" ones");
        for (read, zone) in read.zones().iter().zip(&zones) {
            assert!((read.x - zone.x).abs() < 0.01 && (read.w - zone.w).abs() < 0.011);
        }
        assert_eq!(write(read.name(), read.zones()), text);
        Ok(())
    }

    #[test]
    fn a_file_is_a_layout_or_says_why_not() -> Result<(), String> {
        let id = LayoutId::literal("wide");
        let zone = "[[zone]]\nx = 0\ny = 0\nw = 33.3\nh = 100\n";
        assert_eq!(parse(id, zone)?.info().name, "wide");
        let named = parse(id, &format!("name = \"Wide: one\"\n{zone}"))?;
        assert_eq!(named.info().short_name(), "Wide");
        for (wrong, why) in [
            (String::new(), "1 to 32 zones"),
            (zone.replace("33.3", "133"), "zone 1 is not inside"),
            (zone.replace("w =", "width ="), "unknown field"),
            (format!("name = \"\"\n{zone}"), "its name"),
        ] {
            let said = parse(id, &wrong).err().unwrap_or_default();
            assert!(said.contains(why), "{said}");
        }
        Ok(())
    }
}
