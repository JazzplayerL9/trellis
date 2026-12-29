//! Wayland `ext-session-lock-v1` screen locker UI powered by PAM and `fprintd`.
//!
//! Connects directly to Wayland (`smithay-client-toolkit` + `wl_shm` + `wl_keyboard` +
//! `xkbcommon`), blanks every connected output behind an `ext_session_lock_v1` lock surface,
//! collects password input in memory that is zeroized immediately after verification and on drop,
//! and concurrently listens for fingerprint matches via [`crate::pam::FprintdWatcher`].
//!
//! Each lock surface is drawn at its output's integer buffer scale with the shared
//! [`trellis_draw::text`] engine (`theme.font_family`), falling back to the built-in pixel font if no
//! font loads, so the prompt is always legible. The production locker *starts* with that
//! built-in font and looks the real one up only after requesting the lock: the lookup runs
//! `fc-match`, which can take long (cold font cache) or hang, and the desktop must not stay
//! visible for that time. The card is redrawn when the font arrives.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::os::fd::AsRawFd;
use std::path::Path;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::Instant;

use chrono::Local;
use smithay_client_toolkit::compositor::{CompositorHandler, CompositorState};
use smithay_client_toolkit::output::{OutputHandler, OutputState};
use smithay_client_toolkit::reexports::client::globals::registry_queue_init;
use smithay_client_toolkit::reexports::client::protocol::{
    wl_keyboard, wl_output, wl_seat, wl_shm, wl_surface,
};
use smithay_client_toolkit::reexports::client::{
    Connection, Dispatch, Proxy, QueueHandle, WEnum, backend::ObjectId,
};
use smithay_client_toolkit::registry::{ProvidesRegistryState, RegistryState};
use smithay_client_toolkit::seat::{Capability, SeatHandler, SeatState};
use smithay_client_toolkit::session_lock::{
    SessionLock, SessionLockHandler, SessionLockState, SessionLockSurface,
    SessionLockSurfaceConfigure,
};
use smithay_client_toolkit::shm::slot::SlotPool;
use smithay_client_toolkit::shm::{Shm, ShmHandler};
use smithay_client_toolkit::{
    delegate_compositor, delegate_output, delegate_registry, delegate_seat, delegate_session_lock,
    delegate_shm,
};
use thiserror::Error;
use trellis_draw::canvas::Canvas;
use trellis_draw::text::{TextRenderer, font_px};
use trellis_draw::{Color32, MAX_BUFFER_SCALE};
use trellis_proto::config::TrellisConfig;
use xkbcommon::xkb;

use crate::pam::{
    Authenticator, FprintEvent, FprintdWatcher, PamAuthenticator, current_username, zeroize_string,
};
use crate::theme::{LiveTheme, ResolvedTheme};

const MAX_PASSWORD_BYTES: usize = 512;
const MAX_KEYMAP_BYTES: usize = 4 * 1024 * 1024;
const DEFAULT_LOCK_WIDTH: u32 = 800;
const DEFAULT_LOCK_HEIGHT: u32 = 600;

/// Errors returned while running the Wayland `ext-session-lock-v1` locker.
#[derive(Debug, Error)]
pub enum LockScreenError {
    /// Failed to establish a Wayland connection.
    #[error("failed to connect to Wayland display: {0}")]
    WaylandConnect(String),
    /// Required Wayland global (compositor, shm, seat, or `ext_session_lock_manager_v1`) missing.
    #[error("required Wayland global missing: {0}")]
    MissingGlobal(String),
    /// The compositor denied or finished the session lock before the user authenticated.
    #[error("compositor finished session lock (another locker may already be active)")]
    LockFinished,
    /// Shared-memory buffer allocation failed.
    #[error("shared-memory allocation failed: {0}")]
    Shm(String),
    /// Wayland event dispatch or socket I/O error.
    #[error("Wayland dispatch error: {0}")]
    Dispatch(String),
}

/// Visual verification state displayed on the lock card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthVisualState {
    /// Waiting for password input or fingerprint scan.
    Idle,
    /// PAM verification is in flight on the worker thread.
    Verifying,
    /// Last authentication attempt failed.
    Denied(String),
    /// Authentication succeeded and unlock has been requested.
    Unlocked,
}

/// In-memory state rendered across every locked Wayland output.
#[derive(Debug)]
pub struct LockUiState {
    /// Active session username displayed on the lock card.
    pub username: String,
    /// Current `fprintd` status message when fingerprint unlock is available.
    pub fprint_status: Option<String>,
    /// Visual verification state.
    pub auth_state: AuthVisualState,
    /// Failed authentication counter for the current lock session.
    pub attempts: u32,
    /// Formatted `HH:MM` / date string shown above the prompt.
    pub clock_label: String,
    /// Shown instead of `fprint_status` until the reader is back.
    reader_lost: Option<String>,
    password: String,
    dirty: bool,
}

impl LockUiState {
    /// Initializes lock-screen UI state for `username`.
    #[must_use]
    pub fn new(username: impl Into<String>, fprint_status: Option<String>) -> Self {
        Self {
            username: username.into(),
            fprint_status,
            auth_state: AuthVisualState::Idle,
            attempts: 0,
            clock_label: current_clock_label(),
            reader_lost: None,
            password: String::new(),
            dirty: true,
        }
    }

    /// Returns the number of UTF-8 characters currently buffered in the password field.
    #[must_use]
    pub fn password_len(&self) -> usize {
        self.password.chars().count()
    }

    /// Returns `true` once authentication has succeeded.
    #[must_use]
    pub fn is_unlocked(&self) -> bool {
        self.auth_state == AuthVisualState::Unlocked
    }

