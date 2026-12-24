//! Notification popups, the volume/brightness overlay and the bar's bell: the Wayland side of
//! [`crate::notify`] and [`crate::osd`].
//!
//! Both overlays are small layer surfaces that exist only while they show something, never take
//! the keyboard, and set an input region: the cards for the notification stack, nothing at all
//! for the on-screen display. [`LayerBarState::sync_popups`] runs on every pass of the shell's
//! loop, compares state and redraws only on a change.

use std::path::PathBuf;
use std::sync::Arc;

use smithay_client_toolkit::compositor::{CompositorState, Region};
use smithay_client_toolkit::seat::pointer::{
    BTN_LEFT, BTN_MIDDLE, BTN_RIGHT, PointerEvent, PointerEventKind,
};
use smithay_client_toolkit::shell::WaylandSurface;
use smithay_client_toolkit::shell::wlr_layer::{
    Anchor, KeyboardInteractivity, Layer, LayerSurface,
};
use smithay_client_toolkit::shm::Shm;
use smithay_client_toolkit::shm::slot::SlotPool;
use trellis_proto::config::{BarConfig, NotificationPosition, NotificationsConfig, ThemeConfig};
use wayland_client::protocol::{wl_shm, wl_surface};

use super::{BarPainter, LayerBarState, MAX_BUFFER_SCALE, TextSource};
use crate::canvas::Canvas;
use crate::notify::card_ui::{Hit, Layout, Metrics, Rect, layout, paint};
use crate::notify::center::View;
use crate::notify::{Badge, Center, Clock, NotifyHandle, monotonic_clock};
use crate::osd::{BACKLIGHT_ROOT, BacklightWatch, OSD_SIZE, Osd, OsdView, paint_osd};
use crate::text::{TextRenderer, font_px};
use crate::theme::ResolvedTheme;

/// Layer-shell namespace of the notification stack.
pub const NOTIFICATIONS_NAMESPACE: &str = "trellis-notifications";
/// Layer-shell namespace of the on-screen display.
pub const OSD_NAMESPACE: &str = "trellis-osd";

/// Distance of the stack from the bar and the screen edges (logical px).
const MARGIN: u32 = 8;

/// One small layer surface and its buffers.
struct Overlay {
    layer: LayerSurface,
    pool: Option<SlotPool>,
    /// Logical size of the content.
    size: (u32, u32),
    configured: bool,
}

/// What a frame of [`Overlay::present`] needs from the bar's connection.
struct FrameTarget<'a> {
    shm: &'a Shm,
    compositor: &'a CompositorState,
    scale: u32,
}

impl Overlay {
    /// Asks for `size` (takes effect with the next commit).
    fn resize(&mut self, size: (u32, u32)) {
        self.size = size;
        self.layer.set_size(size.0, size.1);
    }

