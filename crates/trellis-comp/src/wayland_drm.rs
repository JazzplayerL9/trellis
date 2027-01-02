//! Bare-metal DRM/KMS + `libseat` + `libinput` + `udev` Wayland compositor backend
//! (`trellis-comp --drm`).
//!
//! Designed for real TTY and display-manager (`SDDM`, `GDM`, `greetd`, `Ly`) logins:
//! - Acquires the hardware seat via `libseat` (works with both `systemd-logind` and `seatd`).
//! - Discovers the primary GPU via `udev`, sets up `DrmDevice` + `GbmDevice` + `EGLDisplay` +
//!   `GlesRenderer` + `GbmBufferedSurface` on connected physical outputs.
//! - Handles `Ctrl+Alt+F1..F12` VT switching (`Session::change_vt`) and `PauseSession` /
//!   `ActivateSession` lifecycle events cleanly so you can never get trapped on a TTY.
//! - Dispatches live `libinput` keyboard chords through [`crate::actions::EvdevKeyTracker`]
//!   (`Super+Shift+E` cleanly exits `0` back to the login manager; `Super+Shift+P` toggles
//!   Privacy Blackout; `Super+M/T/F`, `Super+H/L`, `Super+1..9` drive `dwl` tiling).
//! - Sleeps until a client, input, a page flip or a deadline needs it; there is no frame
//!   timer. When a wake-up runs the tick, and how slowly it ticks when idle, is in the `wake`
//!   submodule; the `perf` submodule logs what the loop costs (`TRELLIS_PERF_LOG=1`).

use std::collections::{HashMap, HashSet};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::time::Duration;

use smithay::backend::allocator::Fourcc;
use smithay::backend::allocator::gbm::{GbmAllocator, GbmBufferFlags, GbmDevice};
use smithay::backend::drm::{
    DrmDevice, DrmDeviceFd, DrmEvent, DrmNode, GbmBufferedSurface, NodeType,
};
use smithay::backend::egl::{EGLContext, EGLDisplay};
use smithay::backend::input::{
    AbsolutePositionEvent as _, InputEvent, KeyState, KeyboardKeyEvent as _,
    PointerButtonEvent as _, PointerMotionEvent as _,
};
use smithay::backend::libinput::{LibinputInputBackend, LibinputSessionInterface};
use smithay::backend::renderer::ImportDma as _;
use smithay::backend::renderer::gles::{GlesRenderer, GlesTarget, GlesTexture};
use smithay::backend::session::libseat::LibSeatSession;
use smithay::backend::session::{Event as SessionEvent, Session as _};
use smithay::backend::udev::{self, UdevBackend, UdevEvent};
use smithay::reexports::calloop::EventLoop;
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay::reexports::drm::control::{Device as _, ModeTypeFlags, connector, crtc};
use smithay::reexports::input::event::pointer::PointerEventTrait as _;
use smithay::reexports::input::{ClickMethod, Device as InputDevice, Libinput};
use smithay::reexports::rustix::fs::OFlags;
use smithay::utils::{DeviceFd, Physical, Size, Transform};
use thiserror::Error;
use tracing::{info, warn};
use trellis_proto::config::RgbaColor;
use trellis_proto::{AiProviderMode, AiStatusState, Rect, TrellisConfig, VoiceState};

use crate::actions::{ActionOutcome, EvdevKeyTracker, KeyModifiers};
use crate::crash_recovery::{Reason, TakeOver};
use crate::gles_composite::repaint::{Repaint, Shown, ShownCursor, Surroundings, area};
use crate::gles_composite::{
    ShmTextureCache, composite_scene_gles, render_output_capture_gles, render_window_capture_gles,
    upload_base_texture,
};
use crate::look::shaders::physical;
use crate::reload::{
    consume_reload_trigger, save_reload_checkpoint_degrading, take_reload_checkpoint,
    take_reload_request,
};
use crate::reload_guard::{ReloadGate, ReloadReply, ReloadRequest};
use crate::rules::WindowKind;
use crate::runtime_config::{ConfigFilePoller, format_local_clock_with};
use crate::scroll::Scroll;
use crate::supervisor_bridge::SupervisorBridge;
use crate::wayland_headless::PointerMotion;
use crate::wayland_headless::user_layout_folder;
use crate::wayland_headless::{
    BaseFrame, CaptureRenderError, CaptureRendering, CaptureTarget, HeadlessError,
    HeadlessWaylandServer, HeadlessWaylandState, SceneNode,
};
use crate::workspace::NewWindowSpec;
use crate::xwayland_bridge::XWaylandRuntime;

mod leftovers;
mod night_light;
mod perf;
mod power_button;
mod screen_power;
mod wake;

use self::screen_power::DisplayPower;

/// Reason the bare-metal DRM session loop terminated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionExit {
    /// Clean user logout (`Super+Shift+E`) — exit `0` back to the display manager.
    Logout,
    /// In-session live reload (`Super+Ctrl+R` or `trellis-reload`) — exit `42` so
    /// `trellis-session` immediately relaunches upgraded Trellis binaries.
    Reload,
}

/// Set to `1` to paint the whole screen in every frame instead of only what changed: to find
/// out whether a wrong picture comes from that, or for a driver that cannot do it.
const WHOLE_FRAMES_ENV: &str = "TRELLIS_WHOLE_FRAMES";

/// How frames are painted.
struct Painting {
    /// Counts the base pictures made, so that outputs notice another one.
    base_version: u64,
    /// Paint the whole screen in every frame (see [`WHOLE_FRAMES_ENV`]).
    whole_frames: bool,
}

impl Painting {
    fn from_env() -> Self {
        Self {
            base_version: 0,
            whole_frames: std::env::var_os(WHOLE_FRAMES_ENV).is_some_and(|value| value == "1"),
        }
    }
}

/// Color formats tried in priority order when creating a DRM/GBM scanout surface.
const SUPPORTED_SCANOUT_FORMATS: &[Fourcc] = &[
    Fourcc::Argb8888,
    Fourcc::Xrgb8888,
    Fourcc::Abgr8888,
    Fourcc::Xbgr8888,
];

/// Errors produced when initializing or running the bare-metal DRM/KMS backend.
#[derive(Debug, Error)]
pub enum DrmBackendError {
    /// Failed to open a `libseat` session (e.g., not running on a VT or seat daemon missing).
    #[error("failed to initialize libseat session: {0}")]
    Seat(String),

    /// No usable DRM GPU device node was found.
    #[error("no primary DRM GPU found: {0}")]
    NoGpu(String),

    /// Failed to initialize DRM, GBM, EGL, or OpenGL ES rendering.
    #[error("DRM/GBM/EGL initialization error: {0}")]
    Graphics(String),

    /// Failed to initialize `libinput` keyboard/pointer input.
    #[error("libinput initialization error: {0}")]
    Input(String),

    /// No connected display with an available CRTC and display mode was found.
    #[error("no active connected DRM displays found")]
    NoDisplays,

