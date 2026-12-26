//! The icon styles rendered as whole bars: hit spans, hover, styles, and the documentation
//! screenshot.

use std::error::Error;

use trellis_proto::{AiProviderMode, BatteryStatus, PowerProfile, VoiceState};

use super::super::tooltip::{Target, left_edge, render_tooltip, target_at};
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
    stay_awake: Option<&'static str>,
    tray: &[TrayItemView],
    hover: Option<u32>,
) -> Shot {
    shoot_with_bell(snap, text, size, stay_awake, tray, hover, None)
}

fn shoot_with_bell(
    snap: &StateSnapshot,
    text: &TextRenderer,
    (logical_w, scale): (u32, u32),
    stay_awake: Option<&'static str>,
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
        r.awake.ok_or("awake")?,
        r.ai.ok_or("ai")?,
        r.tools.ok_or("tools")?,
        r.audio.ok_or("audio")?,
        r.power.ok_or("power")?,
    ])
}

#[test]
fn hit_spans_touch_and_keep_their_place_at_every_scale() -> TestResult {
    let text = test_renderer()?;
    let snap = snapshot();
    let at = |scale| shoot(&snap, &text, (1280, scale), Some("Awake"), &[], None).regions;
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
        let [awake, ai, tools, audio, power] = all;
        assert!(tools.1 - tools.0 >= 32, "the icon-only target stays wide");
        let mid = |s: Span| f64::from(u32::midpoint(s.0, s.1));
        let regions = at(scale);
        for (span, hit) in [
            (tools, Some(BarWidgetHit::Tools)),
            (audio, Some(BarWidgetHit::Audio)),
            (power, Some(BarWidgetHit::Power)),
            (ai, Some(BarWidgetHit::Ai)),
            (awake, None),
        ] {
            assert_eq!(hit_test_bar_widgets(mid(span), &regions), hit);
        }
        let target = Target::Widget(BarWidgetHit::Ai);
        assert_eq!(target_at(mid(ai), &regions), Some((target, ai)));
        assert_eq!(
            target_at(mid(awake), &regions),
            Some((Target::Awake, awake))
        );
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
    let shot = |hover| shoot(&snap, &text, (1280, 2), Some("Awake"), &[], hover);
    let plain = shot(None);
    let [awake, ai, tools, audio, power] = spans(&plain.regions)?;
    for span in [ai, tools, audio, power] {
        let lit = shot(Some(u32::midpoint(span.0, span.1)));
        assert_eq!(lit.regions, plain.regions, "hovering never moves anything");
        let changed = plain.changed_columns(&lit);
        assert!(!changed.is_empty(), "{span:?} lights up");
        assert!(
            changed.iter().all(|x| (span.0..span.1).contains(&(x / 2))),
            "the highlight stays inside its widget"
        );
    }
    for span in [awake, (2, 4)] {
        let same = shot(Some(u32::midpoint(span.0, span.1)));
        assert!(plain.changed_columns(&same).is_empty(), "not clickable");
    }
    Ok(())
}

#[test]
fn styles_differ_and_text_ignores_hover() -> TestResult {
    let text = test_renderer()?;
    let mut snap = snapshot();
    let width = |r: &BarHitRegions| r.audio.map_or(0, |s| s.1 - s.0);
    let icons = shoot(&snap, &text, (1280, 1), Some("Awake"), &[], None);
    snap.config.bar.style = BarStyle::IconsAndText;
    let both = shoot(&snap, &text, (1280, 1), Some("Awake"), &[], None);
    snap.config.bar.style = BarStyle::Text;
    let words = shoot(&snap, &text, (1280, 1), Some("Awake"), &[], None);
    let over = words.regions.audio.map(|s| s.0 + 3);
    let hovered = shoot(&snap, &text, (1280, 1), Some("Awake"), &[], over);
    assert_eq!(words.changed_columns(&hovered), Vec::<u32>::new());
    assert!(
        words.regions.ai.is_some(),
        "the chat opens from its words, too"
    );
    assert_eq!(words.regions.awake, None);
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
fn gallery() -> Vec<(StateSnapshot, Option<&'static str>)> {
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
    let mut blackout = base;
    blackout.privacy.active = true;
    vec![
        (full, Some("Awake: no sleep")),
        (charging, Some("Awake")),
        (low, Some("Awake (app)")),
        (call, None),
        (blackout, None),
    ]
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
        let probe = shoot(snap, &text, (W, SCALE), *awake, &tray, None);
        let span = probe.regions.power.ok_or("power")?;
        let hover = (i == 0).then(|| u32::midpoint(span.0, span.1));
        let bar = shoot(snap, &text, (W, SCALE), *awake, &tray, hover);
        let y = row * ROW * SCALE;
        canvas.blit_premultiplied(0, y, bar.width, bar.height, &bar.pixels);
        if hover.is_some() {
            let label = crate::status_icons::describe::power(&snap.power);
            let size = font_px(11.0, SCALE);
            let (tw, th) = (text.measure(&label, size) + 18 * SCALE, 30 * SCALE);
            let mut tip = vec![0_u8; usize::try_from(tw * th * 4)?];
            render_tooltip(
                &mut Canvas::new(&mut tip, tw, th),
                &label,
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
    let file = std::io::BufWriter::new(std::fs::File::create(path)?);
    let mut encoder = png::Encoder::new(file, W * SCALE, height);
    encoder.set_color(png::ColorType::Rgba);
    let rgba: Vec<u8> = pixels
        .as_chunks::<4>()
        .0
        .iter()
        .flat_map(|[b, g, r, a]| [*r, *g, *b, *a])
        .collect();
    encoder.write_header()?.write_image_data(&rgba)?;
    Ok(())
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
