//! Native Wayland `wlr-layer-shell-v1` status bar surface backend using
//! `smithay-client-toolkit`.
//!
//! Anchors the Trellis status bar cleanly to the top or bottom edge of a Wayland output,
//! reserves its exclusive zone so tiled `xdg_toplevel` windows never slide underneath it,
//! and renders live theme-synced frames into a `wl_shm` shared-memory buffer whenever
//! `trellis-supervisor` pushes a configuration or state delta.
//!
//! Frames are drawn at the surface's integer buffer scale (`wl_surface.set_buffer_scale`,
//! following `preferred_buffer_scale` / the entered output), so on a scale-2 panel the bar is
//! rendered at full resolution instead of being upscaled by the compositor. Text goes through
//! [`crate::text`] (the `bar.font_family` font via fontconfig); layout stays in logical pixels
//! so the tag pills keep matching the compositor's click hit-test.
//!
//! With a tray attached ([`LayerShellClient::set_tray`]) the bar also draws the tray icons
//! (the `tray` module, left of the clock), turns clicks and scrolls on them into
//! [`TrayCommand`]s, and shows an open tray menu in a second, full-output `overlay` layer
//! surface (`trellis-tray-menu`) that takes the keyboard; see [`crate::tray::menu_ui`].
//!
//! With a notification service attached ([`LayerShellClient::set_notifications`]) the bar also
//! draws a bell and hosts the notification popups; [`LayerShellClient::sync_popups`] keeps them
//! and the volume/brightness overlay current (`layer_shell/popups.rs`).
//!
//! `[bar] style` picks the look of the right-hand widgets: icons ([`crate::status_icons`],
//! placed by `layer_shell/segments.rs`, with hover tooltips from `layer_shell/tooltip.rs`) or
//! words (this module). The stay-awake cup is always there and takes clicks
//! (`layer_shell/awake_menu.rs`, [`crate::stay_awake`]). So does the picture of the layout, which
//! opens a list of all layouts (`layer_shell/layout_menu.rs`).

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use chrono::Local;
use egui::Color32;
use smithay_client_toolkit::compositor::{CompositorHandler, CompositorState};
use smithay_client_toolkit::output::{OutputHandler, OutputState};
use smithay_client_toolkit::registry::{ProvidesRegistryState, RegistryState};
use smithay_client_toolkit::seat::pointer::{
    BTN_LEFT, BTN_MIDDLE, BTN_RIGHT, PointerEvent, PointerEventKind, PointerHandler,
};
use smithay_client_toolkit::seat::{Capability, SeatHandler, SeatState};
use smithay_client_toolkit::shell::WaylandSurface;
use smithay_client_toolkit::shell::wlr_layer::{
    KeyboardInteractivity, Layer, LayerShell, LayerShellHandler, LayerSurface,
    LayerSurfaceConfigure,
};
use smithay_client_toolkit::shm::slot::SlotPool;
use smithay_client_toolkit::shm::{Shm, ShmHandler};
use smithay_client_toolkit::{
    delegate_compositor, delegate_layer, delegate_output, delegate_pointer, delegate_registry,
    delegate_seat, delegate_shm, registry_handlers,
};
use thiserror::Error;
use trellis_proto::config::{BarEdge, BarModule, BarStyle};
use trellis_proto::desktop_apps::{application_dirs, find_app};
use trellis_proto::stay_awake::AwakeStatus;

use crate::night_light::NightMark;
use trellis_proto::{AiProviderMode, BatteryStatus, PowerProfile, StateSnapshot, VoiceState};
use wayland_client::globals::registry_queue_init;
use wayland_client::protocol::{wl_keyboard, wl_output, wl_pointer, wl_seat, wl_shm, wl_surface};
use wayland_client::{Connection, Dispatch, EventQueue, QueueHandle, WEnum};

use crate::bar::{TagVisual, tag_visual_state};
use crate::canvas::Canvas;
use crate::controls::{next_power_profile_name, set_power_profile_detached, spawn_detached};
use crate::ipc_client::LiveShellState;
use crate::notify::{Badge, Clock, NotifyHandle};
use crate::text::{TextRenderer, font_px};
use crate::theme::ResolvedTheme;
use crate::tray::icon::{readable_on, scale_to_fit};
use crate::tray::{ItemStatus, TrayButton, TrayCommand, TrayHandle, TrayItemView, click_command};

mod awake_menu;
mod layout_menu;
pub(crate) mod layout_picture;
mod place;
mod popups;
mod presence;
mod requests;
mod segments;
mod tooltip;
mod tray_menu;
mod wait;

/// Errors produced when connecting or dispatching the `wlr-layer-shell-v1` surface client.
#[derive(Debug, Error)]
pub enum LayerShellError {
    /// Failed to connect to a Wayland display socket.
    #[error("failed to connect to Wayland display: {0}")]
    Connect(String),

    /// Required Wayland global (`wl_compositor`, `wl_shm`, or `zwlr_layer_shell_v1`) missing.
    #[error("required Wayland global missing: {0}")]
    MissingGlobal(String),

    /// Wayland dispatch or flush error.
    #[error("Wayland event queue error: {0}")]
    Dispatch(String),

    /// Waiting for something to happen failed, or what it needs could not be set up.
    #[error("waiting for events: {0}")]
    Wait(std::io::Error),

    /// Shared-memory pool creation error.
    #[error("failed creating wl_shm SlotPool: {0}")]
    ShmPool(String),
}

/// One tray icon's clickable span `[x0, x1)`, in the same pixels as [`BarHitRegions`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TraySpan {
    /// The item's key ([`TrayItemView::key`]).
    pub key: String,
    /// Left edge.
    pub x0: u32,
    /// Right edge (exclusive).
    pub x1: u32,
}

/// Clickable / scrollable right-side widget horizontal spans `(x0, x1)` in bar pixels.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct BarHitRegions {
    /// Horizontal span of the `PipeWire` audio pill (`VOL xx%` / `MUTE`).
    pub audio: Option<(u32, u32)>,
    /// Horizontal span of the `UPower` battery / power-profile pill.
    pub power: Option<(u32, u32)>,
    /// Horizontal span of the `TOOLS` Rhai drawer launcher pill.
    pub tools: Option<(u32, u32)>,
    /// Horizontal span of the AI icon and name (tooltip only; icon styles).
    pub ai: Option<(u32, u32)>,
    /// Horizontal span of the stay-awake cup: click for the next level, right click for the menu.
    pub awake: Option<(u32, u32)>,
    /// The night light's moon: a click switches it.
    pub night: Option<(u32, u32)>,
    /// The picture of the active layout: click for the list of layouts, scroll for the next.
    pub layout: Option<(u32, u32)>,
    /// Tray icons, left to right.
    pub tray: Vec<TraySpan>,
    /// The notification bell.
    pub notify: Option<(u32, u32)>,
}

/// The tray icon under logical pointer `x`, if any.
#[must_use]
pub fn hit_test_tray(x: f64, regions: &BarHitRegions) -> Option<&TraySpan> {
    if !x.is_finite() || x < 0.0 {
        return None;
    }
    regions
        .tray
        .iter()
        .find(|s| x >= f64::from(s.x0) && x < f64::from(s.x1))
}

/// Interactive bar widget hit by a pointer click or scroll event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BarWidgetHit {
    /// Audio pill: click toggles mute, scroll adjusts volume ±5%.
    Audio,
    /// Power pill: click cycles `powerprofilesctl` (`balanced` / `performance` / `power-saver`).
    Power,
    /// Tools pill: click opens the Rhai `UiNode` slide-out drawer (`trellis-shell --drawer`).
    Tools,
    /// AI status: click opens the chat panel (`trellis-shell --chat`).
    Ai,
}

/// Hit-tests logical pointer `x` against the interactive right-side bar widget spans.
#[must_use]
pub fn hit_test_bar_widgets(x: f64, regions: &BarHitRegions) -> Option<BarWidgetHit> {
    if !x.is_finite() || x < 0.0 {
        return None;
    }
    let check = |span: Option<(u32, u32)>| {
        span.is_some_and(|(x0, x1)| x >= f64::from(x0) && x < f64::from(x1))
    };
    if check(regions.audio) {
        Some(BarWidgetHit::Audio)
    } else if check(regions.power) {
        Some(BarWidgetHit::Power)
    } else if check(regions.tools) {
        Some(BarWidgetHit::Tools)
    } else if check(regions.ai) {
        Some(BarWidgetHit::Ai)
    } else {
        None
    }
}

/// Maps vertical pointer scroll delta on the Audio pill into a `wpctl` volume step argument.
#[must_use]
pub fn audio_scroll_arg(vertical_delta: f64) -> Option<&'static str> {
    if !vertical_delta.is_finite() || vertical_delta.abs() < 0.01 {
        return None;
    }
    // Negative vertical scroll = scroll up = volume increase on Wayland.
    if vertical_delta < 0.0 {
        Some("5%+")
    } else {
        Some("5%-")
    }
}

/// Where the bar gets its [`TextRenderer`].
enum TextSource {
    /// Look the configured `bar.font_family` up through fontconfig (cached per family), so a
    /// hot-reloaded family takes effect on the next frame.
    System,
    /// Always use this renderer (isolated tests pin the bundled test font).
    Fixed(Arc<TextRenderer>),
}