    /// Wayland server initialization or dispatch failure.
    #[error(transparent)]
    Wayland(#[from] HeadlessError),

    /// Event loop initialization or dispatch failure.
    #[error("event loop error: {0}")]
    EventLoop(String),
}

/// Checks whether `(mods, evdev_code)` is a bare-metal `Ctrl+Alt+F1..F12` VT-switch chord.
///
/// Returns `Some(1..=12)` when both `Ctrl` and `Alt` are held without `Super` or `Shift`,
/// and `evdev_code` matches Linux `KEY_F1..=KEY_F10` (`59..=68`) or `KEY_F11..=KEY_F12`
/// (`87..=88`).
#[must_use]
pub const fn parse_vt_switch_chord(mods: KeyModifiers, evdev_code: u32) -> Option<i32> {
    if !mods.ctrl() || !mods.alt() || mods.super_key() || mods.shift() {
        return None;
    }
    match evdev_code {
        59 => Some(1),
        60 => Some(2),
        61 => Some(3),
        62 => Some(4),
        63 => Some(5),
        64 => Some(6),
        65 => Some(7),
        66 => Some(8),
        67 => Some(9),
        68 => Some(10),
        87 => Some(11),
        88 => Some(12),
        _ => None,
    }
}

/// Selects the best display mode index from `(width, height, vrefresh_mhz, is_preferred)` tuples.
///
/// Prefers modes explicitly flagged `PREFERRED` by EDID; breaks ties by highest pixel area
/// and then highest refresh rate.
#[must_use]
pub fn select_preferred_mode_index(modes: &[(u32, u32, u32, bool)]) -> Option<usize> {
    modes
        .iter()
        .enumerate()
        .max_by_key(|&(_, &(w, h, hz, preferred))| {
            let area = u64::from(w).saturating_mul(u64::from(h));
            (preferred, area, hz)
        })
        .map(|(idx, _)| idx)
}

/// Computes an ergonomic integer `HiDPI` scale factor (`1`, `2`, or `3`) from a display's
/// physical pixel resolution `(phys_w, phys_h)` and EDID physical dimensions `(mm_w, mm_h)`.
///
/// For example, a 3000×2000 14" laptop panel (~257 DPI) selects scale `2` (logical 1500×1000
/// with native 1:1 Retina SHM rendering for scale-aware clients like `foot`). When EDID
/// omits physical dimensions (`0 × 0`), falls back to resolution heuristics (`>= 2800px` wide
/// or `>= 1800px` tall → `2`).
#[must_use]
pub fn compute_auto_output_scale(phys_w: u32, phys_h: u32, mm_w: u32, mm_h: u32) -> u32 {
    if mm_w > 0 && mm_h > 0 {
        let dpi_x = f64::from(phys_w) * 25.4 / f64::from(mm_w);
        let dpi_y = f64::from(phys_h) * 25.4 / f64::from(mm_h);
        let dpi = dpi_x.max(dpi_y);
        if dpi >= 290.0 {
            return 3;
        }
        if dpi >= 150.0 {
            return 2;
        }
        return 1;
    }
    if phys_w >= 2800 || phys_h >= 1800 {
        2
    } else {
        1
    }
}

struct ActiveDrmOutput {
    name: String,
    connector: connector::Handle,
    width: u32,
    height: u32,
    mm_width: u32,
    mm_height: u32,
    surface: GbmBufferedSurface<GbmAllocator<DrmDeviceFd>, ()>,
    flip_pending: bool,
    /// Seconds the pending flip has gone without completing (see the `screen_power` submodule).
    flip_waits: u8,
    /// The night light on this output (see the `night_light` submodule).
    night: night_light::OutputNight,
    /// What it shows, so that only what differs is painted.
    repaint: Repaint,
}

impl ActiveDrmOutput {
    /// A display that has shown nothing yet. Sizes are pixels, then millimetres.
    fn new(
        name: String,
        connector: connector::Handle,
        (width, height): (u32, u32),
        (mm_width, mm_height): (u32, u32),
        surface: GbmBufferedSurface<GbmAllocator<DrmDeviceFd>, ()>,
    ) -> Self {
        Self {
            name,
            connector,
            width,
            height,
            mm_width,
            mm_height,
            surface,
            flip_pending: false,
            flip_waits: 0,
            night: night_light::OutputNight::default(),
            repaint: Repaint::default(),
        }
    }
}

/// Pure reconciliation plan between currently active outputs and a fresh DRM connector scan.
#[derive(Debug, Default, PartialEq, Eq)]
struct HotplugPlan<C, K> {
    remove_crtcs: Vec<C>,
    add_connectors: Vec<K>,
}

impl<C, K> HotplugPlan<C, K> {
    const fn changed(&self) -> bool {
        !self.remove_crtcs.is_empty() || !self.add_connectors.is_empty()
    }
}

/// Computes which active CRTCs must be torn down and which connected connectors must be
/// initialized after a `udev` DRM change event or VT resume.
///
/// A connector whose preferred mode dimensions changed (e.g. a different monitor plugged into
/// the same port) is scheduled for both removal and re-creation so its GBM scanout buffers
/// match the new panel cleanly.
fn plan_output_hotplug<C: Copy + Eq, K: Copy + Eq>(
    current: &[(C, K, u32, u32)],
    scanned: &[(K, u32, u32)],
) -> HotplugPlan<C, K> {
    let mut remove_crtcs = Vec::new();
    let mut surviving_connectors = Vec::new();

    for &(crtc_id, conn_id, cur_w, cur_h) in current {
        let matches_scanned = scanned
            .iter()
            .any(|&(s_conn, s_w, s_h)| s_conn == conn_id && s_w == cur_w && s_h == cur_h);
        if matches_scanned {
            surviving_connectors.push(conn_id);
        } else {
            remove_crtcs.push(crtc_id);
        }
    }

    let mut add_connectors = Vec::new();
    for &(s_conn, _, _) in scanned {
        if !surviving_connectors.contains(&s_conn) && !add_connectors.contains(&s_conn) {
            add_connectors.push(s_conn);
        }
    }

    HotplugPlan {
        remove_crtcs,
        add_connectors,
    }
}

#[allow(clippy::struct_excessive_bools)]
struct DrmRuntime {
    session: LibSeatSession,
    drm: DrmDevice,
    gbm: GbmDevice<DrmDeviceFd>,
    drm_dev_id: Option<u64>,
    scale_override: Option<u32>,
    renderer: GlesRenderer,
    libinput: Libinput,
    server: HeadlessWaylandServer,
    /// `XWayland` runtime (`None` if `Xwayland` is not installed or failed to spawn).
    xwayland: Option<XWaylandRuntime>,
    supervisor: SupervisorBridge,
    /// Carries out the AI's actions that arrive over `supervisor`.
    ai_actions: crate::ai_actions::ActionServer,
    runtime_dir: PathBuf,
    config: TrellisConfig,
    config_poller: ConfigFilePoller,
    last_clock_text: String,
    /// GPU upload of the base frame (the backdrop, usually nothing else) and what it shows. It
    /// is uploaded again only when that changes, not on every layout or focus change.
    base_tex: Option<(BaseFrame, GlesTexture)>,
    painting: Painting,
    /// Per-surface cached GPU textures for `wl_shm` windows and the software cursor.
    shm_cache: ShmTextureCache,
    outputs: HashMap<crtc::Handle, ActiveDrmOutput>,
    input_devices: Vec<InputDevice>,
    keys: EvdevKeyTracker,
    active: bool,
    dirty: bool,
    /// Whether the displays are off (DPMS) or need a retry.
    power: DisplayPower,
    /// The power button and the logind lock behind it.
    power_button: power_button::ButtonState,
    /// The optional ten-second `trellis_perf` log line.
    perf_log: perf::PerfLog,
    /// When the loop wakes and ticks (see the `wake` submodule).
    wake: wake::WakeState,
    /// The supervisor could not be handed the current state; the fast tick retries.
    unsent_state: bool,
    exit_reason: Option<SessionExit>,
    /// Whether the session wrapper still waits for `XWayland`'s `DISPLAY`.
    x11_announce_due: bool,
    reload_gate: ReloadGate,
}

impl DrmRuntime {
    /// Tells `trellis-comp --session` it can start (or reconcile) autostart apps, and whether
    /// `XWayland`'s `DISPLAY` will follow.
    fn announce_ready(&mut self) {
        let display = self.server.x11_display();
        self.x11_announce_due = display.is_none() && self.xwayland.is_some();
        if let Err(err) = crate::session_wrapper::write_ready_marker(
            &self.runtime_dir,
            display,
            self.x11_announce_due,
        ) {
            warn!(error = %err, "could not write the compositor ready marker");
        }
    }

    /// One full tick: pump Wayland + `XWayland`, publish state, classify redraws, render. When
    /// it runs is decided in the `wake` submodule.
    fn on_frame_tick(&mut self) {
        let started = std::time::Instant::now();
        self.run_frame_tick();
        self.server
            .state_mut()
            .perf_stats_mut()
            .note_tick(started.elapsed());
        self.note_round(started);
    }

    fn run_frame_tick(&mut self) {
        let started = std::time::Instant::now();
        self.server.laps.start();
        if let Err(err) = self.server.pump_once() {
            warn!(error = %err, "Wayland client pump error");
        }
        let perf = self.server.state_mut().perf_stats_mut();
        perf.note_pump(started.elapsed());
        self.server.laps.lap("housekeeping");
        if let Some(ref mut xwl) = self.xwayland
            && let Err(err) = self.server.pump_xwayland(xwl)
        {
            warn!(error = %err, "XWayland pump error");
        }
        if self.x11_announce_due && self.server.x11_display().is_some() {
            self.announce_ready();
        }
        self.server.laps.lap("X11 programs");
        // Publish every tick, not only on redraw: a privacy change that couldn't be queued
        // last time keeps the fast tick and is retried within 16 ms.
        let wm = self.server.wm_state_for_bar();
        let privacy = self.server.state().core.privacy_gate().state();
        self.unsent_state = !self.supervisor.publish_if_changed(&wm, &privacy);
        self.server.laps.lap("telling the bar");
        self.ai_actions.tick(&mut self.server, &mut self.supervisor);
        // Hidden clients are not paced by drawn frames; they advance about once a second.
        if let Err(err) = self.server.send_overdue_frame_callbacks() {
            warn!(error = %err, "sending overdue frame callbacks failed");
        }
        if self.server.state_mut().take_surface_dirty() {
            self.mark_scene_dirty();
        }
        // GPU-client frames and cursor motion: reuse the cached base, GPU passes only.
        if self.server.state_mut().take_light_redraw() {
            self.dirty = true;
        }
        self.server.laps.lap("AI actions and frame signals");
        self.fulfill_captures();
        self.server.laps.lap("screenshots");
        self.wake_screens_after_suspend();
        self.tick_power_button();
        self.apply_screen_power();
        // After the displays' power, before the frame: a screen that wakes is warm at once.
        self.apply_night_light();
        self.server.laps.lap("screen power and night light");
        self.render_all_outputs();
        self.server.laps.lap("all pictures");
        self.server
            .laps
            .finish(&mut self.perf_log.record, perf::FRAME_TIME);
    }