    /// Appends typed printable characters up to 512 UTF-8 bytes.
    pub fn push_text(&mut self, text: &str) {
        if self.auth_state == AuthVisualState::Verifying || self.is_unlocked() {
            return;
        }
        let mut changed = false;
        for ch in text.chars().filter(|ch| !ch.is_control()) {
            if self.password.len() + ch.len_utf8() > MAX_PASSWORD_BYTES {
                break;
            }
            self.password.push(ch);
            changed = true;
        }
        if changed {
            if matches!(self.auth_state, AuthVisualState::Denied(_)) {
                self.auth_state = AuthVisualState::Idle;
            }
            self.dirty = true;
        }
    }

    /// Removes the last typed character from the password buffer.
    pub fn pop_char(&mut self) {
        if self.auth_state == AuthVisualState::Verifying || self.is_unlocked() {
            return;
        }
        if self.password.pop().is_some() {
            self.dirty = true;
        }
    }

    /// Zeroizes any buffered password characters immediately.
    pub fn clear_password(&mut self) {
        if !self.password.is_empty() {
            zeroize_string(&mut self.password);
            self.dirty = true;
        }
    }

    /// Moves the typed password out for background PAM verification, zeroizing the buffer field.
    pub fn take_password_for_verify(&mut self) -> Option<String> {
        if self.auth_state == AuthVisualState::Verifying
            || self.is_unlocked()
            || self.password.is_empty()
        {
            return None;
        }
        let taken = std::mem::take(&mut self.password);
        self.auth_state = AuthVisualState::Verifying;
        self.dirty = true;
        Some(taken)
    }

    /// Applies the outcome of a background PAM verification attempt.
    pub fn apply_auth_result(&mut self, result: Result<(), String>) {
        match result {
            Ok(()) => {
                self.clear_password();
                self.auth_state = AuthVisualState::Unlocked;
            }
            Err(reason) => {
                self.clear_password();
                self.attempts = self.attempts.saturating_add(1);
                self.auth_state = AuthVisualState::Denied(reason);
            }
        }
        self.dirty = true;
    }

    /// Applies a fingerprint reader event from [`FprintdWatcher`].
    pub fn apply_fprint_event(&mut self, event: FprintEvent) {
        self.reader_lost = None;
        match event {
            FprintEvent::ReaderLost(msg) => self.reader_lost = Some(msg),
            // Only the loss is over: "did not match" stays, or nobody could read it.
            FprintEvent::Ready => {}
            FprintEvent::Prompt(msg) | FprintEvent::Retry(msg) => {
                self.fprint_status = Some(msg);
            }
            FprintEvent::Matched => {
                self.clear_password();
                self.fprint_status = Some(String::from("Fingerprint matched"));
                self.auth_state = AuthVisualState::Unlocked;
            }
            FprintEvent::Failed(msg) => {
                self.attempts = self.attempts.saturating_add(1);
                self.fprint_status = Some(msg);
            }
            FprintEvent::Unavailable => {
                self.fprint_status = None;
            }
        }
        self.dirty = true;
    }

    /// What the lock card says about the reader.
    #[must_use]
    pub fn reader_line(&self) -> Option<&str> {
        self.reader_lost
            .as_deref()
            .or(self.fprint_status.as_deref())
    }

    fn refresh_clock(&mut self) {
        let now = current_clock_label();
        if now != self.clock_label {
            self.clock_label = now;
            self.dirty = true;
        }
    }
}

impl Drop for LockUiState {
    fn drop(&mut self) {
        zeroize_string(&mut self.password);
    }
}

fn current_clock_label() -> String {
    Local::now().format("%H:%M  %Y-%m-%d").to_string()
}

/// Lock card drawing state: the canvas, text engine and scale.
struct LockPainter<'c, 'a> {
    canvas: Canvas<'a>,
    text: &'c TextRenderer,
    scale: u32,
}

impl LockPainter<'_, '_> {
    /// A logical length in buffer pixels.
    const fn px(&self, logical: u32) -> u32 {
        logical.saturating_mul(self.scale)
    }

    fn rect(&mut self, x: u32, y: u32, w: u32, h: u32, color: Color32) {
        self.canvas.fill_rect(x, y, w, h, color);
    }

    /// Draws `text` centred horizontally in `[box_x, box_x + box_w)` with its line box at `top`.
    /// Returns the line height.
    #[allow(clippy::too_many_arguments)]
    fn centered(
        &mut self,
        box_x: u32,
        box_w: u32,
        top: u32,
        text: &str,
        size_px: f32,
        color: Color32,
    ) -> u32 {
        let shown = self.text.ellipsize(text, size_px, box_w);
        let w = self.text.measure(&shown, size_px);
        let x = box_x.saturating_add(box_w.saturating_sub(w) / 2);
        let m = self.text.metrics(size_px);
        self.text.draw(
            &mut self.canvas,
            x,
            top.saturating_add(m.ascent),
            &shown,
            size_px,
            color,
        );
        m.height()
    }
}

