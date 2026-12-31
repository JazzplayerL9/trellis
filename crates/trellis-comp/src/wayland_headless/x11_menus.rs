//! The order of X11 menus: which one is in front where two overlap.
//!
//! Menus, submenus and tooltips of X11 programs are windows that no window manager places
//! (override-redirect). Their program puts a submenu beside its menu, or over it where there is
//! no room, and counts on it being in front.
//!
//! # Research (Rule #0; behaviour only)
//! **sway** (`sway/desktop/xwayland.c`) and **dwl** put such a window in front of the others when
//! it maps. The X server's own order, which a program changes by raising a window, comes with
//! `ConfigureNotify`; it is followed here too.

use super::HeadlessWaylandState;
use crate::xwayland_bridge::TrackedX11Window;

/// The X11 windows that no window manager places, from the back to the front. Those that are not
/// on screen count too: a program may keep a closed menu, and raise another one above it.
#[derive(Debug, Default)]
pub struct X11Menus(Vec<u32>);

impl X11Menus {
    /// Window `id` was made or came on screen: it is in front.
    pub fn in_front(&mut self, id: u32) {
        self.gone(id);
        self.0.push(id);
    }

    /// Window `id` is no more.
    pub fn gone(&mut self, id: u32) {
        self.0.retain(|&other| other != id);
    }

    pub fn clear(&mut self) {
        self.0.clear();
    }

    /// The X server has window `id` right in front of `below`. Says nothing about menus if
    /// either is not one.
    pub fn restacked(&mut self, id: u32, below: Option<u32>) {
        let Some(below) = below.filter(|below| *below != id && self.0.contains(below)) else {
            return;
        };
        if !self.0.contains(&id) {
            return;
        }
        self.gone(id);
        if let Some(at) = self.0.iter().position(|&other| other == below) {
            self.0.insert(at.saturating_add(1), id);
        }
    }
}

impl HeadlessWaylandState {
    /// The X11 menus on screen, from the back to the front: the order to draw them in. The
    /// pointer looks from the other end.
    pub(super) fn x11_menus_from_back(&self) -> impl DoubleEndedIterator<Item = &TrackedX11Window> {
        let all = self.x11_menus.0.iter();
        all.filter_map(|id| self.x11_windows.get(id))
            .filter(|x11| x11.override_redirect && x11.surface.is_mapped())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_newest_is_in_front_until_another_is_raised() {
        let mut menus = X11Menus::default();
        for id in [9, 2, 5] {
            menus.in_front(id);
        }
        assert_eq!(menus.0, [9, 2, 5]);
        menus.restacked(9, Some(5));
        assert_eq!(menus.0, [2, 5, 9]);
        menus.restacked(9, Some(2));
        assert_eq!(menus.0, [2, 9, 5]);
        // An ordinary window, the very back, itself, one nobody knows.
        menus.restacked(9, Some(77));
        menus.restacked(5, None);
        menus.restacked(5, Some(5));
        menus.restacked(77, Some(2));
        assert_eq!(menus.0, [2, 9, 5]);
        menus.in_front(2);
        menus.gone(9);
        assert_eq!(menus.0, [5, 2]);
    }
}
