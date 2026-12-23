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

use std::path::Path;
use std::sync::{Arc, Mutex};

use chrono::Local;
use egui::Color32;
use smithay_client_toolkit::compositor::{CompositorHandler, CompositorState};
use smithay_client_toolkit::output::{OutputHandler, OutputState};
use smithay_client_toolkit::registry::{ProvidesRegistryState, RegistryState};
use smithay_client_toolkit::seat::pointer::{
    BTN_LEFT, PointerEvent, PointerEventKind, PointerHandler,
};
use smithay_client_toolkit::seat::{Capability, SeatHandler, SeatState};
use smithay_client_toolkit::shell::WaylandSurface;
use smithay_client_toolkit::shell::wlr_layer::{
    Anchor, KeyboardInteractivity, Layer, LayerShell, LayerShellHandler, LayerSurface,
    LayerSurfaceConfigure,
};
use smithay_client_toolkit::shm::slot::SlotPool;
use smithay_client_toolkit::shm::{Shm, ShmHandler};
use smithay_client_toolkit::{
    delegate_compositor, delegate_layer, delegate_output, delegate_pointer, delegate_registry,
    delegate_seat, delegate_shm, registry_handlers,
};
use thiserror::Error;
use trellis_proto::config::{BarEdge, BarModule};
use trellis_proto::{AiProviderMode, BatteryStatus, PowerProfile, StateSnapshot, VoiceState};
use wayland_client::globals::registry_queue_init;
use wayland_client::protocol::{wl_output, wl_pointer, wl_seat, wl_shm, wl_surface};
use wayland_client::{Connection, EventQueue, QueueHandle};

use crate::bar::{TagVisual, tag_visual_state};
use crate::canvas::Canvas;
use crate::drawer::{next_power_profile_name, set_power_profile_detached, spawn_detached};
use crate::ipc_client::LiveShellState;
use crate::text::{TextRenderer, font_px};
use crate::theme::ResolvedTheme;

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

    /// Shared-memory pool creation error.
    #[error("failed creating wl_shm SlotPool: {0}")]
    ShmPool(String),
}

/// Clickable / scrollable right-side widget horizontal spans `(x0, x1)` in bar pixels.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct BarHitRegions {
    /// Horizontal span of the `PipeWire` audio pill (`VOL xx%` / `MUTE`).
    pub audio: Option<(u32, u32)>,
    /// Horizontal span of the `UPower` battery / power-profile pill.
    pub power: Option<(u32, u32)>,
    /// Horizontal span of the `TOOLS` Rhai drawer launcher pill.
    pub tools: Option<(u32, u32)>,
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
    closed: bool,
    frames_committed: u64,
}