    /// Something on screen changed (layout, focus, bar, clock, privacy, a window, ...).
    const fn mark_scene_dirty(&mut self) {
        self.dirty = true;
    }

    /// Reconciles active DRM CRTCs/surfaces against the kernel's current connected displays
    /// (called on `udev` GPU change events and `ActivateSession` resume).
    fn reconcile_drm_outputs(&mut self) {
        if !self.active {
            return;
        }
        let Ok(res) = self.drm.resource_handles() else {
            warn!("DRM hotplug scan failed: could not read resource_handles");
            return;
        };

        let scanned = scan_connected_drm_connectors(&self.drm, &res);
        let current_summary: Vec<(crtc::Handle, connector::Handle, u32, u32)> = self
            .outputs
            .iter()
            .map(|(&c, o)| (c, o.connector, o.width, o.height))
            .collect();
        let scanned_summary: Vec<(connector::Handle, u32, u32)> = scanned
            .iter()
            .map(|&(h, w, h_px, _, _)| (h, w, h_px))
            .collect();
        let plan = plan_output_hotplug(&current_summary, &scanned_summary);
        if !plan.changed() {
            return;
        }

        for crtc_handle in &plan.remove_crtcs {
            if let Some(removed) = self.outputs.remove(crtc_handle) {
                info!(output = %removed.name, "removed disconnected DRM output");
            }
        }
        if !plan.remove_crtcs.is_empty() {
            if let Err(err) = self.drm.reset_state() {
                warn!(error = %err, "DRM reset_state after hot-unplug failed");
            }
            for out in self.outputs.values_mut() {
                out.flip_pending = false;
                out.repaint.forget();
            }
        }

        let mut used_crtcs: HashSet<crtc::Handle> = self.outputs.keys().copied().collect();
        let dmabuf_formats: Vec<_> = self
            .renderer
            .egl_context()
            .dmabuf_render_formats()
            .iter()
            .copied()
            .collect();
        for (conn_handle, width, height, chosen_mode, conn) in scanned {
            if !plan.add_connectors.contains(&conn_handle) {
                continue;
            }
            if let Some((crtc_handle, output)) = create_drm_output_for_connector(
                &mut self.drm,
                &self.gbm,
                &res,
                &used_crtcs,
                &dmabuf_formats,
                (conn_handle, width, height, chosen_mode, &conn),
            ) {
                let _ = used_crtcs.insert(crtc_handle);
                let _ = self.outputs.insert(crtc_handle, output);
            }
        }

        self.sync_primary_output_to_wayland();
        self.mark_scene_dirty();
        // A display plugged in at night shows its first frame warm.
        self.apply_night_light();
        self.render_all_outputs();
    }

    fn sync_primary_output_to_wayland(&mut self) {
        let Some(primary) = primary_output(&self.outputs) else {
            warn!("all physical DRM displays disconnected; waiting for next output");
            return;
        };
        let new_scale = self
            .scale_override
            .or(self.config.display.scale)
            .map_or_else(
                || {
                    compute_auto_output_scale(
                        primary.width,
                        primary.height,
                        primary.mm_width,
                        primary.mm_height,
                    )
                },
                |s| s.clamp(1, 4),
            );
        if self
            .server
            .state_mut()
            .resize_output_scaled(primary.width, primary.height, new_scale)
        {
            info!(
                primary = %primary.name,
                width = primary.width,
                height = primary.height,
                scale = new_scale,
                "resized Wayland session after DRM output hotplug"
            );
        }
    }

    /// Leaves an answer for a waiting `trellis-reload`.
    fn answer_reload_script(&self, reply: ReloadReply<'_>) {
        if let Err(err) = crate::reload_guard::write_reply(&self.runtime_dir, reply) {
            warn!(error = %err, "could not answer trellis-reload");
        }
    }

    /// Reloads, unless that would end running programs and the user has not confirmed it
    /// ([`crate::reload_guard`]).
    ///
    /// Saves the reload checkpoint *before* committing to a reload. If it cannot be saved at
    /// all, the reload is refused and the session keeps running: restarting without a
    /// checkpoint would drop every window and any active Privacy Blackout.
    fn request_reload(&mut self, request: ReloadRequest) {
        let losses = self.server.reload_losses();
        let allowed = self
            .reload_gate
            .allows(request, &losses, std::time::Instant::now());
        self.answer_reload_script(if allowed {
            ReloadReply::Reloading
        } else {
            ReloadReply::Refused(&losses)
        });
        if !allowed {
            self.server.notify_reload_refused(&losses);
            return;
        }
        // A terminal closed just now must be really gone before the next compositor looks for
        // orphaned sessions to reattach.
        // Terminals that already closed their window but whose process hasn't exited yet are
        // not checkpointed; end their sessions now so the next compositor can't adopt them.
        self.server.end_sessions_of_closing_terminals();
        self.server
            .finish_pending_session_kills(Duration::from_secs(2));
        let ckpt = self.server.build_reload_checkpoint();
        match save_reload_checkpoint_degrading(&self.runtime_dir, &ckpt) {
            Ok(path) => {
                info!(
                    path = %path.display(),
                    terminals = ckpt.terminals.len(),
                    apps = ckpt.apps.len(),
                    "saved reload checkpoint; handing off to upgraded trellis-comp"
                );
                self.exit_reason = Some(SessionExit::Reload);
                // Anything spawned from now on would exist twice after the reload.
                self.server.freeze_spawns();
                // Politely close browsers (Firefox/Brave) so they save session state cleanly
                // without showing a crash report on relaunch, while sparing Qt6 reconnect apps.
                self.server
                    .gracefully_close_relaunch_apps(&ckpt, Duration::from_secs(3));
            }
            Err(err) => {
                warn!(error = %err, "refusing live reload: checkpoint could not be saved");
            }
        }
    }

    /// The GPU base frame, rendering and uploading it first if what it shows changed. `None`
    /// if the upload failed. Not used while the session is locked.
    fn base_texture(&mut self) -> Option<GlesTexture> {
        let privacy = self.server.state().core.privacy_gate().state();
        let ai = AiStatusState {
            provider_mode: AiProviderMode::Local,
            model_label: "drm".to_owned(),
            voice_state: if privacy.active {
                VoiceState::BlackoutSevered
            } else {
                VoiceState::Off
            },
            quota_remaining_pct: None,
            chat: trellis_proto::chat_presence::ChatPresence::default(),
        };
        self.last_clock_text = format_local_clock_with(&self.config.bar.clock_format);
        let wanted = self.server.state().base_frame(privacy, ai);
        if let Some((shown, tex)) = &self.base_tex
            && *shown == wanted
        {
            return Some(tex.clone());
        }
        match upload_base_texture(&mut self.renderer, &wanted.render()) {
            Ok(tex) => {
                self.server.state_mut().perf_stats_mut().note_base_upload();
                self.base_tex = Some((wanted, tex.clone()));
                self.painting.base_version = self.painting.base_version.wrapping_add(1);
                Some(tex)
            }
            Err(err) => {
                warn!(error = %err, "base frame upload failed");
                None
            }
        }
    }

    /// Renders queued screen captures on the GPU (so `dmabuf` windows such as games are
    /// included) and delivers them. Privacy and lock checks happen inside
    /// `take_pending_captures` / `complete_capture`, before and after rendering.
    fn fulfill_captures(&mut self) {
        let jobs = self.server.state_mut().take_pending_captures();
        if jobs.is_empty() {
            return;
        }
        for job in jobs {
            let rendered = match job.target() {
                CaptureTarget::Window(id) => {
                    let state = self.server.state();
                    match state.window_capture_scene(id) {
                        Some(scene) => render_window_capture_gles(
                            &mut self.renderer,
                            &mut self.shm_cache,
                            &scene,
                        )
                        .map_err(CaptureRenderError::Gpu),
                        None => Err(CaptureRenderError::SourceGone),
                    }
                }
                CaptureTarget::Output => match self.base_texture() {
                    Some(base_tex) => {
                        let state = self.server.state();
                        let (w, h) = state.output_size();
                        let scale = state.output_scale();
                        let phys = Size::from((
                            i32::try_from(w.saturating_mul(scale)).unwrap_or(1),
                            i32::try_from(h.saturating_mul(scale)).unwrap_or(1),
                        ));
                        render_output_capture_gles(
                            &mut self.renderer,
                            phys,
                            Some(&base_tex),
                            &mut self.shm_cache,
                            state,
                            job.paint_cursors(),
                        )
                        .map_err(CaptureRenderError::Gpu)
                    }
                    None => Err(CaptureRenderError::Gpu(
                        "base frame upload failed".to_owned(),
                    )),
                },
            };
            self.server.state_mut().complete_capture(&job, rendered);
        }
        if let Err(err) = self.server.flush_clients() {
            warn!(error = %err, "flushing capture results failed");
        }
    }

