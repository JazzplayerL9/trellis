//! Hover tooltips for the bar's icons: a small `overlay` layer surface under the item.
//!
//! Icons drop the words, so resting the pointer on one for [`DELAY`] shows them. The surface
//! never takes the keyboard and has an empty input region, so clicks go to what is under it.
//! It closes when the pointer leaves the bar, on a click, and when a tray menu opens; the
//! compositor draws no layer surface while the session is locked, and takes the pointer away
//! from the bar when it locks, which closes the tooltip for good.
//!
//! ## Research (Rule #5)
//! GTK (used by waybar) waits 500 ms before the first tooltip and then follows the pointer to
//! neighbouring widgets without a new delay ("browse mode"); Qt and macOS behave alike. The
//! same rules are used here. waybar gets its popup from GTK (`xdg_popup` on the bar's layer
//! surface); a separate layer surface avoids a popup grab and reuses the path the tray menu
//! and notifications already take through the compositor.

use std::time::{Duration, Instant};

use smithay_client_toolkit::compositor::Region;
use smithay_client_toolkit::shell::WaylandSurface;
use smithay_client_toolkit::shell::wlr_layer::{
    Anchor, KeyboardInteractivity, Layer, LayerSurface,
};
use smithay_client_toolkit::shm::slot::SlotPool;
use trellis_proto::StateSnapshot;
use trellis_proto::config::{BarEdge, BarStyle};
use wayland_client::protocol::{wl_shm, wl_surface};

use super::{BarHitRegions, BarWidgetHit, LayerBarState, MAX_BUFFER_SCALE, TextSource};
use super::{hit_test_bar_widgets, hit_test_tray, layout_menu, shown_output};
use crate::canvas::Canvas;
use crate::status_icons::describe;
use crate::stay_awake;
use crate::text::{TextRenderer, font_px};
use crate::theme::ResolvedTheme;

/// Layer-shell namespace of the tooltip surface.
pub const TOOLTIP_NAMESPACE: &str = "trellis-tooltip";
/// How long the pointer rests on an item before its tooltip appears.
pub const DELAY: Duration = Duration::from_millis(500);

/// Space between the bar and the tooltip, and between the tooltip and the screen edges
/// (logical px).
const MARGIN: u32 = 4;
const PAD_X: u32 = 9;
const PAD_Y: u32 = 5;
const RADIUS: u32 = 7;
/// Widest tooltip text (logical px); longer text (a tray app's title) is ellipsized.
const MAX_TEXT_W: u32 = 420;

/// The bar item under the pointer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Target {
    /// Volume, power, tools or AI status.
    Widget(BarWidgetHit),
    /// The picture of the layout.
    Layout,
    /// Stay-awake cup.
    Awake,
    /// The night light's moon.
    Night,
    /// The notification bell.
    Bell,
    /// A tray icon, by item key.
    Tray(String),
}

/// The item at logical `x` and its span.
pub(super) fn target_at(x: f64, regions: &BarHitRegions) -> Option<(Target, (u32, u32))> {
    if let Some(span) = hit_test_tray(x, regions) {
        return Some((Target::Tray(span.key.clone()), (span.x0, span.x1)));
    }
    if let Some(hit) = hit_test_bar_widgets(x, regions) {
        let span = match hit {
            BarWidgetHit::Audio => regions.audio,
            BarWidgetHit::Power => regions.power,
            BarWidgetHit::Tools => regions.tools,
            BarWidgetHit::Ai => regions.ai,
        };
        return span.map(|s| (Target::Widget(hit), s));
    }
    let inside = |span: &(u32, u32)| x >= f64::from(span.0) && x < f64::from(span.1);
    if let Some(span) = regions.notify.filter(inside) {
        return Some((Target::Bell, span));
    }
    if let Some(span) = regions.night.filter(inside) {
        return Some((Target::Night, span));
    }
    if let Some(span) = regions.layout.filter(inside) {
        return Some((Target::Layout, span));
    }
    regions
        .awake
        .filter(inside)
        .map(|span| (Target::Awake, span))
}

