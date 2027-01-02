//! Where the bar is, and whether there is one: `bar.enabled`, `bar.edge` and `bar.height_px`.
//!
//! A change of the settings counts at once. Without the bar its surface stays, unmapped as
//! `wlr-layer-shell` describes it: no buffer, and no space kept free. Notifications, the volume
//! overlay and the tray's programs are not part of the bar and go on.
//!
//! Showing it again begins as the first time: a commit without a buffer, and nothing is drawn
//! before the compositor's answer, which wlroots compositors insist on.

use smithay_client_toolkit::shell::WaylandSurface as _;
use smithay_client_toolkit::shell::wlr_layer::{Anchor, LayerSurface};
use trellis_proto::config::{BarConfig, BarEdge};

use super::LayerBarState;

/// Where the bar was last asked to be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Place {
    shown: bool,
    edge: BarEdge,
    pub(super) height: u32,
}

impl Default for Place {
    fn default() -> Self {
        Self::of(&BarConfig::default())
    }
}

impl Place {
    pub(super) fn of(bar: &BarConfig) -> Self {
        Self {
            shown: bar.enabled,
            edge: bar.edge,
            height: u32::from(bar.height_px),
        }
    }

    /// Asks for this place, from the next commit on.
    pub(super) fn ask(self, layer: &LayerSurface) {
        let side = match self.edge {
            BarEdge::Top => Anchor::TOP,
            BarEdge::Bottom => Anchor::BOTTOM,
        };
        let space = if self.shown { self.height } else { 0 };
        layer.set_anchor(side | Anchor::LEFT | Anchor::RIGHT);
        layer.set_size(0, self.height);
        layer.set_exclusive_zone(i32::try_from(space).unwrap_or(0));
    }
}

impl LayerBarState {
    /// Puts the bar where the settings want it. Returns whether it can be drawn now.
    pub(super) fn take_place(&mut self) -> bool {
        let wanted = self
            .shared
            .lock()
            .map_or(self.place, |g| Place::of(&g.snapshot.config.bar));
        let before = std::mem::replace(&mut self.place, wanted);
        if wanted != before {
            wanted.ask(&self.layer);
            if !wanted.shown {
                self.layer.attach(None, 0, 0);
            }
            if wanted.shown != before.shown {
                self.configured = false;
                // No frame of a hidden bar will be reported.
                self.seen = crate::seen::Seen::default();
            }
            self.layer.commit();
        }
        wanted.shown && self.configured
    }
}
