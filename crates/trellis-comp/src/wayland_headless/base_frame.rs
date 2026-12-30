//! The picture under the scene: the backdrop, and what stands in for missing clients.
//!
//! Normally this is the cached backdrop alone, so the GPU path uploads it once per session.
//! Cards for windows without a client (the starter hints) and the built-in status bar (until
//! `trellis-shell` has drawn its own) are added only while they are needed. Every window used
//! to get a card behind it, which showed for a moment whenever a client had no buffer yet.

use std::sync::Arc;

use trellis_proto::{AiStatusState, PrivacyState, StateSnapshot};

use super::HeadlessWaylandState;
use crate::headless_render::{Framebuffer, render_desktop_over};
use crate::runtime_config::format_local_clock_with;

/// Everything the base frame shows. Equal values render the same pixels, so a backend keeps
/// its uploaded texture while this does not change.
#[derive(Debug, Clone)]
pub struct BaseFrame {
    backdrop: Arc<Framebuffer>,
    /// Cards and the built-in bar, with the clock text, if any are shown.
    stand_ins: Option<(Box<StateSnapshot>, String)>,
    scale: u32,
}

impl PartialEq for BaseFrame {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.backdrop, &other.backdrop)
            && self.scale == other.scale
            && self.stand_ins == other.stand_ins
    }
}

impl BaseFrame {
    /// The pixels, at physical resolution.
    #[must_use]
    pub fn render(&self) -> Arc<Framebuffer> {
        self.stand_ins.as_ref().map_or_else(
            || Arc::clone(&self.backdrop),
            |(snapshot, clock)| {
                let backdrop = Framebuffer::clone(&self.backdrop);
                Arc::new(render_desktop_over(backdrop, snapshot, clock, self.scale))
            },
        )
    }
}

impl HeadlessWaylandState {
    /// The base frame for the layout on screen. `privacy` and `ai` are for the built-in bar.
    ///
    /// Not for a locked session: there the renderers draw black instead.
    #[must_use]
    pub fn base_frame(&self, privacy: PrivacyState, ai: AiStatusState) -> BaseFrame {
        let config = self.core.config();
        let mut wm = self.presented_wm_state();
        let tags = wm
            .outputs
            .first()
            .map_or(1_u16, trellis_proto::OutputState::window_tags);
        wm.windows.retain(|w| {
            (w.tag_mask & tags) != 0
                && !self.toplevels.values().any(|t| t.window_id == w.id)
                && !self.x11_windows.values().any(|x| x.window_id == Some(w.id))
        });
        let shows_bar = config.bar.enabled && self.latest_layer_shm_buffer().is_none();
        let stand_ins = (shows_bar || !wm.windows.is_empty()).then(|| {
            let mut config = config.clone();
            config.bar.enabled = shows_bar;
            config.theme = self.shown_theme().into_owned();
            let clock = format_local_clock_with(&config.bar.clock_format);
            let snapshot = StateSnapshot {
                config,
                wm,
                privacy,
                ai,
                ..StateSnapshot::default()
            };
            (Box::new(snapshot), clock)
        });
        let output = self.output_rect_physical();
        BaseFrame {
            backdrop: self
                .backdrop
                .frame(output.width, output.height, &config.theme, self.light()),
            stand_ins,
            scale: self.output_scale.max(1),
        }
    }
}
