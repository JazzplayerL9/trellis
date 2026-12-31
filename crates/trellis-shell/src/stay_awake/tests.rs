//! The cup's icons, words, clicks and menu.

use super::*;

const NOW: u64 = 10_000;

fn at(level: StayAwakeLevel) -> AwakeStatus {
    AwakeStatus {
        level,
        sleep_inhibitor_held: level.blocks_sleep(),
        ..AwakeStatus::default()
    }
}

fn with_apps(level: StayAwakeLevel, names: &[&str]) -> AwakeStatus {
    AwakeStatus {
        client_inhibitor_active: true,
        client_app_ids: names.iter().map(|n| (*n).to_owned()).collect(),
        ..at(level)
    }
}

fn refused() -> AwakeStatus {
    AwakeStatus {
        sleep_inhibitor_held: false,
        sleep_inhibitor_error: Some("Access denied".to_owned()),
        ..at(StayAwakeLevel::Sleep)
    }
}

#[test]
fn the_cup_claims_no_more_than_the_compositor_reports() {
    use StayAwakeLevel::{Idle, Off, Screen, Sleep};
    let theme = ResolvedTheme::from_config(&trellis_proto::config::ThemeConfig::default());
    let asking = AwakeStatus {
        sleep_inhibitor_held: false,
        ..at(Sleep)
    };
    for (status, cup, colour, words) in [
        (at(Off), AwakeIcon::Off, theme.muted, "is off"),
        (at(Idle), AwakeIcon::Idle, theme.accent, "can still sleep"),
        (at(Sleep), AwakeIcon::NoSleep, theme.accent, "lock or sleep"),
        (
            at(Screen),
            AwakeIcon::ScreenOn,
            theme.accent,
            "screen stays on",
        ),
        (asking, AwakeIcon::Idle, theme.accent, "asking the system"),
        (refused(), AwakeIcon::Refused, theme.urgent, "refused to"),
        (
            with_apps(Off, &["mpv"]),
            AwakeIcon::App,
            theme.accent,
            "Kept awake by mpv",
        ),
        (
            with_apps(Idle, &["mpv"]),
            AwakeIcon::Idle,
            theme.accent,
            "Also kept awake by mpv",
        ),
    ] {
        assert_eq!(icon(Some(&status)), cup, "{status:?}");
        assert_eq!(color(cup, &theme), colour);
        let said = tooltip(Some(&status), false, NOW);
        assert!(said.contains(words), "{said}");
        assert!(said.contains("Right-click: "), "{said}");
    }
    assert_eq!(icon(None), AwakeIcon::Off);
    assert_eq!(label(None), "Awake: unknown");
    assert!(tooltip(None, false, NOW).contains("not available"));
}

#[test]
fn clicks_go_round_and_the_tooltip_names_the_next_step() {
    use StayAwakeLevel::{Idle, Off, Screen, Sleep};
    for (from, to, step) in [
        (Off, Idle, "Click: don't lock when idle "),
        (Idle, Sleep, "Click: don't sleep either "),
        (Sleep, Screen, "Click: keep the screen on too "),
        (Screen, Off, "Click: turn stay awake off "),
    ] {
        let mut status = at(from);
        assert_eq!(click(&status), AwakeCommand::Set(to));
        assert!(tooltip(Some(&status), false, NOW).contains(step));
        // An end that is running stays, but off has none.
        status.until_boot_secs = Some(NOW + 60);
        let kept = match to {
            Off => AwakeCommand::Set(Off),
            level => AwakeCommand::Until(level, NOW + 60),
        };
        assert_eq!(click(&status), kept);
    }
    // An app's inhibitor does not change where a click goes, nor does a refusal.
    let app = with_apps(Off, &["mpv"]);
    assert_eq!(click(&app), AwakeCommand::Set(Idle));
    assert!(tooltip(Some(&app), false, NOW).contains("Click: don't lock, even without it"));
    assert_eq!(click(&refused()), AwakeCommand::Set(Screen));
}

#[test]
fn apps_are_named_when_known_and_never_in_a_blackout() {
    let long = "x".repeat(40);
    for (names, hide, said) in [
        (&["Firefox"][..], false, "by Firefox:"),
        (&["Firefox", "mpv"], false, "by Firefox and another app:"),
        (&["a", "b", "c"], false, "by a and 2 other apps:"),
        (&["Firefox"], true, "by an app:"),
        (&["unknown"], false, "by an app:"),
        (&["layer-shell"], false, "by an app:"),
        (&[], false, "by an app:"),
        (&[long.as_str()], false, "x\u{2026}:"),
    ] {
        let status = with_apps(StayAwakeLevel::Off, names);
        let words = tooltip(Some(&status), hide, NOW);
        assert!(words.contains(said), "{words}");
        let menu = menu(&status, hide, NOW, 0, 1);
        let first = menu.root.children.first().map(|n| n.label.clone());
        let name = said.trim_end_matches(':');
        assert!(first.is_some_and(|l| l.contains(name)), "{name}");
    }
}