/// Renders the lock screen card into an `Argb8888` (`[B, G, R, A]`) buffer of
/// `width × height` buffer pixels, laid out for integer buffer `scale`.
pub fn render_lock_surface_bgra(
    canvas: &mut [u8],
    (width, height, scale): (u32, u32, u32),
    theme: &ResolvedTheme,
    ui: &LockUiState,
    text: &TextRenderer,
) {
    if width == 0 || height == 0 {
        return;
    }
    let scale = scale.clamp(1, MAX_BUFFER_SCALE);
    let mut p = LockPainter {
        canvas: Canvas::new(canvas, width, height),
        text,
        scale,
    };
    p.rect(0, 0, width, height, theme.background);

    let card_w = width
        .saturating_sub(p.px(32))
        .min(p.px(520))
        .max(p.px(200).min(width));
    let card_h = height
        .saturating_sub(p.px(32))
        .min(p.px(260))
        .max(p.px(160).min(height));
    let card_x = width.saturating_sub(card_w) / 2;
    let card_y = height.saturating_sub(card_h) / 2;

    let border_color = match ui.auth_state {
        AuthVisualState::Denied(_) => theme.urgent,
        AuthVisualState::Verifying | AuthVisualState::Unlocked | AuthVisualState::Idle => {
            theme.accent
        }
    };

    let bw = p.px(2);
    p.rect(card_x, card_y, card_w, card_h, border_color);
    p.rect(
        card_x.saturating_add(bw),
        card_y.saturating_add(bw),
        card_w.saturating_sub(bw.saturating_mul(2)),
        card_h.saturating_sub(bw.saturating_mul(2)),
        theme.panel_surface(),
    );

    render_lock_card_contents(&mut p, (card_x, card_y, card_w), border_color, theme, ui);
}

fn render_lock_card_contents(
    p: &mut LockPainter<'_, '_>,
    (card_x, card_y, card_w): (u32, u32, u32),
    border_color: Color32,
    theme: &ResolvedTheme,
    ui: &LockUiState,
) {
    let size = font_px(theme.font_size_pt(), p.scale);
    let small = font_px((theme.font_size_pt() * 0.9).max(8.0), p.scale);
    let inner_x = card_x.saturating_add(p.px(16));
    let inner_w = card_w.saturating_sub(p.px(32));

    let header_y = card_y.saturating_add(p.px(20));
    let line_h = p.centered(
        inner_x,
        inner_w,
        header_y,
        "Trellis is locked",
        size,
        theme.accent,
    );

    let clock_y = header_y.saturating_add(line_h).saturating_add(p.px(8));
    let line_h = p.centered(
        inner_x,
        inner_w,
        clock_y,
        &ui.clock_label,
        size,
        theme.foreground,
    );

    let user_y = clock_y.saturating_add(line_h).saturating_add(p.px(10));
    let user_line = ui.username.clone();
    let line_h = p.centered(inner_x, inner_w, user_y, &user_line, size, theme.muted);

    let box_w = card_w.saturating_sub(p.px(64)).max(p.px(120).min(card_w));
    let box_h = p.text.metrics(size).height().saturating_add(p.px(16));
    let box_x = card_x.saturating_add(card_w.saturating_sub(box_w) / 2);
    let box_y = user_y.saturating_add(line_h).saturating_add(p.px(12));

    let bw = p.px(2);
    p.rect(box_x, box_y, box_w, box_h, border_color);
    p.rect(
        box_x.saturating_add(bw),
        box_y.saturating_add(bw),
        box_w.saturating_sub(bw.saturating_mul(2)),
        box_h.saturating_sub(bw.saturating_mul(2)),
        theme.background,
    );

    render_password_dots(
        p,
        (box_x, box_y, box_w, box_h),
        ui.password_len(),
        theme.foreground,
        theme.accent,
        ui.auth_state != AuthVisualState::Verifying,
    );

    let (status_text, status_color) = status_line_text_and_color(ui, theme);
    let status_y = box_y.saturating_add(box_h).saturating_add(p.px(12));
    p.centered(
        inner_x,
        inner_w,
        status_y,
        &status_text,
        small,
        status_color,
    );
}

fn status_line_text_and_color(ui: &LockUiState, theme: &ResolvedTheme) -> (String, Color32) {
    match &ui.auth_state {
        AuthVisualState::Verifying => (String::from("Verifying password\u{2026}"), theme.accent),
        AuthVisualState::Unlocked => (String::from("Unlocked"), theme.accent),
        AuthVisualState::Denied(reason) => {
            let trimmed = reason.trim();
            if trimmed.is_empty() {
                (String::from("Authentication failed"), theme.urgent)
            } else {
                (trimmed.to_owned(), theme.urgent)
            }
        }
        AuthVisualState::Idle => ui.reader_line().map_or_else(
            || {
                (
                    String::from("Enter your password and press Enter"),
                    theme.muted,
                )
            },
            |line| (line.to_owned(), theme.muted),
        ),
    }
}

fn render_password_dots(
    p: &mut LockPainter<'_, '_>,
    (box_x, box_y, box_w, box_h): (u32, u32, u32, u32),
    count: usize,
    dot_color: Color32,
    cursor_color: Color32,
    show_cursor: bool,
) {
    let dot_size = p.px(8);
    let gap = p.px(6);
    let step = dot_size.saturating_add(gap).max(1);
    let max_dots = usize::try_from(box_w.saturating_sub(p.px(24)) / step).unwrap_or(0);
    let visible = count.min(max_dots);
    let dot_y = box_y.saturating_add(box_h.saturating_sub(dot_size) / 2);
    let start_x = box_x.saturating_add(p.px(12));
    #[allow(clippy::cast_precision_loss)]
    let radius = dot_size as f32 / 2.0;

    for idx in 0..visible {
        let Ok(idx_u32) = u32::try_from(idx) else {
            break;
        };
        let dot_x = start_x.saturating_add(idx_u32.saturating_mul(step));
        p.canvas
            .fill_rounded_rect(dot_x, dot_y, dot_size, dot_size, radius, dot_color);
    }

    if show_cursor {
        let vis_u32 = u32::try_from(visible).unwrap_or(0);
        let cursor_x = start_x.saturating_add(vis_u32.saturating_mul(step));
        let cursor_h = box_h.saturating_sub(p.px(10)).max(4);
        let cursor_y = box_y.saturating_add(box_h.saturating_sub(cursor_h) / 2);
        if cursor_x.saturating_add(p.px(2)) < box_x.saturating_add(box_w.saturating_sub(p.px(4))) {
            p.rect(cursor_x, cursor_y, p.px(2), cursor_h, cursor_color);
        }
    }
}