struct LayerBarState {
    conn: Connection,
    registry_state: RegistryState,
    output_state: OutputState,
    seat_state: SeatState,
    pointer: Option<wl_pointer::WlPointer>,
    shm: Shm,
    pool: SlotPool,
    layer: LayerSurface,
    shared: Arc<Mutex<LiveShellState>>,
    text: TextSource,
    hit_regions: BarHitRegions,
    width: u32,
    height: u32,
    /// Integer buffer scale reported by the compositor (`wl_surface.preferred_buffer_scale`
    /// or the entered output's scale); the buffer is `width·scale × height·scale`.
    scale: u32,
    configured: bool,
    place: place::Place,
    closed: bool,
    frames_committed: u64,
    /// Whether anybody can see the bar.
    seen: crate::seen::Seen,
    /// Kept to create the tray menu's overlay surface on demand.
    compositor: CompositorState,
    /// Kept to create the tray menu's overlay surface on demand.
    layer_shell: LayerShell,
    qh: QueueHandle<Self>,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    /// The tray thread, once started ([`LayerShellClient::set_tray`]).
    tray: Option<TrayHandle>,
    /// Tray items as of the last frame (what the hit regions refer to).
    tray_items: Vec<TrayItemView>,
    /// Icon size last reported to the tray thread (device px).
    tray_icon_px: u32,
    /// The open tray menu, if any.
    menu: Option<tray_menu::MenuSurface>,
    /// Notification popups and the on-screen display.
    popups: popups::Popups,
    /// Whether somebody is there to see them.
    presence: presence::Presence,
    /// Serial of the menu the user dismissed (not reopened while the model still has it).
    dismissed_menu: Option<u64>,
    /// Pointer hover and the tooltip it may have opened.
    hover: tooltip::Hover,
    /// The stay-awake cup's requests.
    cup: awake_menu::Cup,
    /// The picture of the layout and its list.
    picture: layout_menu::Picture,
    /// Where requests to the compositor go (`layer_shell/requests.rs`); `None`: nowhere.
    runtime_dir: Option<PathBuf>,
}

impl LayerBarState {
    /// Latest tray items (empty without a tray thread or with the `tray` module off).
    fn current_tray_items(&self, snapshot: &StateSnapshot) -> Vec<TrayItemView> {
        if !snapshot.config.bar.has_module(BarModule::Tray) {
            return Vec::new();
        }
        self.tray
            .as_ref()
            .and_then(|t| t.model.lock().ok().map(|m| m.items.clone()))
            .unwrap_or_default()
    }

    /// Tells the tray thread the icon size (device px) this frame draws at, if it changed.
    fn report_tray_icon_px(&mut self, buf_h: u32, scale: u32) {
        let icon_px = tray_icon_px(buf_h, scale);
        if icon_px != self.tray_icon_px
            && let Some(tray) = &self.tray
        {
            self.tray_icon_px = icon_px;
            tray.send(TrayCommand::SetIconSize(icon_px));
        }
    }

    fn draw(&mut self) {
        if !self.take_place() || self.width == 0 || self.height == 0 {
            return;
        }
        let scale = self.scale.clamp(1, MAX_BUFFER_SCALE);
        let buf_w = self.width.saturating_mul(scale);
        let buf_h = self.height.saturating_mul(scale);
        let (Ok(stride), Ok(w_i32), Ok(h_i32), Ok(scale_i32)) = (
            i32::try_from(buf_w.saturating_mul(4)),
            i32::try_from(buf_w),
            i32::try_from(buf_h),
            i32::try_from(scale),
        ) else {
            return;
        };
        let needed = usize::try_from(u64::from(buf_w) * u64::from(buf_h) * 4).unwrap_or(0);
        if needed > self.pool.len() && self.pool.resize(needed).is_err() {
            return;
        }

        let (snapshot, stay_awake, night) = self.shared.lock().map_or_else(
            |_| (StateSnapshot::default(), None, None),
            |g| {
                let mut snapshot = g.snapshot.clone();
                g.caps.limit(&mut snapshot.config.bar);
                (snapshot, g.stay_awake.clone(), g.night)
            },
        );
        self.cup.heard(stay_awake.as_ref());
        let theme = ResolvedTheme::current(&snapshot.config.theme);
        let text = match &self.text {
            TextSource::System => TextRenderer::system(&snapshot.config.bar.font_family),
            TextSource::Fixed(fixed) => Arc::clone(fixed),
        };
        let clock = trellis_proto::format_clock(&Local::now(), &snapshot.config.bar.clock_format);
        self.tray_items = self.current_tray_items(&snapshot);
        self.report_tray_icon_px(buf_h, scale);
        let notify = self.popups.badge();
        let Ok((buffer, canvas)) =
            self.pool
                .create_buffer(w_i32, h_i32, stride, wl_shm::Format::Argb8888)
        else {
            return;
        };

        self.hit_regions = render_bar_bgra(
            canvas,
            BarFrame {
                width: buf_w,
                height: buf_h,
                scale,
                stay_awake: stay_awake.as_ref(),
                night,
                tray: &self.tray_items,
                notify,
                hover: self.hover.highlight_x(),
            },
            &snapshot,
            &theme,
            &text,
            &clock,
        );

        let surface = self.layer.wl_surface();
        surface.set_buffer_scale(scale_i32);
        surface.damage_buffer(0, 0, w_i32, h_i32);
        if buffer.attach_to(surface).is_ok() {
            surface.frame(&self.qh, surface.clone());
            self.seen.asked(std::time::Instant::now());
            self.layer.commit();
            self.frames_committed = self.frames_committed.saturating_add(1);
        }
    }
}

pub use trellis_draw::MAX_BUFFER_SCALE;

// Bar geometry, in logical pixels (multiplied by the buffer scale when drawing).
//
// The tag pills must match `trellis-comp::headless_render::hit_test_bar_tag`, which maps
// clicks to tags: pill `n` starts at `TAG_START_X + (n-1)·TAG_PITCH − TAG_PILL_PAD_X` and is
// `TAG_PILL_WIDTH` wide.
const TAG_START_X: u32 = 12;
const TAG_PILL_PAD_X: u32 = 3;
const TAG_PILL_WIDTH: u32 = 22;
const TAG_PITCH: u32 = 26;
/// Width of the picture of the active layout.
const LAYOUT_PICTURE_WIDTH: u32 = 22;
/// Space above and below the picture of the active layout.
const LAYOUT_PICTURE_INSET_Y: u32 = 6;
/// Space above and below every pill (tags, Tools, Privacy).
const PILL_INSET_Y: u32 = 4;
/// Corner radius of the pills.
const PILL_RADIUS: u32 = 7;
/// Horizontal padding inside the label pills.
const PILL_PAD_X: u32 = 8;
/// Gap between neighbouring bar segments.
const SEGMENT_GAP: u32 = 16;
/// Distance from the screen edges to the first and last segment.
const EDGE_PAD: u32 = 12;
/// Extra clickable margin either side of a plain-text widget.
const HIT_SLOP: u32 = 4;

/// Size of one bar frame in buffer pixels, plus the integer scale they were derived from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BarFrame<'a> {
    /// Buffer width (logical width × scale).
    pub width: u32,
    /// Buffer height (logical height × scale).
    pub height: u32,
    /// Integer buffer scale (`1` on a normal screen, `2` on this laptop's panel).
    pub scale: u32,
    /// The compositor's stay-awake status (`None`: it reports none).
    pub stay_awake: Option<&'a AwakeStatus>,
    /// What the night light does (`None`: the compositor does not say, or has no screen to colour).
    pub night: Option<NightMark>,
    /// Tray items to draw (`Passive` ones are skipped); empty for no tray.
    pub tray: &'a [TrayItemView],
    /// Notification bell (`None`: this shell is not the notification daemon).
    pub notify: Option<Badge>,
    /// Logical pointer x while it is over the bar, for the hover highlight (icon styles).
    pub hover: Option<u32>,
}

/// Distance from the bar's top and bottom edge to a tray icon (logical px).
const TRAY_INSET_Y: u32 = 4;
/// Gap between tray icons (logical px).
const TRAY_GAP: u32 = 8;

/// Tray icon size in device pixels for a bar `buf_h` buffer pixels tall at `scale`.
#[must_use]
pub fn tray_icon_px(buf_h: u32, scale: u32) -> u32 {
    buf_h
        .saturating_sub(TRAY_INSET_Y.saturating_mul(scale.clamp(1, MAX_BUFFER_SCALE)) * 2)
        .max(1)
}

/// The compositor's stay-awake status from its file at `path`
/// ([`trellis_proto::stay_awake::status_path`]), with the names of the apps instead of their ids
/// where they are installed.
///
/// `None` when the file is missing, unreadable or oversized.
#[must_use]
pub fn stay_awake_from_file(path: &std::path::Path) -> Option<AwakeStatus> {
    use std::io::Read as _;
    let file = std::fs::File::open(path).ok()?;
    let mut text = String::new();
    file.take(trellis_proto::stay_awake::MAX_STATUS_BYTES.saturating_add(1))
        .read_to_string(&mut text)
        .ok()?;
    let mut status = AwakeStatus::from_json(&text).ok()?;
    if !status.client_app_ids.is_empty() {
        let dirs = application_dirs();
        for id in &mut status.client_app_ids {
            if let Some(app) = find_app(&dirs, id) {
                *id = app.name;
            }
        }
    }
    Some(status)
}

/// Shared drawing state for one bar frame.
struct BarPainter<'c, 'a> {
    canvas: &'c mut Canvas<'a>,
    text: &'c TextRenderer,
    theme: &'c ResolvedTheme,
    scale: u32,
    size_px: f32,
    baseline: u32,
}

impl BarPainter<'_, '_> {
    /// A logical length in buffer pixels.
    const fn px(&self, logical: u32) -> u32 {
        logical.saturating_mul(self.scale)
    }

    fn label(&mut self, x: u32, label: &str, color: Color32) -> u32 {
        self.text
            .draw(self.canvas, x, self.baseline, label, self.size_px, color)
    }

    fn measure(&self, label: &str) -> u32 {
        self.text.measure(label, self.size_px)
    }

    fn pill(&mut self, x: u32, w: u32, color: Color32) {
        let inset = self.px(PILL_INSET_Y);
        let h = self.canvas.height().saturating_sub(inset.saturating_mul(2));
        #[allow(clippy::cast_precision_loss)]
        let radius = self.px(PILL_RADIUS) as f32;
        self.canvas.fill_rounded_rect(x, inset, w, h, radius, color);
    }