/// Left edge (logical px) of a tooltip `width` wide centred under `span`, kept on a screen
/// `output_w` wide.
pub(super) fn left_edge(span: (u32, u32), width: u32, output_w: u32) -> u32 {
    let centre = u32::midpoint(span.0, span.1);
    let last = output_w.saturating_sub(width).saturating_sub(MARGIN);
    centre.saturating_sub(width / 2).min(last).max(MARGIN)
}

/// What a tooltip shows and where.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Content {
    text: String,
    /// Item span (logical px).
    span: (u32, u32),
}

/// The mapped tooltip surface.
struct Popup {
    layer: LayerSurface,
    pool: Option<SlotPool>,
    configured: bool,
    content: Content,
}

/// Pointer hover state of the bar, plus the open tooltip.
#[derive(Default)]
pub(super) struct Hover {
    /// Logical pointer x while it is over the bar.
    pub(super) x: Option<f64>,
    target: Option<Target>,
    /// When the pointer reached `target`; `None` once it was clicked (no tooltip until the
    /// pointer moves to another item).
    since: Option<Instant>,
    popup: Option<Popup>,
}

impl Hover {
    /// Pointer x for the bar's hover highlight, in whole logical pixels.
    pub(super) fn highlight_x(&self) -> Option<u32> {
        self.x.filter(|x| x.is_finite() && *x >= 0.0).map(|x| {
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let px = x as u32;
            px
        })
    }
}

impl LayerBarState {
    /// The pointer moved to logical `x` on the bar, or left it (`None`).
    pub(super) fn bar_hover(&mut self, x: Option<f64>) {
        self.hover.x = x;
        let target = x.and_then(|x| target_at(x, &self.hit_regions)).map(|t| t.0);
        if target == self.hover.target {
            return;
        }
        self.hover.since = target.as_ref().map(|_| Instant::now());
        self.hover.target = target;
        if self.hover.target.is_none() {
            self.hover.popup = None;
        }
        self.draw();
        // An open tooltip follows the pointer to the next item at once.
        if self.hover.popup.is_some() {
            self.show_tooltip();
        }
    }

    /// Hides the tooltip after a click, until the pointer reaches another item.
    pub(super) fn dismiss_tooltip(&mut self) {
        self.hover.since = None;
        self.hover.popup = None;
    }

    /// Opens a due tooltip, and keeps an open one's words current. Called once per event-loop
    /// pass.
    pub(super) fn sync_tooltip(&mut self, now: Instant) {
        if self.menu.is_some() {
            self.dismiss_tooltip();
            self.leave_menu_with_its_workspace();
            self.sync_awake_menu();
            self.sync_layout_menu();
            return;
        }
        let due = self
            .hover
            .since
            .is_some_and(|since| now.saturating_duration_since(since) >= DELAY);
        if due || self.hover.popup.is_some() {
            self.show_tooltip();
        }
    }

    /// When the item under the pointer is due for its tooltip, if that is after `now`. A tooltip
    /// that is due but has nothing to say waits for the next change.
    pub(super) fn tooltip_due(&self, now: Instant) -> Option<Instant> {
        let due = self.hover.since? + DELAY;
        (self.hover.popup.is_none() && now < due).then_some(due)
    }

    /// Whether a tooltip is on screen (or being mapped).
    pub(super) const fn tooltip_open(&self) -> bool {
        self.hover.popup.is_some()
    }

