//! The icon styles rendered as whole bars: hit spans, hover, styles, and the documentation
//! screenshot.

use std::error::Error;

use trellis_proto::stay_awake::{AwakeStatus, StayAwakeLevel};
use trellis_proto::{AiProviderMode, BatteryStatus, PowerProfile, VoiceState};

use super::super::tooltip::{Target, left_edge, render_tooltip, target_at, tooltip_size};
use super::super::{BarWidgetHit, hit_test_bar_widgets, render_bar_bgra};
use super::*;
use crate::canvas::Canvas;
use crate::text::{TextRenderer, font_px, test_renderer};
use crate::theme::ResolvedTheme;
use crate::tray::{ItemStatus, TrayItemView};

type TestResult = Result<(), Box<dyn Error>>;

const CLOCK: &str = "Wed Dec 23  14:05";

fn snapshot() -> StateSnapshot {
    let mut snap = StateSnapshot::default();
    snap.wm.outputs.push(trellis_proto::OutputState {
        name: "eDP-1".to_owned(),
        selected_tags: 1 << 1,
        occupied_tags: 0b111,
        focused_title: Some("Notes".to_owned()),
        ..trellis_proto::OutputState::default()
    });
    snap.power.battery_pct = Some(83);
    snap.power.battery_status = BatteryStatus::Discharging;
    snap.audio.default_sink_name = Some("speakers".to_owned());
    snap.audio.sink_volume_pct = 80;
    snap.ai.provider_mode = AiProviderMode::Cloud;
    snap.ai.model_label = "claude".to_owned();
    snap
}

fn awake(level: StayAwakeLevel) -> AwakeStatus {
    AwakeStatus {
        level,
        sleep_inhibitor_held: level == StayAwakeLevel::Sleep,
        ..AwakeStatus::default()
    }
}

struct Shot {
    pixels: Vec<u8>,
    width: u32,
    height: u32,
    regions: BarHitRegions,
}

impl Shot {
    fn px(&self, x: u32, y: u32) -> Option<&[u8]> {
        let i = usize::try_from((y * self.width + x) * 4).ok()?;
        self.pixels.get(i..i + 4)
    }

    /// Buffer columns that differ from `other`.
    fn changed_columns(&self, other: &Self) -> Vec<u32> {
        (0..self.width)
            .filter(|x| (0..self.height).any(|y| self.px(*x, y) != other.px(*x, y)))
            .collect()
    }
}

fn shoot(
    snap: &StateSnapshot,
    text: &TextRenderer,
    size: (u32, u32),
    stay_awake: Option<&AwakeStatus>,
    tray: &[TrayItemView],
    hover: Option<u32>,
) -> Shot {
    shoot_with_bell(snap, text, size, stay_awake, tray, hover, None)
}

fn shoot_with_bell(
    snap: &StateSnapshot,
    text: &TextRenderer,
    (logical_w, scale): (u32, u32),
    stay_awake: Option<&AwakeStatus>,
    tray: &[TrayItemView],
    hover: Option<u32>,
    notify: Option<Badge>,
) -> Shot {
    let theme = ResolvedTheme::from_config(&snap.config.theme);
    let (width, height) = (
        logical_w * scale,
        u32::from(snap.config.bar.height_px) * scale,
    );
    let mut pixels = vec![0_u8; usize::try_from(width * height * 4).unwrap_or(0)];
    let frame = BarFrame {
        width,
        height,
        scale,
        stay_awake,
        night: None,
        tray,
        notify,
        hover,
    };
    let regions = render_bar_bgra(&mut pixels, frame, snap, &theme, text, CLOCK);
    Shot {
        pixels,
        width,
        height,
        regions,
    }
}

fn spans(r: &BarHitRegions) -> Result<[Span; 5], Box<dyn Error>> {
    Ok([
        r.ai.ok_or("ai")?,
        r.tools.ok_or("tools")?,
        r.awake.ok_or("awake")?,
        r.audio.ok_or("audio")?,
        r.power.ok_or("power")?,
    ])
}

