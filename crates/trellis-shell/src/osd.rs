//! The on-screen display: a small centred overlay for volume, mute and brightness changes.
//!
//! [`Osd`] watches values the shell already has and decides when to show something; it neither
//! handles keys nor changes anything. Volume and mute come from the supervisor's `AudioState`,
//! brightness from [`BacklightWatch`], which reads `/sys/class/backlight/*/brightness` (the
//! compositor's brightness keys run `brightnessctl`, which publishes nothing itself).
//!
//! The first value seen, and the values after the default output or microphone changes, only
//! set the baseline: plugging in headphones is not a volume change.
//!
//! ## Research notes (Rule #5)
//! GNOME Shell and KDE Plasma (both GPL; behaviour only) show the same kind of overlay for a
//! second or two, never focusable. The kernel's `sysfs-class-backlight` ABI documents
//! `brightness` and `max_brightness`. wob and swayosd (ISC / GPL) need the key binding to feed
//! them, which would miss changes made elsewhere (the bar's scroll wheel, an app).

use std::path::{Path, PathBuf};
use std::time::Duration;

use egui::Color32;
use trellis_proto::AudioState;

use crate::canvas::Canvas;
use crate::text::TextRenderer;
use crate::theme::ResolvedTheme;

/// How long the overlay stays after the last change.
pub const OSD_TIME: Duration = Duration::from_millis(1200);
/// Overlay size in logical pixels.
pub const OSD_SIZE: (u32, u32) = (240, 64);

/// Where the kernel lists screen backlights.
pub const BACKLIGHT_ROOT: &str = "/sys/class/backlight";
/// Most backlight devices watched.
pub const MAX_BACKLIGHTS: usize = 4;
/// Least time between brightness readings, unless a change was reported
/// ([`BacklightWatch::changed`]).
pub const BACKLIGHT_POLL: Duration = Duration::from_millis(100);

/// What the overlay is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OsdKind {
    /// Output volume and mute.
    Volume,
    /// Microphone mute.
    Microphone,
    /// Screen brightness.
    Brightness,
}

/// What the overlay shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OsdView {
    /// Which value changed.
    pub kind: OsdKind,
    /// The value in percent (volume may exceed 100).
    pub percent: u16,
    /// Muted.
    pub muted: bool,
}

/// Decides when the overlay shows, and what.
#[derive(Debug, Default)]
pub struct Osd {
    audio: Option<AudioState>,
    brightness: Option<u16>,
    shown: Option<(OsdView, Duration)>,
}

impl Osd {
    /// Takes the current audio state.
    pub fn observe_audio(&mut self, now: Duration, audio: &AudioState) {
        if self.audio.as_ref() == Some(audio) {
            return;
        }
        if let Some(old) = self.audio.replace(audio.clone()) {
            let same = |a: &Option<String>, b: &Option<String>| a.is_some() && a == b;
            if same(&old.default_sink_name, &audio.default_sink_name)
                && (old.sink_volume_pct, old.sink_muted)
                    != (audio.sink_volume_pct, audio.sink_muted)
            {
                self.show(
                    now,
                    OsdKind::Volume,
                    audio.sink_volume_pct,
                    audio.sink_muted,
                );
            } else if same(&old.default_source_name, &audio.default_source_name)
                && old.source_muted != audio.source_muted
            {
                let (percent, muted) = (audio.source_volume_pct, audio.source_muted);
                self.show(now, OsdKind::Microphone, percent, muted);
            }
        }
    }

    /// Takes the current screen brightness in percent, if there is a backlight.
    pub const fn observe_brightness(&mut self, now: Duration, percent: Option<u16>) {
        if let (Some(old), Some(new)) = (self.brightness, percent)
            && old != new
        {
            self.show(now, OsdKind::Brightness, new, false);
        }
        self.brightness = percent;
    }

    const fn show(&mut self, now: Duration, kind: OsdKind, percent: u16, muted: bool) {
        let view = OsdView {
            kind,
            percent,
            muted,
        };
        self.shown = Some((view, now.saturating_add(OSD_TIME)));
    }

    /// When what was shown last goes away.
    #[must_use]
    pub fn ends_at(&self) -> Option<Duration> {
        self.shown.map(|(_, until)| until)
    }

    /// What to show at `now`, if anything.
    #[must_use]
    pub fn view(&self, now: Duration) -> Option<OsdView> {
        self.shown
            .filter(|(_, until)| now < *until)
            .map(|(view, _)| view)
    }
}

/// Reads the screen brightness from sysfs, at most a few times a second.
#[derive(Debug)]
pub struct BacklightWatch {
    root: PathBuf,
    next: Duration,
    /// Last percentage per device.
    seen: Vec<(PathBuf, u16)>,
    latest: Option<u16>,
}

impl BacklightWatch {
    /// Watches the devices under `root` ([`BACKLIGHT_ROOT`]; tests pass a directory).
    #[must_use]
    pub const fn new(root: PathBuf) -> Self {
        Self {
            root,
            next: Duration::ZERO,
            seen: Vec::new(),
            latest: None,
        }
    }