    /// Draws and commits one frame that takes pointer input only in `input`. Does nothing
    /// before the first configure, which triggers the first frame.
    fn present(
        &mut self,
        target: &FrameTarget<'_>,
        input: &[Rect],
        draw: impl FnOnce(&mut Canvas<'_>),
    ) {
        if !self.configured {
            return;
        }
        let (w, h) = (
            self.size.0.saturating_mul(target.scale),
            self.size.1.saturating_mul(target.scale),
        );
        let (Ok(w_i32), Ok(h_i32), Ok(stride), Ok(scale)) = (
            i32::try_from(w),
            i32::try_from(h),
            i32::try_from(w.saturating_mul(4)),
            i32::try_from(target.scale),
        ) else {
            return;
        };
        let needed = usize::try_from(u64::from(w) * u64::from(h) * 4).unwrap_or(0);
        if self.pool.is_none() {
            self.pool = SlotPool::new(needed.max(4096), target.shm).ok();
        }
        let Some(pool) = &mut self.pool else {
            return;
        };
        if needed > pool.len() && pool.resize(needed).is_err() {
            return;
        }
        let Ok((buffer, pixels)) =
            pool.create_buffer(w_i32, h_i32, stride, wl_shm::Format::Argb8888)
        else {
            return;
        };
        let Ok(region) = Region::new(target.compositor) else {
            return;
        };
        for r in input {
            let edge = |v: u32| i32::try_from(v).unwrap_or(i32::MAX);
            region.add(edge(r.x), edge(r.y), edge(r.w), edge(r.h));
        }
        draw(&mut Canvas::new(pixels, w, h));
        let surface = self.layer.wl_surface();
        surface.set_input_region(Some(region.wl_region()));
        surface.set_buffer_scale(scale);
        surface.damage_buffer(0, 0, w_i32, h_i32);
        if buffer.attach_to(surface).is_ok() {
            self.layer.commit();
        }
    }
}

/// Everything the look of the overlays depends on; a change redraws them.
#[derive(Clone, PartialEq)]
struct Style {
    theme: ThemeConfig,
    bar: BarConfig,
    notifications: NotificationsConfig,
    scale: u32,
}

/// State of the popups, part of the bar's Wayland state.
pub(super) struct Popups {
    notify: Option<NotifyHandle>,
    /// Lock state and settings last handed to the notification center.
    told: Option<(bool, NotificationsConfig)>,
    /// Center generation, style and output height last drawn.
    drawn: Option<(u64, Style, u32)>,
    badge: Option<Badge>,
    cards: Option<Overlay>,
    view: View,
    layout: Layout,
    /// Pointer position on the stack (surface-local, logical).
    pointer: Option<(f64, f64)>,
    hovered: Option<Hit>,
    clock: Clock,
    osd: Osd,
    osd_surface: Option<Overlay>,
    osd_drawn: Option<(OsdView, Style)>,
    backlight: BacklightWatch,
}

impl Popups {
    pub(super) fn new() -> Self {
        Self {
            notify: None,
            told: None,
            drawn: None,
            badge: None,
            cards: None,
            view: View::default(),
            layout: Layout::default(),
            pointer: None,
            hovered: None,
            clock: monotonic_clock(),
            osd: Osd::default(),
            osd_surface: None,
            osd_drawn: None,
            backlight: BacklightWatch::new(PathBuf::from(BACKLIGHT_ROOT)),
        }
    }

    /// Replaces the notification service handle (`None` stops it).
    pub(super) fn set_notify(&mut self, notify: Option<NotifyHandle>) {
        self.notify = notify;
        self.told = None;
        self.drawn = None;
    }

    /// Whether a notification service handle is attached.
    pub(super) const fn has_notify(&self) -> bool {
        self.notify.is_some()
    }

    /// Uses another clock and backlight directory (tests).
    pub(super) fn set_osd_sources(&mut self, clock: Clock, backlight_root: PathBuf) {
        self.clock = clock;
        self.backlight = BacklightWatch::new(backlight_root);
    }

    /// The bell to draw in the bar: only while this shell is the notification daemon.
    pub(super) fn badge(&self) -> Option<Badge> {
        self.notify
            .as_ref()
            .filter(|n| n.is_serving())
            .and_then(|n| n.read(Center::badge))
    }

    fn is(overlay: Option<&Overlay>, surface: &wl_surface::WlSurface) -> bool {
        overlay.is_some_and(|o| o.layer.wl_surface() == surface)
    }

    pub(super) fn is_cards(&self, surface: &wl_surface::WlSurface) -> bool {
        Self::is(self.cards.as_ref(), surface)
    }

    /// The compositor took a surface away. The next [`LayerBarState::sync_popups`] makes a new
    /// one if there is still something to show.
    pub(super) fn closed(&mut self, surface: &wl_surface::WlSurface) {
        if self.is_cards(surface) {
            self.cards = None;
            self.drawn = None;
            self.pointer = None;
            let _ = self.update_hover();
        } else if Self::is(self.osd_surface.as_ref(), surface) {
            self.osd_surface = None;
            self.osd_drawn = None;
        }
    }

    /// Marks `surface` configured; `false` if it is not one of ours.
    pub(super) fn configured(&mut self, surface: &wl_surface::WlSurface) -> bool {
        for overlay in [&mut self.cards, &mut self.osd_surface]
            .into_iter()
            .flatten()
        {
            if overlay.layer.wl_surface() == surface {
                overlay.configured = true;
                return true;
            }
        }
        false
    }

