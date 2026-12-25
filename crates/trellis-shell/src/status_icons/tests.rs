//! State tables, and pixel checks on every icon at scales 1, 2 and 3.

use egui::Color32;
use trellis_proto::stay_awake::{AwakeStatus, StayAwakeLevel};
use trellis_proto::{
    AiProviderMode, AiStatusState, AudioState, BatteryStatus, PowerProfile, PowerState, VoiceState,
};
use vello_cpu::kurbo::Shape as _;

use super::raster::{MAX_ICON_PX, draw_icon, icon_mask, icon_width};
use super::shapes::{Op, Pen};
use super::state::{
    Part, ai_icon, ai_parts, audio_parts, awake_icon, battery_color, bell_parts, power_mark,
    power_parts, volume_level,
};
use super::{AiIcon, AwakeIcon, BellIcon, GRID, Icon, PowerMark, VolumeLevel, describe};
use crate::canvas::Canvas;
use crate::theme::ResolvedTheme;

/// Icon heights of the default 11 pt bar at scales 1, 2 and 3.
const HEIGHTS: [u32; 3] = [16, 32, 48];

fn theme() -> ResolvedTheme {
    ResolvedTheme::from_config(&trellis_proto::config::ThemeConfig::default())
}

/// One icon per state a user must be able to tell apart.
fn every_state() -> Vec<Icon> {
    let mut all = vec![Icon::Mic, Icon::Tools];
    all.extend(
        [
            VolumeLevel::Muted,
            VolumeLevel::Silent,
            VolumeLevel::Low,
            VolumeLevel::Medium,
            VolumeLevel::High,
        ]
        .map(Icon::Speaker),
    );
    for mark in [PowerMark::None, PowerMark::Charging, PowerMark::Plugged] {
        all.extend([0, 15, 50, 80, 100].map(|pct| Icon::Battery { pct, mark }));
    }
    all.extend(
        [
            PowerProfile::PowerSaver,
            PowerProfile::Balanced,
            PowerProfile::Performance,
        ]
        .map(Icon::Profile),
    );
    all.extend([AwakeIcon::Idle, AwakeIcon::NoSleep, AwakeIcon::App].map(Icon::Awake));
    all.extend([AiIcon::Ready, AiIcon::Local, AiIcon::Offline, AiIcon::Off].map(Icon::Ai));
    all.extend([BellIcon::Quiet, BellIcon::Unread, BellIcon::Off].map(Icon::Bell));
    all
}

#[test]
fn every_state_looks_different_at_every_scale() {
    let icons = every_state();
    for height in HEIGHTS {
        for (i, a) in icons.iter().enumerate() {
            for b in icons.iter().skip(i + 1) {
                let (ma, mb) = (icon_mask(*a, height), icon_mask(*b, height));
                if ma.width != mb.width {
                    continue;
                }
                // "Different" has to be visible: at least one stroke-sized blot's worth of ink.
                let changed: u32 = ma
                    .alpha
                    .iter()
                    .zip(&mb.alpha)
                    .map(|(x, y)| u32::from(x.abs_diff(*y)))
                    .sum();
                let unit = height * height / 256;
                assert!(
                    changed > 3 * unit * 255,
                    "{a:?} and {b:?} look alike at {height}px ({changed})"
                );
            }
        }
    }
}

#[test]
fn every_path_parses_and_its_ink_stays_inside_the_box() {
    for icon in every_state() {
        let layers = icon.layers();
        assert!(!layers.is_empty(), "{icon:?}");
        for layer in layers {
            assert!(!layer.path.is_empty(), "{icon:?} has an unparsable path");
            if layer.op == Op::Erase {
                continue;
            }
            let grow = match layer.pen {
                Pen::Fill => 0.0,
                Pen::Stroke(w) | Pen::FillAndStroke(w) => w / 2.0,
            };
            let b = layer.path.bounding_box().inflate(grow, grow);
            assert!(
                b.x0 >= 0.0 && b.y0 >= 0.0 && b.x1 <= icon.width() && b.y1 <= GRID,
                "{icon:?} is clipped: {b:?}"
            );
        }
    }
}