    fn render_all_outputs(&mut self) {
        if !self.active || !self.dirty || self.power.off {
            return;
        }
        let privacy = self.server.state().core.privacy_gate().state();
        let wm = self.server.wm_state_for_bar();
        self.unsent_state = !self.supervisor.publish_if_changed(&wm, &privacy);
        // Animations are drawn for the moment of this frame, not of the last pump.
        self.server.state_mut().tick_look();
        let locked = self.server.state().is_session_locked();
        let base_tex = if locked { None } else { self.base_texture() };
        if base_tex.is_none() && !locked {
            return;
        }
        let output_scale = self.server.state().output_scale();

        let privacy_col =
            RgbaColor::parse_hex("privacy_indicator", &self.config.theme.privacy_indicator)
                .unwrap_or(RgbaColor {
                    r: 0xc4,
                    g: 0x5c,
                    b: 0x5c,
                    a: 255,
                });
        let privacy_border = (
            u32::from(self.config.privacy.indicator_border_px).saturating_mul(output_scale),
            privacy_col,
        );

        let mut any_still_waiting = false;
        let mut frame_times = Vec::new();
        let mut unchanged = false;
        let wayland_state = self.server.state();
        let picture = Picture {
            base: base_tex.as_ref(),
            base_version: self.painting.base_version,
            state: wayland_state,
            scene: wayland_state.scene(),
            privacy_active: privacy.active,
            privacy_border,
        };

        for out in self.outputs.values_mut() {
            if out.flip_pending {
                any_still_waiting = true;
                continue;
            }
            if self.painting.whole_frames {
                out.repaint.forget();
            }
            let started = std::time::Instant::now();
            match render_one_output(&mut self.renderer, out, &mut self.shm_cache, &picture) {
                Ok(None) => unchanged = true,
                Ok(Some(painted)) => frame_times.push((started.elapsed(), painted)),
                Err(err) => {
                    warn!(output = %out.name, error = %err, "DRM output frame render failed");
                    out.repaint.forget();
                    self.power.render_failed = true;
                }
            }
        }

        let uploaded = self.shm_cache.take_uploaded_bytes();
        let drawn = !frame_times.is_empty();
        let perf = self.server.state_mut().perf_stats_mut();
        perf.note_shm_upload(uploaded);
        for (took, painted) in frame_times {
            perf.note_frame(took, painted.submit, painted.pixels);
            self.perf_log
                .record
                .note("one picture", took, perf::FRAME_TIME);
        }
        match clients_after(drawn, unchanged, any_still_waiting) {
            Clients::Draw => {
                let _ = self.server.send_frame_callbacks();
            }
            Clients::DrawLater => {
                perf.note_frame_skipped();
                self.server.state_mut().frame_not_needed();
            }
            Clients::Wait => {}
        }
        self.dirty = any_still_waiting;
    }
}

/// What the clients hear after an attempt to draw.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Clients {
    /// Their picture is on its way to the screen: they may draw the next one.
    Draw,
    /// Nothing differed, so no page flip will pace them: a little later.
    DrawLater,
    /// Nothing: the picture before is still on its way, and the page flip draws this one. Told
    /// to go on now, they would draw pictures that nobody sees.
    Wait,
}

/// `drawn`: on some output. `waiting`: some output still waits for its page flip. Neither, and
/// not `unchanged` either, is an output that failed.
const fn clients_after(drawn: bool, unchanged: bool, waiting: bool) -> Clients {
    match (drawn, unchanged, waiting) {
        (true, ..) | (false, false, false) => Clients::Draw,
        (false, true, _) => Clients::DrawLater,
        (false, false, true) => Clients::Wait,
    }
}

/// What the outputs are to show.
struct Picture<'a> {
    base: Option<&'a GlesTexture>,
    base_version: u64,
    state: &'a HeadlessWaylandState,
    scene: Vec<SceneNode<'a>>,
    privacy_active: bool,
    privacy_border: (u32, RgbaColor),
}

/// A frame that is on its way to the screen.
#[derive(Debug, Clone, Copy)]
struct Painted {
    pixels: u64,
    /// How long it took to get a buffer and to hand it over.
    submit: std::time::Duration,
}

/// Paints what differs from the last frame and queues the page flip. `None`: nothing differs,
/// so there is no new frame.
fn render_one_output(
    renderer: &mut GlesRenderer,
    out: &mut ActiveDrmOutput,
    shm_cache: &mut ShmTextureCache,
    picture: &Picture<'_>,
) -> Result<Option<Painted>, String> {
    let output = Rect {
        x: 0,
        y: 0,
        width: out.width,
        height: out.height,
    };
    let state = picture.state;
    let next = Shown::new(
        &picture.scene,
        Surroundings {
            output,
            locked: state.is_session_locked(),
            base: picture.base_version,
            ring: picture.privacy_active.then_some(picture.privacy_border),
            cursor: Some(ShownCursor {
                shape: state.cursor_shape(),
                rect: state.cursor_rect(),
            }),
        },
    );
    let changes = out.repaint.changes(&next, &picture.scene);
    if changes.is_empty() {
        return Ok(None);
    }
    let started = std::time::Instant::now();
    let (mut dmabuf, age) = out
        .surface
        .next_buffer()
        .map_err(|err| format!("next_buffer failed: {err}"))?;
    let mut submit = started.elapsed();
    let age = if out.night.tints() { 0 } else { age };
    let places = out.repaint.places(&changes, age, output);

    let out_w = i32::try_from(out.width).unwrap_or(1920);
    let out_h = i32::try_from(out.height).unwrap_or(1080);
    let phys_size: Size<i32, Physical> = Size::from((out_w, out_h));
    let _ = shm_cache.take_import_failed();

    let draw = |renderer: &mut GlesRenderer, target: &mut GlesTarget<'_>| {
        composite_scene_gles(
            renderer,
            target,
            phys_size,
            Transform::Normal,
            picture.base,
            shm_cache,
            state,
            &picture.scene,
            &places,
            picture.privacy_active,
            picture.privacy_border,
            true,
        )
    };
    // Straight to the screen, or by way of the night light's pass on an output without a
    // gamma table (the `night_light` submodule).
    let sync = out.night.render(renderer, &mut dmabuf, phys_size, draw)?;

    // The panel may fetch only what changed (`FB_DAMAGE_CLIPS`).
    let started = std::time::Instant::now();
    let fetched = changes.iter().copied().map(physical).collect();
    out.surface
        .queue_buffer(Some(sync), Some(fetched), ())
        .map_err(|err| format!("queue_buffer failed: {err}"))?;
    submit += started.elapsed();
    out.flip_pending = true;
    if shm_cache.take_import_failed() {
        // Something is missing in the picture: do not take it for shown.
        out.repaint.forget();
    } else {
        out.repaint.shown(next, changes);
    }
    Ok(Some(Painted {
        pixels: places.iter().copied().map(area).sum(),
        submit,
    }))
}

fn scan_connected_drm_connectors(
    drm: &DrmDevice,
    res: &smithay::reexports::drm::control::ResourceHandles,
) -> Vec<(
    connector::Handle,
    u32,
    u32,
    smithay::reexports::drm::control::Mode,
    connector::Info,
)> {
    let mut scanned = Vec::new();
    for &conn_handle in res.connectors() {
        let Ok(conn) = drm.get_connector(conn_handle, true) else {
            continue;
        };
        if conn.state() != connector::State::Connected {
            continue;
        }
        let modes = conn.modes();
        let mode_specs: Vec<(u32, u32, u32, bool)> = modes
            .iter()
            .map(|m| {
                let (w, h) = m.size();
                (
                    u32::from(w),
                    u32::from(h),
                    m.vrefresh(),
                    m.mode_type().contains(ModeTypeFlags::PREFERRED),
                )
            })
            .collect();
        let Some(mode_idx) = select_preferred_mode_index(&mode_specs) else {
            continue;
        };
        let Some(&mode) = modes.get(mode_idx) else {
            continue;
        };
        let (mw, mh) = mode.size();
        scanned.push((conn_handle, u32::from(mw), u32::from(mh), mode, conn));
    }
    scanned
}