    /// Recomputes what the pointer is on; whether that changed. Pauses or resumes the timers
    /// when it moved onto the cards or off them.
    fn update_hover(&mut self) -> bool {
        let hit = self.pointer.and_then(|(x, y)| self.layout.hit(x, y));
        if hit == self.hovered {
            return false;
        }
        if hit.is_some() != self.hovered.is_some()
            && let Some(notify) = &self.notify
        {
            let _ = notify.with(|center, now| center.set_hovered(now, hit.is_some()));
        }
        self.hovered = hit;
        true
    }
}

/// Anchors of the stack for `position`.
fn anchor_for(position: NotificationPosition) -> Anchor {
    match position {
        NotificationPosition::TopRight => Anchor::TOP | Anchor::RIGHT,
        NotificationPosition::TopLeft => Anchor::TOP | Anchor::LEFT,
        NotificationPosition::BottomRight => Anchor::BOTTOM | Anchor::RIGHT,
        NotificationPosition::BottomLeft => Anchor::BOTTOM | Anchor::LEFT,
    }
}

impl LayerBarState {
    /// Brings the popups, the on-screen display and the bell up to date.
    pub(super) fn sync_popups(&mut self) {
        let Some((style, locked, audio)) = self.shared.lock().ok().map(|g| {
            let config = &g.snapshot.config;
            let style = Style {
                theme: config.theme.clone(),
                bar: config.bar.clone(),
                notifications: config.notifications.clone(),
                scale: self.scale.clamp(1, MAX_BUFFER_SCALE),
            };
            let locked = g.snapshot.privacy.session_locked;
            (style, locked, g.snapshot.audio.clone())
        }) else {
            return;
        };
        self.sync_cards(&style, locked);
        let now = (self.popups.clock)();
        self.popups.osd.observe_audio(now, &audio);
        let brightness = self.popups.backlight.poll(now);
        self.popups.osd.observe_brightness(now, brightness);
        self.sync_osd(self.popups.osd.view(now).filter(|_| !locked), &style);
        if self.popups.badge() != self.popups.badge {
            self.popups.badge = self.popups.badge();
            self.draw();
        }
    }

    /// Hands lock state and settings to the center, then redraws the stack if it changed.
    fn sync_cards(&mut self, style: &Style, locked: bool) {
        let told = (locked, style.notifications.clone());
        if self.popups.told.as_ref() != Some(&told)
            && let Some(notify) = &self.popups.notify
        {
            let _ = notify.with(|center, now| {
                let timeout = std::time::Duration::from_secs(told.1.timeout_secs.into());
                center.configure(timeout, told.1.max_visible.into());
                center.set_locked(now, told.0);
            });
            self.popups.told = Some(told);
        }
        let (generation, view) = self
            .popups
            .notify
            .as_ref()
            .and_then(|n| n.read(|c| (c.generation(), c.view())))
            .unwrap_or_default();
        let height = self.output_logical_height();
        let drawn = Some((generation, style.clone(), height));
        if self.popups.drawn != drawn {
            self.popups.drawn = drawn;
            self.popups.view = view;
            self.draw_cards(style, height);
        }
    }

    /// Height of the screen the bar is on (a safe guess until it is known).
    fn output_logical_height(&self) -> u32 {
        self.output_state
            .outputs()
            .next()
            .and_then(|o| self.output_state.info(&o))
            .and_then(|i| i.logical_size)
            .and_then(|(_, h)| u32::try_from(h).ok())
            .filter(|h| *h > 0)
            .unwrap_or(720)
    }

    /// A new overlay surface showing `size` logical pixels, not yet configured.
    fn create_overlay(
        &self,
        namespace: &'static str,
        layer: Layer,
        size: (u32, u32),
        setup: impl FnOnce(&LayerSurface),
    ) -> Overlay {
        let surface = self.compositor.create_surface(&self.qh);
        let layer =
            self.layer_shell
                .create_layer_surface(&self.qh, surface, layer, Some(namespace), None);
        layer.set_keyboard_interactivity(KeyboardInteractivity::None);
        layer.set_size(size.0, size.1);
        setup(&layer);
        layer.commit();
        Overlay {
            layer,
            pool: None,
            size,
            configured: false,
        }
    }