/// Finds the lock card's font; runs on its own thread once the lock has been requested.
pub type FontLoader = Box<dyn FnOnce() -> Arc<TextRenderer> + Send>;

/// Configuration options for running the Wayland session-lock screen.
pub struct SessionLockOptions {
    /// Optional explicit Wayland UNIX socket path (used in tests; `None` uses `WAYLAND_DISPLAY`).
    pub wayland_socket: Option<String>,
    /// Username to authenticate.
    pub username: String,
    /// Visual theme colors, which may change with day and night, and font sizing.
    pub theme: LiveTheme,
    /// Font engine the lock card is first drawn with. Must be ready without waiting.
    pub text: Arc<TextRenderer>,
    /// Finds a better font after the lock is requested (production: `theme.font_family` via
    /// fontconfig). `None` keeps [`Self::text`].
    pub font_loader: Option<FontLoader>,
    /// Authentication backend (production uses [`PamAuthenticator`]).
    pub authenticator: Arc<dyn Authenticator>,
    /// Whether to start concurrent `fprintd-verify` scanning.
    pub enable_fprintd: bool,
    /// The finger `fprintd-verify` checks (`None`: fprintd's "any finger").
    pub fingerprint_finger: Option<String>,
    /// Optional channel notified once the lock is confirmed and the first surface frame committed.
    pub ready_tx: Option<Sender<()>>,
    /// Optional channel notified whenever [`AuthVisualState`] transitions (`Verifying`, `Denied`, `Unlocked`).
    pub status_tx: Option<Sender<AuthVisualState>>,
}

/// Runs the production screen locker using host config, theme, PAM stack, and `fprintd`.
///
/// # Errors
///
/// Returns [`LockScreenError`] if the Wayland connection, session-lock global, or SHM pool fails.
pub fn run_default_screen_locker() -> Result<(), LockScreenError> {
    let config = load_user_config_or_default();
    let family = config.theme.font_family.clone();
    let theme = LiveTheme::new(config.theme);
    run_session_locker(SessionLockOptions {
        wayland_socket: None,
        username: current_username(),
        theme,
        text: Arc::new(TextRenderer::pixel_fallback()),
        font_loader: Some(Box::new(move || TextRenderer::system(&family))),
        authenticator: Arc::new(PamAuthenticator::for_system()),
        enable_fprintd: true,
        fingerprint_finger: config.privacy.fingerprint_finger,
        ready_tx: None,
        status_tx: None,
    })
}

/// The user's `trellis.toml` (or the older `config.toml`), or the defaults if neither is valid.
/// For programs that have to start without the supervisor.
#[must_use]
pub fn load_user_config_or_default() -> TrellisConfig {
    let base_dir = trellis_proto::xdg::base_dir(trellis_proto::xdg::BaseDir::Config);
    let Some(cfg_dir) = base_dir.map(|d| d.join("trellis")) else {
        return TrellisConfig::default();
    };
    for name in ["trellis.toml", "config.toml"] {
        let candidate = cfg_dir.join(name);
        if let Ok(raw) = std::fs::read_to_string(&candidate)
            && let Ok(parsed) = TrellisConfig::parse_and_validate(&raw)
        {
            return parsed;
        }
    }
    TrellisConfig::default()
}

struct LockSurfaceEntry {
    output_id: ObjectId,
    lock_surface: SessionLockSurface,
    width: u32,
    height: u32,
    /// Integer buffer scale of this output; the buffer is `width·scale × height·scale`.
    scale: u32,
    configured: bool,
    dirty: bool,
}

struct LockApp {
    registry_state: RegistryState,
    compositor_state: CompositorState,
    output_state: OutputState,
    seat_state: SeatState,
    shm: Shm,
    session_lock: Option<SessionLock>,
    surfaces: Vec<LockSurfaceEntry>,
    pool: SlotPool,
    theme: LiveTheme,
    text: Arc<TextRenderer>,
    ui: LockUiState,
    authenticator: Arc<dyn Authenticator>,
    auth_tx: Sender<Result<(), String>>,
    ready_tx: Option<Sender<()>>,
    status_tx: Option<Sender<AuthVisualState>>,
    first_commit_sent: bool,
    xkb_ctx: xkb::Context,
    xkb_state: Option<xkb::State>,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    locked_confirmed: bool,
    finished_by_compositor: bool,
}

impl LockApp {
    fn ensure_surfaces_for_outputs(&mut self, qh: &QueueHandle<Self>) {
        let Some(lock) = self.session_lock.as_ref() else {
            return;
        };
        for output in self.output_state.outputs() {
            let output_id = output.id();
            if self
                .surfaces
                .iter()
                .any(|entry| entry.output_id == output_id)
            {
                continue;
            }
            let wl_surface = self.compositor_state.create_surface(qh);
            let lock_surface = lock.create_lock_surface(wl_surface, &output, qh);
            self.surfaces.push(LockSurfaceEntry {
                output_id,
                lock_surface,
                width: DEFAULT_LOCK_WIDTH,
                height: DEFAULT_LOCK_HEIGHT,
                scale: 1,
                configured: false,
                dirty: true,
            });
        }
    }

    fn mark_all_dirty(&mut self) {
        for entry in &mut self.surfaces {
            entry.dirty = true;
        }
    }

