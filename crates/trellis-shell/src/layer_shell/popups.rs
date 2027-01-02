//! Notification popups, the volume/brightness overlay and the bar's bell: the Wayland side of
//! [`crate::notify`] and [`crate::osd`].
//!
//! Both overlays are small layer surfaces that exist only while they show something, never take
//! the keyboard, and set an input region: the cards for the notification stack, nothing at all
//! for the on-screen display. [`LayerBarState::sync_popups`] runs on every pass of the bar's
//! loop ([`crate::bar_loop`]), compares state and redraws only on a change.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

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
use trellis_proto::runtime_paths::{verify_private_dir, write_private_atomic};
use wayland_client::protocol::{wl_shm, wl_surface};

use super::{LayerBarState, MAX_BUFFER_SCALE, TextSource};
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
    /// Lock state, whether the user is away, and settings last handed to the notification center.
    told: Option<(bool, bool, NotificationsConfig)>,
    /// Whether the center has do-not-disturb as it was before a reload.
    dnd_restored: bool,
    /// The number of the scene that is on, if it wants do-not-disturb, as last heard.
    scene_quiet: Option<u64>,
    /// Whether the compositor has said that.
    scene_known: bool,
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
            dnd_restored: false,
            scene_quiet: None,
            scene_known: false,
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
        self.dnd_restored = false;
        self.scene_quiet = None;
        self.scene_known = false;
        self.drawn = None;
    }

    /// The user did something after a pause: what is shown has been seen.
    pub(super) fn somebody_came(&mut self) {
        if let Some(notify) = &self.notify {
            let _ = notify.with(|center, now| center.set_away(now, false));
        }
        self.told = None;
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

    /// The brightness of a screen was set.
    pub(super) const fn brightness_changed(&mut self) {
        self.backlight.changed();
    }

    /// Time until the on-screen display has to go; `None` while there is none.
    pub(super) fn time_left(&self) -> Option<Duration> {
        self.osd_drawn.as_ref()?;
        Some(self.osd.ends_at()?.saturating_sub((self.clock)()))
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

/// What is in the file if a scene, and not the user, turned it on.
const BY_SCENE: &[u8] = b"scene\n";
/// What is in the file if the user turned it off while a scene wants it.
const OFF_IN_SCENE: &[u8] = b"off\n";

/// The file that is there while do-not-disturb is on.
fn dnd_path(runtime_dir: &Path) -> PathBuf {
    runtime_dir.join("trellis").join("do-not-disturb")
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
        let Some((style, locked, audio, quiet)) = self.shared.lock().ok().map(|g| {
            let config = &g.snapshot.config;
            let style = Style {
                theme: config.theme.clone(),
                bar: config.bar.clone(),
                notifications: config.notifications.clone(),
                scale: self.scale.clamp(1, MAX_BUFFER_SCALE),
            };
            let locked = g.snapshot.privacy.session_locked;
            // Before the compositor has said anything there is no screen.
            let wm = &g.snapshot.wm;
            let quiet = wm.focused_output.is_some().then_some(wm.scene_quiet);
            (style, locked, g.snapshot.audio.clone(), quiet)
        }) else {
            return;
        };
        self.restore_dnd();
        if let Some(quiet) = quiet {
            self.follow_scene(quiet);
        }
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
        let told = (locked, self.presence.is_away(), style.notifications.clone());
        if self.popups.told.as_ref() != Some(&told)
            && let Some(notify) = &self.popups.notify
        {
            let _ = notify.with(|center, now| {
                let timeout = Duration::from_secs(told.2.timeout_secs.into());
                center.configure(timeout, told.2.max_visible.into());
                center.set_locked(now, told.0);
                center.set_away(now, told.1);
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

    /// Turns do-not-disturb on if it was on before a reload.
    fn restore_dnd(&mut self) {
        let (Some(notify), Some(runtime), false) = (
            &self.popups.notify,
            &self.runtime_dir,
            self.popups.dnd_restored,
        ) else {
            return;
        };
        self.popups.dnd_restored = true;
        let path = dnd_path(runtime);
        let ours = path
            .parent()
            .is_some_and(|dir| verify_private_dir(dir).is_ok());
        if ours && std::fs::read(&path).is_ok_and(|text| text != OFF_IN_SCENE) {
            let _ = notify.with(|center, now| center.set_dnd(now, true));
        }
    }

    /// Do-not-disturb on with a scene that wants it, and off with its end, unless the user had it on
    /// before or switched it since. `quiet` is the number of its start.
    fn follow_scene(&mut self, quiet: Option<u64>) {
        let (Some(notify), Some(runtime)) = (&self.popups.notify, &self.runtime_dir) else {
            return;
        };
        let before = std::mem::replace(&mut self.popups.scene_quiet, quiet);
        let known = std::mem::replace(&mut self.popups.scene_known, true);
        // At first it is as it was before a reload; but a scene may have ended meanwhile.
        if (known && before == quiet) || (!known && quiet.is_some()) {
            return;
        }
        let is_on = notify.read(|center| center.badge().dnd) == Some(true);
        let path = dnd_path(runtime);
        let noted = std::fs::read(&path).unwrap_or_default();
        if quiet.is_some() && !is_on {
            let _ = notify.with(|center, now| center.set_dnd(now, true));
            if let Err(error) = write_private_atomic(&path, BY_SCENE) {
                tracing::warn!(%error, "do-not-disturb will stay on when the scene ends");
            }
        } else if quiet.is_none() {
            if is_on && noted == BY_SCENE {
                let _ = notify.with(|center, now| center.set_dnd(now, false));
            }
            self.note_dnd();
        }
    }

    /// Notes do-not-disturb for a reload. The file goes with the session, so that a new login
    /// always shows notifications.
    fn note_dnd(&self) {
        let (Some(notify), Some(runtime)) = (&self.popups.notify, &self.runtime_dir) else {
            return;
        };
        let path = dnd_path(runtime);
        let done = if notify.read(|center| center.badge().dnd) == Some(true) {
            write_private_atomic(&path, b"on\n")
        } else if self.popups.scene_quiet.is_some() {
            write_private_atomic(&path, OFF_IN_SCENE)
        } else {
            std::fs::remove_file(&path)
                .or_else(|err| (err.kind() == ErrorKind::NotFound).then_some(()).ok_or(err))
        };
        if let Err(error) = done {
            tracing::warn!(%error, "do-not-disturb will not be the same after a reload");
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
            // Not `Layer::Top`: a fullscreen window covers that.
            let overlay = self.create_overlay(NOTIFICATIONS_NAMESPACE, Layer::Overlay, size, place);
            self.popups.cards = Some(overlay);
        }
        self.paint_cards(style, &metrics);
    }

    /// Draws the current layout into the stack's surface.
    fn paint_cards(&mut self, style: &Style, metrics: &Metrics<'_>) {
        let theme = ResolvedTheme::current(&style.theme);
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
        let theme = ResolvedTheme::current(&style.theme);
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
            if button == BTN_RIGHT {
                self.note_dnd();
            }
        }
        on_bell
    }
}