    /// Draws a text segment ending at `right`, returning its left edge.
    fn right_label(&mut self, right: u32, label: &str, color: Color32) -> u32 {
        let x = right.saturating_sub(self.measure(label));
        self.label(x, label, color);
        x
    }

    /// Draws a filled pill with `label` ending at `right`, returning its left edge.
    fn right_pill(&mut self, right: u32, label: &str, bg: Color32, fg: Color32) -> u32 {
        let pad = self.px(PILL_PAD_X);
        let w = self.measure(label).saturating_add(pad.saturating_mul(2));
        let x = right.saturating_sub(w);
        self.pill(x, w, bg);
        self.label(x.saturating_add(pad), label, fg);
        x
    }
}

/// Renders one complete status bar frame (background included) into an `Argb8888` buffer.
///
/// The buffer is `frame.width × frame.height` buffer pixels; the returned clickable widget
/// spans are in **logical** pixels (pointer coordinates are logical).
///
/// Layout, left to right: the nine tag pills (focused tag as an accent pill, urgent as an
/// urgent pill, occupied tags in the foreground colour, empty ones muted), the layout's picture,
/// and the focused window title (ellipsized to the free space). Right to left: the clock,
/// the tray icons, the notification bell, battery, audio, the stay-awake cup, the `Tools` drawer
/// pill, AI status, and the Privacy Blackout pill while it is active. Secondary segments use the muted colour unless they carry an alert.
pub fn render_bar_bgra(
    pixels: &mut [u8],
    frame: BarFrame<'_>,
    snapshot: &StateSnapshot,
    theme: &ResolvedTheme,
    text: &TextRenderer,
    clock: &str,
) -> BarHitRegions {
    let scale = frame.scale.clamp(1, MAX_BUFFER_SCALE);
    let mut canvas = Canvas::new(pixels, frame.width, frame.height);
    canvas.fill_rect(0, 0, frame.width, frame.height, theme.background);
    let size_px = font_px(snapshot.config.bar.font_size_pt, scale);
    let baseline = text.metrics(size_px).centered_baseline(0, frame.height);
    let mut p = BarPainter {
        canvas: &mut canvas,
        text,
        theme,
        scale,
        size_px,
        baseline,
    };

    let default_out = trellis_proto::OutputState::default();
    let active_out = shown_output(&snapshot.wm).unwrap_or(&default_out);

    let (left_end, layout) = if snapshot.config.bar.has_module(BarModule::Tags) {
        let (end, span) = paint_tags_and_layout(&mut p, active_out);
        (end, Some(span))
    } else {
        (p.px(EDGE_PAD), None)
    };

    let (right_start, regions) = paint_right_segments(&mut p, snapshot, clock, &frame);

    if snapshot.config.bar.has_module(BarModule::WindowTitle) {
        let title = active_out
            .focused_title
            .as_deref()
            .filter(|t| !t.trim().is_empty())
            .unwrap_or("Trellis Desktop");
        let avail = right_start
            .saturating_sub(left_end)
            .saturating_sub(p.px(SEGMENT_GAP));
        let shown = p.text.ellipsize(title, p.size_px, avail);
        if !shown.is_empty() {
            let fg = p.theme.foreground;
            p.label(left_end, &shown, fg);
        }
    }

    let to_logical = |span: Option<(u32, u32)>| span.map(|(a, b)| (a / scale, b.div_ceil(scale)));
    BarHitRegions {
        audio: to_logical(regions.audio),
        power: to_logical(regions.power),
        tools: to_logical(regions.tools),
        ai: to_logical(regions.ai),
        awake: to_logical(regions.awake),
        night: to_logical(regions.night),
        layout: to_logical(layout),
        tray: regions
            .tray
            .into_iter()
            .map(|s| TraySpan {
                key: s.key,
                x0: s.x0 / scale,
                x1: s.x1.div_ceil(scale),
            })
            .collect(),
        notify: to_logical(regions.notify),
    }
}

/// The output whose tags, layout and title the bar shows: the focused one.
fn shown_output(wm: &trellis_proto::WmState) -> Option<&trellis_proto::OutputState> {
    let focused = wm.focused_output.as_deref();
    focused
        .and_then(|name| wm.outputs.iter().find(|out| out.name == name))
        .or_else(|| wm.outputs.first())
}

/// Paints the tag pills and the layout's picture (its symbol if it has none); returns the buffer
/// x where the title starts, and the span to click for the layout.
fn paint_tags_and_layout(
    p: &mut BarPainter<'_, '_>,
    active_out: &trellis_proto::OutputState,
) -> (u32, (u32, u32)) {
    let theme = *p.theme;
    for tag in 1..=9_u8 {
        let visual = tag_visual_state(active_out, tag);
        let logical_x = TAG_START_X
            .saturating_add(u32::from(tag).saturating_sub(1).saturating_mul(TAG_PITCH))
            .saturating_sub(TAG_PILL_PAD_X);
        let pill_x = p.px(logical_x);
        let pill_w = p.px(TAG_PILL_WIDTH);
        let label = tag.to_string();
        let digit_x = pill_x.saturating_add(pill_w.saturating_sub(p.measure(&label)) / 2);
        let color = match visual {
            TagVisual::Selected | TagVisual::Urgent => {
                let pill_col = if visual == TagVisual::Urgent {
                    theme.urgent
                } else {
                    theme.accent
                };
                p.pill(pill_x, pill_w, pill_col);
                theme.background
            }
            TagVisual::Occupied => theme.foreground,
            TagVisual::Empty => theme.muted,
        };
        p.label(digit_x, &label, color);
    }

    let tags_end = p.px(TAG_START_X
        .saturating_add(9_u32.saturating_mul(TAG_PITCH))
        .saturating_sub(TAG_PILL_PAD_X));
    let sym_x = tags_end.saturating_add(p.px(SEGMENT_GAP) / 2);
    let w = paint_layout_picture(p, sym_x, active_out.layout).unwrap_or_else(|| {
        let sym = active_out.layout_label();
        p.label(sym_x, sym, theme.muted)
    });
    let (end, slop) = (sym_x.saturating_add(w), p.px(HIT_SLOP));
    let span = (sym_x.saturating_sub(slop), end.saturating_add(slop));
    (end.saturating_add(p.px(SEGMENT_GAP)), span)
}

/// Paints the picture of `layout` at buffer `x` ([`layout_picture::paint`]): the master, or the window
/// the layout puts in front, in the foreground colour and the others muted. Returns its width
/// in buffer pixels, or `None`, having painted nothing, if the layout has no picture.
fn paint_layout_picture(
    p: &mut BarPainter<'_, '_>,
    x: u32,
    layout: trellis_proto::LayoutId,
) -> Option<u32> {
    let inset = p.px(LAYOUT_PICTURE_INSET_Y);
    let width = p.px(LAYOUT_PICTURE_WIDTH);
    let area = trellis_proto::Rect {
        x: i32::try_from(x).ok()?,
        y: i32::try_from(inset).ok()?,
        width,
        height: p.canvas.height().checked_sub(inset.saturating_mul(2))?,
    };
    let gap = u16::try_from(p.scale).unwrap_or(1);
    let colors = [p.theme.foreground, p.theme.muted];
    layout_picture::paint(p.canvas, layout, area, gap, colors).then_some(width)
}

/// Paints the right-hand segments; returns the left edge of the leftmost one (buffer px) and
/// the clickable spans (buffer px).
fn paint_right_segments(
    p: &mut BarPainter<'_, '_>,
    snapshot: &StateSnapshot,
    clock: &str,
    frame: &BarFrame<'_>,
) -> (u32, BarHitRegions) {
    let theme = *p.theme;
    let gap = p.px(SEGMENT_GAP);
    let slop = p.px(HIT_SLOP);
    let mut right = p.canvas.width().saturating_sub(p.px(EDGE_PAD));
    let mut regions = BarHitRegions::default();

    if snapshot.config.bar.has_module(BarModule::Clock) {
        right = p
            .right_label(right, clock, theme.foreground)
            .saturating_sub(gap);
    }

    if snapshot.config.bar.has_module(BarModule::Tray) {
        let left = paint_tray(p, right, frame.tray, &mut regions.tray);
        if left != right {
            right = left.saturating_sub(gap);
        }
    }

    if let Some(badge) = frame.notify {
        right = segments::paint_bell(p, snapshot, frame, right, badge, &mut regions);
    }

    if snapshot.config.bar.style != BarStyle::Text {
        let left = segments::paint(p, snapshot, frame, right, &mut regions);
        return (left, regions);
    }

    // Live UPower battery & power-profile segment (click cycles the power profile).
    if let Some((label, col)) = format_power_pill(snapshot, &theme) {
        let x1 = right;
        let x0 = p.right_label(right, &label, col);
        regions.power = Some((x0.saturating_sub(slop), x1.saturating_add(slop)));
        right = x0.saturating_sub(gap);
    }

    // Live PipeWire audio & hot-mic segment (click toggles mute; scroll adjusts volume).
    if let Some((label, col)) = format_audio_pill(snapshot, &theme) {
        let x1 = right;
        let x0 = p.right_label(right, &label, col);
        regions.audio = Some((x0.saturating_sub(slop), x1.saturating_add(slop)));
        right = x0.saturating_sub(gap);
    }

    // Stay awake (`trellis-awake`, `Super+Shift+A`, or an app's idle inhibitor): always there.
    let col = crate::stay_awake::color(crate::stay_awake::icon(frame.stay_awake), &theme);
    let x1 = right;
    let x0 = p.right_label(right, crate::stay_awake::label(frame.stay_awake), col);
    regions.awake = Some((x0.saturating_sub(slop), x1.saturating_add(slop)));
    right = x0.saturating_sub(gap);

    if let Some(mark) = frame.night {
        let x1 = right;
        let x0 = p.right_label(right, mark.label(), mark.color(&theme));
        regions.night = Some((x0.saturating_sub(slop), x1.saturating_add(slop)));
        right = x0.saturating_sub(gap);
    }

    // Clickable `Tools` pill opening the Rhai `UiNode` slide-out drawer.
    let x0 = p.right_pill(right, "Tools", theme.panel_surface(), theme.accent);
    regions.tools = Some((x0, right));
    right = x0.saturating_sub(gap);

    if snapshot.config.bar.has_module(BarModule::AiStatus) {
        let col = if snapshot.privacy.active {
            theme.privacy_indicator
        } else {
            theme.muted
        };
        let col = segments::ai_color(snapshot, &theme).unwrap_or(col);
        let x0 = p.right_label(right, &format_ai_pill(snapshot), col);
        regions.ai = Some((x0.saturating_sub(slop), right.saturating_add(slop)));
        right = x0.saturating_sub(gap);
    }

    right = paint_alerts(p, snapshot, right);
    (right.saturating_add(gap), regions)
}