fn create_drm_output_for_connector(
    drm: &mut DrmDevice,
    gbm: &GbmDevice<DrmDeviceFd>,
    res: &smithay::reexports::drm::control::ResourceHandles,
    used_crtcs: &HashSet<crtc::Handle>,
    dmabuf_formats: &[smithay::backend::allocator::Format],
    (conn_handle, width, height, chosen_mode, conn): (
        connector::Handle,
        u32,
        u32,
        smithay::reexports::drm::control::Mode,
        &connector::Info,
    ),
) -> Option<(crtc::Handle, ActiveDrmOutput)> {
    let Some(crtc_handle) = conn.encoders().iter().find_map(|&enc_handle| {
        let enc = drm.get_encoder(enc_handle).ok()?;
        res.filter_crtcs(enc.possible_crtcs())
            .into_iter()
            .find(|c| !used_crtcs.contains(c))
    }) else {
        warn!(
            ?conn_handle,
            "no free CRTC available for hot-plugged output"
        );
        return None;
    };

    let drm_surface = match drm.create_surface(crtc_handle, chosen_mode, &[conn_handle]) {
        Ok(s) => s,
        Err(err) => {
            warn!(?conn_handle, error = %err, "failed creating hot-plugged DRM surface");
            return None;
        }
    };
    let allocator = GbmAllocator::new(
        gbm.clone(),
        GbmBufferFlags::RENDERING | GbmBufferFlags::SCANOUT,
    );
    let gbm_surface = match GbmBufferedSurface::new(
        drm_surface,
        allocator,
        SUPPORTED_SCANOUT_FORMATS,
        dmabuf_formats.iter().copied(),
    ) {
        Ok(s) => s,
        Err(err) => {
            warn!(?conn_handle, error = %err, "failed creating hot-plugged GBM surface");
            return None;
        }
    };
    let (mm_width, mm_height) = conn.size().unwrap_or((0, 0));
    let name = format!("{:?}-{}", conn.interface(), conn.interface_id());
    info!(
        output = %name,
        width,
        height,
        mm_width,
        mm_height,
        refresh = chosen_mode.vrefresh(),
        "hot-plugged physical DRM output"
    );
    Some((
        crtc_handle,
        ActiveDrmOutput::new(
            name,
            conn_handle,
            (width, height),
            (mm_width, mm_height),
            gbm_surface,
        ),
    ))
}

fn resolve_main_render_device(gpu_path: &Path, drm: &DrmDevice) -> Option<u64> {
    DrmNode::from_path(gpu_path)
        .ok()
        .and_then(|node| {
            node.node_with_type(NodeType::Render)
                .and_then(Result::ok)
                .or(Some(node))
        })
        .map(|node| node.dev_id())
        .or_else(|| drm.device_fd().dev_id().ok())
}

fn open_udev_hotplug_monitor(seat_name: &str) -> Option<UdevBackend> {
    match UdevBackend::new(seat_name) {
        Ok(backend) => Some(backend),
        Err(err) => {
            warn!(error = %err, "udev hotplug monitor unavailable; continuing without live output hotplug");
            None
        }
    }
}

fn resolve_primary_gpu(seat: &str) -> Result<PathBuf, DrmBackendError> {
    if let Ok(Some(path)) = udev::primary_gpu(seat) {
        return Ok(path);
    }
    let fallback = PathBuf::from("/dev/dri/card0");
    if fallback.exists() {
        return Ok(fallback);
    }
    Err(DrmBackendError::NoGpu(format!(
        "udev returned no primary GPU for seat '{seat}' and /dev/dri/card0 does not exist"
    )))
}

fn initialize_outputs(
    drm: &mut DrmDevice,
    gbm: &GbmDevice<DrmDeviceFd>,
    egl_context: &EGLContext,
) -> Result<HashMap<crtc::Handle, ActiveDrmOutput>, DrmBackendError> {
    let res = drm
        .resource_handles()
        .map_err(|err| DrmBackendError::Graphics(format!("DRM resource_handles failed: {err}")))?;

    let mut used_crtcs: HashSet<crtc::Handle> = HashSet::new();
    let mut outputs: HashMap<crtc::Handle, ActiveDrmOutput> = HashMap::new();
    let dmabuf_formats: Vec<_> = egl_context
        .dmabuf_render_formats()
        .iter()
        .copied()
        .collect();

    for &conn_handle in res.connectors() {
        let Ok(conn) = drm.get_connector(conn_handle, true) else {
            continue;
        };
        if conn.state() != connector::State::Connected {
            continue;
        }
        let modes = conn.modes();
        let mode_specs: Vec<(u32, u32, u32, bool)> = modes
            .iter()
            .map(|m| {
                let (w, h) = m.size();
                (
                    u32::from(w),
                    u32::from(h),
                    m.vrefresh(),
                    m.mode_type().contains(ModeTypeFlags::PREFERRED),
                )
            })
            .collect();
        let Some(mode_idx) = select_preferred_mode_index(&mode_specs) else {
            continue;
        };
        let Some(&chosen_mode) = modes.get(mode_idx) else {
            continue;
        };

        let running = leftovers::running_crtc(drm, &conn).filter(|c| !used_crtcs.contains(c));
        let chosen_crtc = running.or_else(|| {
            conn.encoders().iter().find_map(|&enc_handle| {
                let enc = drm.get_encoder(enc_handle).ok()?;
                res.filter_crtcs(enc.possible_crtcs())
                    .into_iter()
                    .find(|c| !used_crtcs.contains(c))
            })
        });
        let Some(crtc_handle) = chosen_crtc else {
            continue;
        };

        let drm_surface = match drm.create_surface(crtc_handle, chosen_mode, &[conn_handle]) {
            Ok(s) => s,
            Err(err) => {
                warn!(?conn_handle, error = %err, "failed creating DRM surface");
                continue;
            }
        };

        let allocator = GbmAllocator::new(
            gbm.clone(),
            GbmBufferFlags::RENDERING | GbmBufferFlags::SCANOUT,
        );
        let gbm_surface = match GbmBufferedSurface::new(
            drm_surface,
            allocator,
            SUPPORTED_SCANOUT_FORMATS,
            dmabuf_formats.iter().copied(),
        ) {
            Ok(s) => s,
            Err(err) => {
                warn!(?conn_handle, error = %err, "failed creating GBM buffered surface");
                continue;
            }
        };

        let (mw, mh) = chosen_mode.size();
        let (mm_width, mm_height) = conn.size().unwrap_or((0, 0));
        let name = format!("{:?}-{}", conn.interface(), conn.interface_id());
        info!(
            output = %name,
            width = mw,
            height = mh,
            mm_width,
            mm_height,
            refresh = chosen_mode.vrefresh(),
            "initialized physical DRM output"
        );
        let _ = used_crtcs.insert(crtc_handle);
        let _ = outputs.insert(
            crtc_handle,
            ActiveDrmOutput::new(
                name,
                conn_handle,
                (u32::from(mw), u32::from(mh)),
                (mm_width, mm_height),
                gbm_surface,
            ),
        );
    }

    if outputs.is_empty() {
        return Err(DrmBackendError::NoDisplays);
    }
    Ok(outputs)
}

fn register_event_sources(
    handle: &smithay::reexports::calloop::LoopHandle<'_, DrmRuntime>,
    session_notifier: smithay::backend::session::libseat::LibSeatSessionNotifier,
    drm_notifier: smithay::backend::drm::DrmDeviceNotifier,
    udev_backend: Option<UdevBackend>,
    libinput_backend: LibinputInputBackend,
) -> Result<(), DrmBackendError> {
    handle
        .insert_source(session_notifier, |event, (), state| match event {
            SessionEvent::PauseSession => {
                state.wake.note_event();
                info!("libseat paused session; suspending input and DRM");
                state.active = false;
                state.keys.reset();
                state.server.talk_loses_input();
                state.server.state_mut().release_all_pressed_keys();
                state.server.state_mut().drag_loses_input();
                state.libinput.suspend();
                state.drm.pause();
            }
            SessionEvent::ActivateSession => {
                state.wake.note_event();
                info!("libseat activated session; resuming input and DRM");
                let _ = state.libinput.resume();
                if let Err(err) = state.drm.activate(true) {
                    warn!(error = %err, "DRM resume failed");
                }
                state.active = true;
                state.screens_after_vt_switch();
                state.reconcile_drm_outputs();
                state.mark_scene_dirty();
            }
        })
        .map_err(|err| DrmBackendError::EventLoop(err.to_string()))?;

    if let Some(udev_src) = udev_backend {
        handle
            .insert_source(udev_src, |event, (), state| {
                state.wake.note_event();
                if let UdevEvent::Changed { device_id } = event
                    && state.drm_dev_id.is_none_or(|id| id == device_id)
                {
                    state.reconcile_drm_outputs();
                }
            })
            .map_err(|err| DrmBackendError::EventLoop(err.to_string()))?;
    }

    handle
        .insert_source(drm_notifier, |event, _meta, state| match event {
            DrmEvent::VBlank(crtc_handle) => {
                if let Some(out) = state.outputs.get_mut(&crtc_handle) {
                    let _ = out.surface.frame_submitted();
                    out.flip_pending = false;
                    out.flip_waits = 0;
                }
                if state.dirty {
                    state.render_all_outputs();
                }
            }
            DrmEvent::Error(err) => {
                warn!(error = %err, "DRM device event error");
            }
        })
        .map_err(|err| DrmBackendError::EventLoop(err.to_string()))?;

    handle
        .insert_source(libinput_backend, |event, (), state| {
            state.wake.note_event();
            handle_libinput_event(event, state);
        })
        .map_err(|err| DrmBackendError::EventLoop(err.to_string()))?;

    // No frame timer: the main loop ticks when something wakes it or a tick falls due (see
    // the `wake` submodule).
    handle
        .insert_source(
            Timer::from_duration(Duration::from_secs(1)),
            |_, (), state| {
                state.wake.note_event();
                state.handle_one_second_tick();
                TimeoutAction::ToDuration(Duration::from_secs(1))
            },
        )
        .map_err(|err| DrmBackendError::EventLoop(err.to_string()))?;

    Ok(())
}