#[test]
fn hit_spans_touch_and_keep_their_place_at_every_scale() -> TestResult {
    let text = test_renderer()?;
    let snap = snapshot();
    let at = |scale| {
        shoot(
            &snap,
            &text,
            (1280, scale),
            Some(&awake(StayAwakeLevel::Idle)),
            &[],
            None,
        )
        .regions
    };
    let one = spans(&at(1))?;
    for scale in [1, 2, 3] {
        let all = spans(&at(scale))?;
        for (a, b) in all.iter().zip(all.iter().skip(1)) {
            assert!(a.0 < a.1);
            // Rounding to logical pixels may overlap by one, but never leaves a gap.
            assert!(b.0 <= a.1 && a.1 - b.0 <= 1, "gap or overlap: {a:?} {b:?}");
        }
        for (a, b) in one.iter().zip(&all) {
            assert!(
                a.0.abs_diff(b.0) <= 6 && a.1.abs_diff(b.1) <= 6,
                "{a:?} {b:?}"
            );
        }
        let [ai, tools, cup, audio, power] = all;
        assert!(tools.1 - tools.0 >= 32, "the icon-only target stays wide");
        let mid = |s: Span| f64::from(u32::midpoint(s.0, s.1));
        let regions = at(scale);
        for (span, hit) in [
            (tools, Some(BarWidgetHit::Tools)),
            (audio, Some(BarWidgetHit::Audio)),
            (power, Some(BarWidgetHit::Power)),
            (ai, Some(BarWidgetHit::Ai)),
            (cup, None),
        ] {
            assert_eq!(hit_test_bar_widgets(mid(span), &regions), hit);
        }
        let target = Target::Widget(BarWidgetHit::Ai);
        assert_eq!(target_at(mid(ai), &regions), Some((target, ai)));
        assert_eq!(target_at(mid(cup), &regions), Some((Target::Awake, cup)));
        assert_eq!(target_at(2.0, &regions), None);
        assert_eq!(target_at(f64::NAN, &regions), None);
    }
    Ok(())
}

/// What the chat says while its window is closed: a word in the AI's place, and a caption that
/// moves nothing. Neither hides that the microphone is open, and blackout hides both.
#[test]
fn the_chat_has_its_word_and_its_caption_beside_the_listening_mark() -> TestResult {
    let text = test_renderer()?;
    for style in [BarStyle::Icons, BarStyle::IconsAndText, BarStyle::Text] {
        let mut snap = snapshot();
        snap.config.bar.style = style;
        let look = |snap: &StateSnapshot| shoot(snap, &text, (1280, 1), None, &[], None);
        let theme = ResolvedTheme::from_config(&snap.config.theme);
        let urgent = [theme.urgent.b(), theme.urgent.g(), theme.urgent.r()];
        let red = |shot: &Shot| {
            let (pixels, _) = shot.pixels.as_chunks::<4>();
            pixels.iter().filter(|p| p.starts_with(&urgent)).count()
        };
        snap.ai.voice_state = VoiceState::Listening;
        let plain = look(&snap);
        assert!(red(&plain) > 100, "{style:?}: the mark");

        snap.ai.chat.caption = Some("some words".to_owned());
        let caption = look(&snap);
        assert_eq!(caption.regions, plain.regions, "{style:?}: nothing moves");
        assert_eq!(red(&caption), red(&plain), "{style:?}");
        let changed = caption.changed_columns(&plain);
        assert!(changed.len() > 10, "{style:?}: the caption is shown");
        let ai = plain.regions.ai.ok_or("ai")?;
        assert!(changed.iter().all(|x| *x < ai.0), "{style:?}: left of all");

        snap.ai.chat.needs_you = true;
        let needs = look(&snap);
        assert_eq!(red(&needs), red(&plain), "{style:?}: the mark stays");
        assert_ne!(needs.pixels, caption.pixels, "{style:?}");

        snap.privacy.active = true;
        let dark = look(&snap);
        snap.ai.chat = trellis_proto::chat_presence::ChatPresence::default();
        assert_eq!(look(&snap).pixels, dark.pixels, "{style:?}: blackout");
    }
    Ok(())
}

#[test]
fn muting_does_not_move_the_volume_widget() -> TestResult {
    let text = test_renderer()?;
    let mut snap = snapshot();
    let on = shoot(&snap, &text, (1280, 2), None, &[], None);
    snap.audio.sink_muted = true;
    let muted = shoot(&snap, &text, (1280, 2), None, &[], None);
    assert_eq!(on.regions, muted.regions);
    let audio = on.regions.audio.ok_or("audio")?;
    let changed = on.changed_columns(&muted);
    assert!(changed.len() > 4, "the cross replaces the waves");
    assert!(
        changed
            .iter()
            .all(|x| (audio.0..audio.1).contains(&(x / 2)))
    );
    Ok(())
}