/// Paints what must be unmistakable, in words in every style, ending at `right`: Privacy
/// Blackout, and the microphone being open for the AI; then the chat's caption. Returns where the
/// next widget would end.
fn paint_alerts(p: &mut BarPainter<'_, '_>, snapshot: &StateSnapshot, mut right: u32) -> u32 {
    let (theme, gap) = (*p.theme, p.px(SEGMENT_GAP));
    let blackout = snapshot.privacy.active;
    let listening = !blackout && snapshot.ai.voice_state == VoiceState::Listening;
    for (shown, label, color) in [
        (blackout, "Privacy Blackout", theme.privacy_indicator),
        (listening, "Listening", theme.urgent),
    ] {
        if shown {
            right = p
                .right_pill(right, label, color, theme.background)
                .saturating_sub(gap);
        }
    }
    // Last, so that nothing moves when it comes and goes.
    if let Some(words) = snapshot.ai.chat.caption.as_ref().filter(|_| !blackout) {
        right = p.right_label(right, words, theme.muted).saturating_sub(gap);
    }
    right
}

/// Paints the shown tray icons ending at `right` (buffer px), left to right in registration
/// order, recording their spans; returns the left edge (`right` when nothing is shown).
fn paint_tray(
    p: &mut BarPainter<'_, '_>,
    right: u32,
    items: &[TrayItemView],
    spans: &mut Vec<TraySpan>,
) -> u32 {
    let shown: Vec<&TrayItemView> = items.iter().filter(|i| i.is_shown()).collect();
    let Ok(count) = u32::try_from(shown.len()) else {
        return right;
    };
    if count == 0 {
        return right;
    }
    let size = tray_icon_px(p.canvas.height(), p.scale);
    let gap = p.px(TRAY_GAP);
    let total = size
        .saturating_mul(count)
        .saturating_add(gap.saturating_mul(count - 1));
    let left = right.saturating_sub(total);
    let top = p.canvas.height().saturating_sub(size) / 2;
    let mut x = left;
    for item in shown {
        paint_tray_icon(p, x, top, size, item);
        spans.push(TraySpan {
            key: item.key.clone(),
            x0: x.saturating_sub(gap / 2),
            x1: x.saturating_add(size).saturating_add(gap / 2),
        });
        x = x.saturating_add(size).saturating_add(gap);
    }
    left
}

/// One tray icon at `(x, top)`, `size` px square: the decoded icon (rescaled if the tray
/// thread has not caught up with a scale change yet) or a letter glyph, with an accent ring
/// while the item needs attention. An icon too dark for the bar is lightened
/// ([`readable_on`]).
fn paint_tray_icon(p: &mut BarPainter<'_, '_>, x: u32, top: u32, size: u32, item: &TrayItemView) {
    let theme = *p.theme;
    #[allow(clippy::cast_precision_loss)]
    let half = size as f32 / 2.0;
    if item.status == ItemStatus::NeedsAttention {
        let ring = p.scale.saturating_add(p.scale / 2).max(1);
        let outer = size.saturating_add(ring * 2);
        #[allow(clippy::cast_precision_loss)]
        let outer_r = outer as f32 / 2.0;
        p.canvas.fill_rounded_rect(
            x.saturating_sub(ring),
            top.saturating_sub(ring),
            outer,
            outer,
            outer_r,
            theme.accent,
        );
        p.canvas
            .fill_rounded_rect(x, top, size, size, half, theme.background);
    }
    if let Some(icon) = item.current_icon() {
        let scaled;
        let img = if icon.width() == size && icon.height() == size {
            icon.as_ref()
        } else {
            scaled = scale_to_fit(icon, size);
            &scaled
        };
        let lifted = readable_on(img, theme.background, theme.foreground);
        let img = lifted.as_ref().unwrap_or(img);
        p.canvas
            .blit_premultiplied(x, top, img.width(), img.height(), img.pixels());
        return;
    }
    // No decodable icon (SVG-only or missing): a muted disc with the app's initial.
    p.canvas
        .fill_rounded_rect(x, top, size, size, half, theme.muted);
    let letter = item.fallback_letter().to_string();
    let lw = p.measure(&letter);
    p.label(
        x.saturating_add(size.saturating_sub(lw) / 2),
        &letter,
        theme.background,
    );
}

fn format_power_pill(
    snapshot: &StateSnapshot,
    theme: &ResolvedTheme,
) -> Option<(String, egui::Color32)> {
    let p = &snapshot.power;
    let pct = p.battery_pct?;
    let status = match p.battery_status {
        BatteryStatus::Charging => "Charging",
        BatteryStatus::Full => "Full",
        BatteryStatus::Discharging | BatteryStatus::NotCharging | BatteryStatus::Unknown => {
            "Battery"
        }
    };
    let prof = match p.profile {
        PowerProfile::Performance => " \u{b7} Performance",
        PowerProfile::PowerSaver => " \u{b7} Power saver",
        PowerProfile::Balanced => "",
    };
    let col = if p.battery_status == BatteryStatus::Discharging && pct <= 20 {
        theme.urgent
    } else if p.battery_status == BatteryStatus::Charging || p.battery_status == BatteryStatus::Full
    {
        theme.accent
    } else {
        theme.muted
    };
    Some((format!("{status} {pct}%{prof}"), col))
}

fn format_audio_pill(
    snapshot: &StateSnapshot,
    theme: &ResolvedTheme,
) -> Option<(String, egui::Color32)> {
    let a = &snapshot.audio;
    if a.default_sink_name.is_none()
        && a.sink_volume_pct == 0
        && !a.sink_muted
        && a.active_capture_streams == 0
    {
        return None;
    }
    let vol = if a.sink_muted {
        "Muted".to_owned()
    } else {
        format!("Volume {}%", a.sink_volume_pct)
    };
    if a.is_mic_hot() {
        Some((format!("{vol} \u{b7} Mic on"), theme.urgent))
    } else {
        Some((vol, theme.muted))
    }
}

fn format_ai_pill(snapshot: &StateSnapshot) -> String {
    if snapshot.privacy.active || snapshot.ai.voice_state == VoiceState::BlackoutSevered {
        return "AI off".to_owned();
    }
    if let Some(word) = snapshot.ai.chat.word() {
        return word.to_owned();
    }
    match snapshot.ai.provider_mode {
        AiProviderMode::Local => "AI local".to_owned(),
        AiProviderMode::Offline => "AI offline".to_owned(),
        // Name the provider that would answer.
        AiProviderMode::Cloud => match snapshot.ai.model_label.as_str() {
            "claude" => "AI Claude".to_owned(),
            "gemini" => "AI Gemini (chat only)".to_owned(),
            _ => "AI cloud".to_owned(),
        },
    }
}

impl CompositorHandler for LayerBarState {
    fn scale_factor_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        surface: &wl_surface::WlSurface,
        new_factor: i32,
    ) {
        if surface != self.layer.wl_surface() {
            // The menu overlay follows the bar's scale (same output).
            return;
        }
        let scale = u32::try_from(new_factor)
            .unwrap_or(1)
            .clamp(1, MAX_BUFFER_SCALE);
        if scale != self.scale {
            self.scale = scale;
            self.draw();
        }
    }

    fn transform_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: wl_output::Transform,
    ) {
    }

    fn frame(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        surface: &wl_surface::WlSurface,
        _: u32,
    ) {
        if surface == self.layer.wl_surface() {
            self.seen.answered();
        }
    }

    fn surface_enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: &wl_output::WlOutput,
    ) {
    }

    fn surface_leave(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: &wl_output::WlOutput,
    ) {
    }
}

impl OutputHandler for LayerBarState {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.output_state
    }

    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
}

impl LayerShellHandler for LayerBarState {
    fn closed(&mut self, _: &Connection, _: &QueueHandle<Self>, layer: &LayerSurface) {
        if self.is_menu_surface(layer.wl_surface()) {
            self.close_menu(true);
        } else if self.is_tooltip_surface(layer.wl_surface()) {
            self.tooltip_closed();
        } else if layer.wl_surface() == self.layer.wl_surface() {
            self.closed = true;
        } else {
            self.popups.closed(layer.wl_surface());
        }
    }

    fn configure(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        layer: &LayerSurface,
        configure: LayerSurfaceConfigure,
        _: u32,
    ) {
        if self.is_menu_surface(layer.wl_surface()) {
            self.menu_configured(configure.new_size);
            return;
        }
        if self.popups.configured(layer.wl_surface()) {
            self.repaint_popups();
            return;
        }
        if self.is_tooltip_surface(layer.wl_surface()) {
            self.tooltip_configured();
            return;
        }
        if layer.wl_surface() != self.layer.wl_surface() {
            return;
        }
        if configure.new_size.0 > 0 {
            self.width = configure.new_size.0;
        }
        if configure.new_size.1 > 0 {
            self.height = configure.new_size.1;
        }
        self.configured = true;
        self.draw();
    }
}

impl ShmHandler for LayerBarState {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

impl SeatHandler for LayerBarState {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seat_state
    }

