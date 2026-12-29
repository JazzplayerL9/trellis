//! Dialogs of native Wayland clients: which toplevels float by themselves, and at what size.
//!
//! A toplevel is a dialog if it names a parent, or if it can have only one size (`GTK` declares
//! that for windows that are not resizable). The second is often known only after the first
//! configure: `GTK` 3 sends its size limits with its first buffer. So a new toplevel is looked at
//! until it shows that buffer. After that, whether it floats is the user's business.
//!
//! A dialog is asked for its size (a `0x0` configure) instead of being told one, and its frame
//! follows when the client changes that size by itself, as assistants do from page to page.

use smithay::reexports::wayland_server::Resource as _;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::wayland::compositor::with_states;
use smithay::wayland::shell::xdg::{SurfaceCachedState, ToplevelSurface, XdgToplevelSurfaceData};

use super::HeadlessWaylandState;
use crate::rules::WindowKind;

/// Who decides the size of a toplevel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Sizing {
    /// Trellis, unless the client turns out to be a dialog by its first buffer.
    Undecided,
    /// The client, which has been asked and has not shown a buffer yet.
    Asked,
    /// The client; its frame follows.
    Client,
    /// Trellis.
    Trellis,
}

impl Sizing {
    /// For a toplevel that has just been mapped.
    pub(super) const fn on_map(kind: WindowKind, floating: bool, placed: bool) -> Self {
        match (placed, kind) {
            (false, WindowKind::DialogOrModal) if floating => Self::Asked,
            // Placed already, or a rule tiles this dialog.
            (true, _) | (false, WindowKind::DialogOrModal) => Self::Trellis,
            (false, _) => Self::Undecided,
        }
    }
}

/// Whether a window with these limits (`0` for none) can have only one width or height.
const fn is_fixed(min: (i32, i32), max: (i32, i32)) -> bool {
    min.0 > 0 && min.1 > 0 && (min.0 == max.0 || min.1 == max.1)
}

/// What `surface` is, by what its client has said so far.
pub(super) fn kind_of(surface: &ToplevelSurface) -> WindowKind {
    let fixed = || {
        with_states(surface.wl_surface(), |states| {
            let mut cached = states.cached_state.get::<SurfaceCachedState>();
            let now = *cached.current();
            drop(cached);
            is_fixed(
                (now.min_size.w, now.min_size.h),
                (now.max_size.w, now.max_size.h),
            )
        })
    };
    if surface.parent().is_some() || fixed() {
        WindowKind::DialogOrModal
    } else {
        WindowKind::Normal
    }
}

/// Whether the client has yet to answer a configure, so that its size may be an old one.
fn owes_an_answer(surface: &WlSurface) -> bool {
    with_states(surface, |states| {
        states
            .data_map
            .get::<XdgToplevelSurfaceData>()
            .and_then(|data| data.lock().ok())
            .is_some_and(|role| !role.pending_configures().is_empty())
    })
}

impl HeadlessWaylandState {
    /// `surface` committed: floats a new toplevel that turned out to be a dialog, and gives a
    /// dialog the frame that fits what its client drew.
    pub(super) fn note_dialog_commit(&mut self, surface: &WlSurface) {
        let Some(tracked) = self.toplevels.get(&surface.id()) else {
            return;
        };
        let (id, before) = (tracked.window_id, tracked.sizing);
        if before == Sizing::Trellis {
            return;
        }
        let kind = kind_of(&tracked.surface);
        let drawn = self.drawn_client_size(surface);
        let mut sizing = before;
        if before == Sizing::Undecided {
            if kind == WindowKind::DialogOrModal {
                sizing = if self.core.float_as_dialog(id) {
                    Sizing::Asked
                } else {
                    Sizing::Trellis
                };
            } else if drawn.is_some() {
                sizing = Sizing::Trellis;
            }
        }
        let mut changed = sizing != before && sizing == Sizing::Asked;
        if let Some((width, height)) = drawn {
            let both = u32::from(self.core.config().theme.border_px).saturating_mul(2);
            let frame = (width.saturating_add(both), height.saturating_add(both));
            if sizing == Sizing::Asked {
                sizing = Sizing::Client;
                let parent = self.parent_window(id);
                changed |= self.core.place_dialog(id, frame, parent);
            } else if sizing == Sizing::Client && !self.is_resizing(id) && !owes_an_answer(surface)
            {
                changed |= self.core.resize_dialog(id, frame);
            }
        }
        if let Some(tracked) = self.toplevels.get_mut(&surface.id()) {
            tracked.sizing = sizing;
        }
        if changed {
            self.after_core_change();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_window_with_one_possible_size_is_fixed() {
        assert!(is_fixed((807, 185), (807, 185)));
        assert!(is_fixed((300, 100), (300, 900)), "one side is enough");
        assert!(!is_fixed((0, 0), (0, 0)), "no limits");
        assert!(!is_fixed((400, 300), (0, 0)), "only a least size");
        assert!(!is_fixed((400, 300), (800, 600)));
    }

    #[test]
    fn a_dialog_chooses_its_size_unless_a_rule_or_a_reload_placed_it() {
        let dialog = WindowKind::DialogOrModal;
        assert_eq!(Sizing::on_map(dialog, true, false), Sizing::Asked);
        assert_eq!(Sizing::on_map(dialog, false, false), Sizing::Trellis);
        assert_eq!(Sizing::on_map(dialog, true, true), Sizing::Trellis);
        let normal = WindowKind::Normal;
        assert_eq!(Sizing::on_map(normal, false, false), Sizing::Undecided);
    }
}
