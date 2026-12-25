//! Coordinates of the system time zone's city, from the time zone database's own tables.
//!
//! `/etc/localtime` (or `$TZ`) names the zone. `zone1970.tab` and `zone.tab` in
//! `/usr/share/zoneinfo` list a principal city's coordinates for each zone; older names such
//! as `US/Mountain` are not listed there but are links in `tzdata.zi`. All three are plain
//! public-domain text installed with the system's time zones: nothing is looked up online.
//!
//! # Research (Rule #5; see `ATTRIBUTION.md`), read 2026-12-23
//! - **IANA tzdb** `zone1970.tab` (its header describes the columns: country codes,
//!   coordinates in ISO 6709 `±DDMM±DDDMM` or `±DDMMSS±DDDMMSS`, zone name, comments) and
//!   `tzdata.zi` (`L TARGET NAME` lines are links).

use std::io::Read as _;
use std::path::Path;

use crate::daylight::Place;

const ZONEINFO: &str = "/usr/share/zoneinfo";
/// Most read from any one file; the largest, `tzdata.zi`, is about 100 KB.
const MAX_BYTES: u64 = 1024 * 1024;

/// The part of a path after `zoneinfo/`, without the `posix/` and `right/` variants.
fn zone_of_path(path: &str) -> Option<&str> {
    let (_, name) = path.rsplit_once("zoneinfo/")?;
    let name = name
        .strip_prefix("posix/")
        .or_else(|| name.strip_prefix("right/"))
        .unwrap_or(name);
    (!name.is_empty()).then_some(name)
}

/// Name of the system time zone, such as `Europe/Oslo`, if it has one.
#[must_use]
pub fn current_zone() -> Option<String> {
    if let Ok(tz) = std::env::var("TZ")
        && !tz.is_empty()
    {
        let tz = tz.trim_start_matches(':');
        return Some(zone_of_path(tz).unwrap_or(tz).to_owned());
    }
    let link = std::fs::read_link("/etc/localtime").ok();
    link.as_deref()
        .and_then(Path::to_str)
        .and_then(zone_of_path)
        .map(str::to_owned)
}

fn read_table(file: &str) -> Option<String> {
    let mut text = String::new();
    std::fs::File::open(Path::new(ZONEINFO).join(file))
        .ok()?
        .take(MAX_BYTES)
        .read_to_string(&mut text)
        .ok()?;
    Some(text)
}

/// The city of `zone` according to the installed time zone database.
#[must_use]
pub fn installed_place(zone: &str) -> Option<Place> {
    place_of(zone, read_table)
}

/// The city of `zone`, with `read` giving a table's text by file name.
fn place_of(zone: &str, read: impl Fn(&str) -> Option<String>) -> Option<Place> {
    let tables = || ["zone1970.tab", "zone.tab"].into_iter().filter_map(&read);
    let listed = |name: &str| tables().find_map(|table| place_in_table(&table, name));
    listed(zone).or_else(|| listed(&link_target(&read("tzdata.zi")?, zone)?))
}

fn place_in_table(table: &str, zone: &str) -> Option<Place> {
    table
        .lines()
        .filter(|line| !line.starts_with('#'))
        .find_map(|line| {
            let mut columns = line.split('\t').skip(1);
            let coordinates = columns.next()?;
            (columns.next()? == zone).then_some(coordinates)
        })
        .and_then(parse_coordinates)
}

fn link_target(tzdata: &str, zone: &str) -> Option<String> {
    tzdata.lines().find_map(|line| {
        let mut words = line.split_ascii_whitespace();
        let is_link = words.next()? == "L";
        let target = words.next()?;
        (is_link && words.next()? == zone).then(|| target.to_owned())
    })
}

/// `±DDMM±DDDMM` or `±DDMMSS±DDDMMSS`.
fn parse_coordinates(text: &str) -> Option<Place> {
    let split = text.rfind(['+', '-']).filter(|at| *at > 0)?;
    let (latitude, longitude) = text.split_at_checked(split)?;
    Place::new(parse_angle(latitude, 2)?, parse_angle(longitude, 3)?).ok()
}