#[test]
fn hover_highlights_only_the_clickable_widget_under_the_pointer() -> TestResult {
    let text = test_renderer()?;
    let snap = snapshot();
    let shot = |hover| {
        shoot(
            &snap,
            &text,
            (1280, 2),
            Some(&awake(StayAwakeLevel::Idle)),
            &[],
            hover,
        )
    };
    let plain = shot(None);
    let [ai, tools, cup, audio, power] = spans(&plain.regions)?;
    for span in [ai, tools, cup, audio, power] {
        let lit = shot(Some(u32::midpoint(span.0, span.1)));
        assert_eq!(lit.regions, plain.regions, "hovering never moves anything");
        let changed = plain.changed_columns(&lit);
        assert!(!changed.is_empty(), "{span:?} lights up");
        assert!(
            changed.iter().all(|x| (span.0..span.1).contains(&(x / 2))),
            "the highlight stays inside its widget"
        );
    }
    let same = shot(Some(3));
    assert!(plain.changed_columns(&same).is_empty(), "not clickable");
    Ok(())
}

#[test]
fn styles_differ_and_text_ignores_hover() -> TestResult {
    let text = test_renderer()?;
    let mut snap = snapshot();
    let width = |r: &BarHitRegions| r.audio.map_or(0, |s| s.1 - s.0);
    let icons = shoot(
        &snap,
        &text,
        (1280, 1),
        Some(&awake(StayAwakeLevel::Idle)),
        &[],
        None,
    );
    snap.config.bar.style = BarStyle::IconsAndText;
    let both = shoot(
        &snap,
        &text,
        (1280, 1),
        Some(&awake(StayAwakeLevel::Idle)),
        &[],
        None,
    );
    snap.config.bar.style = BarStyle::Text;
    let words = shoot(
        &snap,
        &text,
        (1280, 1),
        Some(&awake(StayAwakeLevel::Idle)),
        &[],
        None,
    );
    let over = words.regions.audio.map(|s| s.0 + 3);
    let hovered = shoot(
        &snap,
        &text,
        (1280, 1),
        Some(&awake(StayAwakeLevel::Idle)),
        &[],
        over,
    );
    assert_eq!(words.changed_columns(&hovered), Vec::<u32>::new());
    assert!(
        words.regions.ai.is_some(),
        "the chat opens from its words, too"
    );
    assert!(width(&icons.regions) < width(&words.regions));
    assert!(width(&both.regions) > width(&words.regions));
    Ok(())
}

#[test]
fn blackout_keeps_its_words_and_the_ai_icon_turns_off() -> TestResult {
    let text = test_renderer()?;
    let mut snap = snapshot();
    let theme = ResolvedTheme::from_config(&snap.config.theme);
    snap.privacy.active = true;
    let shot = shoot(&snap, &text, (1280, 1), None, &[], None);
    let c = theme.privacy_indicator;
    let want = [c.b(), c.g(), c.r(), c.a()];
    let ai = shot.regions.ai.ok_or("ai")?;
    // The filled pill left of the AI icon is as wide as its words.
    let pill = (0..ai.0).filter(|x| shot.px(*x, 6) == Some(&want)).count();
    let words = text.measure("Privacy Blackout", font_px(11.0, 1));
    assert!(pill >= usize::try_from(words)?, "{pill} against {words}");
    assert!((ai.0..ai.1).any(|x| (0..28).any(|y| shot.px(x, y) == Some(&want))));
    Ok(())
}

#[test]
fn an_open_microphone_is_named_in_every_style() -> TestResult {
    let text = test_renderer()?;
    for style in [BarStyle::Icons, BarStyle::IconsAndText, BarStyle::Text] {
        let mut snap = snapshot();
        snap.config.bar.style = style;
        let theme = ResolvedTheme::from_config(&snap.config.theme);
        let c = theme.urgent;
        let want = [c.b(), c.g(), c.r(), c.a()];
        let pill = |snap: &StateSnapshot| {
            let shot = shoot(snap, &text, (1280, 1), None, &[], None);
            (0..shot.width)
                .filter(|x| shot.px(*x, 6) == Some(&want))
                .count()
        };
        assert_eq!(pill(&snap), 0, "{style:?}");
        snap.ai.voice_state = VoiceState::Listening;
        let words = usize::try_from(text.measure("Listening", font_px(11.0, 1)))?;
        assert!(pill(&snap) >= words, "{style:?}");
        snap.privacy.active = true;
        assert_eq!(pill(&snap), 0, "blackout has closed it");
    }
    Ok(())
}

