//! What has the keyboard: a Wayland surface, or an X11 window.
//!
//! An X11 window needs two things to be typed into. `Xwayland` gets the keys for its surface
//! like every Wayland client, and it passes them on to the window that has the *X11* input
//! focus, which only the window manager gives (ICCCM 4.1.7). Without the second, every key is
//! dropped, unless the program takes the focus by itself.
//!
//! # Research (Rule #5; see `ATTRIBUTION.md`)
//! **Smithay** 0.7 (MIT) does both in its `KeyboardTarget` for `X11Surface`, by the input model
//! the window asks for; its compositor **anvil** (MIT) has an enum like this one.

use std::borrow::Cow;

use smithay::backend::input::KeyState;
use smithay::input::Seat;
use smithay::input::keyboard::{KeyboardTarget, KeysymHandle, ModifiersState};
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{IsAlive, Serial};
use smithay::wayland::seat::WaylandFocus;
use smithay::xwayland::X11Surface;

use super::HeadlessWaylandState;

/// Who has the keyboard.
#[derive(Debug, Clone, PartialEq)]
pub enum KeyboardFocus {
    /// A surface of a Wayland client.
    Wayland(WlSurface),
    /// An X11 window and the surface it is shown on. A window that gets another surface has to
    /// be given the keyboard again, so both count when two are compared.
    X11(Box<X11Surface>, WlSurface),
}

impl KeyboardFocus {
    /// The surface it is shown on.
    #[must_use]
    pub const fn surface(&self) -> &WlSurface {
        match self {
            Self::Wayland(surface) | Self::X11(_, surface) => surface,
        }
    }
}

impl IsAlive for KeyboardFocus {
    fn alive(&self) -> bool {
        self.surface().alive()
    }
}

impl WaylandFocus for KeyboardFocus {
    fn wl_surface(&self) -> Option<Cow<'_, WlSurface>> {
        Some(Cow::Borrowed(self.surface()))
    }
}

type Handler = HeadlessWaylandState;

impl KeyboardTarget<Handler> for KeyboardFocus {
    fn enter(
        &self,
        seat: &Seat<Handler>,
        data: &mut Handler,
        keys: Vec<KeysymHandle<'_>>,
        serial: Serial,
    ) {
        match self {
            Self::Wayland(to) => KeyboardTarget::enter(to, seat, data, keys, serial),
            Self::X11(to, _) => KeyboardTarget::enter(&**to, seat, data, keys, serial),
        }
    }

    fn leave(&self, seat: &Seat<Handler>, data: &mut Handler, serial: Serial) {
        match self {
            Self::Wayland(to) => KeyboardTarget::leave(to, seat, data, serial),
            Self::X11(to, _) => KeyboardTarget::leave(&**to, seat, data, serial),
        }
    }

    fn key(
        &self,
        seat: &Seat<Handler>,
        data: &mut Handler,
        key: KeysymHandle<'_>,
        state: KeyState,
        serial: Serial,
        time: u32,
    ) {
        match self {
            Self::Wayland(to) => KeyboardTarget::key(to, seat, data, key, state, serial, time),
            Self::X11(to, _) => KeyboardTarget::key(&**to, seat, data, key, state, serial, time),
        }
    }

    fn modifiers(
        &self,
        seat: &Seat<Handler>,
        data: &mut Handler,
        modifiers: ModifiersState,
        serial: Serial,
    ) {
        match self {
            Self::Wayland(to) => KeyboardTarget::modifiers(to, seat, data, modifiers, serial),
            Self::X11(to, _) => KeyboardTarget::modifiers(&**to, seat, data, modifiers, serial),
        }
    }
}

impl HeadlessWaylandState {
    /// The surface that has the keyboard, of a Wayland client or of an X11 window.
    pub(super) fn keyboard_surface(&self) -> Option<WlSurface> {
        let focus = self.keyboard.current_focus();
        focus.map(|focus| focus.surface().clone())
    }
}