#[test]
fn drawing_touches_only_the_box_and_uses_the_colour() {
    let (bg, fg) = (Color32::from_rgb(1, 2, 3), Color32::from_rgb(200, 100, 50));
    for height in HEIGHTS {
        for icon in every_state() {
            let w = icon_width(icon, height);
            let (cw, ch) = (w + 8, height + 8);
            let mut buf = vec![0_u8; usize::try_from(cw * ch * 4).unwrap_or(0)];
            let mut canvas = Canvas::new(&mut buf, cw, ch);
            canvas.fill_rect(0, 0, cw, ch, bg);
            draw_icon(&mut canvas, icon, 4, 4, height, fg);
            let mut solid = 0;
            for y in 0..ch {
                for x in 0..cw {
                    let px = canvas.pixel(x, y);
                    let inside = (4..4 + w).contains(&x) && (4..4 + height).contains(&y);
                    if !inside {
                        assert_eq!(px, Some([3, 2, 1, 255]), "{icon:?} spills at {x},{y}");
                    }
                    solid += u32::from(px == Some([50, 100, 200, 255]));
                }
            }
            assert!(solid > 0, "{icon:?} has solid ink at {height}px");
        }
    }
}

#[test]
fn icons_sit_on_the_middle_of_the_box() {
    for icon in every_state() {
        let mask = icon_mask(icon, 64);
        let row_len = usize::try_from(mask.width).unwrap_or(1).max(1);
        let inked: Vec<usize> = mask
            .alpha
            .chunks(row_len)
            .enumerate()
            .filter(|(_, row)| row.iter().any(|a| *a > 60))
            .map(|(y, _)| y)
            .collect();
        let (top, bottom) = (
            inked.first().copied().unwrap_or(0),
            inked.last().copied().unwrap_or(0),
        );
        // 64 px tall: 4 px per unit, middle at 31.5.
        let off = (top + bottom).abs_diff(63);
        assert!(off <= 8, "{icon:?} is off centre: {top}..{bottom}");
    }
}

#[test]
fn charge_level_shows_and_extreme_sizes_are_safe() {
    let ink = |pct| -> u64 {
        let icon = Icon::Battery {
            pct,
            mark: PowerMark::None,
        };
        icon_mask(icon, 32)
            .alpha
            .iter()
            .map(|a| u64::from(*a))
            .sum()
    };
    assert!(ink(1) > ink(0), "1% is not an empty battery");
    for pair in [0, 10, 25, 50, 75, 100].windows(2) {
        if let [a, b] = pair {
            assert!(ink(*a) < ink(*b), "{a}% against {b}%");
        }
    }
    assert_eq!(ink(100), ink(u8::MAX), "more than full is full");
    assert_eq!(icon_mask(Icon::Tools, 0).alpha, Vec::<u8>::new());
    assert_eq!(icon_mask(Icon::Tools, u32::MAX).height, MAX_ICON_PX);
}

#[test]
fn bell_table() {
    let t = theme();
    for (unread, dnd, icon, color, count, words) in [
        (
            0,
            false,
            BellIcon::Quiet,
            t.muted,
            None,
            "No new notifications",
        ),
        (
            1,
            false,
            BellIcon::Unread,
            t.accent,
            Some("1"),
            "1 notification",
        ),
        (
            3,
            false,
            BellIcon::Unread,
            t.accent,
            Some("3"),
            "3 notifications",
        ),
        (
            120,
            false,
            BellIcon::Unread,
            t.accent,
            Some("99+"),
            "120 notifications",
        ),
        (
            0,
            true,
            BellIcon::Off,
            t.muted,
            None,
            "No new notifications \u{b7} Do not disturb",
        ),
        (
            2,
            true,
            BellIcon::Off,
            t.muted,
            Some("2"),
            "2 notifications \u{b7} Do not disturb",
        ),
    ] {
        let badge = crate::notify::Badge { unread, dnd };
        let mut want = vec![Part::Icon(Icon::Bell(icon), color)];
        want.extend(count.map(|c| Part::Text(c.to_owned(), color)));
        assert_eq!(bell_parts(badge, &t), want);
        assert_eq!(describe::notifications(badge), words);
    }
}