#[test]
fn icon_size_follows_the_font_in_whole_logical_pixels() {
    assert_eq!(icon_px(font_px(11.0, 1), 28, 1), 16);
    assert_eq!(icon_px(font_px(11.0, 2), 56, 2), 32);
    assert_eq!(icon_px(font_px(11.0, 3), 84, 3), 48);
    assert_eq!(
        icon_px(font_px(36.0, 1), 28, 1),
        24,
        "never taller than the bar"
    );
    assert_eq!(icon_px(font_px(11.0, 1), 0, 0), 0);
}

#[test]
fn tooltips_are_centred_and_kept_on_screen() {
    assert_eq!(left_edge((600, 640), 100, 1280), 570);
    assert_eq!(left_edge((0, 20), 100, 1280), 4, "left edge");
    assert_eq!(left_edge((1240, 1280), 100, 1280), 1176, "right edge");
    assert_eq!(left_edge((10, 20), 500, 300), 4, "wider than the screen");
}

#[test]
fn a_tooltip_gives_every_line_its_row() -> TestResult {
    let text = test_renderer()?;
    let theme = ResolvedTheme::from_config(&trellis_proto::config::ThemeConfig::default());
    for scale in [1, 2] {
        let size = font_px(11.0, scale);
        let row_h = text.metrics(size).height();
        let one = tooltip_size(&["Hello".to_owned()], &text, size, scale);
        let lines = ["Hello".to_owned(), "Hello there".to_owned()];
        let (w, h) = tooltip_size(&lines, &text, size, scale);
        assert!(w > one.0, "as wide as the widest line");
        assert!((h - one.1).abs_diff(row_h.div_ceil(scale)) <= 1);
        let (w, h) = (w * scale, h * scale);
        let mut pixels = vec![0_u8; usize::try_from(w * h * 4)?];
        let mut canvas = Canvas::new(&mut pixels, w, h);
        render_tooltip(&mut canvas, &lines, &theme, &text, size, scale);
        let fg = theme.foreground;
        let ink = |from: u32, to: u32| {
            (from..to)
                .flat_map(|y| (0..w).map(move |x| (x, y)))
                .filter(|(x, y)| canvas.pixel(*x, *y) == Some([fg.b(), fg.g(), fg.r(), 255]))
                .count()
        };
        let (upper, lower) = (ink(0, h / 2), ink(h / 2, h));
        assert!(upper > 0 && lower > upper, "{upper} {lower}");
    }
    Ok(())
}

fn tray_letter(key: &str) -> TrayItemView {
    TrayItemView {
        key: key.to_owned(),
        id: key.to_owned(),
        title: key.to_owned(),
        tooltip: String::new(),
        status: ItemStatus::Active,
        icon: None,
        attention_icon: None,
        has_menu: false,
        item_is_menu: false,
    }
}

/// The states shown in the screenshot, one bar each.
fn gallery() -> Vec<(StateSnapshot, AwakeStatus)> {
    let base = snapshot();
    let mut full = base.clone();
    full.power.battery_pct = Some(100);
    full.power.battery_status = BatteryStatus::Full;
    full.power.profile = PowerProfile::Performance;
    let mut charging = base.clone();
    charging.power.battery_pct = Some(45);
    charging.power.battery_status = BatteryStatus::Charging;
    charging.audio.sink_volume_pct = 50;
    charging.ai.provider_mode = AiProviderMode::Local;
    let mut low = base.clone();
    low.power.battery_pct = Some(12);
    low.power.profile = PowerProfile::PowerSaver;
    low.audio.sink_volume_pct = 20;
    low.ai.provider_mode = AiProviderMode::Offline;
    let mut call = base.clone();
    call.audio.sink_muted = true;
    call.audio.active_capture_streams = 1;
    call.power.battery_status = BatteryStatus::NotCharging;
    let app = AwakeStatus {
        client_inhibitor_active: true,
        ..AwakeStatus::default()
    };
    let mut blackout = base;
    blackout.privacy.active = true;
    vec![
        (full, awake(StayAwakeLevel::Sleep)),
        (charging, awake(StayAwakeLevel::Idle)),
        (low, app),
        (call, awake(StayAwakeLevel::Off)),
        (blackout, awake(StayAwakeLevel::Off)),
    ]
}