impl DrmRuntime {
    fn handle_one_second_tick(&mut self) {
        self.report_perf();
        self.recover_displays();
        let now_clock = format_local_clock_with(&self.config.bar.clock_format);
        if now_clock != self.last_clock_text {
            self.last_clock_text = now_clock;
            self.mark_scene_dirty();
        }
        if let Some(updated_cfg) = self.config_poller.poll_changed(&self.config) {
            if let Err(err) = self.server.state_mut().apply_config(updated_cfg.clone()) {
                warn!(error = %err, "failed applying hot-reloaded trellis.toml");
            } else {
                self.config = updated_cfg;
                info!(
                    idle_lock_timeout_secs = self.config.privacy.idle_lock_timeout_secs,
                    "applied hot-reloaded trellis.toml settings"
                );
                for dev in &mut self.input_devices {
                    configure_input_device(dev, &self.config.input);
                }
                self.mark_scene_dirty();
            }
        }
        if let Some(mistake) = self.config_poller.take_mistake() {
            self.server
                .notify_user("Your settings were not taken over", &mistake);
        }
        if let Some(request) = take_reload_request(&self.runtime_dir) {
            let state = self.server.state();
            if state.is_session_locked() || state.awaits_lock() {
                warn!("ignoring trellis-reload trigger while the session is locked or locking");
                self.answer_reload_script(ReloadReply::Locked);
            } else {
                self.request_reload(request);
            }
        }
    }
}

fn configure_input_device(
    device: &mut InputDevice,
    input_cfg: &trellis_proto::config::InputConfig,
) {
    if device.config_tap_finger_count() > 0 {
        let _ = device.config_tap_set_enabled(input_cfg.touchpad_tap_to_click);
        let _ = device.config_tap_set_drag_enabled(input_cfg.touchpad_tap_to_click);
        let _ = device.config_dwt_set_enabled(true);
        if device.config_scroll_has_natural_scroll() {
            let _ =
                device.config_scroll_set_natural_scroll_enabled(input_cfg.touchpad_natural_scroll);
        }
    }
    // Never force a click method: forcing clickfinger turned a bottom-right-corner press (the
    // libinput/GNOME/KDE default "button areas" on most clickpads) into a LEFT click, so
    // apps never saw right-clicks (e.g. no Firefox context menus).
    let method = match input_cfg.touchpad_click_method {
        trellis_proto::config::TouchpadClickMethod::Default => device.config_click_default_method(),
        trellis_proto::config::TouchpadClickMethod::ButtonAreas => Some(ClickMethod::ButtonAreas),
        trellis_proto::config::TouchpadClickMethod::Clickfinger => Some(ClickMethod::Clickfinger),
    };
    if let Some(method) = method {
        let _ = device.config_click_set_method(method);
    }
}

fn handle_libinput_event(event: InputEvent<LibinputInputBackend>, state: &mut DrmRuntime) {
    match event {
        InputEvent::DeviceAdded { mut device } => {
            configure_input_device(&mut device, &state.config.input);
            info!(
                device = device.name(),
                tap_fingers = device.config_tap_finger_count(),
                natural_scroll = state.config.input.touchpad_natural_scroll,
                "configured libinput input device"
            );
            state.input_devices.push(device);
        }
        InputEvent::DeviceRemoved { device } => {
            state.input_devices.retain(|d| d != &device);
        }
        InputEvent::Keyboard { event } => {
            let xkb_keycode = event.key_code().raw();
            let evdev = xkb_keycode.saturating_sub(8);
            let key_state = event.state();
            let pressed = key_state == KeyState::Pressed;
            let mods_before = state.keys.modifiers();

            if pressed && let Some(vt) = parse_vt_switch_chord(mods_before, evdev) {
                info!(vt, "switching virtual terminal via Ctrl+Alt+Fn");
                if let Err(err) = state.session.change_vt(vt) {
                    warn!(vt, error = %err, "VT switch failed");
                }
                return;
            }

            // Volume, brightness and media keys: handled here, before chords and clients,
            // and swallowed on release too. They work while locked.
            if let Some(key) = crate::media_keys::MediaKey::from_evdev(evdev) {
                if pressed {
                    state.server.run_media_key(key);
                }
                return;
            }

            if state.take_power_key(evdev, pressed) {
                return;
            }

            if state.swallow_waking_key(xkb_keycode, key_state) {
                return;
            }

            if let Some((mods, sym)) = state.keys.handle_evdev(evdev, pressed)
                && let Ok(Some(outcome)) = state.server.key_chord(mods, sym, xkb_keycode)
            {
                match outcome {
                    ActionOutcome::ExitRequested => {
                        state.exit_reason = Some(SessionExit::Logout);
                    }
                    ActionOutcome::ReloadRequested => state.request_reload(ReloadRequest::Chord),
                    _ => {}
                }
                state.mark_scene_dirty();
                return;
            }

            let _ = state.server.forward_key_event(xkb_keycode, key_state);
        }
        InputEvent::PointerMotion { event } => {
            let _ = state.server.handle_pointer_motion(&PointerMotion {
                delta: (event.delta_x(), event.delta_y()),
                unaccelerated: (event.delta_x_unaccel(), event.delta_y_unaccel()),
                utime: event.time_usec(),
            });
            state.dirty = true;
        }
        InputEvent::PointerMotionAbsolute { event } => {
            let (out_w, out_h) = state.server.state().output_size();
            let pos = event.position_transformed(Size::from((
                i32::try_from(out_w).unwrap_or(1920),
                i32::try_from(out_h).unwrap_or(1080),
            )));
            let _ = state.server.handle_pointer_absolute(pos.x, pos.y);
            state.dirty = true;
        }
        InputEvent::PointerButton { event } => {
            let _ = state
                .server
                .handle_pointer_button(event.button_code(), event.state());
            state.mark_scene_dirty();
        }
        InputEvent::PointerAxis { event } => {
            let _ = state
                .server
                .handle_pointer_axis(&Scroll::from_event(&event));
        }
        other => state.note_other_input(&other),
    }
}

fn seed_drm_placeholders(server: &mut HeadlessWaylandServer, wayland_display: &str) {
    let (logical_w, logical_h) = server.state().output_size();
    server.state_mut().seed_starter_placeholders(vec![
        NewWindowSpec {
            app_id: "trellis-drm".to_owned(),
            title: format!("TRELLIS DESKTOP DRM  WAYLAND_DISPLAY={wayland_display}"),
            initial_size: (logical_w / 2, logical_h / 2),
            kind: WindowKind::Normal,
            parent_terminal_id: None,
        },
        NewWindowSpec {
            app_id: "trellis-hints".to_owned(),
            title: "SUPER+ENTER FOOT  SUPER+M/T/F  SUPER+SHIFT+P PRIVACY  SUPER+SHIFT+E LOGOUT"
                .to_owned(),
            initial_size: (logical_w / 2, logical_h / 2),
            kind: WindowKind::Normal,
            parent_terminal_id: None,
        },
    ]);
}

fn finalize_drm_exit(runtime: &mut DrmRuntime) -> SessionExit {
    let reason = runtime.exit_reason.unwrap_or(SessionExit::Logout);
    runtime.power_button.finish(reason, &runtime.runtime_dir);
    if reason == SessionExit::Logout {
        // Logging out ends the shells too, unless the user asked to keep them; then the next
        // login reattaches them (`adopt_orphan_terminal_sessions`), as after a reload.
        if runtime.config.session.keep_terminals_on_logout {
            info!("keeping terminal sessions for the next login");
        } else {
            runtime.server.end_all_terminal_sessions();
        }
        // The next login starts from `privacy.stay_awake_default`, without a logind lock.
        runtime.server.end_stay_awake();
        // Whatever shows next on these screens (the display manager) is not warm.
        runtime.reset_night_light();
        runtime.server.end_night_light();
        // A reload requested in the same dispatch may have saved a checkpoint already; it must
        // not resurrect this session's windows at the next login.
        let _ = take_reload_checkpoint(&runtime.runtime_dir);
        info!("Trellis Desktop bare-metal DRM session exited cleanly");
    } else {
        // The screens keep their colour over a reload; the next compositor takes the mode.
        runtime.server.hand_over_night_light();
    }
    if reason == SessionExit::Reload
        && let Some(lock) = runtime.server.hand_over_stay_awake()
    {
        // Between the two compositors a helper keeps sleep blocked, or a closed lid suspends.
        let helper = crate::awake_reload::helper_program();
        if let Err(err) = crate::awake_reload::spawn_holder(&helper, &runtime.runtime_dir, lock) {
            warn!(error = %err, helper = %helper.display(), "sleep is not blocked during this reload");
        }
    }
    reason
}

/// Where the DRM compositor serves Wayland clients.
struct DrmSocket<'a> {
    runtime_dir: &'a Path,
    wayland_display: &'a str,
    inherited: Inherited,
}