impl LayerBarState {
    fn draw(&mut self) {
        if !self.configured || self.width == 0 || self.height == 0 {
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

        let Ok((buffer, canvas)) =
            self.pool
                .create_buffer(w_i32, h_i32, stride, wl_shm::Format::Argb8888)
        else {
            return;
        };

        let (snapshot, stay_awake) = self.shared.lock().map_or_else(
            |_| (StateSnapshot::default(), None),
            |g| (g.snapshot.clone(), g.stay_awake_label),
        );
        let theme = ResolvedTheme::from_config(&snapshot.config.theme);
        let text = match &self.text {
            TextSource::System => TextRenderer::system(&snapshot.config.bar.font_family),
            TextSource::Fixed(fixed) => Arc::clone(fixed),
        };
        let clock = trellis_proto::format_clock(&Local::now(), &snapshot.config.bar.clock_format);

        self.hit_regions = render_bar_bgra(
            canvas,
            BarFrame {
                width: buf_w,
                height: buf_h,
                scale,
                stay_awake,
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
            self.layer.commit();
            self.frames_committed = self.frames_committed.saturating_add(1);
        }
    }
}

/// Largest integer buffer scale the shell surfaces honour (matches `display.scale`'s cap).
pub const MAX_BUFFER_SCALE: u32 = 4;

// Bar geometry, in logical pixels (multiplied by the buffer scale when drawing).
//
// The tag pills must match `trellis-comp::headless_render::hit_test_bar_tag`, which maps
// clicks to tags: pill `n` starts at `TAG_START_X + (n-1)·TAG_PITCH − TAG_PILL_PAD_X` and is
// `TAG_PILL_WIDTH` wide.
const TAG_START_X: u32 = 12;
const TAG_PILL_PAD_X: u32 = 3;
const TAG_PILL_WIDTH: u32 = 22;
const TAG_PITCH: u32 = 26;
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
pub struct BarFrame {
    /// Buffer width (logical width × scale).
    pub width: u32,
    /// Buffer height (logical height × scale).
    pub height: u32,
    /// Integer buffer scale (`1` on a normal screen, `2` on this laptop's panel).
    pub scale: u32,
    /// Stay-awake indicator text (`None`: nothing keeps the machine awake).
    pub stay_awake: Option<&'static str>,
}

/// The stay-awake indicator from the compositor's status file at `path`.
///
/// The file is [`trellis_proto::stay_awake::status_path`]. `None` when it is missing,
/// unreadable, oversized or says nothing keeps the machine awake.
#[must_use]
pub fn stay_awake_label_from_file(path: &std::path::Path) -> Option<&'static str> {
    use std::io::Read as _;
    let file = std::fs::File::open(path).ok()?;
    let mut text = String::new();
    file.take(trellis_proto::stay_awake::MAX_STATUS_BYTES.saturating_add(1))
        .read_to_string(&mut text)
        .ok()?;
    trellis_proto::stay_awake::AwakeStatus::from_json(&text)
        .ok()?
        .bar_label()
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
/// urgent pill, occupied tags in the foreground colour, empty ones muted), the layout symbol,
/// and the focused window title (ellipsized to the free space). Right to left: the clock,
/// battery, audio, the `Tools` drawer pill, AI status, and the Privacy Blackout pill while it
/// is active. Secondary segments use the muted colour unless they carry an alert.
pub fn render_bar_bgra(
    pixels: &mut [u8],
    frame: BarFrame,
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
    let active_out = snapshot
        .wm
        .focused_output
        .as_deref()
        .and_then(|n| snapshot.wm.outputs.iter().find(|o| o.name == n))
        .or_else(|| snapshot.wm.outputs.first())
        .unwrap_or(&default_out);

    let left_end = if snapshot.config.bar.has_module(BarModule::Tags) {
        paint_tags_and_layout(&mut p, active_out)
    } else {
        p.px(EDGE_PAD)
    };

    let (right_start, regions) = paint_right_segments(&mut p, snapshot, clock, frame.stay_awake);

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
    }
}

/// Paints the tag pills and the layout symbol; returns the buffer x where the title starts.
fn paint_tags_and_layout(
    p: &mut BarPainter<'_, '_>,
    active_out: &trellis_proto::OutputState,
) -> u32 {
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
    let sym = active_out.layout.symbol();
    let w = p.label(sym_x, sym, theme.muted);
    sym_x.saturating_add(w).saturating_add(p.px(SEGMENT_GAP))
}

/// Paints the right-hand segments; returns the left edge of the leftmost one (buffer px) and
/// the clickable spans (buffer px).
fn paint_right_segments(
    p: &mut BarPainter<'_, '_>,
    snapshot: &StateSnapshot,
    clock: &str,
    stay_awake: Option<&str>,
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
        right = p
            .right_label(right, &format_ai_pill(snapshot), col)
            .saturating_sub(gap);
    }

    // Stay awake (`trellis-awake`, `Super+Shift+A`, or an app's idle inhibitor).
    if let Some(label) = stay_awake {
        right = p
            .right_label(right, label, theme.accent)
            .saturating_sub(gap);
    }

    if snapshot.privacy.active {
        right = p
            .right_pill(
                right,
                "Privacy Blackout",
                theme.privacy_indicator,
                theme.background,
            )
            .saturating_sub(gap);
    }

    (right.saturating_add(gap), regions)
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
    let p = match snapshot.ai.provider_mode {
        AiProviderMode::Local => "local",
        AiProviderMode::Cloud => "cloud",
        AiProviderMode::Offline => "offline",
    };
    format!("AI {p}")
}