#[test]
fn the_battery_rule_is_told() {
    let mut status = at(StayAwakeLevel::Sleep);
    status.battery.warning = true;
    status.battery.release_pct = 10;
    assert!(tooltip(Some(&status), false, NOW).contains("Battery low: turns itself off at 10%"));
    let mut status = at(StayAwakeLevel::Off);
    status.battery.released_at_pct = Some(9);
    assert!(tooltip(Some(&status), false, NOW).contains("turned itself off: battery at 9%"));
}

/// The menu as text, one row a line.
fn rows(status: &AwakeStatus) -> Vec<String> {
    let menu = menu(status, false, NOW, 5, 7);
    assert_eq!((menu.anchor_x, menu.serial), (5, 7));
    let show = |n: &MenuNode| {
        let mark = match n.toggle {
            MenuToggle::Radio(true) => "(*) ",
            MenuToggle::Radio(false) => "( ) ",
            _ => "",
        };
        let muted = if n.enabled { "" } else { "~" };
        if n.separator {
            "-".to_owned()
        } else {
            format!("{muted}{mark}{}", n.label)
        }
    };
    menu.root.children.iter().map(show).collect()
}

#[test]
fn the_menu_marks_what_is_on() {
    assert_eq!(
        rows(&at(StayAwakeLevel::Off)),
        [
            "(*) Off: lock and sleep as usual",
            "( ) Don't lock when idle",
            "( ) Don't lock or sleep",
            "( ) Keep the screen on too",
            "-",
            "( ) For 30 minutes",
            "( ) For 1 hour",
            "( ) For 2 hours",
            "( ) Until I turn it off",
            "-",
            "Screen off now",
            "Lock now",
        ]
    );
    let on = rows(&at(StayAwakeLevel::Idle));
    assert!(on.contains(&"(*) Don't lock when idle".to_owned()));
    assert!(on.contains(&"(*) Until I turn it off".to_owned()));
    let mut timed = refused();
    timed.until_boot_secs = Some(NOW + 48 * 60);
    let timed = rows(&timed);
    assert_eq!(
        timed.first().map(String::as_str),
        Some("~The system refused to block sleep")
    );
    for row in [
        "(*) Don't lock or sleep",
        "~(*) 48 min left",
        "( ) Until I turn it off",
    ] {
        assert!(timed.contains(&row.to_owned()), "{row}: {timed:?}");
    }
}

#[test]
fn menu_rows_ask_for_what_they_say() {
    use StayAwakeLevel::{Idle, Off, Screen, Sleep};
    let ask = |label: &str, status: &AwakeStatus| {
        let menu = menu(status, false, NOW, 0, 1);
        let id = menu.root.children.iter().find(|n| n.label == label)?.id;
        menu_command(id, status, NOW)
    };
    let mut timed = at(Idle);
    timed.until_boot_secs = Some(NOW + 60);
    for (label, status, want) in [
        ("Don't lock when idle", at(Off), AwakeCommand::Set(Idle)),
        (
            "Don't lock or sleep",
            timed.clone(),
            AwakeCommand::Until(Sleep, NOW + 60),
        ),
        (
            "Keep the screen on too",
            timed.clone(),
            AwakeCommand::Until(Screen, NOW + 60),
        ),
        (
            "For 1 hour",
            at(Screen),
            AwakeCommand::Until(Screen, NOW + 3600),
        ),
        (
            "Off: lock and sleep as usual",
            timed.clone(),
            AwakeCommand::Set(Off),
        ),
        (
            "For 30 minutes",
            at(Off),
            AwakeCommand::Until(Idle, NOW + 1800),
        ),
        (
            "For 1 hour",
            at(Sleep),
            AwakeCommand::Until(Sleep, NOW + 3600),
        ),
        (
            "For 2 hours",
            timed.clone(),
            AwakeCommand::Until(Idle, NOW + 7200),
        ),
        (
            "Until I turn it off",
            timed.clone(),
            AwakeCommand::Set(Idle),
        ),
        ("Until I turn it off", at(Off), AwakeCommand::Set(Idle)),
        ("Screen off now", at(Off), AwakeCommand::Blank),
        ("Lock now", at(Sleep), AwakeCommand::Lock),
    ] {
        assert_eq!(ask(label, &status), Some(want), "{label}");
    }
    assert_eq!(ask("1 min left", &timed), None, "only says something");
}

#[test]
fn the_time_left_is_told_again_exactly_when_it_changes() {
    let mut status = at(StayAwakeLevel::Idle);
    assert_eq!(words_change_in(&status, NOW), None);
    let end = NOW + 3 * 3600;
    status.until_boot_secs = Some(end);
    let mut now = NOW;
    while now < end {
        let step = words_change_in(&status, now).unwrap_or(0);
        assert!((1..=60).contains(&step), "{step} at {now}");
        let words = |t| tooltip(Some(&status), false, t);
        assert_eq!(words(now), words(now + step - 1));
        // The last minute stays "1 min" until the level ends.
        if now + step < end {
            assert_ne!(words(now), words(now + step), "at {now}");
        }
        now += step;
    }
    assert_eq!(words_change_in(&status, end + 5), Some(1), "never at once");
}