/// What `trellis-comp --session`, which outlives every reload, hands to each compositor.
#[derive(Debug, Default)]
pub struct Inherited {
    /// The Wayland socket, or `None` to bind our own.
    pub listener: Option<UnixListener>,
    /// The channel to the clipboard keeper ([`crate::clipboard_process`]), or `None` for a
    /// session without one.
    pub clip_channel: Option<OwnedFd>,
    /// Where to say what guards the user ([`crate::crash_recovery`]).
    pub guard_channel: Option<OwnedFd>,
    /// What to take over from the compositor before this one.
    pub take_over: Option<TakeOver>,
}

impl Inherited {
    /// Whether the compositor before this one crashed.
    fn after_crash(&self) -> bool {
        self.take_over
            .is_some_and(|over| over.reason != Reason::Reload)
    }
}

/// Deterministic primary output (sets the logical size and `HiDPI` scale): the built-in panel
/// (`eDP*`/`LVDS*`/`DSI*`) if present, otherwise the alphabetically first connector, so the
/// choice never changes between boots or reloads.
fn primary_output(outputs: &HashMap<crtc::Handle, ActiveDrmOutput>) -> Option<&ActiveDrmOutput> {
    outputs.values().min_by_key(|o| {
        let internal = ["eDP", "LVDS", "DSI"].iter().any(|p| o.name.starts_with(p));
        (!internal, o.name.clone())
    })
}

/// Opens the `libseat` session, retrying briefly: during a live reload the previous
/// compositor may not have released the seat yet when the new one starts.
fn acquire_seat_with_retry() -> Result<
    (
        LibSeatSession,
        smithay::backend::session::libseat::LibSeatSessionNotifier,
    ),
    DrmBackendError,
> {
    let mut last_err = String::new();
    for attempt in 0..10_u32 {
        match LibSeatSession::new() {
            Ok(pair) => return Ok(pair),
            Err(err) => {
                last_err = err.to_string();
                warn!(attempt, error = %last_err, "libseat session not available yet; retrying");
                std::thread::sleep(Duration::from_millis(200));
            }
        }
    }
    Err(DrmBackendError::Seat(last_err))
}

fn initialize_wayland_for_drm(
    socket: DrmSocket<'_>,
    config: &TrellisConfig,
    main_device: Option<u64>,
    renderer: &GlesRenderer,
    outputs: &HashMap<crtc::Handle, ActiveDrmOutput>,
    scale_override: Option<u32>,
) -> Result<(HeadlessWaylandServer, Option<XWaylandRuntime>), DrmBackendError> {
    let DrmSocket {
        runtime_dir,
        wayland_display,
        inherited,
    } = socket;
    let (primary_w, primary_h, mm_w, mm_h) = primary_output(outputs)
        .map_or((1920, 1080, 0, 0), |o| {
            (o.width, o.height, o.mm_width, o.mm_height)
        });
    let output_scale = scale_override.or(config.display.scale).map_or_else(
        || compute_auto_output_scale(primary_w, primary_h, mm_w, mm_h),
        |s| s.clamp(1, 4),
    );
    info!(
        primary_w,
        primary_h, mm_w, mm_h, output_scale, "selected DRM HiDPI output scale"
    );

    let mut server = match inherited.listener {
        // Socket held by `trellis-comp --session`: it survives this compositor's reloads.
        Some(listener) => HeadlessWaylandServer::from_listener(
            runtime_dir,
            wayland_display,
            listener,
            config.clone(),
            primary_w,
            primary_h,
            output_scale,
        )?,
        None => HeadlessWaylandServer::bind_in_dir_scaled(
            runtime_dir,
            wayland_display,
            config.clone(),
            primary_w,
            primary_h,
            output_scale,
        )?,
    };

    let dmabuf_formats: Vec<_> = renderer.dmabuf_formats().into_iter().collect();
    server.enable_dmabuf(main_device, &dmabuf_formats);
    // Before any program can connect.
    server.enable_crash_recovery(inherited.guard_channel, inherited.take_over);
    // Screen capture for trusted desktop tools (`trellis-shot`), rendered on the GPU so
    // `dmabuf` windows are included. A failure only disables capture.
    server.set_capture_rendering(CaptureRendering::Backend);
    if let Err(err) = server.enable_capture_socket() {
        warn!(error = %err, "screen capture socket unavailable");
    }
    // The clipboard keeper (`trellis-clip`), started by the wrapper.
    if let Some(channel) = inherited.clip_channel {
        server.enable_clipboard_keeper(channel);
    }
    let xwayland = server.start_xwayland(true, Duration::from_millis(600));

    // Terminals live in shpool sessions so their shells survive `trellis-reload`.
    server.set_terminal_persistence(true);
    // `trellis-awake` and the stay-awake chords; `sleep` holds a real logind inhibitor.
    server.enable_stay_awake(
        runtime_dir,
        Box::new(crate::stay_awake::ThreadedSleepBlocker::logind()),
    );
    server.serve_screensaver(None);
    server.set_battery_reader(crate::battery::sysfs_battery());
    let board = crate::notice_board::NoticeBoard::start(None)
        .inspect_err(|err| warn!(error = %err, "battery warnings cannot be shown"))
        .ok();
    server.enable_low_battery(crate::battery::sysfs_battery(), board);
    // `trellis-night` and `Super+Shift+N`; the screens are set in the `night_light` submodule.
    server.enable_night_light(runtime_dir, trellis_proto::night_light::NightMeans::Gamma);
    server.enable_power_actions(
        crate::logind::LogindBus::system(),
        power_button::user_lingers(),
    );
    server.enable_locked_hint(crate::logind::LogindBus::system());
    server.enable_screen_power();
    server.state().load_title_font();
    let _ = consume_reload_trigger(runtime_dir);
    // In safe mode neither the user's layouts nor a checkpoint saved right before the crash: they
    // may be the cause.
    let safe_mode = inherited.take_over.is_some_and(TakeOver::safe_mode);
    if let Some(dir) = user_layout_folder().filter(|_| !safe_mode) {
        server.enable_layout_folder(dir);
    }
    if let Some(ckpt) = take_reload_checkpoint(runtime_dir).filter(|_| !safe_mode) {
        info!(
            terminals = ckpt.terminals.len(),
            selected_tags = ckpt.selected_tags,
            privacy_blackout = ckpt.user_privacy_blackout,
            "restoring Trellis Desktop session after live hot-reload"
        );
        server.apply_reload_checkpoint(&ckpt);
    } else {
        seed_drm_placeholders(&mut server, wayland_display);
    }
    // Shells that outlived a crash (or were dropped from the checkpoint) come back too.
    server.adopt_orphan_terminal_sessions();
    Ok((server, xwayland))
}