/// A sign, `degree_digits` digits of degrees, two of minutes and maybe two of seconds.
fn parse_angle(text: &str, degree_digits: usize) -> Option<f64> {
    let (sign, digits) = match text.split_at_checked(1)? {
        ("+", rest) => (1.0, rest),
        ("-", rest) => (-1.0, rest),
        _ => return None,
    };
    if !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let (degrees, rest) = digits.split_at_checked(degree_digits)?;
    let (minutes, seconds) = rest.split_at_checked(2)?;
    let number = |s: &str| s.parse::<u32>().ok().map(f64::from);
    let seconds = match seconds.len() {
        0 => 0.0,
        2 => number(seconds)?,
        _ => return None,
    };
    Some(sign * (number(degrees)? + number(minutes)? / 60.0 + seconds / 3600.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    const ZONE1970: &str = "# comment\tCET\n\
        NO,SE\t+5955+01045\tEurope/Oslo\n\
        US\t+394421-1045903\tAmerica/Denver\tMountain (most areas)\n\
        AU\t-3352+15113\tAustralia/Sydney\tNew South Wales (most areas)\n";
    const ZONE: &str = "SE\t+5920+01803\tEurope/Stockholm\n";
    const TZDATA: &str =
        "# version\nZ Etc/UTC 0 - UTC\nL Etc/UTC UTC\nL America/Denver US/Mountain\n";

    fn tables(file: &str) -> Option<String> {
        match file {
            "zone1970.tab" => Some(ZONE1970.to_owned()),
            "zone.tab" => Some(ZONE.to_owned()),
            "tzdata.zi" => Some(TZDATA.to_owned()),
            _ => None,
        }
    }

    #[test]
    fn cities_are_found_directly_in_the_old_table_and_through_links() {
        let place = |lat, lon| Place::new(lat, lon).ok();
        let denver = place(
            39.0 + 44.0 / 60.0 + 21.0 / 3600.0,
            -(104.0 + 59.0 / 60.0 + 3.0 / 3600.0),
        );
        assert!(denver.is_some());
        assert_eq!(place_of("America/Denver", tables), denver);
        assert_eq!(place_of("US/Mountain", tables), denver);
        assert_eq!(
            place_of("Australia/Sydney", tables),
            place(-(33.0 + 52.0 / 60.0), 151.0 + 13.0 / 60.0)
        );
        assert_eq!(
            place_of("Europe/Stockholm", tables),
            place(59.0 + 20.0 / 60.0, 18.0 + 3.0 / 60.0)
        );
        // No city: UTC, nonsense, and a machine without the tables.
        for zone in ["UTC", "Etc/UTC", "", "MST7MDT", "CET"] {
            assert_eq!(place_of(zone, tables), None, "{zone}");
        }
        assert_eq!(place_of("America/Denver", |_| None), None);
    }

    #[test]
    fn zone_names_come_from_link_targets() {
        for (path, zone) in [
            ("/usr/share/zoneinfo/US/Mountain", Some("US/Mountain")),
            ("../usr/share/zoneinfo/posix/Asia/Tokyo", Some("Asia/Tokyo")),
            ("/usr/share/zoneinfo/right/UTC", Some("UTC")),
            ("/usr/share/zoneinfo/", None),
            ("/etc/my-zone", None),
        ] {
            assert_eq!(zone_of_path(path), zone);
        }
    }

    #[test]
    fn malformed_coordinates_are_refused() {
        for bad in [
            "",
            "+",
            "+3944",
            "3944-10459",
            "+394-10459",
            "+3944-1045",
            "+39442-1045903",
            "+39x4-10459",
            "+9944+00000",
            "é+é",
        ] {
            assert_eq!(parse_coordinates(bad), None, "{bad}");
        }
        assert!(parse_coordinates("+9000+18000").is_some());
    }
}
