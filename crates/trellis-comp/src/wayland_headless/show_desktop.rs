//! Show desktop in the Wayland and X11 frontend. What it is, what ends it and the research are
//! in the core (`crate::workspace`, submodule `show_desktop`); this module says what else is out
//! of view with the windows, which the core knows nothing about.
//!
//! The windows themselves need nothing here. Every path that draws, hits or paces a window asks
//! for the tags whose windows are on view ([`trellis_proto::OutputState::window_tags`]) or
//! whether the core shows it ([`crate::CompositorCore::is_window_shown`]), and gets "none" and
//! "no": the same answers as for a window on another tag. So a window out of view
//! - is not drawn, nor its `xdg_popup`s, and leaves with the animation of a tag switch;
//! - is never under the pointer and never has the keyboard, which goes to a layer surface that
//!   asks for it or to nobody;
//! - gets its frame callbacks at the slow rate of hidden windows (never none at all: a client
//!   blocked on one could not answer the configure that shows it again; see `frame_pacing`);
//! - still counts with its idle inhibitor (`idle_inhibit` never asks where a window is);
//! - lets go of a drag at the next pump (`pointer_drag`'s `tick_drag`, as for any window that
//!   is no longer there for it);
//! - is in a reload checkpoint with its tags and place, as always.
//!
//! The key itself is here too: [`HeadlessWaylandState::show_desktop_tap`] asks
//! [`crate::hold_gesture::HoldGesture`] whether a press is a new one or a further tap in the same
//! hold, and key releases reach it through [`HeadlessWaylandState::hold_sees_release`]. The
//! lock, a switch to another terminal and a nested window that loses the keyboard release every
//! key that is down (`release_all_pressed_keys`), through the same path, so a hold ends there.
//!
//! Added here:
//! - **X11 override-redirect windows** (menus, tooltips) belong to windows that are out of
//!   view, and the compositor cannot tell which, so none of them is drawn or hit while the
//!   desktop is shown. One that is still open afterwards is there again.
//! - **The widgets** at [`ShowDesktop::Wallpaper`]: layer surfaces with the widgets' namespace
//!   are not drawn, not hit and paced like hidden windows. They stay mapped, so the next step
//!   shows them without the widget process doing anything. Showing widgets that the *user*
//!   had hidden, for the step in between, is the widget process's part (`trellis-shell`,
//!   `widgets::desk`): only it knows them.
//! - The bar, the chat panel, menus, notifications and every other layer surface stay.
//! - **Screenshots** show what is on screen: an output capture has the desktop without the
//!   windows; a capture of one window still works, as for a window on another tag. The gates
//!   of the session lock and Privacy Blackout come first and are untouched.

use smithay::reexports::wayland_server::Resource as _;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::wayland::shell::wlr_layer::LayerSurface;
use trellis_proto::ShowDesktop;
use trellis_proto::conjure::WIDGET_NAMESPACE;

use super::layer_shell::has_namespace;
use crate::actions::{
    ActionOutcome, KeyModifiers, KeySymbol, evdev_to_key_symbol, evdev_to_modifier,
};
use crate::hold_gesture::Tap;
use super::{DEFAULT_HEADLESS_OUTPUT, HeadlessWaylandState};

impl HeadlessWaylandState {
    /// How far the output is showing its desktop instead of its windows.
    #[must_use]
    pub fn shown_desktop(&self) -> ShowDesktop {
        self.core.show_desktop(DEFAULT_HEADLESS_OUTPUT)
    }

    /// Whether X11 override-redirect windows are out of view with the windows they belong to.
    pub(super) fn hides_x11_menus(&self) -> bool {
        self.shown_desktop().hides_windows()
    }

    /// Whether layer surface `surface` is a widget that is out of view now.
    pub(super) fn is_hidden_widget(&self, surface: &LayerSurface) -> bool {
        self.shown_desktop().hides_widgets() && has_namespace(surface, WIDGET_NAMESPACE)
    }

    /// Whether the surface tree with `root` is one of the things this module takes out of view:
    /// a hidden widget or an X11 override-redirect window. Windows are the core's to answer.
    pub(super) fn tree_is_out_of_view(&self, root: &WlSurface) -> bool {
        let step = self.shown_desktop();
        if !step.hides_windows() {
            return false;
        }
        let id = root.id();
        let is_menu = || {
            self.x11_windows.values().any(|x11| {
                x11.override_redirect
                    && x11
                        .surface
                        .wl_surface()
                        .is_some_and(|surface| surface.id() == id)
            })
        };
        let is_widget = || {
            self.layer_surfaces
                .iter()
                .any(|ls| ls.wl_surface().id() == id && self.is_hidden_widget(ls))
        };
        is_menu() || is_widget()
    }

    /// `Super+Ctrl+D` was pressed with `mods + key`. A new press shows the desktop or brings the
    /// windows back; a further tap while the modifiers are held goes one step on (see the core's
    /// `show_desktop` and [`crate::hold_gesture`]). `None` for the keyboard's repeat of a letter
    /// that is held, which does nothing.
    pub(super) fn show_desktop_tap(
        &mut self,
        mods: KeyModifiers,
        key: KeySymbol,
    ) -> Option<ActionOutcome> {
        let step = match self.hold.tap(mods, key) {
            Tap::Repeat => return None,
            Tap::First => self.core.toggle_show_desktop(),
            Tap::Further => self.core.step_show_desktop(),
        };
        Some(step.map_or(ActionOutcome::NoOp, |_| ActionOutcome::RelayoutRequired))
    }

    /// A key went up: if it is a modifier, a held shortcut that has it is no longer held; a
    /// letter may be tapped again. With `Alt` standing in for `Super` (`--nested`), it does here
    /// too.
    pub(super) fn hold_sees_release(&mut self, xkb_keycode: u32) {
        let evdev = xkb_keycode.saturating_sub(8);
        if let Some(modifier) = evdev_to_modifier(evdev) {
            let modifier = if self.alt_is_super() {
                modifier.map_alt_to_super()
            } else {
                modifier
            };
            self.hold.modifier_up(modifier);
        } else if let Some(key) = evdev_to_key_symbol(evdev) {
            self.hold.key_up(key);
        }
    }

    /// Whether `Super+Ctrl+D` would go one step on now instead of starting over: its modifiers
    /// have been held since it was last pressed.
    #[must_use]
    pub const fn shortcut_is_held(&self) -> bool {
        self.hold.is_held()
    }
}