/// Runs the bare-metal DRM/KMS + `libseat` + `libinput` Wayland compositor until clean exit
/// (`Super+Shift+E` → [`SessionExit::Logout`]) or live reload (`Super+Ctrl+R` / `trellis-reload`
/// → [`SessionExit::Reload`]).
///
/// # Errors
///
/// Returns [`DrmBackendError`] if seat acquisition, GPU/DRM initialization, `libinput` setup,
/// or event-loop dispatch fails.
pub fn run_drm_session(
    runtime_dir: &Path,
    wayland_display: &str,
    config: &TrellisConfig,
    scale_override: Option<u32>,
    inherited: Inherited,
) -> Result<SessionExit, DrmBackendError> {
    let power_button =
        power_button::ButtonState::start(runtime_dir, config.input.power_button_menu);
    let (mut session, session_notifier) = acquire_seat_with_retry()?;
    let seat_name = session.seat();
    let gpu_path = resolve_primary_gpu(&seat_name)?;

    let raw_fd = session
        .open(
            &gpu_path,
            OFlags::RDWR | OFlags::CLOEXEC | OFlags::NOCTTY | OFlags::NONBLOCK,
        )
        .map_err(|err| DrmBackendError::Graphics(format!("session.open GPU failed: {err}")))?;
    let drm_fd = DrmDeviceFd::new(DeviceFd::from(raw_fd));

    let (mut drm, drm_notifier) = leftovers::open(drm_fd.clone(), !inherited.after_crash())?;
    let gbm = GbmDevice::new(drm_fd)
        .map_err(|err| DrmBackendError::Graphics(format!("GbmDevice::new failed: {err}")))?;

    // SAFETY: `gbm` is a valid, open GBM DRM device handle created from an active seat FD.
    let egl_display = unsafe { EGLDisplay::new(gbm.clone()) }
        .map_err(|err| DrmBackendError::Graphics(format!("EGLDisplay::new failed: {err}")))?;
    let egl_context = EGLContext::new(&egl_display)
        .map_err(|err| DrmBackendError::Graphics(format!("EGLContext::new failed: {err}")))?;

    let outputs = initialize_outputs(&mut drm, &gbm, &egl_context)?;

    // SAFETY: `egl_context` is freshly constructed and exclusively owned by this GlesRenderer.
    let renderer = unsafe { GlesRenderer::new(egl_context) }
        .map_err(|err| DrmBackendError::Graphics(format!("GlesRenderer::new failed: {err}")))?;

    let main_device = resolve_main_render_device(&gpu_path, &drm);

    let (server, xwayland) = initialize_wayland_for_drm(
        DrmSocket {
            runtime_dir,
            wayland_display,
            inherited,
        },
        config,
        main_device,
        &renderer,
        &outputs,
        scale_override,
    )?;

    let mut libinput = Libinput::new_with_udev(LibinputSessionInterface::from(session.clone()));
    libinput
        .udev_assign_seat(&seat_name)
        .map_err(|()| DrmBackendError::Input(format!("failed assigning seat '{seat_name}'")))?;
    let libinput_backend = LibinputInputBackend::new(libinput.clone());

    let udev_backend = open_udev_hotplug_monitor(&seat_name);

    let mut event_loop: EventLoop<'_, DrmRuntime> =
        EventLoop::try_new().map_err(|err| DrmBackendError::EventLoop(err.to_string()))?;
    register_event_sources(
        &event_loop.handle(),
        session_notifier,
        drm_notifier,
        udev_backend,
        libinput_backend,
    )?;

    let wake = wake::new_wake_state(&event_loop.handle())?;
    let waker = wake.waker();
    let mut runtime = DrmRuntime {
        session,
        drm_dev_id: drm.device_fd().dev_id().ok(),
        drm,
        gbm,
        scale_override,
        renderer,
        libinput,
        server,
        xwayland,
        supervisor: SupervisorBridge::spawn_with_waker(
            runtime_dir.join("trellis").join("supervisor.sock"),
            move || waker.ping(),
        ),
        ai_actions: crate::ai_actions::ActionServer::live(),
        runtime_dir: runtime_dir.to_path_buf(),
        config: config.clone(),
        config_poller: ConfigFilePoller::for_user_config(),
        last_clock_text: format_local_clock_with(&config.bar.clock_format),
        base_tex: None,
        painting: Painting::from_env(),
        shm_cache: ShmTextureCache::new(),
        outputs,
        input_devices: Vec::new(),
        keys: EvdevKeyTracker::default(),
        active: true,
        power: DisplayPower::default(),
        power_button,
        perf_log: perf::PerfLog::from_env(),
        wake,
        unsent_state: false,
        dirty: true,
        exit_reason: None,
        x11_announce_due: false,
        reload_gate: ReloadGate::default(),
    };

    wake::register_wake_sources(&event_loop.handle(), &mut runtime);
    runtime.render_all_outputs();
    runtime.announce_ready();
    info!(
        seat = %seat_name,
        gpu = %gpu_path.display(),
        wayland_display,
        "Trellis Desktop bare-metal DRM session running (Super+Shift+E logout, Super+Ctrl+R reload)"
    );

    crate::realtime::go_first_if_allowed();
    run_until_exit(&mut event_loop, &mut runtime)?;
    Ok(finalize_drm_exit(&mut runtime))
}

/// Sleeps, dispatches and ticks (see the `wake` submodule) until the session is told to end.
fn run_until_exit(
    event_loop: &mut EventLoop<'_, DrmRuntime>,
    runtime: &mut DrmRuntime,
) -> Result<(), DrmBackendError> {
    let loop_handle = event_loop.handle();
    while runtime.exit_reason.is_none() {
        let wait = runtime.next_wait();
        event_loop
            .dispatch(Some(wait), runtime)
            .map_err(|err| DrmBackendError::EventLoop(err.to_string()))?;
        runtime.after_dispatch(&loop_handle);
        // A lock confirmed after the reload was requested (e.g. lock-before-sleep in the same
        // dispatch) wins: a reload would restart the compositor unlocked.
        if runtime.exit_reason == Some(SessionExit::Reload)
            && runtime.server.state().is_session_locked()
        {
            warn!("session locked while a reload was pending; cancelling the reload");
            runtime.exit_reason = None;
            let _ = take_reload_checkpoint(&runtime.runtime_dir);
            // The session keeps running: terminals, the launcher and relaunches must work again.
            runtime.server.unfreeze_spawns();
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nobody_draws_ahead_of_a_picture_still_on_its_way() {
        assert_eq!(clients_after(false, false, true), Clients::Wait);
        assert_eq!(clients_after(false, true, false), Clients::DrawLater);
        // With two screens: one that took a picture paces the clients.
        assert_eq!(clients_after(true, false, true), Clients::Draw);
        assert_eq!(clients_after(true, true, false), Clients::Draw);
        assert_eq!(clients_after(false, true, true), Clients::DrawLater);
        // A failed picture stops nobody.
        assert_eq!(clients_after(false, false, false), Clients::Draw);
    }

    #[test]
    fn vt_switch_chord_requires_exact_ctrl_alt_f1_to_f12() {
        let ctrl_alt = KeyModifiers::NONE.with_ctrl().with_alt();
        assert_eq!(parse_vt_switch_chord(ctrl_alt, 59), Some(1));
        assert_eq!(parse_vt_switch_chord(ctrl_alt, 68), Some(10));
        assert_eq!(parse_vt_switch_chord(ctrl_alt, 87), Some(11));
        assert_eq!(parse_vt_switch_chord(ctrl_alt, 88), Some(12));

        // Wrong modifiers or non-Fn keys must NOT trigger VT switch.
        assert_eq!(parse_vt_switch_chord(ctrl_alt.with_shift(), 59), None);
        assert_eq!(parse_vt_switch_chord(ctrl_alt.with_super(), 59), None);
        assert_eq!(parse_vt_switch_chord(KeyModifiers::SUPER, 59), None);
        assert_eq!(parse_vt_switch_chord(ctrl_alt, 18), None);
    }

    #[test]
    fn preferred_mode_selector_prioritizes_edid_preferred_then_resolution_and_refresh() {
        assert_eq!(select_preferred_mode_index(&[]), None);

        let modes = [
            (3840, 2160, 30, false),
            (2560, 1440, 144, true),
            (1920, 1080, 60, false),
        ];
        assert_eq!(select_preferred_mode_index(&modes), Some(1));

        let no_preferred = [
            (1920, 1080, 60, false),
            (1920, 1080, 144, false),
            (2560, 1440, 60, false),
        ];
        assert_eq!(select_preferred_mode_index(&no_preferred), Some(2));
    }

    #[test]
    fn auto_output_scale_picks_hidpi_for_3000x2000_laptop_and_1x_for_1080p() {
        // 14" 3:2 3000x2000 panel (~296mm x 197mm, ~257 DPI) -> 2x HiDPI
        assert_eq!(compute_auto_output_scale(3000, 2000, 296, 197), 2);
        // Same 3000x2000 panel if EDID omits physical mm -> still 2x
        assert_eq!(compute_auto_output_scale(3000, 2000, 0, 0), 2);
        // Standard 24" 1080p desktop monitor (~531mm x 299mm, ~92 DPI) -> 1x
        assert_eq!(compute_auto_output_scale(1920, 1080, 531, 299), 1);
        // Standard 1080p without EDID mm -> 1x
        assert_eq!(compute_auto_output_scale(1920, 1080, 0, 0), 1);
        // Ultra-dense 13" 4K panel (~294mm x 165mm, ~331 DPI) -> 3x
        assert_eq!(compute_auto_output_scale(3840, 2160, 294, 165), 3);
    }

    #[test]
    fn hotplug_plan_handles_noop_plug_unplug_mode_swap_and_all_disconnected() {
        // Spurious udev event with identical outputs -> zero churn.
        let noop = plan_output_hotplug(&[(10_u32, 100_u32, 3000, 2000)], &[(100_u32, 3000, 2000)]);
        assert!(!noop.changed());

        // Plugging a secondary 4K monitor keeps eDP untouched and adds only HDMI.
        let plug = plan_output_hotplug(
            &[(10_u32, 100_u32, 3000, 2000)],
            &[(100_u32, 3000, 2000), (200_u32, 3840, 2160)],
        );
        assert_eq!(
            plug,
            HotplugPlan {
                remove_crtcs: Vec::new(),
                add_connectors: vec![200],
            }
        );

        // Unplugging the secondary monitor removes only its CRTC.
        let unplug = plan_output_hotplug(
            &[(10_u32, 100_u32, 3000, 2000), (11, 200, 3840, 2160)],
            &[(100_u32, 3000, 2000)],
        );
        assert_eq!(
            unplug,
            HotplugPlan {
                remove_crtcs: vec![11],
                add_connectors: Vec::new(),
            }
        );

        // Swapping a different panel onto the same connector tears down and recreates it.
        let swap = plan_output_hotplug(&[(10_u32, 100_u32, 1920, 1080)], &[(100_u32, 2560, 1440)]);
        assert_eq!(
            swap,
            HotplugPlan {
                remove_crtcs: vec![10],
                add_connectors: vec![100],
            }
        );

        // Unplugging every display schedules all CRTCs for removal without panicking.
        let all_gone =
            plan_output_hotplug(&[(10_u32, 100_u32, 3000, 2000), (11, 200, 1920, 1080)], &[]);
        assert_eq!(all_gone.remove_crtcs, vec![10, 11]);
        assert_eq!(all_gone.add_connectors, Vec::<u32>::new());
    }
}