    fn redraw_dirty_surfaces(&mut self) -> Result<(), LockScreenError> {
        if self.ui.dirty {
            self.mark_all_dirty();
            self.ui.dirty = false;
        }

        let mut committed_any = false;
        for entry in &mut self.surfaces {
            if !entry.configured || !entry.dirty || entry.width == 0 || entry.height == 0 {
                continue;
            }
            let scale = entry.scale.clamp(1, MAX_BUFFER_SCALE);
            let (buf_w, buf_h) = (
                entry.width.saturating_mul(scale),
                entry.height.saturating_mul(scale),
            );
            let (Ok(stride_i32), Ok(width_i32), Ok(height_i32), Ok(scale_i32)) = (
                i32::try_from(buf_w.saturating_mul(4)),
                i32::try_from(buf_w),
                i32::try_from(buf_h),
                i32::try_from(scale),
            ) else {
                continue;
            };
            let needed = usize::try_from(u64::from(buf_w) * u64::from(buf_h) * 4).unwrap_or(0);
            if needed > self.pool.len() {
                self.pool
                    .resize(needed)
                    .map_err(|err| LockScreenError::Shm(err.to_string()))?;
            }
            let (buffer, canvas) = self
                .pool
                .create_buffer(width_i32, height_i32, stride_i32, wl_shm::Format::Argb8888)
                .map_err(|err| LockScreenError::Shm(err.to_string()))?;

            render_lock_surface_bgra(
                canvas,
                (buf_w, buf_h, scale),
                self.theme.colors(),
                &self.ui,
                &self.text,
            );
            let wl_surface = entry.lock_surface.wl_surface();
            // Double-buffered with the attach below, so size and scale always change together.
            wl_surface.set_buffer_scale(scale_i32);
            buffer
                .attach_to(wl_surface)
                .map_err(|err| LockScreenError::Shm(err.to_string()))?;
            wl_surface.damage_buffer(0, 0, width_i32, height_i32);
            wl_surface.commit();
            entry.dirty = false;
            committed_any = true;
        }

        if committed_any {
            self.first_commit_sent = true;
            self.maybe_notify_ready();
        }
        Ok(())
    }

    fn maybe_notify_ready(&mut self) {
        if self.locked_confirmed
            && self.first_commit_sent
            && self.xkb_state.is_some()
            && let Some(tx) = self.ready_tx.take()
        {
            let _ = tx.send(());
        }
    }

    fn submit_password(&mut self) {
        let Some(mut password) = self.ui.take_password_for_verify() else {
            return;
        };
        let auth = Arc::clone(&self.authenticator);
        let username = self.ui.username.clone();
        let tx = self.auth_tx.clone();
        thread::spawn(move || {
            let result = auth.authenticate(&username, &password);
            zeroize_string(&mut password);
            let _ = tx.send(result);
        });
    }

    fn handle_key_press(&mut self, keycode: u32) {
        let Some(state) = self.xkb_state.as_mut() else {
            return;
        };
        let xkb_key = xkb::Keycode::new(keycode.saturating_add(8));
        let sym = state.key_get_one_sym(xkb_key);
        let ctrl_active = state.mod_name_is_active(xkb::MOD_NAME_CTRL, xkb::STATE_MODS_EFFECTIVE);

        match sym.raw() {
            xkb::keysyms::KEY_Return | xkb::keysyms::KEY_KP_Enter => {
                self.submit_password();
            }
            xkb::keysyms::KEY_BackSpace => {
                self.ui.pop_char();
            }
            xkb::keysyms::KEY_Escape => {
                self.ui.clear_password();
            }
            xkb::keysyms::KEY_u if ctrl_active => {
                self.ui.clear_password();
            }
            _ if !ctrl_active => {
                let text = state.key_get_utf8(xkb_key);
                if !text.is_empty() {
                    self.ui.push_text(&text);
                }
            }
            _ => {}
        }
    }

    fn load_keymap(&mut self, fd: std::os::fd::OwnedFd, size: u32) {
        let Ok(byte_len) = usize::try_from(size) else {
            return;
        };
        if byte_len == 0 || byte_len > MAX_KEYMAP_BYTES {
            return;
        }
        let mut buf = vec![0_u8; byte_len];
        let mut file = File::from(fd);
        let _ = file.seek(SeekFrom::Start(0));
        if file.read_exact(&mut buf).is_err() {
            return;
        }
        let Ok(raw_str) = std::str::from_utf8(&buf) else {
            return;
        };
        let trimmed = raw_str.trim_end_matches('\0').to_owned();
        if let Some(keymap) = xkb::Keymap::new_from_string(
            &self.xkb_ctx,
            trimmed,
            xkb::KEYMAP_FORMAT_TEXT_V1,
            xkb::KEYMAP_COMPILE_NO_FLAGS,
        ) {
            self.xkb_state = Some(xkb::State::new(&keymap));
            self.maybe_notify_ready();
        }
    }
}