fn write_png(path: &std::path::Path, width: u32, height: u32, bgra: &[u8]) -> TestResult {
    let file = std::io::BufWriter::new(std::fs::File::create(path)?);
    let mut encoder = png::Encoder::new(file, width, height);
    encoder.set_color(png::ColorType::Rgba);
    let rgba: Vec<u8> = bgra
        .as_chunks::<4>()
        .0
        .iter()
        .flat_map(|[b, g, r, a]| [*r, *g, *b, *a])
        .collect();
    encoder.write_header()?.write_image_data(&rgba)?;
    Ok(())
}

/// Writes `docs/screenshots/trellis-bar-icons.png` (or `$TRELLIS_BAR_SHOT`):
/// `cargo test -p trellis-shell --lib -- --ignored bar_icons_screenshot`.
#[test]
#[ignore = "writes the documentation screenshot, using this machine's fonts"]
fn bar_icons_screenshot() -> TestResult {
    const SCALE: u32 = 2;
    const W: u32 = 860;
    const ROW: u32 = 28 + 10;
    let family = std::env::var("TRELLIS_BAR_FONT").unwrap_or_else(|_| "sans-serif".to_owned());
    let text = TextRenderer::system(&family);
    let theme = ResolvedTheme::from_config(&trellis_proto::config::ThemeConfig::default());
    let rows = gallery();
    let height = (u32::try_from(rows.len())? * ROW + 34) * SCALE;
    let mut pixels = vec![0_u8; usize::try_from(W * SCALE * height * 4)?];
    let mut canvas = Canvas::new(&mut pixels, W * SCALE, height);
    canvas.fill_rect(0, 0, W * SCALE, height, Color32::from_rgb(0x5a, 0x66, 0x5c));
    let tray = [tray_letter("Files"), tray_letter("Sync")];
    let count = u32::try_from(rows.len())?;
    for (i, (snap, awake)) in (0_u32..).zip(&rows) {
        // The last bar shows the hover highlight and a tooltip.
        let row = if i == 0 { count - 1 } else { i - 1 };
        let probe = shoot(snap, &text, (W, SCALE), Some(awake), &tray, None);
        let span = probe.regions.power.ok_or("power")?;
        let hover = (i == 0).then(|| u32::midpoint(span.0, span.1));
        let bar = shoot(snap, &text, (W, SCALE), Some(awake), &tray, hover);
        let y = row * ROW * SCALE;
        canvas.blit_premultiplied(0, y, bar.width, bar.height, &bar.pixels);
        if hover.is_some() {
            let label = crate::status_icons::describe::power(&snap.power);
            let size = font_px(11.0, SCALE);
            let lines = [label];
            let (tw, th) = tooltip_size(&lines, &text, size, SCALE);
            let (tw, th) = (tw * SCALE, th * SCALE);
            let mut tip = vec![0_u8; usize::try_from(tw * th * 4)?];
            render_tooltip(
                &mut Canvas::new(&mut tip, tw, th),
                &lines,
                &theme,
                &text,
                size,
                SCALE,
            );
            let x = left_edge(span, tw / SCALE, W) * SCALE;
            canvas.blit_premultiplied(x, y + 32 * SCALE, tw, th, &tip);
        }
    }
    let path = std::env::var("TRELLIS_BAR_SHOT").unwrap_or_else(|_| {
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../docs/screenshots/trellis-bar-icons.png"
        )
        .to_owned()
    });
    write_png(std::path::Path::new(&path), W * SCALE, height, &pixels)
}