impl CompositorHandler for LayerBarState {
    fn scale_factor_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        new_factor: i32,
    ) {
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

    fn frame(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: u32) {
        self.draw();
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
    fn closed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &LayerSurface) {
        self.closed = true;
    }

    fn configure(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &LayerSurface,
        configure: LayerSurfaceConfigure,
        _: u32,
    ) {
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
    }

    fn remove_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}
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
            match ev.kind {
                PointerEventKind::Press { button, .. } if button == BTN_LEFT => {
                    match hit_test_bar_widgets(ev.position.0, &self.hit_regions) {
                        Some(BarWidgetHit::Audio) => {
                            spawn_detached(
                                "wpctl",
                                &["set-mute", "@DEFAULT_AUDIO_SINK@", "toggle"],
                            );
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
                        None => {}
                    }
                }
                PointerEventKind::Axis { vertical, .. } => {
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
                _ => {}
            }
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

        let (edge, bar_height) = shared.lock().map_or_else(
            |_| (BarEdge::Top, 28_u32),
            |g| {
                (
                    g.snapshot.config.bar.edge,
                    u32::from(g.snapshot.config.bar.height_px),
                )
            },
        );

        let surface = compositor.create_surface(&qh);
        let layer =
            layer_shell.create_layer_surface(&qh, surface, Layer::Top, Some("trellis-bar"), None);
        let anchor = match edge {
            BarEdge::Top => Anchor::TOP | Anchor::LEFT | Anchor::RIGHT,
            BarEdge::Bottom => Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT,
        };
        layer.set_anchor(anchor);
        layer.set_keyboard_interactivity(KeyboardInteractivity::None);
        layer.set_size(0, bar_height);
        layer.set_exclusive_zone(i32::try_from(bar_height).unwrap_or(28));
        layer.commit();

        let pool = SlotPool::new(1920 * 64 * 4, &shm)
            .map_err(|e| LayerShellError::ShmPool(e.to_string()))?;

        let state = LayerBarState {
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
            height: bar_height,
            scale: 1,
            configured: false,
            closed: false,
            frames_committed: 0,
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
        Ok(())
    }

    /// Re-renders and commits a fresh `wl_shm` status bar buffer from the latest shared
    /// [`LiveShellState`] snapshot (for example right after a live config hot-reload or
    /// Privacy Blackout toggle).
    ///
    /// # Errors
    /// Returns [`LayerShellError::Dispatch`] if flushing the Wayland connection fails.
    pub fn redraw_and_flush(&mut self) -> Result<(), LayerShellError> {
        self.state.draw();
        self.queue
            .flush()
            .map_err(|e| LayerShellError::Dispatch(e.to_string()))?;
        Ok(())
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
    use super::*;

    #[test]
    fn bar_widget_hit_test_distinguishes_audio_power_tools_and_gaps() {
        let regions = BarHitRegions {
            tools: Some((900, 960)),
            audio: Some((980, 1060)),
            power: Some((1080, 1170)),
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

    fn sample_snapshot() -> StateSnapshot {
        let mut snap = StateSnapshot::default();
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
        stay_awake: Option<&'static str>,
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
    fn stay_awake_indicator_is_drawn_in_the_accent_only_while_on() -> Result<(), TextError> {
        let text = test_renderer()?;
        let snap = sample_snapshot();
        let theme = ResolvedTheme::from_config(&snap.config.theme);
        let off = render(&snap, &text, 1);
        let on = render_awake(&snap, &text, 1, Some("Awake"));
        assert!(
            on.count(theme.accent) > off.count(theme.accent),
            "the indicator adds accent text"
        );
        assert_eq!(
            on.regions.tools, off.regions.tools,
            "it sits left of the clickable widgets, which keep their place"
        );
        Ok(())
    }

    #[test]
    fn stay_awake_label_comes_from_the_status_file_and_fails_quiet()
    -> Result<(), Box<dyn std::error::Error>> {
        let dir = std::env::temp_dir().join(format!(
            "trellis-shell-awake-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(&dir)?;
        let path = dir.join("awake.json");
        assert_eq!(stay_awake_label_from_file(&path), None, "no file");
        std::fs::write(&path, r#"{"level":"sleep"}"#)?;
        assert_eq!(stay_awake_label_from_file(&path), Some("Awake: no sleep"));
        std::fs::write(&path, r#"{"level":"off","client_inhibitor_active":true}"#)?;
        assert_eq!(stay_awake_label_from_file(&path), Some("Awake (app)"));
        std::fs::write(&path, r#"{"level":"off"}"#)?;
        assert_eq!(stay_awake_label_from_file(&path), None);
        std::fs::write(&path, "{garbage")?;
        assert_eq!(stay_awake_label_from_file(&path), None);
        let limit = usize::try_from(trellis_proto::stay_awake::MAX_STATUS_BYTES)?;
        std::fs::write(&path, format!(r#"{{"level":"idle"}}{}"#, " ".repeat(limit)))?;
        assert_eq!(stay_awake_label_from_file(&path), None, "oversized");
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
                stay_awake: Some("Awake"),
            },
            &snap,
            &theme,
            &text,
            "clock",
        );
    }

    #[test]
    fn audio_scroll_arg_maps_direction_and_ignores_tiny_or_nan_deltas() {
        assert_eq!(audio_scroll_arg(-10.0), Some("5%+"));
        assert_eq!(audio_scroll_arg(10.0), Some("5%-"));
        assert_eq!(audio_scroll_arg(0.0), None);
        assert_eq!(audio_scroll_arg(f64::NAN), None);
    }
}