/// Runs the Wayland `ext-session-lock-v1` locker until authentication succeeds or the lock finishes.
///
/// # Errors
///
/// Returns [`LockScreenError`] if connecting to Wayland, claiming `ext_session_lock_v1`, or
/// dispatching Wayland events fails.
pub fn run_session_locker(opts: SessionLockOptions) -> Result<(), LockScreenError> {
    let conn = connect_wayland(opts.wayland_socket.as_deref())?;
    let (globals, mut event_queue) = registry_queue_init::<LockApp>(&conn)
        .map_err(|err| LockScreenError::WaylandConnect(err.to_string()))?;
    let qh = event_queue.handle();

    let registry_state = RegistryState::new(&globals);
    let compositor_state = CompositorState::bind(&globals, &qh)
        .map_err(|err| LockScreenError::MissingGlobal(err.to_string()))?;
    let output_state = OutputState::new(&globals, &qh);
    let seat_state = SeatState::new(&globals, &qh);
    let shm =
        Shm::bind(&globals, &qh).map_err(|err| LockScreenError::MissingGlobal(err.to_string()))?;
    let session_lock_state = SessionLockState::new(&globals, &qh);

    let pool = SlotPool::new(
        usize::try_from(DEFAULT_LOCK_WIDTH * DEFAULT_LOCK_HEIGHT * 4).unwrap_or(1_920_000),
        &shm,
    )
    .map_err(|err| LockScreenError::Shm(err.to_string()))?;

    let (auth_tx, auth_rx) = mpsc::channel();
    let (fp_tx, fp_rx) = mpsc::channel();
    let fprint_hint = opts
        .enable_fprintd
        .then(|| String::from("Place finger or enter password"));
    let _fprint_watcher = opts
        .enable_fprintd
        .then(|| FprintdWatcher::spawn(&opts.username, opts.fingerprint_finger.as_deref(), &fp_tx));

    let xkb_ctx = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
    let fallback_xkb =
        xkb::Keymap::new_from_names(&xkb_ctx, "", "", "", "", None, xkb::KEYMAP_COMPILE_NO_FLAGS)
            .map(|km| xkb::State::new(&km));

    let mut app = LockApp {
        registry_state,
        compositor_state,
        output_state,
        seat_state,
        shm,
        session_lock: None,
        surfaces: Vec::new(),
        pool,
        theme: opts.theme,
        text: opts.text,
        ui: LockUiState::new(opts.username, fprint_hint),
        authenticator: opts.authenticator,
        auth_tx,
        ready_tx: opts.ready_tx,
        status_tx: opts.status_tx,
        first_commit_sent: false,
        xkb_ctx,
        xkb_state: fallback_xkb,
        keyboard: None,
        locked_confirmed: false,
        finished_by_compositor: false,
    };

    // Complete seat/output initial discovery before claiming the session lock so `wl_keyboard`
    // is bound and ready to receive focus immediately when the lock surface maps.
    event_queue
        .roundtrip(&mut app)
        .map_err(|err| LockScreenError::WaylandConnect(err.to_string()))?;

    let session_lock = session_lock_state
        .lock(&qh)
        .map_err(|err| LockScreenError::MissingGlobal(err.to_string()))?;
    app.session_lock = Some(session_lock);
    // The lock request must be on its way before anything slow starts.
    conn.flush()
        .map_err(|err| LockScreenError::Dispatch(err.to_string()))?;
    let inputs = LoopInputs {
        auth: auth_rx,
        fingerprint: fp_rx,
        font: opts.font_loader.map(load_font_in_background),
    };

    run_event_loop(&conn, &mut event_queue, &mut app, &inputs)
}

/// Runs `loader` on its own thread; the font arrives on the returned channel.
fn load_font_in_background(loader: FontLoader) -> Receiver<Arc<TextRenderer>> {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let _ = tx.send(loader());
    });
    rx
}

/// What other threads send to the locker's event loop.
struct LoopInputs {
    /// Password verification results.
    auth: Receiver<Result<(), String>>,
    /// Fingerprint reader events.
    fingerprint: Receiver<FprintEvent>,
    /// The font being looked up, if any.
    font: Option<Receiver<Arc<TextRenderer>>>,
}

fn connect_wayland(socket_path: Option<&str>) -> Result<Connection, LockScreenError> {
    crate::wayland_connect::connect_or_discover(socket_path.map(Path::new))
        .map_err(LockScreenError::WaylandConnect)
}

fn run_event_loop(
    conn: &Connection,
    event_queue: &mut smithay_client_toolkit::reexports::client::EventQueue<LockApp>,
    app: &mut LockApp,
    inputs: &LoopInputs,
) -> Result<(), LockScreenError> {
    loop {
        event_queue
            .dispatch_pending(app)
            .map_err(|err| LockScreenError::Dispatch(err.to_string()))?;

        while let Ok(res) = inputs.auth.try_recv() {
            app.ui.apply_auth_result(res);
            if let Some(tx) = &app.status_tx {
                let _ = tx.send(app.ui.auth_state.clone());
            }
        }
        while let Ok(ev) = inputs.fingerprint.try_recv() {
            app.ui.apply_fprint_event(ev);
            if let Some(tx) = &app.status_tx {
                let _ = tx.send(app.ui.auth_state.clone());
            }
        }
        if let Some(text) = inputs.font.as_ref().and_then(|rx| rx.try_recv().ok()) {
            app.text = text;
            app.mark_all_dirty();
        }
        app.ui.refresh_clock();
        app.ui.dirty |= app.theme.poll(Instant::now());

        if app.ui.is_unlocked() {
            app.redraw_dirty_surfaces()?;
            if let Some(lock) = app.session_lock.take() {
                lock.unlock();
            }
            event_queue
                .roundtrip(app)
                .map_err(|err| LockScreenError::Dispatch(err.to_string()))?;
            return Ok(());
        }

        if app.finished_by_compositor {
            return Err(LockScreenError::LockFinished);
        }

        app.redraw_dirty_surfaces()?;
        conn.flush()
            .map_err(|err| LockScreenError::Dispatch(err.to_string()))?;

        if let Some(guard) = event_queue.prepare_read() {
            let mut pfd = libc::pollfd {
                fd: guard.connection_fd().as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            // SAFETY: `pfd` points to a single valid `pollfd` on the stack.
            let ready = unsafe { libc::poll(&raw mut pfd, 1, 50) };
            if ready > 0 && (pfd.revents & libc::POLLIN) != 0 {
                crate::wayland_connect::read_ready(guard)
                    .map_err(|err| LockScreenError::Dispatch(err.to_string()))?;
            }
        }
    }
}

impl CompositorHandler for LockApp {
    fn scale_factor_changed(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        surface: &wl_surface::WlSurface,
        new_factor: i32,
    ) {
        let scale = u32::try_from(new_factor)
            .unwrap_or(1)
            .clamp(1, MAX_BUFFER_SCALE);
        let id = surface.id();
        if let Some(entry) = self
            .surfaces
            .iter_mut()
            .find(|entry| entry.lock_surface.wl_surface().id() == id)
            && entry.scale != scale
        {
            entry.scale = scale;
            entry.dirty = true;
        }
    }

    fn transform_changed(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _surface: &wl_surface::WlSurface,
        _new_transform: wl_output::Transform,
    ) {
    }

    fn frame(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _surface: &wl_surface::WlSurface,
        _time: u32,
    ) {
    }

    fn surface_enter(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _surface: &wl_surface::WlSurface,
        _output: &wl_output::WlOutput,
    ) {
    }

    fn surface_leave(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _surface: &wl_surface::WlSurface,
        _output: &wl_output::WlOutput,
    ) {
    }
}

impl OutputHandler for LockApp {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.output_state
    }

    fn new_output(
        &mut self,
        _conn: &Connection,
        qh: &QueueHandle<Self>,
        _output: wl_output::WlOutput,
    ) {
        if self.locked_confirmed {
            self.ensure_surfaces_for_outputs(qh);
        }
    }

    fn update_output(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _output: wl_output::WlOutput,
    ) {
    }

    fn output_destroyed(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        output: wl_output::WlOutput,
    ) {
        let gone_id = output.id();
        self.surfaces.retain(|entry| entry.output_id != gone_id);
    }
}