#[test]
fn volume_table() {
    for (pct, want) in [
        (0, VolumeLevel::Silent),
        (1, VolumeLevel::Low),
        (33, VolumeLevel::Low),
        (34, VolumeLevel::Medium),
        (66, VolumeLevel::Medium),
        (67, VolumeLevel::High),
        (100, VolumeLevel::High),
        (150, VolumeLevel::High),
    ] {
        assert_eq!(volume_level(pct, false), want, "{pct}%");
        assert_eq!(volume_level(pct, true), VolumeLevel::Muted);
    }
}

#[test]
fn audio_segment_keeps_the_number_and_flags_a_live_microphone() {
    let t = theme();
    let mut a = AudioState::default();
    assert_eq!(audio_parts(&a, &t), None, "no audio system, no widget");
    assert_eq!(
        audio_parts(
            &AudioState {
                sink_muted: true,
                ..AudioState::default()
            },
            &t
        )
        .map(|p| p.len()),
        Some(2)
    );
    a.default_sink_name = Some("speakers".to_owned());
    a.sink_volume_pct = 80;
    let speaker = |level| Part::Icon(Icon::Speaker(level), t.muted);
    let number = Part::Text("80%".to_owned(), t.muted);
    assert_eq!(
        audio_parts(&a, &t),
        Some(vec![speaker(VolumeLevel::High), number.clone()])
    );
    a.sink_muted = true;
    a.active_capture_streams = 1;
    assert_eq!(
        audio_parts(&a, &t),
        Some(vec![
            speaker(VolumeLevel::Muted),
            number,
            Part::Icon(Icon::Mic, t.urgent)
        ])
    );
    assert_eq!(
        describe::audio(&a),
        "Muted (volume 80%) \u{b7} Microphone in use"
    );
    a.source_muted = true;
    a.sink_muted = false;
    assert_eq!(audio_parts(&a, &t).map(|p| p.len()), Some(2), "mic muted");
    assert_eq!(describe::audio(&a), "Volume 80%");
}

#[test]
#[allow(clippy::too_many_lines)] // One row per battery state.
fn power_table() {
    use BatteryStatus::{Charging, Discharging, Full, NotCharging, Unknown};
    let t = theme();
    let balanced = "Balanced mode";
    for (pct, status, ac, mark, color, text, words) in [
        (
            83,
            Discharging,
            false,
            PowerMark::None,
            t.muted,
            true,
            "Battery 83%",
        ),
        (
            21,
            Discharging,
            false,
            PowerMark::None,
            t.muted,
            true,
            "Battery 21%",
        ),
        (
            20,
            Discharging,
            false,
            PowerMark::None,
            t.urgent,
            true,
            "Battery 20%",
        ),
        (
            100,
            Discharging,
            false,
            PowerMark::None,
            t.muted,
            true,
            "Battery 100%",
        ),
        (
            15,
            Charging,
            true,
            PowerMark::Charging,
            t.accent,
            true,
            "Battery 15%, charging",
        ),
        (
            100,
            Full,
            true,
            PowerMark::Plugged,
            t.accent,
            false,
            "Battery full, plugged in",
        ),
        (
            96,
            Full,
            true,
            PowerMark::Plugged,
            t.accent,
            true,
            "Battery full (96%), plugged in",
        ),
        (
            80,
            NotCharging,
            true,
            PowerMark::Plugged,
            t.muted,
            true,
            "Battery 80%, plugged in, not charging",
        ),
        (
            50,
            Unknown,
            true,
            PowerMark::Plugged,
            t.muted,
            true,
            "Battery 50%, plugged in",
        ),
        (
            50,
            Unknown,
            false,
            PowerMark::None,
            t.muted,
            true,
            "Battery 50%",
        ),
    ] {
        let p = PowerState {
            battery_pct: Some(pct),
            battery_status: status,
            on_ac_power: ac,
            ..PowerState::default()
        };
        assert_eq!(power_mark(&p), mark, "{words}");
        assert_eq!(battery_color(&p, &t), color, "{words}");
        let mut want = vec![Part::Icon(Icon::Battery { pct, mark }, color)];
        if text {
            want.push(Part::Text(format!("{pct}%"), color));
        }
        want.push(Part::Icon(Icon::Profile(PowerProfile::Balanced), t.muted));
        assert_eq!(power_parts(&p, &t), Some(want), "{words}");
        assert_eq!(describe::power(&p), format!("{words} \u{b7} {balanced}"));
    }
    let desktop = PowerState {
        profile: PowerProfile::Performance,
        ..PowerState::default()
    };
    assert_eq!(power_parts(&desktop, &t), None, "no battery, no widget");
    assert_eq!(describe::power(&desktop), "Performance mode");
}