    fn overlay_text(&self, style: &Style) -> Arc<TextRenderer> {
        match &self.text {
            TextSource::System => TextRenderer::system(&style.bar.font_family),
            TextSource::Fixed(fixed) => Arc::clone(fixed),
        }
    }

    /// Lays the stack out and draws it, creating or destroying its surface as needed.
    fn draw_cards(&mut self, style: &Style, output_height: u32) {
        let text = self.overlay_text(style);
        let metrics = Metrics {
            text: &text,
            size_px: font_px(style.bar.font_size_pt, style.scale),
            scale: style.scale,
        };
        let room = output_height
            .saturating_sub(u32::from(style.bar.height_px))
            .saturating_sub(MARGIN * 2);
        self.popups.layout = layout(&self.popups.view, &metrics, room);
        let size = self.popups.layout.size;
        if size.1 == 0 {
            self.popups.cards = None;
            self.popups.pointer = None;
            let _ = self.popups.update_hover();
            return;
        }
        // Cards may have moved away under a resting pointer.
        let _ = self.popups.update_hover();
        let margin = i32::try_from(MARGIN).unwrap_or(0);
        let place = |layer: &LayerSurface| {
            layer.set_anchor(anchor_for(style.notifications.position));
            layer.set_margin(margin, margin, margin, margin);
        };
        if let Some(overlay) = &mut self.popups.cards {
            place(&overlay.layer);
            overlay.resize(size);
        } else {
            let overlay = self.create_overlay(NOTIFICATIONS_NAMESPACE, Layer::Top, size, place);
            self.popups.cards = Some(overlay);
        }
        self.paint_cards(style, &metrics);
    }

    /// Draws the current layout into the stack's surface.
    fn paint_cards(&mut self, style: &Style, metrics: &Metrics<'_>) {
        let theme = ResolvedTheme::from_config(&style.theme);
        let target = FrameTarget {
            shm: &self.shm,
            compositor: &self.compositor,
            scale: style.scale,
        };
        let Popups {
            cards,
            view,
            layout,
            hovered,
            ..
        } = &mut self.popups;
        if let Some(overlay) = cards {
            overlay.present(&target, &layout.input_rects(), |canvas| {
                paint(canvas, layout, view, metrics, &theme, hovered.as_ref());
            });
        }
    }

    /// Draws both overlays again (a surface was configured, or the hover highlight moved).
    pub(super) fn repaint_popups(&mut self) {
        if let Some((_, style, _)) = self.popups.drawn.clone() {
            let text = self.overlay_text(&style);
            let metrics = Metrics {
                text: &text,
                size_px: font_px(style.bar.font_size_pt, style.scale),
                scale: style.scale,
            };
            self.paint_cards(&style, &metrics);
        }
        if let Some((view, style)) = self.popups.osd_drawn.take() {
            self.sync_osd(Some(view), &style);
        }
    }

    /// Shows, updates or removes the on-screen display.
    fn sync_osd(&mut self, view: Option<OsdView>, style: &Style) {
        let Some(view) = view else {
            self.popups.osd_surface = None;
            self.popups.osd_drawn = None;
            return;
        };
        let wanted = Some((view, style.clone()));
        if self.popups.osd_drawn == wanted {
            return;
        }
        self.popups.osd_drawn = wanted;
        if self.popups.osd_surface.is_none() {
            // No anchor centres it; -1 centres it on the whole screen, not below the bar.
            let overlay = self.create_overlay(OSD_NAMESPACE, Layer::Overlay, OSD_SIZE, |layer| {
                layer.set_exclusive_zone(-1);
            });
            self.popups.osd_surface = Some(overlay);
        }
        let text = self.overlay_text(style);
        let theme = ResolvedTheme::from_config(&style.theme);
        let size_px = font_px(style.bar.font_size_pt, style.scale);
        let target = FrameTarget {
            shm: &self.shm,
            compositor: &self.compositor,
            scale: style.scale,
        };
        if let Some(overlay) = &mut self.popups.osd_surface {
            overlay.present(&target, &[], |canvas| {
                paint_osd(canvas, view, &text, size_px, style.scale, &theme);
            });
        }
    }