impl ShmHandler for LockApp {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

impl SeatHandler for LockApp {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seat_state
    }

    fn new_seat(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, _seat: wl_seat::WlSeat) {}

    fn new_capability(
        &mut self,
        _conn: &Connection,
        qh: &QueueHandle<Self>,
        seat: wl_seat::WlSeat,
        capability: Capability,
    ) {
        if capability == Capability::Keyboard && self.keyboard.is_none() {
            self.keyboard = Some(seat.get_keyboard(qh, ()));
        }
    }

    fn remove_capability(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _seat: wl_seat::WlSeat,
        capability: Capability,
    ) {
        if capability == Capability::Keyboard
            && let Some(kbd) = self.keyboard.take()
        {
            kbd.release();
        }
    }

    fn remove_seat(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, _seat: wl_seat::WlSeat) {
    }
}

impl Dispatch<wl_keyboard::WlKeyboard, ()> for LockApp {
    fn event(
        state: &mut Self,
        _proxy: &wl_keyboard::WlKeyboard,
        event: wl_keyboard::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        match event {
            wl_keyboard::Event::Keymap {
                format: WEnum::Value(wl_keyboard::KeymapFormat::XkbV1),
                fd,
                size,
            } => {
                state.load_keymap(fd, size);
            }
            wl_keyboard::Event::Modifiers {
                mods_depressed,
                mods_latched,
                mods_locked,
                group,
                ..
            } => {
                if let Some(xkb_state) = state.xkb_state.as_mut() {
                    xkb_state.update_mask(mods_depressed, mods_latched, mods_locked, 0, 0, group);
                }
            }
            wl_keyboard::Event::Key {
                key,
                state: WEnum::Value(wl_keyboard::KeyState::Pressed),
                ..
            } => {
                state.handle_key_press(key);
            }
            _ => {}
        }
    }
}

impl SessionLockHandler for LockApp {
    fn locked(&mut self, _conn: &Connection, qh: &QueueHandle<Self>, _session_lock: SessionLock) {
        self.locked_confirmed = true;
        self.ensure_surfaces_for_outputs(qh);
    }

    fn finished(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _session_lock: SessionLock,
    ) {
        self.finished_by_compositor = true;
    }

    fn configure(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        surface: SessionLockSurface,
        configure: SessionLockSurfaceConfigure,
        _serial: u32,
    ) {
        let target_id = surface.wl_surface().id();
        if let Some(entry) = self
            .surfaces
            .iter_mut()
            .find(|entry| entry.lock_surface.wl_surface().id() == target_id)
        {
            entry.width = configure.new_size.0.max(1);
            entry.height = configure.new_size.1.max(1);
            entry.configured = true;
            entry.dirty = true;
        }
    }
}

impl ProvidesRegistryState for LockApp {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry_state
    }

    smithay_client_toolkit::registry_handlers![OutputState, SeatState];
}

delegate_compositor!(LockApp);
delegate_output!(LockApp);
delegate_shm!(LockApp);
delegate_seat!(LockApp);
delegate_session_lock!(LockApp);
delegate_registry!(LockApp);

#[cfg(test)]
mod tests {
    use trellis_draw::Color32;
    use trellis_draw::text::{TextError, TextRenderer, test_renderer};

    use super::{AuthVisualState, LockUiState, render_lock_surface_bgra};
    use crate::pam::FprintEvent;
    use crate::theme::ResolvedTheme;

    fn sample_theme() -> ResolvedTheme {
        ResolvedTheme::from_config(&trellis_proto::config::ThemeConfig::default())
    }