#[test]
fn the_bell_stands_between_clock_and_power_in_every_style() -> TestResult {
    let text = test_renderer()?;
    let bell = |unread| Some(Badge { unread, dnd: false });
    for style in [BarStyle::Icons, BarStyle::IconsAndText, BarStyle::Text] {
        for scale in [1, 2] {
            let mut snap = snapshot();
            snap.config.bar.style = style;
            let size = (1280, scale);
            let without = shoot(&snap, &text, size, None, &[], None);
            assert_eq!(without.regions.notify, None);
            let quiet = shoot_with_bell(&snap, &text, size, None, &[], None, bell(0));
            let unread = shoot_with_bell(&snap, &text, size, None, &[], None, bell(3));
            for shot in [&quiet, &unread] {
                let (x0, x1) = shot.regions.notify.ok_or("no bell")?;
                let power = shot.regions.power.ok_or("no power")?;
                // Spans round outward, so at scale 2 neighbours may share one logical pixel.
                assert!(
                    power.1 <= x0 + 1 && x0 < x1 && x1 < 1280,
                    "{style:?} {x0} {x1}"
                );
                // Everything left of the bell moved over; nothing right of it changed.
                let moved = shot.changed_columns(&without);
                assert!(moved.iter().any(|x| (x0 * scale..x1 * scale).contains(x)));
                assert!(moved.iter().all(|x| *x < x1 * scale), "{style:?}");
            }
            let (q, u) = (quiet.regions.notify, unread.regions.notify);
            let width = |span: Option<Span>| span.map_or(0, |(a, b)| b - a);
            assert!(width(u) > width(q), "the count stands beside it");

            let x = u.map(|(a, b)| u32::midpoint(a, b));
            let hovered = shoot_with_bell(&snap, &text, size, None, &[], x, bell(3));
            let lit = !hovered.changed_columns(&unread).is_empty();
            assert_eq!(lit, style != BarStyle::Text, "{style:?}");
        }
    }
    Ok(())
}

#[test]
fn the_cup_is_always_right_of_the_tools_and_left_of_the_volume() -> TestResult {
    let text = test_renderer()?;
    let app = AwakeStatus {
        client_inhibitor_active: true,
        ..AwakeStatus::default()
    };
    let [off, idle, sleep] = [
        StayAwakeLevel::Off,
        StayAwakeLevel::Idle,
        StayAwakeLevel::Sleep,
    ]
    .map(awake);
    for style in [BarStyle::Icons, BarStyle::IconsAndText, BarStyle::Text] {
        for scale in [1, 2] {
            let mut snap = snapshot();
            snap.config.bar.style = style;
            let mut shots = Vec::new();
            for status in [None, Some(&off), Some(&idle), Some(&sleep), Some(&app)] {
                let shot = shoot(&snap, &text, (1280, scale), status, &[], None);
                let r = &shot.regions;
                let (tools, cup) = (r.tools.ok_or("tools")?, r.awake.ok_or("cup")?);
                let audio = r.audio.ok_or("audio")?;
                assert!(cup.1 - cup.0 >= 24, "{style:?}: big enough to hit");
                assert!(tools.1 <= cup.0 + 1 && cup.1 <= audio.0 + 1, "{style:?}");
                let x = u32::midpoint(cup.0, cup.1);
                assert_eq!(target_at(f64::from(x), r), Some((Target::Awake, cup)));
                shots.push(shot);
            }
            // In the plain icon style it never moves anything, whatever is on.
            if style == BarStyle::Icons {
                let first = shots.first().ok_or("no shot")?;
                assert!(shots.iter().all(|s| s.regions == first.regions));
            }
        }
    }
    Ok(())
}