    /// Pointer input on the notification stack: left click runs what is under the pointer,
    /// right click dismisses the card.
    pub(super) fn cards_pointer(&mut self, ev: &PointerEvent) {
        self.popups.pointer = match ev.kind {
            PointerEventKind::Leave { .. } => None,
            _ => Some(ev.position),
        };
        if self.popups.update_hover() {
            self.repaint_popups();
        }
        let PointerEventKind::Press { button, .. } = ev.kind else {
            return;
        };
        let (Some(hit), Some(notify)) = (&self.popups.hovered, &self.popups.notify) else {
            return;
        };
        let _ = notify.with(|center, now| match (button, hit) {
            (BTN_LEFT, Hit::Card(id)) => center.click(now, *id),
            (BTN_LEFT, Hit::Action(id, key)) => center.invoke(now, *id, key),
            (BTN_LEFT, Hit::Close(id)) => center.dismiss(now, *id),
            (BTN_RIGHT, hit) => center.dismiss(now, hit.id()),
            _ => {}
        });
    }

    /// A press on the bar's bell: left shows or hides the history, middle dismisses
    /// everything, right toggles do-not-disturb. `false` if `x` is not on it.
    pub(super) fn bell_press(&self, x: f64, button: u32) -> bool {
        let on_bell = self
            .hit_regions
            .notify
            .is_some_and(|(x0, x1)| x >= f64::from(x0) && x < f64::from(x1));
        if on_bell && let Some(notify) = &self.popups.notify {
            let _ = notify.with(|center, now| match button {
                BTN_LEFT => center.toggle_history(now),
                BTN_MIDDLE => center.dismiss_all(now),
                BTN_RIGHT => center.toggle_dnd(now),
                _ => {}
            });
        }
        on_bell
    }
}

/// Bell size in the bar (logical px).
const BELL: u32 = 14;

/// Draws the bell ending at `right` (buffer px), with the unread count beside it and struck
/// through while do-not-disturb is on; returns the left edge.
pub(super) fn paint_bell(p: &mut BarPainter<'_, '_>, right: u32, badge: Badge) -> u32 {
    let mut right = right;
    if badge.unread > 0 {
        let count = if badge.unread > 99 {
            "99+".to_owned()
        } else {
            badge.unread.to_string()
        };
        let color = p.theme.accent;
        right = p.right_label(right, &count, color).saturating_sub(p.px(4));
    }
    let color = if badge.unread > 0 && !badge.dnd {
        p.theme.accent
    } else {
        p.theme.muted
    };
    let left = right.saturating_sub(p.px(BELL));
    let top = p.canvas.height().saturating_sub(p.px(BELL)) / 2;
    #[allow(clippy::cast_precision_loss)] // Small sizes.
    let radius = |logical: u32| p.px(logical) as f32;
    let (dome_r, brim_r) = (radius(4), radius(1));
    // Dome, straight sides, brim, clapper.
    let x = |dx: u32| left.saturating_add(p.px(dx));
    let y = |dy: u32| top.saturating_add(p.px(dy));
    let parts = [
        ((x(3), y(1), p.px(8), p.px(9)), dome_r),
        ((x(3), y(6), p.px(8), p.px(4)), 0.0),
        ((x(1), y(10), p.px(12), p.px(2)), brim_r),
        ((x(6), y(12), p.px(2), p.px(2)), brim_r),
    ];
    for ((px, py, w, h), r) in parts {
        p.canvas.fill_rounded_rect(px, py, w, h, r, color);
    }
    if badge.dnd {
        // A slash with a gap of background beside it, so it reads on top of the bell.
        for i in 0..p.px(BELL) {
            for t in 0..p.px(3) {
                let ink = if t < p.px(1) {
                    p.theme.background
                } else {
                    p.theme.foreground
                };
                let px = i64::from(left.saturating_add(i).saturating_add(t));
                let py = i64::from(top.saturating_add(p.px(BELL)).saturating_sub(i));
                p.canvas.blend(px, py, ink, 255);
            }
        }
    }
    left
}
