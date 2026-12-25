use super::*;

fn says(cases: &[(&str, &str)]) {
    for (text, want) in cases {
        assert_eq!(spell_out(text), *want, "from {text:?}");
    }
}

fn unchanged(texts: &[&str]) {
    for text in texts {
        assert_eq!(spell_out(text), *text);
    }
}

#[test]
fn the_ending_follows_the_number_and_the_next_word() {
    says(&[
        ("0.4mm", "0.4 millimeters"),
        ("1 mm", "1 millimeter"),
        ("It is 3 mm wide.", "It is 3 millimeters wide."),
        ("a 0.4 mm nozzle", "a 0.4 millimeter nozzle"),
        ("a 0.4-mm nozzle", "a 0.4 millimeter nozzle"),
        ("20 mm, exactly", "20 millimeters, exactly"),
        ("moved 5 mm slowly", "moved 5 millimeters slowly"),
        ("1,000 kg", "1,000 kilograms"),
        ("1\u{a0}ft and 2 ft", "1 foot and 2 feet"),
    ]);
}

#[test]
fn units_are_said_as_engineers_say_them() {
    says(&[
        (
            "50 µm or 50 \u{3bc}m or 50um",
            "50 microns or 50 microns or 50 microns",
        ),
        (
            "5 N·m, 5 Nm, 5 N-m",
            "5 newton meters, 5 newton meters, 5 newton meters",
        ),
        ("20 ft-lb of torque", "20 foot pounds of torque"),
        (
            "250 MPa at 3000 rpm",
            "250 megapascals at 3000 [rpm](/ˌɑɹpˌiˈɛm/)",
        ),
        ("36 ksi", "36 [ksi](/kˌAˌɛsˈI/)"),
        ("2A and 24V", "2 amps and 24 volts"),
        ("a 5000 mAh battery", "a 5000 milliamp hour battery"),
        ("4.7 kΩ", "4.7 kilo ohms"),
        (
            "210°C, 45°, 60 °F",
            "210 degrees Celsius, 45 degrees, 60 degrees Fahrenheit",
        ),
        (
            "16 GB, 30 ms, 144Hz",
            "16 gigabytes, 30 milliseconds, 144 hertz",
        ),
    ]);
}

#[test]
fn compound_and_raised_units() {
    says(&[
        ("300 mm/s", "300 millimeters per second"),
        ("5000 mm/s² max", "5000 millimeters per second squared max"),
        ("5000 mm/s^2", "5000 millimeters per second squared"),
        ("1.24 g/cm³", "1.24 grams per cubic centimeter"),
        ("0.1 mm/rev", "0.1 millimeters per rev"),
        (
            "12 mm² or 12 mm^2",
            "12 square millimeters or 12 square millimeters",
        ),
        ("80 km/h", "80 kilometers per hour"),
        ("500 MB/s", "500 megabytes per second"),
    ]);
    unchanged(&["5 m/foo", "5 mm^4", "5 m·K"]);
}

#[test]
fn signs_ranges_and_dimensions() {
    says(&[
        ("±0.05 mm", "plus or minus 0.05 millimeters"),
        ("+/- 2", "plus or minus 2"),
        ("-5 °C", "minus 5 degrees Celsius"),
        ("Ø8 mm", "diameter 8 millimeters"),
        (
            "≤ 2 mm and ~3 kg",
            "at most 2 millimeters and about 3 kilograms",
        ),
        ("10-20 mm", "10 to 20 millimeters"),
        ("0.1–1 mm", "0.1 to 1 millimeters"),
        ("20x30mm", "20 by 30 millimeters"),
        ("20 x 30 x 5 mm", "20 by 30 by 5 millimeters"),
        ("1920x1080", "1920 by 1080"),
    ]);
    unchanged(&[
        "-5",
        "a-5",
        "10-20",
        "2026-12-25",
        "0x10",
        "3x faster",
        "~/Projects",
    ]);
}

#[test]
fn inches_fractions_and_threads() {
    says(&[
        ("0.005 in", "5 thou"),
        ("±0.005\"", "plus or minus 5 thou"),
        ("0.050 in", "50 thou"),
        ("0.0005 in", "0.0005 inches"),
        ("0.125 in", "0.125 inches"),
        (".25\" thick", "0.25 inches thick"),
        ("0.005 mm", "0.005 millimeters"),
        ("a 1/4 in bolt", "a quarter inch bolt"),
        ("3/8\"", "3 eighths inch"),
        ("a 0.25 in plate", "a 0.25 inch plate"),
        ("1 1/2 in", "1 and a half inches"),
        ("1-5/16 in", "1 and 5 sixteenths inches"),
        ("a 1/4-20 bolt", "a quarter 20 bolt"),
        ("an M3 screw", "an M 3 screw"),
        ("M3x8 and M2.5", "M 3 by 8 and M 2.5"),
        ("5 in wide, 5in", "5 inches wide, 5 inches"),
    ]);
    unchanged(&["1/4 of it", "1/2/2026", "3/5", "M365", "M3a", "0.000 done"]);
}

#[test]
fn what_only_looks_like_a_unit_is_left_alone() {
    unchanged(&[
        "5 in stock",
        "2 in 3",
        "1/2 in the first week",
        "up 2.5 in March",
        "a 3-in-1 tool",
        "the 90s and the 1990s",
        "5G and 4K and 3D",
        "He said \"take 5\" twice",
        "version 1.2.3",
        "a 1990s car",
        "docs/5 mm",
        "issue #5 mm",
        "v.5 mm",
        "5/4 in",
        "part_5mm",
        "mm and A and in",
        "5 apples",
        "192.168.1.5",
        "[5 mm](/x/) is mine",
        "é 5 é",
        "",
    ]);
    says(&[
        ("[a](/b/) 5 mm", "[a](/b/) 5 millimeters"),
        ("wait 90s", "wait 90 seconds"),
    ]);
}

/// The first of two equal symbols would hide the second.
#[test]
fn every_unit_is_listed_once_and_works() {
    for (i, &(symbol, one, many)) in UNITS.iter().enumerate() {
        assert!(
            UNITS.iter().skip(i + 1).all(|(other, ..)| *other != symbol),
            "{symbol}"
        );
        assert_eq!(spell_out(&format!("7{symbol}")), format!("7 {many}"));
        assert_eq!(spell_out(&format!("1{symbol}.")), format!("1 {one}."));
    }
}