/// Writes pictures of the cup in every state and style, with its tooltip and menu, at scales 1
/// and 2 into `$TRELLIS_AWAKE_SHOTS`:
/// `cargo test -p trellis-shell --lib -- --ignored awake_pictures`.
#[test]
#[ignore = "writes pictures to look at, using this machine's fonts"]
fn awake_pictures() -> TestResult {
    use crate::stay_awake::{menu, tooltip};
    use crate::tray::menu_ui::{MenuPlacement, MenuUi};

    const W: u32 = 1000;
    let dir = std::path::PathBuf::from(std::env::var("TRELLIS_AWAKE_SHOTS")?);
    let text = TextRenderer::system("sans-serif");
    let theme = ResolvedTheme::from_config(&trellis_proto::config::ThemeConfig::default());
    let mut timed = awake(StayAwakeLevel::Idle);
    timed.until_boot_secs = Some(48 * 60);
    let mut refused = awake(StayAwakeLevel::Sleep);
    refused.sleep_inhibitor_held = false;
    refused.sleep_inhibitor_error = Some("Access denied".to_owned());
    let mut app = awake(StayAwakeLevel::Off);
    app.client_inhibitor_active = true;
    app.client_app_ids = vec!["Firefox".to_owned()];
    let states = [
        ("off", awake(StayAwakeLevel::Off)),
        ("idle", timed),
        ("sleep", awake(StayAwakeLevel::Sleep)),
        ("refused", refused),
        ("app", app),
    ];
    for scale in [1, 2] {
        let size = font_px(11.0, scale);
        for style in [BarStyle::Icons, BarStyle::IconsAndText, BarStyle::Text] {
            let mut snap = snapshot();
            snap.config.bar.style = style;
            let row = 90 * scale;
            let height = row * u32::try_from(states.len())?;
            let mut pixels = vec![0_u8; usize::try_from(W * scale * height * 4)?];
            let mut canvas = Canvas::new(&mut pixels, W * scale, height);
            for (i, (_, status)) in (0_u32..).zip(&states) {
                let shot = |hover| shoot(&snap, &text, (W, scale), Some(status), &[], hover);
                let span = shot(None).regions.awake.ok_or("cup")?;
                // Every other one as under the pointer.
                let bar = shot((i % 2 == 1).then(|| u32::midpoint(span.0, span.1)));
                canvas.blit_premultiplied(0, i * row, bar.width, bar.height, &bar.pixels);
                let words = tooltip(Some(status), false, 0);
                let lines: Vec<String> = words.lines().map(str::to_owned).collect();
                let (tw, th) = tooltip_size(&lines, &text, size, scale);
                let mut tip = vec![0_u8; usize::try_from(tw * th * scale * scale * 4)?];
                let mut tip_canvas = Canvas::new(&mut tip, tw * scale, th * scale);
                render_tooltip(&mut tip_canvas, &lines, &theme, &text, size, scale);
                let x = left_edge(span, tw, W) * scale;
                canvas.blit_premultiplied(x, i * row + 32 * scale, tw * scale, th * scale, &tip);
            }
            let path = dir.join(format!("bar-{style:?}-x{scale}.png"));
            write_png(&path, W * scale, height, &pixels)?;
        }
        for (name, status) in &states {
            let place = MenuPlacement {
                output_w: 360,
                output_h: 400,
                edge: trellis_proto::config::BarEdge::Top,
                bar_h: 28,
                scale,
            };
            let mut ui = MenuUi::new(&menu(status, false, 0, 180, 1));
            let _ = ui.key(crate::tray::menu_ui::MenuKey::Down);
            let (w, h) = (place.output_w * scale, place.output_h * scale);
            let mut pixels = vec![0_u8; usize::try_from(w * h * 4)?];
            let panels = ui.layout(place, &|label| text.measure(label, size));
            let mut canvas = Canvas::new(&mut pixels, w, h);
            ui.render(&mut canvas, &panels, &theme, &text, size, scale);
            write_png(
                &dir.join(format!("menu-{name}-x{scale}.png")),
                w,
                h,
                &pixels,
            )?;
        }
    }
    Ok(())
}

/// Writes the night light's moon in every state, at scales 1, 2 and 6, into `$TRELLIS_MOON_SHOT`:
/// `cargo test -p trellis-shell --lib -- --ignored moon_picture`.
#[test]
#[ignore = "writes a picture to look at"]
fn moon_picture() -> TestResult {
    use crate::night_light::NightMark;
    const W: u32 = 480;
    const H: u32 = 170;
    let theme = ResolvedTheme::from_config(&trellis_proto::config::ThemeConfig::default());
    let mut pixels = vec![0_u8; usize::try_from(W * H * 4)?];
    let mut canvas = Canvas::new(&mut pixels, W, H);
    canvas.fill_rect(0, 0, W, H, theme.background);
    let marks = [
        NightMark::Warm,
        NightMark::Waiting,
        NightMark::Paused,
        NightMark::Off,
    ];
    for (column, mark) in (0_u32..).zip(marks) {
        let x = 10 + column * 118;
        for (y, height) in [(4, 16), (24, 32), (64, 96)] {
            draw_icon(
                &mut canvas,
                Icon::Night(mark),
                x,
                y,
                height,
                mark.color(&theme),
            );
        }
    }
    let path = std::env::var("TRELLIS_MOON_SHOT")?;
    write_png(std::path::Path::new(&path), W, H, &pixels)
}
