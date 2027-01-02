//! The tab strips of window groups on screen: their pictures, clicks and the wheel. What one
//! looks like is in [`crate::look::tabs`], which windows it has in `workspace::groups`.

use std::collections::BTreeMap;

use smithay::reexports::wayland_server::backend::ObjectId;
use trellis_draw::text::TextRenderer;
use trellis_proto::Rect;

use super::{CapturedShmBuffer, HeadlessWaylandState};
use crate::look::tabs::{self, Strip, StripColors, Tab};
use crate::scroll::Scroll;

/// `BTN_LEFT`.
const LEFT: u32 = 0x110;
/// `BTN_MIDDLE`.
const MIDDLE: u32 = 0x112;
/// One notch of a wheel, in 120ths.
const NOTCH: f64 = 120.0;
/// Finger movement that counts as one notch, logical pixels.
const FINGER_NOTCH: f64 = 40.0;

/// Whose pixels a surface of the scene has: the key of the texture caches.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum PixelSource {
    /// A client's surface.
    Client(ObjectId),
    /// The tab strip of the group whose first tab is this window.
    TabStrip(u64),
}

impl PartialEq<ObjectId> for PixelSource {
    fn eq(&self, other: &ObjectId) -> bool {
        matches!(self, Self::Client(id) if id == other)
    }
}

impl PixelSource {
    /// The client surface, if it is one.
    #[must_use]
    pub const fn client(&self) -> Option<&ObjectId> {
        match self {
            Self::Client(id) => Some(id),
            Self::TabStrip(_) => None,
        }
    }
}

/// A strip and its picture.
#[derive(Debug)]
struct Drawn {
    strip: Strip,
    picture: CapturedShmBuffer,
}

/// The strips on screen.
#[derive(Debug, Default)]
pub(super) struct TabStrips {
    /// By the first tab of the group.
    drawn: BTreeMap<u64, Drawn>,
    /// Wheel movement that made no full notch yet.
    scrolled: f64,
    /// The tab the middle button is held on.
    closing: Option<u64>,
}

impl HeadlessWaylandState {
    /// Draws the strips anew that say something else than before, and forgets those that are
    /// gone.
    pub(super) fn refresh_tab_strips(&mut self) {
        if !self.core.has_groups() && self.tab_strips.drawn.is_empty() {
            return;
        }
        let wanted = self.wanted_strips();
        let before = self.tab_strips.drawn.len();
        self.tab_strips
            .drawn
            .retain(|first, _| wanted.contains_key(first));
        let mut changed = self.tab_strips.drawn.len() != before;
        for (first, strip) in wanted {
            let known = self.tab_strips.drawn.get(&first);
            if known.is_some_and(|drawn| drawn.strip == strip) {
                continue;
            }
            let text = TextRenderer::system(&self.core.config().theme.font_family);
            let stamp = self.next_shm_stamp();
            let picture = CapturedShmBuffer {
                width: strip.width,
                height: strip.height(),
                buffer_scale: strip.scale,
                revision: stamp,
                instance: stamp,
                opaque: false,
                damage: super::BufferDamage::default(),
                rgba: strip.draw(&text),
            };
            self.tab_strips
                .drawn
                .insert(first, Drawn { strip, picture });
            changed = true;
        }
        if changed {
            self.surface_dirty = true;
            self.redraw_hints.gpu = true;
        }
    }

    /// Looks up the font of the titles in a thread of its own, so that the first group does not
    /// have to wait for it. For a compositor on a real screen.
    pub(crate) fn load_title_font(&self) {
        let family = self.core.config().theme.font_family.clone();
        std::thread::spawn(move || drop(TextRenderer::system(&family)));
    }

    fn wanted_strips(&self) -> BTreeMap<u64, Strip> {
        let theme = self.shown_theme();
        let colors = StripColors::from_theme(&theme);
        let scale = self.output_scale.max(1);
        let focused = self.focus_to_show(self.core.focused_window_id());
        let mut wanted = BTreeMap::new();
        for (ids, shown) in self.core.groups_on_display() {
            let (Some(first), Some(rect)) = (ids.first(), self.core.tab_strip_of(shown)) else {
                continue;
            };
            // One that has not drawn yet, and may never, has no tab: `wl-paste` opens a window at
            // each paste in a terminal. The tab before it is still the one that is seen.
            let seen = ids
                .iter()
                .take_while(|&&id| id != shown)
                .filter(|&&id| !self.is_newcomer(id))
                .last();
            let shown = match seen {
                Some(&before) if self.is_newcomer(shown) => before,
                _ => shown,
            };
            let tabs = ids
                .iter()
                .filter(|&&id| id == shown || !self.is_newcomer(id))
                .filter_map(|&id| self.core.window_summary(id))
                .map(|window| Tab {
                    shown: window.id == shown,
                    urgent: window.urgent,
                    title: if window.title.trim().is_empty() {
                        window.app_id
                    } else {
                        window.title
                    },
                })
                .collect();
            let strip = Strip {
                width: rect.width.saturating_mul(scale),
                scale,
                tabs,
                focused: focused == Some(shown),
                colors,
                font_pt: theme.font_size_pt,
                radius: u32::from(theme.corner_radius_px),
            };
            wanted.insert(*first, strip);
        }
        wanted
    }