    #[test]
    fn lock_ui_state_tracks_password_errors_and_fprint_events() {
        let mut ui = LockUiState::new("alice", Some(String::from("Touch sensor")));
        ui.push_text("ab");
        ui.push_text("c\n");
        assert_eq!(ui.password_len(), 3);
        ui.pop_char();
        assert_eq!(ui.password_len(), 2);

        let submitted = ui.take_password_for_verify();
        assert_eq!(submitted.as_deref(), Some("ab"));
        assert_eq!(ui.password_len(), 0);
        assert_eq!(ui.auth_state, AuthVisualState::Verifying);

        ui.apply_auth_result(Err(String::from("Authentication failure")));
        assert_eq!(ui.attempts, 1);
        assert_eq!(
            ui.auth_state,
            AuthVisualState::Denied(String::from("Authentication failure"))
        );

        ui.apply_fprint_event(FprintEvent::Matched);
        assert!(ui.is_unlocked());
    }

    #[test]
    fn a_returned_reader_takes_back_only_the_message_about_its_loss() {
        let lost = |text: &str| FprintEvent::ReaderLost(text.to_owned());
        let mut ui = LockUiState::new("alice", Some(String::from("Touch sensor")));
        ui.apply_fprint_event(lost("restarting"));
        ui.apply_fprint_event(lost("not responding"));
        assert_eq!(ui.reader_line(), Some("not responding"));
        ui.apply_fprint_event(FprintEvent::Ready);
        assert_eq!(ui.reader_line(), Some("Touch sensor"));

        ui.apply_fprint_event(FprintEvent::Failed(String::from("did not match")));
        ui.apply_fprint_event(FprintEvent::Ready);
        assert_eq!(ui.reader_line(), Some("did not match"));

        // Something else was said since: the old text does not come back.
        ui.apply_fprint_event(lost("restarting"));
        ui.apply_fprint_event(FprintEvent::Retry(String::from("again")));
        ui.apply_fprint_event(FprintEvent::Ready);
        assert_eq!(ui.reader_line(), Some("again"));
    }

    #[test]
    fn render_lock_surface_bgra_draws_card_border_and_password_dots() -> Result<(), TextError> {
        let text = test_renderer()?;
        let theme = sample_theme();
        let mut ui = LockUiState::new("alice", None);
        ui.push_text("secret");

        let w = 640_u32;
        let h = 480_u32;
        let mut fb = vec![0_u8; usize::try_from(w * h * 4).unwrap_or(0)];
        render_lock_surface_bgra(&mut fb, (w, h, 1), &theme, &ui, &text);

        // Corner pixel uses background color.
        assert_eq!(
            fb.get(0..4),
            Some(
                [
                    theme.background.b(),
                    theme.background.g(),
                    theme.background.r(),
                    theme.background.a()
                ]
                .as_slice()
            )
        );

        // Non-uniform frame contains accent/foreground pixels inside the centered card.
        let bg_pixel = [
            theme.background.b(),
            theme.background.g(),
            theme.background.r(),
            theme.background.a(),
        ];
        assert!(fb.as_chunks::<4>().0.iter().any(|px| *px != bg_pixel));
        assert!(fb.as_chunks::<4>().0.contains(&[
            theme.foreground.b(),
            theme.foreground.g(),
            theme.foreground.r(),
            theme.foreground.a(),
        ]));
        Ok(())
    }

    #[test]
    fn lock_card_scales_and_survives_the_pixel_fallback() -> Result<(), TextError> {
        let text = test_renderer()?;
        let theme = sample_theme();
        let ui = LockUiState::new("alice", None);
        let (w, h) = (640_u32, 480_u32);
        let fg = [theme.accent.b(), theme.accent.g(), theme.accent.r(), 255];
        let count = |fb: &[u8]| fb.as_chunks::<4>().0.iter().filter(|p| **p == fg).count();

        let mut one = vec![0_u8; usize::try_from(w * h * 4).unwrap_or(0)];
        render_lock_surface_bgra(&mut one, (w, h, 1), &theme, &ui, &text);
        let mut two = vec![0_u8; usize::try_from(w * h * 16).unwrap_or(0)];
        render_lock_surface_bgra(&mut two, (w * 2, h * 2, 2), &theme, &ui, &text);
        // Accent border and heading cover about four times the pixels at scale 2.
        let (a, b) = (count(&one), count(&two));
        assert!(b > a * 3 && b < a * 5, "{a} accent pixels at 1x, {b} at 2x");

        // With no usable font the card still draws legible text.
        let pixel = TextRenderer::pixel_fallback();
        let mut fb = vec![0_u8; usize::try_from(w * h * 4).unwrap_or(0)];
        render_lock_surface_bgra(&mut fb, (w, h, 1), &theme, &ui, &pixel);
        assert!(fb.as_chunks::<4>().0.contains(&[
            theme.foreground.b(),
            theme.foreground.g(),
            theme.foreground.r(),
            255
        ]));
        Ok(())
    }

    #[test]
    fn denied_state_renders_urgent_border_pixels() -> Result<(), TextError> {
        let text = test_renderer()?;
        let mut theme = sample_theme();
        theme.urgent = Color32::from_rgb(243, 139, 168);
        let mut ui = LockUiState::new("alice", None);
        ui.apply_auth_result(Err(String::from("Bad password")));

        let w = 480_u32;
        let h = 360_u32;
        let mut fb = vec![0_u8; usize::try_from(w * h * 4).unwrap_or(0)];
        render_lock_surface_bgra(&mut fb, (w, h, 1), &theme, &ui, &text);

        let urgent = [
            theme.urgent.b(),
            theme.urgent.g(),
            theme.urgent.r(),
            theme.urgent.a(),
        ];
        assert!(fb.as_chunks::<4>().0.contains(&urgent));
        Ok(())
    }
}