    /// The words for the item under the pointer; `None` when there is nothing to add.
    fn tooltip_content(&self) -> Option<Content> {
        let (target, span) = target_at(self.hover.x?, &self.hit_regions)?;
        let guard = self.shared.lock().ok()?;
        let snap = &guard.snapshot;
        // The bell and the layout are pictures in every style, and the cup's words don't say what
        // a click does.
        let always = matches!(
            target,
            Target::Bell | Target::Awake | Target::Night | Target::Layout
        );
        if snap.config.bar.style == BarStyle::Text && !always {
            return None;
        }
        let blackout = snap.privacy.active;
        let text = match target {
            Target::Widget(BarWidgetHit::Audio) => describe::audio(&snap.audio),
            Target::Widget(BarWidgetHit::Power) => describe::power(&snap.power),
            Target::Widget(BarWidgetHit::Tools) => describe::TOOLS.to_owned(),
            Target::Widget(BarWidgetHit::Ai) => describe::ai(&snap.ai, blackout),
            Target::Layout => {
                let usable = self.runtime_dir.is_some() && guard.stay_awake.is_some();
                layout_menu::tooltip(shown_output(&snap.wm)?.layout, usable)
            }
            Target::Bell => describe::notifications(self.popups.badge()?),
            Target::Night => guard.night?.tooltip().to_owned(),
            Target::Awake => {
                stay_awake::tooltip(guard.stay_awake.as_ref(), blackout, stay_awake::boot_secs())
            }
            // An app's own words may name a document or a contact: not during blackout.
            Target::Tray(_) if blackout => return None,
            Target::Tray(key) => {
                let item = self.tray_items.iter().find(|i| i.key == key)?;
                [&item.tooltip, &item.title, &item.id]
                    .into_iter()
                    .map(|s| one_line(s))
                    .find(|s| !s.is_empty())?
            }
        };
        drop(guard);
        Some(Content { text, span })
    }

    /// Maps or updates the tooltip for the item under the pointer.
    fn show_tooltip(&mut self) {
        let Some(content) = self.tooltip_content() else {
            self.hover.popup = None;
            return;
        };
        if let Some(popup) = &mut self.hover.popup {
            if popup.content != content {
                popup.content = content;
                self.draw_tooltip();
            }
            return;
        }
        let surface = self.compositor.create_surface(&self.qh);
        // Clicks and scrolls pass through.
        if let Ok(empty) = Region::new(&self.compositor) {
            surface.set_input_region(Some(empty.wl_region()));
        }
        let layer = self.layer_shell.create_layer_surface(
            &self.qh,
            surface,
            Layer::Overlay,
            Some(TOOLTIP_NAMESPACE),
            None,
        );
        layer.set_keyboard_interactivity(KeyboardInteractivity::None);
        layer.set_exclusive_zone(-1);
        self.hover.popup = Some(Popup {
            layer,
            pool: None,
            configured: false,
            content,
        });
        self.draw_tooltip();
    }

    /// Whether `surface` is the tooltip's.
    pub(super) fn is_tooltip_surface(&self, surface: &wl_surface::WlSurface) -> bool {
        self.hover
            .popup
            .as_ref()
            .is_some_and(|p| p.layer.wl_surface() == surface)
    }

    /// The compositor configured the tooltip surface: draw into it.
    pub(super) fn tooltip_configured(&mut self) {
        if let Some(popup) = &mut self.hover.popup {
            popup.configured = true;
        }
        self.draw_tooltip();
    }

    /// The compositor closed the tooltip surface.
    pub(super) fn tooltip_closed(&mut self) {
        self.dismiss_tooltip();
    }