    fn new_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}

    fn new_capability(
        &mut self,
        _: &Connection,
        qh: &QueueHandle<Self>,
        seat: wl_seat::WlSeat,
        capability: Capability,
    ) {
        if capability == Capability::Pointer
            && self.pointer.is_none()
            && let Ok(ptr) = self.seat_state.get_pointer(qh, &seat)
        {
            self.pointer = Some(ptr);
        }
        // Only the tray menu ever takes keyboard focus (the bar is `KeyboardInteractivity::None`).
        if capability == Capability::Keyboard && self.keyboard.is_none() {
            self.keyboard = Some(seat.get_keyboard(qh, ()));
        }
        self.presence.watch(&seat, qh);
    }

    fn remove_capability(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: wl_seat::WlSeat,
        capability: Capability,
    ) {
        if capability == Capability::Pointer
            && let Some(ptr) = self.pointer.take()
        {
            ptr.release();
        }
        if capability == Capability::Keyboard
            && let Some(kbd) = self.keyboard.take()
        {
            kbd.release();
        }
    }

    fn remove_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, seat: wl_seat::WlSeat) {
        self.presence.seat_gone(&seat);
    }
}

impl PointerHandler for LayerBarState {
    fn pointer_frame(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_pointer::WlPointer,
        events: &[PointerEvent],
    ) {
        for ev in events {
            if self.is_menu_surface(&ev.surface) {
                self.menu_pointer(ev);
                continue;
            }
            if self.popups.is_cards(&ev.surface) {
                self.cards_pointer(ev);
                continue;
            }
            // Events sent before the compositor learned that the menu closed still name the
            // menu's surface; their positions mean nothing on the bar.
            if ev.surface != *self.layer.wl_surface() {
                continue;
            }
            match ev.kind {
                PointerEventKind::Enter { .. } | PointerEventKind::Motion { .. } => {
                    self.bar_hover(Some(ev.position.0));
                }
                PointerEventKind::Leave { .. } => self.bar_hover(None),
                PointerEventKind::Press { button, .. } => {
                    // The words over the cup stay and follow its clicks.
                    let cup = self.awake_press(ev.position.0, button);
                    if !cup {
                        self.dismiss_tooltip();
                    }
                    let taken = cup
                        || self.night_press(ev.position.0, button)
                        || self.layout_press(ev.position.0, button)
                        || self.bell_press(ev.position.0, button)
                        || self.tray_press(ev.position.0, button);
                    if !taken && button == BTN_LEFT {
                        self.bar_widget_click(ev.position.0);
                    }
                }
                PointerEventKind::Axis {
                    vertical,
                    horizontal,
                    ..
                } => {
                    if self.layout_scroll(ev.position.0, vertical)
                        || self.tray_scroll(ev.position.0, vertical, horizontal)
                    {
                        continue;
                    }
                    if hit_test_bar_widgets(ev.position.0, &self.hit_regions)
                        == Some(BarWidgetHit::Audio)
                        && let Some(step) = audio_scroll_arg(vertical.absolute)
                    {
                        spawn_detached(
                            "wpctl",
                            &["set-volume", "-l", "1.5", "@DEFAULT_AUDIO_SINK@", step],
                        );
                    }
                }
                PointerEventKind::Release { .. } => {}
            }
        }
    }
}

impl LayerBarState {
    /// A left click on the audio / power / tools widgets.
    fn bar_widget_click(&mut self, x: f64) {
        match hit_test_bar_widgets(x, &self.hit_regions) {
            Some(BarWidgetHit::Audio) => {
                spawn_detached("wpctl", &["set-mute", "@DEFAULT_AUDIO_SINK@", "toggle"]);
            }
            Some(BarWidgetHit::Power) => {
                let current = self
                    .shared
                    .lock()
                    .map_or(PowerProfile::Balanced, |g| g.snapshot.power.profile);
                set_power_profile_detached(next_power_profile_name(current));
            }
            Some(BarWidgetHit::Tools) => {
                spawn_detached("trellis-shell", &["--drawer"]);
            }
            Some(BarWidgetHit::Ai) => {
                self.ask_for_chat();
            }
            None => {}
        }
    }

    /// Screen y for a tray item's `Activate`/`ContextMenu`: the bar's inner edge, where an
    /// app's own popup should appear.
    fn tray_screen_y(&self) -> i32 {
        let (edge, bar_h) = self.shared.lock().map_or((BarEdge::Top, self.height), |g| {
            (
                g.snapshot.config.bar.edge,
                u32::from(g.snapshot.config.bar.height_px),
            )
        });
        let out_h = self
            .output_state
            .outputs()
            .next()
            .and_then(|o| self.output_state.info(&o))
            .and_then(|i| i.logical_size)
            .map_or(0, |(_, h)| h);
        match edge {
            BarEdge::Top => i32::try_from(bar_h).unwrap_or(0),
            BarEdge::Bottom => out_h.saturating_sub(i32::try_from(bar_h).unwrap_or(0)),
        }
    }

    /// Dispatches a press on a tray icon; `false` if `x` is not on one.
    fn tray_press(&self, x: f64, button: u32) -> bool {
        let Some(span) = hit_test_tray(x, &self.hit_regions) else {
            return false;
        };
        let button = match button {
            BTN_LEFT => TrayButton::Left,
            BTN_MIDDLE => TrayButton::Middle,
            BTN_RIGHT => TrayButton::Right,
            _ => return true,
        };
        let (Some(tray), Some(item)) = (
            &self.tray,
            self.tray_items.iter().find(|i| i.key == span.key),
        ) else {
            return true;
        };
        // The icon's centre, so menus and app popups line up with it.
        let cx = i32::try_from(span.x0.saturating_add(span.x1) / 2).unwrap_or(0);
        tray.send(click_command(item, button, cx, self.tray_screen_y()));
        true
    }

    /// Forwards a scroll over a tray icon as `Scroll`; `false` if `x` is not on one.
    fn tray_scroll(
        &self,
        x: f64,
        vertical: smithay_client_toolkit::seat::pointer::AxisScroll,
        horizontal: smithay_client_toolkit::seat::pointer::AxisScroll,
    ) -> bool {
        let Some(span) = hit_test_tray(x, &self.hit_regions) else {
            return false;
        };
        let steps = |a: smithay_client_toolkit::seat::pointer::AxisScroll| {
            if a.discrete != 0 {
                a.discrete
            } else if a.absolute.is_finite() {
                // Continuous (touchpad) scrolling: about one step per 10 px.
                #[allow(clippy::cast_possible_truncation)]
                let s = (a.absolute / 10.0).round().clamp(-100.0, 100.0) as i32;
                s
            } else {
                0
            }
        };
        if let Some(tray) = &self.tray {
            for (delta, is_vertical) in [(steps(vertical), true), (steps(horizontal), false)] {
                if delta != 0 {
                    tray.send(TrayCommand::Scroll {
                        key: span.key.clone(),
                        delta,
                        vertical: is_vertical,
                    });
                }
            }
        }
        true
    }
}

impl Dispatch<wl_keyboard::WlKeyboard, ()> for LayerBarState {
    fn event(
        state: &mut Self,
        _: &wl_keyboard::WlKeyboard,
        event: wl_keyboard::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        // Raw evdev codes are enough for menu navigation (Escape, arrows, Enter), so no keymap
        // is loaded; the keymap fd is simply dropped (closed).
        match event {
            wl_keyboard::Event::Key {
                key,
                state: WEnum::Value(wl_keyboard::KeyState::Pressed),
                ..
            } => state.menu_key(key),
            wl_keyboard::Event::Leave { surface, .. } => state.keyboard_left(&surface),
            _ => {}
        }
    }
}

impl ProvidesRegistryState for LayerBarState {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry_state
    }

    registry_handlers![OutputState, SeatState];
}

delegate_compositor!(LayerBarState);
delegate_output!(LayerBarState);
delegate_seat!(LayerBarState);
delegate_pointer!(LayerBarState);
delegate_shm!(LayerBarState);
delegate_layer!(LayerBarState);
delegate_registry!(LayerBarState);

/// Live Wayland `wlr-layer-shell-v1` status bar handle for `trellis-shell`.
pub struct LayerShellClient {
    queue: EventQueue<LayerBarState>,
    state: LayerBarState,
}

impl LayerShellClient {
    /// Connects to an explicit Wayland socket path (for isolated headless tests) or the
    /// ambient `WAYLAND_DISPLAY` environment variable, binds `zwlr_layer_shell_v1`, anchors
    /// the bar, and commits the initial configure request.
    ///
    /// # Errors
    /// Returns [`LayerShellError`] if the Wayland connection, required globals, or SHM pool
    /// cannot be initialized.
    pub fn connect(
        wayland_socket: Option<&Path>,
        shared: Arc<Mutex<LiveShellState>>,
    ) -> Result<Self, LayerShellError> {
        Self::connect_with_text(wayland_socket, shared, None)
    }