    /// The kernel reported a change: the next [`Self::poll`] reads, however soon it comes.
    pub const fn changed(&mut self) {
        self.next = Duration::ZERO;
    }

    /// The brightness of the device that changed last (the first one until then).
    pub fn poll(&mut self, now: Duration) -> Option<u16> {
        if now < self.next {
            return self.latest;
        }
        self.next = now.saturating_add(BACKLIGHT_POLL);
        let mut devices: Vec<PathBuf> = std::fs::read_dir(&self.root)
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| entry.path())
            .take(MAX_BACKLIGHTS)
            .collect();
        devices.sort();
        let current: Vec<(PathBuf, u16)> = devices
            .into_iter()
            .filter_map(|dir| read_percent(&dir).map(|percent| (dir, percent)))
            .collect();
        let changed = current
            .iter()
            .find(|(dir, percent)| self.seen.iter().any(|(d, p)| d == dir && p != percent));
        self.latest = changed.map(|(_, p)| *p).or_else(|| {
            self.latest
                .filter(|_| !current.is_empty())
                .or_else(|| current.first().map(|(_, p)| *p))
        });
        self.seen = current;
        self.latest
    }
}

/// `brightness / max_brightness` of one backlight device, in percent.
fn read_percent(dir: &Path) -> Option<u16> {
    let read = |name: &str| -> Option<u64> {
        // sysfs attributes are at most a page.
        std::fs::read_to_string(dir.join(name))
            .ok()?
            .trim()
            .parse()
            .ok()
    };
    let (value, max) = (read("brightness")?, read("max_brightness")?);
    let percent = value
        .min(max)
        .checked_mul(200)?
        .checked_add(max)?
        .checked_div(max.checked_mul(2)?)?;
    u16::try_from(percent).ok()
}

