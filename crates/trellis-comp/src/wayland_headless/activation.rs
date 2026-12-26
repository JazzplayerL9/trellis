//! Who may bring a window to the front: `xdg_activation_v1`.
//!
//! A program passes a token to another one ("open this link in the browser"), which shows it to
//! the compositor to get the focus. Taking the focus from someone who is typing is what must
//! not happen, so a window gets it only if **the user asked for it just now**:
//!
//! - the token names a key press or click that its own client received, not older than
//!   [`FRESH_FOR`], and
//! - since that press the user has pressed nothing else, no other window got the focus, and
//!   the session was not locked.
//!
//! The window is then shown and focused, on another tag too. In every other case it is only
//! marked as urgent: its frame and its tag in the bar change colour. A token works once.
//!
//! New windows are not affected; they get the focus as before, see
//! [`super::ai_windows`]. X11 programs cannot ask: `_NET_ACTIVE_WINDOW` is ignored.
//!
//! # Research (Rule #5; see `ATTRIBUTION.md`), read 2026-12-25
//! **xdg-activation-v1** (MIT) leaves the decision to the compositor and suggests the serial of
//! a recent event as the proof. **sway** (`sway/xdg_activation_v1.c`, MIT): focus only for a
//! token from a client that had the focus, otherwise urgency. **niri** and **cosmic-comp**
//! (GPL, behaviour only): a token without a serial means urgency at most, and it has to be
//! newer than the last `enter`. The rule here is stricter: a press, and none after it. No code
//! was copied.

use std::time::{Duration, Instant};

use smithay::delegate_xdg_activation;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::{DisplayHandle, Resource as _};
use smithay::utils::Serial;
use smithay::wayland::xdg_activation::{
    XdgActivationHandler, XdgActivationState, XdgActivationToken, XdgActivationTokenData,
};
use tracing::debug;

use super::HeadlessWaylandState;

/// How long after a key press or click a program may act on it. Starting one takes a moment.
pub const FRESH_FOR: Duration = Duration::from_secs(10);

/// The most tokens kept.
const MOST_TOKENS: usize = 256;

/// The last key press or click, if a client got it.
#[derive(Debug)]
struct Press {
    to: WlSurface,
    serial: Serial,
    at: Instant,
    /// The focused window at the time.
    window: Option<u64>,
}

/// Attached to a token made for a fresh press: which one, and the focused window then.
#[derive(Debug, Clone, Copy)]
struct Asked {
    press: u64,
    window: Option<u64>,
}

/// Activation: the protocol state and what the user did last.
#[derive(Debug)]
pub(super) struct Activation {
    tokens: XdgActivationState,
    /// How many times the user pressed something.
    presses: u64,
    last: Option<Press>,
}

impl Activation {
    pub(super) fn new(display: &DisplayHandle) -> Self {
        Self {
            tokens: XdgActivationState::new::<HeadlessWaylandState>(display),
            presses: 0,
            last: None,
        }
    }
}

impl HeadlessWaylandState {
    /// The user pressed a key or button; what was asked for before is not what they want now.
    pub(super) fn note_press(&mut self) {
        self.activation.presses = self.activation.presses.wrapping_add(1);
        self.activation.last = None;
    }

    /// The press just noted goes to `to` with `serial`.
    pub(super) fn note_press_goes_to(&mut self, to: Option<WlSurface>, serial: Serial) {
        let window = self.core.focused_window_id();
        self.activation.last = to.map(|to| Press {
            to,
            serial,
            at: Instant::now(),
            window,
        });
    }

    /// The press `token` is for, if its client may act on it.
    fn asked_for(&self, token: &XdgActivationTokenData) -> Option<Asked> {
        let press = self.activation.last.as_ref()?;
        let (serial, _) = token.serial.as_ref()?;
        let own = press.to.client().map(|client| client.id()) == token.client_id;
        (own && !self.session_locked
            && serial.is_no_older_than(&press.serial)
            && press.at.elapsed() < FRESH_FOR)
            .then_some(Asked {
                press: self.activation.presses,
                window: press.window,
            })
    }

    /// Whether the user still waits for what they asked for with this token.
    fn still_wanted(&self, token: &XdgActivationTokenData) -> bool {
        !self.session_locked
            && token.timestamp.elapsed() < FRESH_FOR
            && token.user_data.get::<Asked>().is_some_and(|asked| {
                asked.press == self.activation.presses
                    && asked.window == self.core.focused_window_id()
            })
    }
}

impl XdgActivationHandler for HeadlessWaylandState {
    fn activation_state(&mut self) -> &mut XdgActivationState {
        &mut self.activation.tokens
    }

    fn token_created(&mut self, _token: XdgActivationToken, data: XdgActivationTokenData) -> bool {
        if let Some(asked) = self.asked_for(&data) {
            data.user_data.insert_if_missing_threadsafe(|| asked);
        }
        // One that is too old for the focus can still mark a window for a while.
        let tokens = &mut self.activation.tokens;
        tokens.retain_tokens(|_, data| data.timestamp.elapsed() < FRESH_FOR * 6);
        tokens.tokens().count() < MOST_TOKENS
    }

    fn request_activation(
        &mut self,
        token: XdgActivationToken,
        token_data: XdgActivationTokenData,
        surface: WlSurface,
    ) {
        self.activation.tokens.remove_token(&token);
        let Some(window) = self.toplevels.get(&surface.id()).map(|t| t.window_id) else {
            return;
        };
        if self.still_wanted(&token_data) {
            if self.core.show_and_focus_window(window) {
                self.after_core_change();
            }
        } else {
            debug!(window, "a window asked for attention");
            self.core.set_urgent(window, true);
            self.surface_dirty = true;
        }
    }
}
delegate_xdg_activation!(HeadlessWaylandState);