    /// The picture of the strip that belongs above `window`, and its key.
    pub(super) fn strip_above(&self, window: u64) -> Option<(PixelSource, &CapturedShmBuffer)> {
        let first = *self.core.tabs_of(window)?.0.first()?;
        let drawn = self.tab_strips.drawn.get(&first)?;
        Some((PixelSource::TabStrip(first), &drawn.picture))
    }

    /// Whether the picture of the strip `first` is still in use.
    pub(super) fn has_tab_strip(&self, first: u64) -> bool {
        self.tab_strips.drawn.contains_key(&first)
    }

    /// Whether the pointer is on the strip above `window`.
    pub(super) fn is_on_strip_of(&self, window: u64) -> bool {
        let (px, py) = self.pointer_pos;
        self.core
            .tab_strip_of(window)
            .is_some_and(|strip| super::contains(strip, px, py))
    }

    /// The tab the pointer is on.
    fn tab_under_pointer(&self) -> Option<u64> {
        let shown = self.window_id_under_pointer()?;
        let (px, py) = self.pointer_pos;
        let strip: Rect = self
            .core
            .tab_strip_of(shown)
            .filter(|&strip| super::contains(strip, px, py))?;
        let (ids, _) = self.core.tabs_of(shown)?;
        let index = tabs::tab_at(strip.width, ids.len(), px - f64::from(strip.x))?;
        ids.get(index).copied()
    }

    /// A press on a tab: the left button shows it, the middle one closes its window when it is
    /// let go there. `false` if the pointer is on none, or for another button.
    pub(super) fn press_on_tab(&mut self, button: u32) -> bool {
        let Some(tab) = self.tab_under_pointer() else {
            return false;
        };
        match button {
            LEFT => {
                self.core.raise_window(tab);
                let _ = self.release_on_demand_layer();
                self.core.focus_window(Some(tab));
                self.after_tab_change();
                self.begin_tab_drag(tab);
            }
            MIDDLE => self.tab_strips.closing = Some(tab),
            _ => return false,
        }
        true
    }

    /// The middle button is let go: closes the window of the tab it was pressed on, unless the
    /// pointer has left it. `false` if it was pressed on none.
    pub(super) fn release_on_tab(&mut self, button: u32) -> bool {
        if button != MIDDLE {
            return false;
        }
        let Some(tab) = self.tab_strips.closing.take() else {
            return false;
        };
        if self.tab_under_pointer() == Some(tab) {
            let _ = self.ask_to_close(tab);
        }
        true
    }

    /// The wheel or two fingers over a strip go through its tabs, stopping at the ends. `false`
    /// if the pointer is on none.
    pub(super) fn scroll_on_tabs(&mut self, scroll: &Scroll) -> bool {
        let Some(shown) = self
            .tab_under_pointer()
            .and_then(|tab| self.core.tabs_of(tab))
            .map(|(_, shown)| shown)
        else {
            self.tab_strips.scrolled = 0.0;
            return false;
        };
        let notches = |step: crate::scroll::ScrollStep| {
            step.v120
                .map(|v120| v120 / NOTCH)
                .or_else(|| step.pixels.map(|pixels| pixels / FINGER_NOTCH))
                .filter(|notches| notches.is_finite())
                .unwrap_or(0.0)
        };
        let moved = notches(scroll.vertical) + notches(scroll.horizontal);
        self.tab_strips.scrolled += moved;
        if self.tab_strips.scrolled.abs() < 1.0 {
            return true;
        }
        let forward = self.tab_strips.scrolled > 0.0;
        self.tab_strips.scrolled = 0.0;
        if self.core.step_tab_of(shown, forward) {
            self.after_tab_change();
        }
        true
    }

    fn after_tab_change(&mut self) {
        self.sync_keyboard_focus();
        self.push_all_toplevel_configures();
        self.sync_pointer_focus();
        self.surface_dirty = true;
    }
}