/// Draws the overlay over the whole canvas.
pub fn paint_osd(
    canvas: &mut Canvas<'_>,
    view: OsdView,
    text: &TextRenderer,
    size_px: f32,
    scale: u32,
    theme: &ResolvedTheme,
) {
    let (w, h) = (canvas.width(), canvas.height());
    let px = |logical: u32| logical.saturating_mul(scale);
    #[allow(clippy::cast_precision_loss)] // Small sizes.
    let radius = |logical: u32| px(logical) as f32;
    canvas.fill_rect(0, 0, w, h, Color32::TRANSPARENT);
    canvas.fill_rounded_rect(0, 0, w, h, radius(10), theme.panel_surface());
    let (label, value) = match (view.kind, view.muted) {
        (OsdKind::Volume, false) => ("Volume", format!("{}%", view.percent)),
        (OsdKind::Volume, true) => ("Volume", "Muted".to_owned()),
        (OsdKind::Microphone, false) => ("Microphone", "On".to_owned()),
        (OsdKind::Microphone, true) => ("Microphone", "Muted".to_owned()),
        (OsdKind::Brightness, _) => ("Brightness", format!("{}%", view.percent)),
    };
    let pad = px(16);
    let baseline = text.metrics(size_px).centered_baseline(px(8), px(28));
    text.draw(canvas, pad, baseline, label, size_px, theme.foreground);
    let value_w = text.measure(&value, size_px);
    let value_x = w.saturating_sub(pad).saturating_sub(value_w);
    let value_color = if view.muted {
        theme.urgent
    } else {
        theme.foreground
    };
    text.draw(canvas, value_x, baseline, &value, size_px, value_color);

    let track = w.saturating_sub(pad.saturating_mul(2));
    let (top, thick) = (px(44), px(6));
    canvas.fill_rounded_rect(pad, top, track, thick, radius(3), theme.background);
    let filled = track.saturating_mul(u32::from(view.percent.min(100))) / 100;
    let fill = if view.muted {
        theme.muted
    } else {
        theme.accent
    };
    canvas.fill_rounded_rect(pad, top, filled, thick, radius(3), fill);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text::test_renderer;

    const fn ms(m: u64) -> Duration {
        Duration::from_millis(m)
    }

    fn audio(sink: &str, volume: u16, muted: bool) -> AudioState {
        AudioState {
            default_sink_name: Some(sink.to_owned()),
            sink_volume_pct: volume,
            sink_muted: muted,
            default_source_name: Some("mic".to_owned()),
            ..AudioState::default()
        }
    }

    const fn shows(kind: OsdKind, percent: u16, muted: bool) -> OsdView {
        OsdView {
            kind,
            percent,
            muted,
        }
    }

    #[test]
    fn volume_changes_show_for_a_moment_and_baselines_do_not() {
        let mut osd = Osd::default();
        osd.observe_audio(ms(0), &AudioState::default());
        osd.observe_audio(ms(10), &audio("speakers", 40, false));
        assert_eq!(osd.view(ms(10)), None, "first real state");
        osd.observe_audio(ms(20), &audio("speakers", 45, false));
        assert_eq!(osd.view(ms(20)), Some(shows(OsdKind::Volume, 45, false)));
        // Each change starts the time over; an unchanged state does not.
        osd.observe_audio(ms(1000), &audio("speakers", 45, true));
        osd.observe_audio(ms(2000), &audio("speakers", 45, true));
        assert_eq!(osd.view(ms(2199)), Some(shows(OsdKind::Volume, 45, true)));
        assert_eq!(osd.view(ms(2200)), None);
        osd.observe_audio(ms(3000), &audio("headphones", 80, false));
        assert_eq!(osd.view(ms(3000)), None, "another output, not a change");
        let mut mic = audio("headphones", 80, false);
        mic.active_capture_streams = 1;
        osd.observe_audio(ms(3100), &mic);
        assert_eq!(osd.view(ms(3100)), None);
        mic.source_muted = true;
        osd.observe_audio(ms(3200), &mic);
        assert_eq!(
            osd.view(ms(3200)),
            Some(shows(OsdKind::Microphone, 0, true))
        );
    }

    #[test]
    fn brightness_is_read_from_sysfs_and_shown_on_change() -> std::io::Result<()> {
        let root = std::env::temp_dir().join(format!("trellis-osd-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let write = |dev: &str, name: &str, value: &str| -> std::io::Result<()> {
            std::fs::create_dir_all(root.join(dev))?;
            std::fs::write(root.join(dev).join(name), value)
        };
        let mut watch = BacklightWatch::new(root.clone());
        assert_eq!(watch.poll(ms(0)), None, "no backlight");
        write("a_panel", "max_brightness", "19200\n")?;
        write("a_panel", "brightness", "9600\n")?;
        write("b_other", "max_brightness", "255")?;
        write("b_other", "brightness", "255")?;
        write("c_broken", "max_brightness", "0")?;
        write("c_broken", "brightness", "nonsense")?;
        let mut osd = Osd::default();
        let mut step = |now: Duration| {
            let percent = watch.poll(now);
            osd.observe_brightness(now, percent);
            (percent, osd.view(now))
        };
        assert_eq!(step(ms(50)), (None, None), "not due yet");
        assert_eq!(step(ms(100)), (Some(50), None), "baseline");
        write("a_panel", "brightness", "10560")?;
        let shown = Some(shows(OsdKind::Brightness, 55, false));
        assert_eq!(step(ms(200)), (Some(55), shown));
        assert_eq!(step(ms(1399)), (Some(55), shown));
        assert_eq!(step(ms(1400)), (Some(55), None));
        write("b_other", "brightness", "0")?;
        let dark = Some(shows(OsdKind::Brightness, 0, false));
        assert_eq!(step(ms(1500)), (Some(0), dark), "the one that changed");
        write("a_panel", "brightness", "99999999")?;
        assert_eq!(step(ms(1600)).0, Some(100), "clamped");
        std::fs::remove_dir_all(&root)?;
        assert_eq!(step(ms(1700)).0, None);
        Ok(())
    }

    #[test]
    fn the_bar_fills_in_proportion_and_greys_out_when_muted() -> Result<(), crate::text::TextError>
    {
        let text = test_renderer()?;
        let theme = ResolvedTheme::from_config(&trellis_proto::config::ThemeConfig::default());
        let bgra = |c: Color32| Some([c.b(), c.g(), c.r(), c.a()]);
        for scale in [1_u32, 2] {
            let (w, h) = (OSD_SIZE.0 * scale, OSD_SIZE.1 * scale);
            for (percent, muted, fill) in [
                (50, false, theme.accent),
                (50, true, theme.muted),
                (150, false, theme.accent),
            ] {
                let mut pixels = vec![0x55; usize::try_from(w * h * 4).unwrap_or(0)];
                let mut canvas = Canvas::new(&mut pixels, w, h);
                let size = if scale == 2 { 30.0 } else { 15.0 };
                let shown = OsdView {
                    kind: OsdKind::Volume,
                    percent,
                    muted,
                };
                paint_osd(&mut canvas, shown, &text, size, scale, &theme);
                assert_eq!(canvas.pixel(0, 0), Some([0; 4]), "rounded corner");
                let y = 47 * scale;
                // The track runs from 16 to 224: half full ends at 120.
                assert_eq!(canvas.pixel(110 * scale, y), bgra(fill));
                let past_half = if percent > 100 {
                    fill
                } else {
                    theme.background
                };
                assert_eq!(canvas.pixel(130 * scale, y), bgra(past_half));
                assert_eq!(canvas.pixel(230 * scale, y), bgra(theme.panel_surface()));
                let count = |c: Color32| {
                    let points = (0..w).flat_map(|x| (0..36 * scale).map(move |y| (x, y)));
                    points
                        .filter(|(x, y)| canvas.pixel(*x, *y) == bgra(c))
                        .count()
                };
                assert!(count(theme.foreground) > 0, "label");
                assert_eq!(count(theme.urgent) > 0, muted, "Muted stands out");
            }
        }
        Ok(())
    }
}