    /// Like [`Self::connect`], but draws with `text` instead of looking `bar.font_family` up
    /// through fontconfig (`None` keeps the fontconfig lookup). Isolated tests pass the
    /// bundled test font so they never depend on the host's fonts.
    ///
    /// # Errors
    /// Returns [`LayerShellError`] if the Wayland connection, required globals, or SHM pool
    /// cannot be initialized.
    pub fn connect_with_text(
        wayland_socket: Option<&Path>,
        shared: Arc<Mutex<LiveShellState>>,
        text: Option<Arc<TextRenderer>>,
    ) -> Result<Self, LayerShellError> {
        let conn =
            crate::wayland_connect::connect(wayland_socket).map_err(LayerShellError::Connect)?;

        let (globals, queue) = registry_queue_init::<LayerBarState>(&conn)
            .map_err(|e| LayerShellError::Dispatch(e.to_string()))?;
        let qh = queue.handle();

        let compositor = CompositorState::bind(&globals, &qh)
            .map_err(|e| LayerShellError::MissingGlobal(e.to_string()))?;
        let layer_shell = LayerShell::bind(&globals, &qh)
            .map_err(|e| LayerShellError::MissingGlobal(e.to_string()))?;
        let shm =
            Shm::bind(&globals, &qh).map_err(|e| LayerShellError::MissingGlobal(e.to_string()))?;

        let place = shared.lock().map_or_else(
            |_| place::Place::default(),
            |g| place::Place::of(&g.snapshot.config.bar),
        );

        let surface = compositor.create_surface(&qh);
        let layer =
            layer_shell.create_layer_surface(&qh, surface, Layer::Top, Some("trellis-bar"), None);
        place.ask(&layer);
        layer.set_keyboard_interactivity(KeyboardInteractivity::None);
        layer.commit();

        let pool = SlotPool::new(1920 * 64 * 4, &shm)
            .map_err(|e| LayerShellError::ShmPool(e.to_string()))?;

        let state = LayerBarState {
            conn,
            registry_state: RegistryState::new(&globals),
            output_state: OutputState::new(&globals, &qh),
            seat_state: SeatState::new(&globals, &qh),
            pointer: None,
            shm,
            pool,
            layer,
            shared,
            text: text.map_or(TextSource::System, TextSource::Fixed),
            hit_regions: BarHitRegions::default(),
            width: 0,
            height: place.height,
            place,
            scale: 1,
            configured: false,
            closed: false,
            frames_committed: 0,
            seen: crate::seen::Seen::default(),
            compositor,
            layer_shell,
            qh: qh.clone(),
            keyboard: None,
            tray: None,
            tray_items: Vec::new(),
            tray_icon_px: 0,
            menu: None,
            popups: popups::Popups::new(),
            presence: presence::Presence::new(&globals, &qh),
            dismissed_menu: None,
            hover: tooltip::Hover::default(),
            cup: awake_menu::Cup::default(),
            picture: layout_menu::Picture::default(),
            runtime_dir: None,
        };

        Ok(Self { queue, state })
    }

    /// Performs a Wayland roundtrip, dispatching compositor configures and committing frames.
    ///
    /// # Errors
    /// Returns [`LayerShellError::Dispatch`] on Wayland transport failure.
    pub fn roundtrip(&mut self) -> Result<(), LayerShellError> {
        self.queue
            .roundtrip(&mut self.state)
            .map_err(|e| LayerShellError::Dispatch(e.to_string()))?;
        // Sent by the next flush.
        self.state.sync_tooltip(std::time::Instant::now());
        Ok(())
    }

    /// Whether anybody can see the bar at `now`, and if not, when to draw it all the same.
    #[must_use]
    pub fn seen(&self, now: std::time::Instant) -> (bool, Option<std::time::Instant>) {
        (self.state.seen.at(now), self.state.seen.gives_up_at())
    }

    /// Re-renders and commits a fresh `wl_shm` status bar buffer from the latest shared
    /// [`LiveShellState`] snapshot (for example right after a live config hot-reload or
    /// Privacy Blackout toggle).
    ///
    /// # Errors
    /// Returns [`LayerShellError::Dispatch`] if flushing the Wayland connection fails.
    pub fn redraw_and_flush(&mut self) -> Result<(), LayerShellError> {
        self.state.draw();
        self.state.sync_tray_menu();
        self.flush().map(|_| ())
    }

    /// Attaches the system tray thread ([`crate::tray::spawn_tray`]): its items are drawn in
    /// the `tray` bar module, clicks on them are sent back to it, and its menus open in an
    /// overlay surface. The next [`Self::redraw_and_flush`] picks it up.
    pub fn set_tray(&mut self, tray: TrayHandle) {
        self.state.tray = Some(tray);
        self.state.tray_icon_px = 0;
    }

    /// Attaches the notification service ([`crate::notify::spawn_on`]), or stops it (`None`):
    /// dropping the handle releases the D-Bus name.
    pub fn set_notifications(&mut self, notify: Option<NotifyHandle>) {
        self.state.popups.set_notify(notify);
    }

    /// Whether a notification service is attached.
    #[must_use]
    pub const fn has_notifications(&self) -> bool {
        self.state.popups.has_notify()
    }

    /// Makes the volume/brightness overlay use `clock` and read backlights under
    /// `backlight_root`, so tests need neither real time nor the host's `/sys`.
    pub fn set_osd_sources(&mut self, clock: Clock, backlight_root: std::path::PathBuf) {
        self.state.popups.set_osd_sources(clock, backlight_root);
    }

    /// The brightness of a screen was set: the next [`Self::sync_popups`] reads it.
    pub const fn brightness_changed(&mut self) {
        self.state.popups.brightness_changed();
    }

    /// Brings the notification popups, the volume/brightness overlay and the bar's bell up to
    /// date. Cheap when nothing changed; call it on every pass of the event loop.
    ///
    /// # Errors
    /// Returns [`LayerShellError::Dispatch`] if flushing the Wayland connection fails.
    pub fn sync_popups(&mut self) -> Result<(), LayerShellError> {
        self.state.sync_popups();
        self.flush().map(|_| ())
    }

    /// Where the bar's widgets were in the last frame (logical pixels).
    #[must_use]
    pub const fn hit_regions(&self) -> &BarHitRegions {
        &self.state.hit_regions
    }

    /// Whether a hover tooltip is currently open.
    #[must_use]
    pub const fn tooltip_open(&self) -> bool {
        self.state.tooltip_open()
    }

    /// Whether a menu surface, of a tray icon, the stay-awake cup or the layouts, is currently open.
    #[must_use]
    pub const fn tray_menu_open(&self) -> bool {
        self.state.menu.is_some()
    }

    /// Returns whether the compositor has closed this layer surface.
    #[must_use]
    pub const fn is_closed(&self) -> bool {
        self.state.closed
    }

    /// Returns the number of `wl_shm` frames committed so far.
    #[must_use]
    pub const fn frames_committed(&self) -> u64 {
        self.state.frames_committed
    }
}

#[cfg(test)]
mod tests {
    use trellis_proto::stay_awake::StayAwakeLevel;

    use super::*;

    #[test]
    fn bar_widget_hit_test_distinguishes_audio_power_tools_and_gaps() {
        let regions = BarHitRegions {
            tools: Some((900, 960)),
            audio: Some((980, 1060)),
            power: Some((1080, 1170)),
            ..BarHitRegions::default()
        };
        assert_eq!(
            hit_test_bar_widgets(925.0, &regions),
            Some(BarWidgetHit::Tools)
        );
        assert_eq!(
            hit_test_bar_widgets(1020.0, &regions),
            Some(BarWidgetHit::Audio)
        );
        assert_eq!(
            hit_test_bar_widgets(1100.0, &regions),
            Some(BarWidgetHit::Power)
        );
        assert_eq!(hit_test_bar_widgets(970.0, &regions), None);
        assert_eq!(hit_test_bar_widgets(-1.0, &regions), None);
        assert_eq!(hit_test_bar_widgets(f64::NAN, &regions), None);
    }

    use crate::text::{TextError, TextRenderer, test_renderer};

    struct Frame {
        pixels: Vec<u8>,
        width: u32,
        regions: BarHitRegions,
    }

    impl Frame {
        fn px(&self, x: u32, y: u32) -> Option<[u8; 4]> {
            let i = usize::try_from((y * self.width + x) * 4).ok()?;
            let p = self.pixels.get(i..i + 4)?;
            Some([*p.first()?, *p.get(1)?, *p.get(2)?, *p.get(3)?])
        }