    /// Places the surface, and draws it once it has been configured.
    fn draw_tooltip(&mut self) {
        let snapshot = self
            .shared
            .lock()
            .map_or_else(|_| StateSnapshot::default(), |g| g.snapshot.clone());
        let bar = &snapshot.config.bar;
        let text = match &self.text {
            TextSource::System => TextRenderer::system(&bar.font_family),
            TextSource::Fixed(fixed) => std::sync::Arc::clone(fixed),
        };
        let scale = self.scale.clamp(1, MAX_BUFFER_SCALE);
        let size_px = font_px(bar.font_size_pt, scale);
        let output_w = self.width;
        let Some(popup) = &mut self.hover.popup else {
            return;
        };
        let widest = MAX_TEXT_W.min(output_w).saturating_mul(scale);
        let lines: Vec<String> = popup
            .content
            .text
            .lines()
            .map(|line| text.ellipsize(line, size_px, widest))
            .collect();
        let (width, height) = tooltip_size(&lines, &text, size_px, scale);
        let to_i32 = |v: u32| i32::try_from(v).unwrap_or(i32::MAX);
        let left = to_i32(left_edge(popup.content.span, width, output_w));
        let off = to_i32(u32::from(bar.height_px).saturating_add(MARGIN));
        match bar.edge {
            BarEdge::Top => {
                popup.layer.set_anchor(Anchor::TOP | Anchor::LEFT);
                popup.layer.set_margin(off, 0, 0, left);
            }
            BarEdge::Bottom => {
                popup.layer.set_anchor(Anchor::BOTTOM | Anchor::LEFT);
                popup.layer.set_margin(0, 0, off, left);
            }
        }
        popup.layer.set_size(width, height);
        if !popup.configured {
            // The first commit carries no buffer; the compositor answers with a configure.
            popup.layer.commit();
            return;
        }
        let (buf_w, buf_h) = (width.saturating_mul(scale), height.saturating_mul(scale));
        let needed = usize::try_from(u64::from(buf_w) * u64::from(buf_h) * 4).unwrap_or(0);
        if popup.pool.is_none() {
            popup.pool = SlotPool::new(needed.max(4096), &self.shm).ok();
        }
        let Some(pool) = &mut popup.pool else {
            return;
        };
        if needed > pool.len() && pool.resize(needed).is_err() {
            return;
        }
        let Ok((buffer, pixels)) = pool.create_buffer(
            to_i32(buf_w),
            to_i32(buf_h),
            to_i32(buf_w.saturating_mul(4)),
            wl_shm::Format::Argb8888,
        ) else {
            return;
        };
        let theme = ResolvedTheme::current(&snapshot.config.theme);
        let mut canvas = Canvas::new(pixels, buf_w, buf_h);
        render_tooltip(&mut canvas, &lines, &theme, &text, size_px, scale);
        let surface = popup.layer.wl_surface();
        surface.set_buffer_scale(to_i32(scale));
        surface.damage_buffer(0, 0, to_i32(buf_w), to_i32(buf_h));
        if buffer.attach_to(surface).is_ok() {
            popup.layer.commit();
        }
    }
}

/// Logical size of a tooltip with these lines.
pub(super) fn tooltip_size(
    lines: &[String],
    text: &TextRenderer,
    size_px: f32,
    scale: u32,
) -> (u32, u32) {
    let widest = lines.iter().map(|line| text.measure(line, size_px)).max();
    let rows = u32::try_from(lines.len()).unwrap_or(1).max(1);
    let height = text.metrics(size_px).height().saturating_mul(rows);
    (
        widest
            .unwrap_or(0)
            .div_ceil(scale)
            .saturating_add(PAD_X * 2),
        height.div_ceil(scale).saturating_add(PAD_Y * 2),
    )
}

/// Draws the tooltip box and its lines over the whole canvas.
pub(super) fn render_tooltip(
    canvas: &mut Canvas<'_>,
    lines: &[String],
    theme: &ResolvedTheme,
    text: &TextRenderer,
    size_px: f32,
    scale: u32,
) {
    let (w, h) = (canvas.width(), canvas.height());
    canvas.fill_rect(0, 0, w, h, egui::Color32::TRANSPARENT);
    #[allow(clippy::cast_precision_loss)]
    let radius = |logical: u32| logical.saturating_mul(scale) as f32;
    canvas.fill_rounded_rect(0, 0, w, h, radius(RADIUS), theme.muted);
    canvas.fill_rounded_rect(
        scale,
        scale,
        w.saturating_sub(scale * 2),
        h.saturating_sub(scale * 2),
        radius(RADIUS - 1),
        theme.panel_surface(),
    );
    let metrics = text.metrics(size_px);
    let row_h = metrics.height();
    let rows = u32::try_from(lines.len()).unwrap_or(1);
    let mut top = h.saturating_sub(row_h.saturating_mul(rows)) / 2;
    for line in lines {
        let baseline = metrics.centered_baseline(top, row_h);
        let x = PAD_X.saturating_mul(scale);
        text.draw(canvas, x, baseline, line, size_px, theme.foreground);
        top = top.saturating_add(row_h);
    }
}

/// An app-supplied string as one line of plain text.
fn one_line(s: &str) -> String {
    s.split(|c: char| c.is_control() || c.is_whitespace())
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}
