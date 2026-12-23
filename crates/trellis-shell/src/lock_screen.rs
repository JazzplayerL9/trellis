//! Wayland `ext-session-lock-v1` screen locker UI powered by PAM and `fprintd`.
//!
//! Connects directly to Wayland (`smithay-client-toolkit` + `wl_shm` + `wl_keyboard` +
//! `xkbcommon`), blanks every connected output behind an `ext_session_lock_v1` lock surface,
//! collects password input in memory that is zeroized immediately after verification and on drop,
//! and concurrently listens for fingerprint matches via [`crate::pam::FprintdWatcher`].

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;

use chrono::Local;
use egui::Color32;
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
use trellis_proto::config::TrellisConfig;
use xkbcommon::xkb;

use crate::pam::{
    Authenticator, FprintEvent, FprintdWatcher, PamAuthenticator, current_username, zeroize_string,
};
use crate::pixel_font::{GLYPH_H, draw_text_bgra, text_pixel_width, text_scale_from_pt};
use crate::theme::ResolvedTheme;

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
        match event {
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

/// Renders the lock screen card into an `Argb8888` (`[B, G, R, A]`) buffer of `width × height`.
pub fn render_lock_surface_bgra(
    canvas: &mut [u8],
    width: u32,
    height: u32,
    theme: &ResolvedTheme,
    ui: &LockUiState,
) {
    if width == 0 || height == 0 {
        return;
    }
    fill_rect_bgra(canvas, width, height, 0, 0, width, height, theme.background);

    let card_w = width.saturating_sub(32).min(520).max(200.min(width));
    let card_h = height.saturating_sub(32).min(240).max(160.min(height));
    let card_x = width.saturating_sub(card_w) / 2;
    let card_y = height.saturating_sub(card_h) / 2;

    let border_color = match ui.auth_state {
        AuthVisualState::Denied(_) => theme.urgent,
        AuthVisualState::Verifying | AuthVisualState::Unlocked | AuthVisualState::Idle => {
            theme.accent
        }
    };

    fill_rect_bgra(
        canvas,
        width,
        height,
        card_x,
        card_y,
        card_w,
        card_h,
        border_color,
    );
    fill_rect_bgra(
        canvas,
        width,
        height,
        card_x.saturating_add(2),
        card_y.saturating_add(2),
        card_w.saturating_sub(4),
        card_h.saturating_sub(4),
        theme.panel_surface(),
    );

    render_lock_card_contents(
        canvas,
        width,
        height,
        card_x,
        card_y,
        card_w,
        border_color,
        theme,
        ui,
    );
}

#[allow(clippy::too_many_arguments)]
fn render_lock_card_contents(
    canvas: &mut [u8],
    width: u32,
    height: u32,
    card_x: u32,
    card_y: u32,
    card_w: u32,
    border_color: Color32,
    theme: &ResolvedTheme,
    ui: &LockUiState,
) {
    let scale = text_scale_from_pt(f32::from(theme.font_size_pt_tenths) / 10.0);
    let line_h = GLYPH_H.saturating_mul(scale);

    let header_y = card_y.saturating_add(22);
    draw_centered_text(
        canvas,
        width,
        height,
        card_x,
        card_w,
        header_y,
        "TRELLIS LOCKED",
        scale,
        theme.accent,
    );

    let clock_y = header_y.saturating_add(line_h).saturating_add(12);
    draw_centered_text(
        canvas,
        width,
        height,
        card_x,
        card_w,
        clock_y,
        &ui.clock_label,
        scale,
        theme.foreground,
    );

    let user_line = format!("USER: {}", ui.username);
    let user_y = clock_y.saturating_add(line_h).saturating_add(16);
    draw_centered_text(
        canvas,
        width,
        height,
        card_x,
        card_w,
        user_y,
        &user_line,
        scale,
        theme.muted,
    );

    let box_w = card_w.saturating_sub(64).max(120.min(card_w));
    let box_h = line_h.saturating_add(16);
    let box_x = card_x.saturating_add(card_w.saturating_sub(box_w) / 2);
    let box_y = user_y.saturating_add(line_h).saturating_add(16);

    fill_rect_bgra(
        canvas,
        width,
        height,
        box_x,
        box_y,
        box_w,
        box_h,
        border_color,
    );
    fill_rect_bgra(
        canvas,
        width,
        height,
        box_x.saturating_add(2),
        box_y.saturating_add(2),
        box_w.saturating_sub(4),
        box_h.saturating_sub(4),
        theme.background,
    );

    render_password_dots(
        canvas,
        width,
        height,
        box_x,
        box_y,
        box_w,
        box_h,
        ui.password_len(),
        theme.foreground,
        theme.accent,
        ui.auth_state != AuthVisualState::Verifying,
    );

    let (status_text, status_color) = status_line_text_and_color(ui, theme);
    let status_y = box_y.saturating_add(box_h).saturating_add(18);
    draw_centered_text(
        canvas,
        width,
        height,
        card_x,
        card_w,
        status_y,
        &status_text,
        1.max(scale.min(2)),
        status_color,
    );
}

fn status_line_text_and_color(ui: &LockUiState, theme: &ResolvedTheme) -> (String, Color32) {
    match &ui.auth_state {
        AuthVisualState::Verifying => (String::from("VERIFYING PASSWORD..."), theme.accent),
        AuthVisualState::Unlocked => (String::from("UNLOCKED"), theme.accent),
        AuthVisualState::Denied(reason) => {
            let trimmed = reason.trim();
            if trimmed.is_empty() {
                (String::from("AUTHENTICATION FAILED"), theme.urgent)
            } else {
                (trimmed.to_owned(), theme.urgent)
            }
        }
        AuthVisualState::Idle => ui.fprint_status.as_ref().map_or_else(
            || (String::from("ENTER PASSWORD + PRESS ENTER"), theme.muted),
            |fp| (fp.clone(), theme.muted),
        ),
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_centered_text(
    canvas: &mut [u8],
    fb_w: u32,
    fb_h: u32,
    box_x: u32,
    box_w: u32,
    y: u32,
    text: &str,
    scale: u32,
    color: Color32,
) {
    let text_w = text_pixel_width(text, scale);
    let x = box_x.saturating_add(box_w.saturating_sub(text_w) / 2);
    draw_text_bgra(canvas, fb_w, fb_h, x, y, text, scale, color);
}

#[allow(clippy::too_many_arguments)]
fn render_password_dots(
    canvas: &mut [u8],
    fb_w: u32,
    fb_h: u32,
    box_x: u32,
    box_y: u32,
    box_w: u32,
    box_h: u32,
    count: usize,
    dot_color: Color32,
    cursor_color: Color32,
    show_cursor: bool,
) {
    let dot_size = 8_u32;
    let gap = 6_u32;
    let step = dot_size.saturating_add(gap);
    let max_dots = usize::try_from(box_w.saturating_sub(24) / step).unwrap_or(0);
    let visible = count.min(max_dots);
    let dot_y = box_y.saturating_add(box_h.saturating_sub(dot_size) / 2);
    let start_x = box_x.saturating_add(12);

    for idx in 0..visible {
        let Ok(idx_u32) = u32::try_from(idx) else {
            break;
        };
        let dot_x = start_x.saturating_add(idx_u32.saturating_mul(step));
        fill_rect_bgra(
            canvas, fb_w, fb_h, dot_x, dot_y, dot_size, dot_size, dot_color,
        );
    }

    if show_cursor {
        let vis_u32 = u32::try_from(visible).unwrap_or(0);
        let cursor_x = start_x.saturating_add(vis_u32.saturating_mul(step));
        let cursor_h = box_h.saturating_sub(10).max(4);
        let cursor_y = box_y.saturating_add(box_h.saturating_sub(cursor_h) / 2);
        if cursor_x.saturating_add(2) < box_x.saturating_add(box_w.saturating_sub(4)) {
            fill_rect_bgra(
                canvas,
                fb_w,
                fb_h,
                cursor_x,
                cursor_y,
                2,
                cursor_h,
                cursor_color,
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn fill_rect_bgra(
    canvas: &mut [u8],
    fb_w: u32,
    fb_h: u32,
    x: u32,
    y: u32,
    w: u32,
    h: u32,
    color: Color32,
) {
    let x_end = x.saturating_add(w).min(fb_w);
    let y_end = y.saturating_add(h).min(fb_h);
    let pixel = [color.b(), color.g(), color.r(), color.a()];

    for py in y..y_end {
        let Ok(row_start) = usize::try_from(py.saturating_mul(fb_w)) else {
            continue;
        };
        for px in x..x_end {
            let Ok(col) = usize::try_from(px) else {
                continue;
            };
            let idx = row_start.saturating_add(col).saturating_mul(4);
            if let Some(dst) = canvas.get_mut(idx..idx + 4) {
                dst.copy_from_slice(&pixel);
            }
        }
    }
}

/// Configuration options for running the Wayland session-lock screen.
pub struct SessionLockOptions {
    /// Optional explicit Wayland UNIX socket path (used in tests; `None` uses `WAYLAND_DISPLAY`).
    pub wayland_socket: Option<String>,
    /// Username to authenticate.
    pub username: String,
    /// Visual theme colors and font sizing.
    pub theme: ResolvedTheme,
    /// Authentication backend (production uses [`PamAuthenticator`]).
    pub authenticator: Arc<dyn Authenticator>,
    /// Whether to start concurrent `fprintd-verify` scanning.
    pub enable_fprintd: bool,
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
    let theme = ResolvedTheme::from_config(&config.theme);
    run_session_locker(SessionLockOptions {
        wayland_socket: None,
        username: current_username(),
        theme,
        authenticator: Arc::new(PamAuthenticator::for_system()),
        enable_fprintd: true,
        ready_tx: None,
        status_tx: None,
    })
}

pub(crate) fn load_user_config_or_default() -> TrellisConfig {
    let base_dir = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(std::path::PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .filter(|v| !v.is_empty())
                .map(|home| std::path::PathBuf::from(home).join(".config"))
        });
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
    theme: ResolvedTheme,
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
            let Ok(stride_i32) = i32::try_from(entry.width.saturating_mul(4)) else {
                continue;
            };
            let Ok(width_i32) = i32::try_from(entry.width) else {
                continue;
            };
            let Ok(height_i32) = i32::try_from(entry.height) else {
                continue;
            };
            let needed =
                usize::try_from(entry.width.saturating_mul(entry.height).saturating_mul(4))
                    .unwrap_or(0);
            if needed > self.pool.len() {
                self.pool
                    .resize(needed)
                    .map_err(|err| LockScreenError::Shm(err.to_string()))?;
            }
            let (buffer, canvas) = self
                .pool
                .create_buffer(width_i32, height_i32, stride_i32, wl_shm::Format::Argb8888)
                .map_err(|err| LockScreenError::Shm(err.to_string()))?;

            render_lock_surface_bgra(canvas, entry.width, entry.height, &self.theme, &self.ui);
            let wl_surface = entry.lock_surface.wl_surface();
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
        .then(|| FprintdWatcher::spawn(&opts.username, &fp_tx));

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

    run_event_loop(&conn, &mut event_queue, &mut app, &auth_rx, &fp_rx)
}

fn connect_wayland(socket_path: Option<&str>) -> Result<Connection, LockScreenError> {
    if let Some(path) = socket_path {
        let stream = UnixStream::connect(path)
            .map_err(|err| LockScreenError::WaylandConnect(err.to_string()))?;
        return Connection::from_socket(stream)
            .map_err(|err| LockScreenError::WaylandConnect(err.to_string()));
    }

    if let Ok(conn) = Connection::connect_to_env() {
        return Ok(conn);
    }

    let dirs = default_wayland_candidate_dirs();
    if let Some(discovered) = discover_wayland_socket_in_dirs(&dirs) {
        let stream = UnixStream::connect(&discovered)
            .map_err(|err| LockScreenError::WaylandConnect(err.to_string()))?;
        return Connection::from_socket(stream)
            .map_err(|err| LockScreenError::WaylandConnect(err.to_string()));
    }

    Connection::connect_to_env().map_err(|err| LockScreenError::WaylandConnect(err.to_string()))
}

fn default_wayland_candidate_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(xdg) = std::env::var_os("XDG_RUNTIME_DIR").filter(|v| !v.is_empty()) {
        dirs.push(PathBuf::from(xdg));
    }
    // SAFETY: `libc::geteuid()` takes no pointers and always returns the calling effective UID.
    let uid = unsafe { libc::geteuid() };
    for candidate in [
        PathBuf::from(format!("/run/user/{uid}")),
        PathBuf::from(format!("/tmp/trellis-{uid}")),
    ] {
        if !dirs.contains(&candidate) {
            dirs.push(candidate);
        }
    }
    dirs
}

/// Discovers a live Wayland compositor socket inside `dirs`, preferring `wayland-trellis-0`
/// then other `wayland-trellis-*` sockets before falling back to generic `wayland-*` sockets.
#[must_use]
pub fn discover_wayland_socket_in_dirs(dirs: &[PathBuf]) -> Option<PathBuf> {
    for dir in dirs {
        let preferred = dir.join("wayland-trellis-0");
        if is_connectable_wayland_socket(&preferred) {
            return Some(preferred);
        }
    }

    let mut trellis_others = Vec::new();
    let mut generic_wayland = Vec::new();
    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(name_str) = name.to_str() else {
                continue;
            };
            if Path::new(name_str)
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("lock"))
            {
                continue;
            }
            let path = entry.path();
            if name_str.starts_with("wayland-trellis-") {
                trellis_others.push(path);
            } else if name_str.starts_with("wayland-") {
                generic_wayland.push(path);
            }
        }
    }
    trellis_others.sort();
    generic_wayland.sort();

    trellis_others
        .into_iter()
        .chain(generic_wayland)
        .find(|candidate| is_connectable_wayland_socket(candidate))
}

fn is_connectable_wayland_socket(path: &Path) -> bool {
    path.exists() && UnixStream::connect(path).is_ok()
}

fn run_event_loop(
    conn: &Connection,
    event_queue: &mut smithay_client_toolkit::reexports::client::EventQueue<LockApp>,
    app: &mut LockApp,
    auth_rx: &Receiver<Result<(), String>>,
    fp_rx: &Receiver<FprintEvent>,
) -> Result<(), LockScreenError> {
    loop {
        event_queue
            .dispatch_pending(app)
            .map_err(|err| LockScreenError::Dispatch(err.to_string()))?;

        while let Ok(res) = auth_rx.try_recv() {
            app.ui.apply_auth_result(res);
            if let Some(tx) = &app.status_tx {
                let _ = tx.send(app.ui.auth_state.clone());
            }
        }
        while let Ok(ev) = fp_rx.try_recv() {
            app.ui.apply_fprint_event(ev);
            if let Some(tx) = &app.status_tx {
                let _ = tx.send(app.ui.auth_state.clone());
            }
        }
        app.ui.refresh_clock();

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
                guard
                    .read()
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
        _surface: &wl_surface::WlSurface,
        _new_factor: i32,
    ) {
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
    use egui::Color32;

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
    fn render_lock_surface_bgra_draws_card_border_and_password_dots() {
        let theme = sample_theme();
        let mut ui = LockUiState::new("alice", None);
        ui.push_text("secret");

        let w = 640_u32;
        let h = 480_u32;
        let mut fb = vec![0_u8; usize::try_from(w * h * 4).unwrap_or(0)];
        render_lock_surface_bgra(&mut fb, w, h, &theme, &ui);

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
    }

    #[test]
    fn denied_state_renders_urgent_border_pixels() {
        let mut theme = sample_theme();
        theme.urgent = Color32::from_rgb(243, 139, 168);
        let mut ui = LockUiState::new("alice", None);
        ui.apply_auth_result(Err(String::from("Bad password")));

        let w = 480_u32;
        let h = 360_u32;
        let mut fb = vec![0_u8; usize::try_from(w * h * 4).unwrap_or(0)];
        render_lock_surface_bgra(&mut fb, w, h, &theme, &ui);

        let urgent = [
            theme.urgent.b(),
            theme.urgent.g(),
            theme.urgent.r(),
            theme.urgent.a(),
        ];
        assert!(fb.as_chunks::<4>().0.contains(&urgent));
    }

    #[test]
    fn discover_wayland_socket_prefers_trellis_and_skips_stale() {
        use std::os::unix::net::UnixListener;
        use std::time::{SystemTime, UNIX_EPOCH};

        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir = std::env::temp_dir().join(format!(
            "trellis-wl-discover-{}-{nanos}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        assert!(std::fs::create_dir_all(&dir).is_ok());

        // Stale non-listening socket file must be ignored even if named wayland-trellis-0.
        assert!(std::fs::write(dir.join("wayland-trellis-0"), "").is_ok());
        assert_eq!(
            super::discover_wayland_socket_in_dirs(std::slice::from_ref(&dir)),
            None
        );

        // Live generic socket works as fallback.
        let generic_path = dir.join("wayland-0");
        let _generic_listener = UnixListener::bind(&generic_path);
        assert_eq!(
            super::discover_wayland_socket_in_dirs(std::slice::from_ref(&dir)),
            Some(generic_path)
        );

        // Live trellis-named socket takes precedence over generic wayland-0.
        let trellis_path = dir.join("wayland-trellis-1");
        let _trellis_listener = UnixListener::bind(&trellis_path);
        assert_eq!(
            super::discover_wayland_socket_in_dirs(std::slice::from_ref(&dir)),
            Some(trellis_path)
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