        fn count(&self, c: Color32) -> usize {
            let want = [c.b(), c.g(), c.r(), c.a()];
            self.pixels
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|p| **p == want)
                .count()
        }
    }

    fn bgra(c: Color32) -> [u8; 4] {
        [c.b(), c.g(), c.r(), c.a()]
    }

    /// Words, not icons: these tests pin the `text` style (`segments/tests.rs` has the rest).
    fn sample_snapshot() -> StateSnapshot {
        let mut snap = StateSnapshot::default();
        snap.config.bar.style = BarStyle::Text;
        let out = trellis_proto::OutputState {
            name: "eDP-1".to_owned(),
            selected_tags: 1 << 1,
            occupied_tags: 0b111,
            focused_title: Some("Floaty Jumper".to_owned()),
            ..trellis_proto::OutputState::default()
        };
        snap.wm.outputs.push(out);
        snap.power.battery_pct = Some(83);
        snap.audio.default_sink_name = Some("speakers".to_owned());
        snap.audio.sink_volume_pct = 45;
        snap
    }

    fn render(snap: &StateSnapshot, text: &TextRenderer, scale: u32) -> Frame {
        render_awake(snap, text, scale, None)
    }

    fn render_awake(
        snap: &StateSnapshot,
        text: &TextRenderer,
        scale: u32,
        stay_awake: Option<&AwakeStatus>,
    ) -> Frame {
        render_full(snap, text, scale, stay_awake, &[])
    }

    fn render_full(
        snap: &StateSnapshot,
        text: &TextRenderer,
        scale: u32,
        stay_awake: Option<&AwakeStatus>,
        tray: &[TrayItemView],
    ) -> Frame {
        let theme = ResolvedTheme::from_config(&snap.config.theme);
        let (w, h) = (1280 * scale, u32::from(snap.config.bar.height_px) * scale);
        let mut pixels = vec![0_u8; usize::try_from(w * h * 4).unwrap_or(0)];
        let regions = render_bar_bgra(
            &mut pixels,
            BarFrame {
                width: w,
                height: h,
                scale,
                stay_awake,
                night: None,
                tray,
                notify: None,
                hover: None,
            },
            snap,
            &theme,
            text,
            "Wed Dec 23  14:05",
        );
        Frame {
            pixels,
            width: w,
            regions,
        }
    }

    #[test]
    fn the_active_layout_is_a_picture_drawn_by_the_layout_itself() -> Result<(), TextError> {
        let text = test_renderer()?;
        let mut snap = sample_snapshot();
        let theme = ResolvedTheme::from_config(&snap.config.theme);
        let (strong, muted, back) = (
            bgra(theme.foreground),
            bgra(theme.muted),
            bgra(theme.background),
        );
        let set = |snap: &mut StateSnapshot, name: &str| {
            if let Some(out) = snap.wm.outputs.first_mut() {
                out.layout = trellis_proto::LayoutId::literal(name);
            }
        };
        for scale in [1_u32, 2] {
            // The picture spans logical x 251..273, y 6..22 of the 28 px bar.
            let at = |x: u32, y: u32| ((251 + x) * scale, (6 + y) * scale);
            set(&mut snap, "tile");
            let tile = render(&snap, &text, scale);
            let px = |f: &Frame, (x, y): (u32, u32)| f.px(x, y);
            assert_eq!(px(&tile, at(4, 8)), Some(strong), "the master on the left");
            assert_eq!(px(&tile, at(17, 2)), Some(muted), "the first of the others");
            assert_eq!(px(&tile, at(17, 14)), Some(muted), "the last of the others");
            assert_eq!(tile.px(250 * scale, 14 * scale), Some(back), "before it");
            assert_eq!(tile.px(274 * scale, 14 * scale), Some(back), "after it");

            set(&mut snap, "tile_left");
            let mirrored = render(&snap, &text, scale);
            assert_eq!(
                px(&mirrored, at(17, 8)),
                Some(strong),
                "the master on the right"
            );
            assert_eq!(px(&mirrored, at(4, 2)), Some(muted));

            set(&mut snap, "monocle");
            let monocle = render(&snap, &text, scale);
            assert_eq!(px(&monocle, at(4, 8)), Some(strong));
            assert_eq!(
                px(&monocle, at(17, 2)),
                Some(strong),
                "one window has it all"
            );

            // No picture: the symbol is written as before, so something is drawn there.
            set(&mut snap, "floating");
            let floating = render(&snap, &text, scale);
            let inked = (0..22_u32)
                .flat_map(|x| (0..16_u32).map(move |y| (x, y)))
                .filter(|(x, y)| px(&floating, at(*x, *y)) != Some(back))
                .count();
            assert!(inked > 0, "the symbol of the floating layout is missing");
            assert_ne!(px(&floating, at(4, 8)), Some(strong), "a picture was drawn");
        }
        Ok(())
    }

    #[test]
    fn focused_tag_is_a_rounded_pill_at_the_compositor_hit_test_position() -> Result<(), TextError>
    {
        let text = test_renderer()?;
        let snap = sample_snapshot();
        let theme = ResolvedTheme::from_config(&snap.config.theme);
        for scale in [1_u32, 2] {
            let f = render(&snap, &text, scale);
            // Tag 2's pill spans logical x 35..57 (the compositor maps clicks there to tag 2),
            // inset 4 px from the top and bottom of the 28 px bar.
            let (x0, x1) = (35 * scale, 57 * scale);
            let (top, bottom) = (PILL_INSET_Y * scale, (28 - PILL_INSET_Y) * scale);
            let accent = bgra(theme.accent);
            assert_eq!(f.px(x0 + 3 * scale, 14 * scale), Some(accent), "left body");
            assert_eq!(f.px(x1 - 3 * scale, 14 * scale), Some(accent), "right body");
            assert_eq!(
                f.px(x0 + 11 * scale, top),
                Some(accent),
                "straight top edge"
            );
            assert_eq!(
                f.px(x0 - 1, 14 * scale),
                Some(bgra(theme.background)),
                "before"
            );
            assert_eq!(f.px(x1, 14 * scale), Some(bgra(theme.background)), "after");
            assert_eq!(
                f.px(x0, top),
                Some(bgra(theme.background)),
                "rounded corner"
            );
            assert_eq!(f.px(x1 - 1, bottom - 1), Some(bgra(theme.background)));
            assert_eq!(
                f.px(x0 + 3 * scale, 2 * scale),
                Some(bgra(theme.background)),
                "padding"
            );
        }
        Ok(())
    }

    #[test]
    fn secondary_segments_are_muted_and_alerts_keep_their_colour() -> Result<(), TextError> {
        let text = test_renderer()?;
        let mut snap = sample_snapshot();
        let theme = ResolvedTheme::from_config(&snap.config.theme);
        assert_eq!(
            format_power_pill(&snap, &theme).map(|p| p.1),
            Some(theme.muted)
        );
        assert_eq!(
            format_audio_pill(&snap, &theme).map(|p| p.1),
            Some(theme.muted)
        );
        let muted_before = render(&snap, &text, 1).count(theme.muted);

        snap.power.battery_status = BatteryStatus::Discharging;
        snap.power.battery_pct = Some(15);
        assert_eq!(
            format_power_pill(&snap, &theme).map(|p| p.1),
            Some(theme.urgent)
        );
        snap.power.battery_status = BatteryStatus::Charging;
        assert_eq!(
            format_power_pill(&snap, &theme).map(|p| p.1),
            Some(theme.accent)
        );
        snap.audio.active_capture_streams = 1;
        assert_eq!(
            format_audio_pill(&snap, &theme).map(|p| p.1),
            Some(theme.urgent)
        );

        // Removing the muted segments removes muted pixels.
        snap.power.battery_pct = None;
        snap.audio = trellis_proto::AudioState::default();
        assert!(render(&snap, &text, 1).count(theme.muted) < muted_before);
        Ok(())
    }

    #[test]
    fn labels_read_in_normal_case() {
        let mut snap = sample_snapshot();
        let theme = ResolvedTheme::from_config(&snap.config.theme);
        assert_eq!(
            format_power_pill(&snap, &theme).map(|p| p.0).as_deref(),
            Some("Battery 83%")
        );
        assert_eq!(
            format_audio_pill(&snap, &theme).map(|p| p.0).as_deref(),
            Some("Volume 45%")
        );
        snap.ai.provider_mode = AiProviderMode::Local;
        assert_eq!(format_ai_pill(&snap), "AI local");
        snap.ai.provider_mode = AiProviderMode::Cloud;
        for (label, shown) in [
            ("claude", "AI Claude"),
            ("gemini", "AI Gemini (chat only)"),
            ("something else", "AI cloud"),
        ] {
            label.clone_into(&mut snap.ai.model_label);
            assert_eq!(format_ai_pill(&snap), shown);
        }
        snap.ai.provider_mode = AiProviderMode::Offline;
        assert_eq!(format_ai_pill(&snap), "AI offline");
        snap.privacy.active = true;
        assert_eq!(format_ai_pill(&snap), "AI off");
    }

    #[test]
    fn hit_regions_are_logical_at_every_scale() -> Result<(), Box<dyn std::error::Error>> {
        let text = test_renderer()?;
        let snap = sample_snapshot();
        let one = render(&snap, &text, 1).regions;
        let two = render(&snap, &text, 2).regions;
        for (a, b) in [
            (one.tools, two.tools),
            (one.audio, two.audio),
            (one.power, two.power),
        ] {
            let ((a0, a1), (b0, b1)) = (a.ok_or("missing span")?, b.ok_or("missing span")?);
            assert!(
                a1 <= 1280 && b1 <= 1280,
                "spans stay within the logical width"
            );
            assert!(
                a0.abs_diff(b0) <= 2 && a1.abs_diff(b1) <= 2,
                "{a:?} vs {b:?}"
            );
        }
        // Order right to left: power, audio, tools.
        let (tools, audio, power) = (
            one.tools.ok_or("tools")?,
            one.audio.ok_or("audio")?,
            one.power.ok_or("power")?,
        );
        assert!(tools.1 <= audio.0 && audio.1 <= power.0);
        Ok(())
    }

    #[test]
    fn long_titles_are_ellipsized_before_the_right_segments()
    -> Result<(), Box<dyn std::error::Error>> {
        let text = test_renderer()?;
        let mut snap = sample_snapshot();
        let theme = ResolvedTheme::from_config(&snap.config.theme);
        if let Some(out) = snap.wm.outputs.first_mut() {
            out.focused_title = Some("a very long window title ".repeat(30));
        }
        let f = render(&snap, &text, 1);
        let tools_x0 = f.regions.tools.ok_or("tools")?.0;
        // Nothing in the foreground colour between the title's end and the Tools pill.
        let gap_start = tools_x0.saturating_sub(SEGMENT_GAP / 2);
        for x in gap_start..tools_x0 {
            for y in 0..28 {
                assert_ne!(
                    f.px(x, y),
                    Some(bgra(theme.foreground)),
                    "title overlaps at {x},{y}"
                );
            }
        }
        Ok(())
    }

    #[test]
    fn stay_awake_is_always_there_and_quiet_while_off() -> Result<(), Box<dyn std::error::Error>> {
        let text = test_renderer()?;
        let snap = sample_snapshot();
        let theme = ResolvedTheme::from_config(&snap.config.theme);
        let status = |level| AwakeStatus {
            level,
            sleep_inhibitor_error: Some("Access denied".to_owned()),
            ..AwakeStatus::default()
        };
        let shot = |level| render_awake(&snap, &text, 1, Some(&status(level)));
        let off = shot(StayAwakeLevel::Off);
        let on = shot(StayAwakeLevel::Idle);
        let refused = shot(StayAwakeLevel::Sleep);
        assert!(on.count(theme.accent) > off.count(theme.accent));
        assert!(refused.count(theme.urgent) > on.count(theme.urgent));
        for f in [&off, &on, &refused, &render(&snap, &text, 1)] {
            let (tools, cup) = (
                f.regions.tools.ok_or("tools")?,
                f.regions.awake.ok_or("cup")?,
            );
            let audio = f.regions.audio.ok_or("audio")?;
            assert!(tools.1 <= cup.0, "right of the tools");
            assert!(cup.1 <= audio.0, "left of the volume");
            assert_eq!(Some(audio), on.regions.audio, "nothing right of it moves");
        }
        Ok(())
    }

    #[test]
    fn stay_awake_status_comes_from_the_file_and_fails_quiet()
    -> Result<(), Box<dyn std::error::Error>> {
        let dir = std::env::temp_dir().join(format!(
            "trellis-shell-awake-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(&dir)?;
        let path = dir.join("awake.json");
        assert_eq!(stay_awake_from_file(&path), None, "no file");
        std::fs::write(
            &path,
            r#"{"level":"sleep","client_app_ids":["no.such.app"]}"#,
        )?;
        let status = stay_awake_from_file(&path).ok_or("no status")?;
        assert_eq!(status.level, StayAwakeLevel::Sleep);
        assert_eq!(
            status.client_app_ids,
            ["no.such.app"],
            "an id without a name"
        );
        std::fs::write(&path, r#"{"level":"off"}"#)?;
        assert_eq!(stay_awake_from_file(&path), Some(AwakeStatus::default()));
        std::fs::write(&path, "{garbage")?;
        assert_eq!(stay_awake_from_file(&path), None);
        let limit = usize::try_from(trellis_proto::stay_awake::MAX_STATUS_BYTES)?;
        std::fs::write(&path, format!(r#"{{"level":"idle"}}{}"#, " ".repeat(limit)))?;
        assert_eq!(stay_awake_from_file(&path), None, "oversized");
        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    }

    #[test]
    fn bar_still_renders_with_the_pixel_fallback() {
        let text = TextRenderer::pixel_fallback();
        let snap = sample_snapshot();
        let theme = ResolvedTheme::from_config(&snap.config.theme);
        let f = render(&snap, &text, 2);
        assert!(f.count(theme.foreground) > 0, "title and clock are drawn");
        assert!(f.regions.tools.is_some());
        // Degenerate frames never panic.
        let _ = render_bar_bgra(
            &mut [],
            BarFrame {
                width: 0,
                height: 0,
                scale: 0,
                stay_awake: None,
                night: None,
                tray: &[],
                notify: None,
                hover: None,
            },
            &snap,
            &theme,
            &text,
            "",
        );
        let _ = render_bar_bgra(
            &mut [0_u8; 7],
            BarFrame {
                width: 64,
                height: 64,
                scale: u32::MAX,
                stay_awake: Some(&AwakeStatus::default()),
                night: None,
                tray: &[],
                notify: None,
                hover: None,
            },
            &snap,
            &theme,
            &text,
            "clock",
        );
    }

    fn tray_item(key: &str, status: ItemStatus, rgb: Option<[u8; 3]>, px: u32) -> TrayItemView {
        let icon = rgb.and_then(|[r, g, b]| {
            let len = usize::try_from(px * px).ok()?;
            crate::tray::icon::IconImage::new(px, px, [b, g, r, 255].repeat(len)).map(Arc::new)
        });
        TrayItemView {
            key: key.to_owned(),
            id: key.to_owned(),
            title: "Vault".to_owned(),
            tooltip: String::new(),
            status,
            icon,
            attention_icon: None,
            has_menu: true,
            item_is_menu: false,
        }
    }

    #[test]
    fn tray_draws_item_pixels_left_of_the_clock_and_skips_passive_items()
    -> Result<(), Box<dyn std::error::Error>> {
        let text = test_renderer()?;
        let snap = sample_snapshot();
        let red = Color32::from_rgb(220, 20, 30);
        for scale in [1_u32, 2] {
            let size = tray_icon_px(28 * scale, scale);
            assert_eq!(size, 20 * scale);
            let items = [
                tray_item("a", ItemStatus::Active, Some([220, 20, 30]), size),
                tray_item("hidden", ItemStatus::Passive, Some([0, 255, 0]), size),
                // A stale icon size (scale just changed) is rescaled, not clipped.
                tray_item("b", ItemStatus::Active, Some([220, 20, 30]), 7),
            ];
            let without = render(&snap, &text, scale);
            let with = render_full(&snap, &text, scale, None, &items);
            let spans = &with.regions.tray;
            assert_eq!(
                spans.iter().map(|s| s.key.as_str()).collect::<Vec<_>>(),
                vec!["a", "b"],
                "passive items are not drawn"
            );
            let (a, b) = (spans.first().ok_or("a")?, spans.get(1).ok_or("b")?);
            assert!(a.x1 <= b.x0 + 1, "left to right in registration order");
            // The icon's centre pixel is the item's colour (buffer coordinates).
            let centre = |span: &TraySpan| (u32::midpoint(span.x0, span.x1) * scale, 14 * scale);
            for span in [a, b] {
                let (cx, cy) = centre(span);
                assert_eq!(
                    with.px(cx, cy),
                    Some(bgra(red)),
                    "icon pixels at scale {scale}"
                );
            }
            assert_eq!(
                with.count(Color32::from_rgb(0, 255, 0)),
                0,
                "no passive pixels"
            );
            assert_eq!(without.count(red), 0, "no tray, no icon pixels");
            // The tray sits between the Tools pill and the clock: widgets keep their order.
            let tools = with.regions.tools.ok_or("tools")?;
            assert!(tools.1 <= a.x0, "tray right of the other widgets");
            assert!(b.x1 <= 1280 - EDGE_PAD, "left of the clock");
        }
        Ok(())
    }

    #[test]
    fn tray_attention_ring_fallback_glyph_and_module_toggle()
    -> Result<(), Box<dyn std::error::Error>> {
        let text = test_renderer()?;
        let mut snap = sample_snapshot();
        let theme = ResolvedTheme::from_config(&snap.config.theme);
        let size = tray_icon_px(28, 1);
        let plain = render_full(
            &snap,
            &text,
            1,
            None,
            &[tray_item("a", ItemStatus::Active, Some([1, 2, 3]), size)],
        );
        let alert = render_full(
            &snap,
            &text,
            1,
            None,
            &[tray_item(
                "a",
                ItemStatus::NeedsAttention,
                Some([1, 2, 3]),
                size,
            )],
        );
        let span = alert.regions.tray.first().ok_or("span")?;
        let ring_x = u32::midpoint(span.x0, span.x1);
        // One pixel above the icon (inset 4) is the accent ring (anti-aliased, so within a few
        // levels) only while attention is needed.
        let near = |got: Option<[u8; 4]>, want: Color32| {
            got.is_some_and(|g| g.iter().zip(bgra(want)).all(|(a, b)| a.abs_diff(b) <= 4))
        };
        assert!(near(alert.px(ring_x, TRAY_INSET_Y - 1), theme.accent));
        assert_eq!(
            plain.px(ring_x, TRAY_INSET_Y - 1),
            Some(bgra(theme.background))
        );

        // No icon: a muted disc with the initial.
        let glyph = render_full(
            &snap,
            &text,
            1,
            None,
            &[tray_item("a", ItemStatus::Active, None, size)],
        );
        let span = glyph.regions.tray.first().ok_or("span")?;
        assert_eq!(glyph.px(span.x0 + 6, 14), Some(bgra(theme.muted)));

        // The `tray` module off: nothing drawn, no spans.
        snap.config.bar.modules.retain(|m| *m != BarModule::Tray);
        let off = render_full(
            &snap,
            &text,
            1,
            None,
            &[tray_item("a", ItemStatus::Active, Some([1, 2, 3]), size)],
        );
        assert_eq!(off.regions.tray, Vec::<TraySpan>::new());
        Ok(())
    }

    #[test]
    fn a_dark_tray_icon_is_lightened_on_a_dark_bar_only() -> Result<(), Box<dyn std::error::Error>>
    {
        let text = test_renderer()?;
        let mut snap = sample_snapshot();
        let size = tray_icon_px(28, 1);
        let dark_grey = Color32::from_rgb(0x2e, 0x34, 0x36);
        for (background, foreground, lightened) in
            [("#1c201d", "#e6ebe4", true), ("#f4f4f4", "#202020", false)]
        {
            background.clone_into(&mut snap.config.theme.background);
            foreground.clone_into(&mut snap.config.theme.foreground);
            let theme = ResolvedTheme::from_config(&snap.config.theme);
            for status in [ItemStatus::Active, ItemStatus::NeedsAttention] {
                let icon = [dark_grey.r(), dark_grey.g(), dark_grey.b()];
                let frame = render_full(
                    &snap,
                    &text,
                    1,
                    None,
                    &[
                        tray_item("dark", status, Some(icon), size),
                        tray_item("navy", status, Some([10, 10, 70]), size),
                    ],
                );
                let centre = |key: &str| {
                    let span = frame.regions.tray.iter().find(|s| s.key == key)?;
                    frame.px(u32::midpoint(span.x0, span.x1), 14)
                };
                let wanted = if lightened {
                    theme.foreground
                } else {
                    dark_grey
                };
                assert_eq!(centre("dark"), Some(bgra(wanted)), "on {background}");
                let navy = Color32::from_rgb(10, 10, 70);
                assert_eq!(centre("navy"), Some(bgra(navy)), "a coloured icon");
            }
        }
        Ok(())
    }

    #[test]
    fn tray_hit_test_finds_the_span() {
        let regions = BarHitRegions {
            tray: vec![
                TraySpan {
                    key: "a".to_owned(),
                    x0: 100,
                    x1: 128,
                },
                TraySpan {
                    key: "b".to_owned(),
                    x0: 128,
                    x1: 156,
                },
            ],
            ..BarHitRegions::default()
        };
        assert_eq!(
            hit_test_tray(100.0, &regions).map(|s| s.key.as_str()),
            Some("a")
        );
        assert_eq!(
            hit_test_tray(127.9, &regions).map(|s| s.key.as_str()),
            Some("a")
        );
        assert_eq!(
            hit_test_tray(128.0, &regions).map(|s| s.key.as_str()),
            Some("b")
        );
        assert_eq!(hit_test_tray(156.0, &regions), None);
        assert_eq!(hit_test_tray(-1.0, &regions), None);
        assert_eq!(hit_test_tray(f64::NAN, &regions), None);
    }

    #[test]
    fn audio_scroll_arg_maps_direction_and_ignores_tiny_or_nan_deltas() {
        assert_eq!(audio_scroll_arg(-10.0), Some("5%+"));
        assert_eq!(audio_scroll_arg(10.0), Some("5%-"));
        assert_eq!(audio_scroll_arg(0.0), None);
        assert_eq!(audio_scroll_arg(f64::NAN), None);
    }
}