#[test]
fn ai_table() {
    let t = theme();
    let ai = |provider_mode, label: &str| AiStatusState {
        provider_mode,
        model_label: label.to_owned(),
        ..AiStatusState::default()
    };
    for (state, icon, name, words) in [
        (
            ai(AiProviderMode::Cloud, "claude"),
            AiIcon::Ready,
            Some("Claude"),
            "AI ready: Claude",
        ),
        (
            ai(AiProviderMode::Cloud, "gemini"),
            AiIcon::Ready,
            Some("Gemini (chat only)"),
            "AI ready: Gemini (chat only: it can't see or control the desktop)",
        ),
        (
            ai(AiProviderMode::Cloud, "x"),
            AiIcon::Ready,
            Some("Cloud"),
            "AI ready: Cloud",
        ),
        (
            ai(AiProviderMode::Local, "local"),
            AiIcon::Local,
            Some("Local"),
            "AI ready: local model",
        ),
        (
            ai(AiProviderMode::Offline, "unconfigured"),
            AiIcon::Offline,
            None,
            "AI offline: no provider available",
        ),
    ] {
        let parts = |icon, name: Option<&str>, color| {
            let mut v = vec![Part::Icon(Icon::Ai(icon), color)];
            v.extend(name.map(|n| Part::Text(n.to_owned(), color)));
            v
        };
        assert_eq!(ai_parts(&state, false, &t), parts(icon, name, t.muted));
        assert_eq!(describe::ai(&state, false), words);
        // Blackout wins over every provider.
        let off = parts(AiIcon::Off, None, t.privacy_indicator);
        assert_eq!(ai_parts(&state, true, &t), off);
        let severed = AiStatusState {
            voice_state: VoiceState::BlackoutSevered,
            ..state
        };
        assert_eq!(ai_icon(&severed, false), AiIcon::Off);
        assert_eq!(
            describe::ai(&severed, false),
            "AI off during Privacy Blackout"
        );
    }
}

#[test]
fn every_stay_awake_label_has_its_own_cup() {
    let label = |level, app| {
        AwakeStatus {
            level,
            client_inhibitor_active: app,
            ..AwakeStatus::default()
        }
        .bar_label()
    };
    // The labels come from the status type itself, so renaming one there fails here.
    for (got, cup, word) in [
        (label(StayAwakeLevel::Idle, true), AwakeIcon::Idle, "still"),
        (
            label(StayAwakeLevel::Sleep, true),
            AwakeIcon::NoSleep,
            "no sleep",
        ),
        (label(StayAwakeLevel::Off, true), AwakeIcon::App, "app"),
    ] {
        assert_eq!(got.map(awake_icon), Some(cup));
        assert!(got.is_some_and(|l| describe::awake(l).contains(word)));
    }
    assert_eq!(awake_icon("something new"), AwakeIcon::Idle);
}
