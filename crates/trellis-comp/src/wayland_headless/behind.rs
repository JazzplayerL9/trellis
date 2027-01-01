//! Which layer surfaces nobody can see, because a window lies over them that nothing shines
//! through.
//!
//! A widget behind a browser ran its script and painted its picture all day for nobody. Such a
//! surface counts as not presented (see `frame_pacing`): it gets no frame callbacks, which is
//! how Wayland tells a client that there is no need to draw.
//!
//! # Rules
//! - **Only what the client itself says counts:** a buffer without an alpha channel, or the
//!   region given with `wl_surface.set_opaque_region`. A terminal with a translucent background
//!   says neither, and what is behind it goes on moving. A wrong answer here would show a
//!   frozen picture, so in doubt a surface counts as seen.
//! - Nothing counts while a layout transaction or an animation runs: what is on screen then is
//!   not where the layout has it.
//! - The rounded corners of a window are not solid. One window has to hide the whole surface;
//!   two that do it together are not put together.
//! - A fullscreen window lies on black, so all of it is solid, and it also hides the bar and
//!   the other surfaces that go below it.
//!
//! # Research (Rule #0)
//! - **wlroots** (`types/scene/wlr_scene.c`, MIT): `scene_node_opaque_region` takes a buffer
//!   without alpha or the surface's opaque region, each node keeps the region of it that is
//!   visible, and a surface with nothing visible gets no frame-done event.
//!
//! No code was copied.

use smithay::reexports::wayland_server::Resource as _;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{Logical, Point};
use smithay::wayland::compositor::{RectangleKind, SurfaceAttributes, SurfaceData};
use smithay::wayland::shell::wlr_layer::LayerSurface;
use trellis_proto::Rect;

use super::HeadlessWaylandState;
use super::layer_shell::{above_windows, cached_state, is_trellis_bar};
use super::scene::physical_rect;
use crate::look::WindowLook;
use crate::look::shape::intersect;

/// Where windows are that nothing shines through, physical pixels.
#[derive(Debug, Default)]
pub(super) struct Solid {
    /// Parts of windows.
    windows: Vec<Rect>,
    /// The output, if a fullscreen window fills it.
    fullscreen: Option<Rect>,
}

/// The parts of a surface at logical `loc`, drawn to `dst`, that its client says are opaque:
/// all of it if its buffer has no alpha channel (`whole`), else its opaque region. A region
/// that something was taken out of again counts as none.
pub(super) fn solid_parts(
    states: &SurfaceData,
    loc: Point<i32, Logical>,
    scale: u32,
    dst: Rect,
    whole: bool,
) -> Vec<Rect> {
    if whole {
        return vec![dst];
    }
    let region = states
        .cached_state
        .get::<SurfaceAttributes>()
        .current()
        .opaque_region
        .clone();
    let Some(region) = region else {
        return Vec::new();
    };
    if region
        .rects
        .iter()
        .any(|(kind, _)| matches!(kind, RectangleKind::Subtract))
    {
        return Vec::new();
    }
    region
        .rects
        .iter()
        .filter_map(|(_, part)| {
            let part = Rect {
                x: loc.x.saturating_add(part.loc.x),
                y: loc.y.saturating_add(part.loc.y),
                width: u32::try_from(part.size.w).ok()?,
                height: u32::try_from(part.size.h).ok()?,
            };
            intersect(physical_rect(part, scale), dst)
        })
        .collect()
}

/// The two largest rectangles in `window` that leave out corners of `radius`.
fn without_corners(window: Rect, radius: u32) -> Vec<Rect> {
    if radius == 0 {
        return vec![window];
    }
    let both = radius.saturating_mul(2);
    vec![
        Rect {
            x: window.x.saturating_add_unsigned(radius),
            width: window.width.saturating_sub(both),
            ..window
        },
        Rect {
            y: window.y.saturating_add_unsigned(radius),
            height: window.height.saturating_sub(both),
            ..window
        },
    ]
}

/// Whether all of `inner` lies in `outer`.
fn holds(outer: Rect, inner: Rect) -> bool {
    intersect(outer, inner) == Some(inner)
}

impl HeadlessWaylandState {
    /// Where nothing behind the windows can be seen now.
    pub(super) fn solid_places(&self) -> Solid {
        let mut solid = Solid::default();
        // Cheap to answer on a desktop with nothing behind its windows.
        if self.session_locked
            || self.layer_surfaces.is_empty()
            || self.layout_txn.is_pending()
            || self.motion_active()
        {
            return solid;
        }
        let scale = self.output_scale.max(1);
        let wm = self.presented_wm_state();
        let tags = wm
            .outputs
            .first()
            .map_or(1_u16, trellis_proto::OutputState::window_tags);
        let radius = WindowLook::from_theme(&self.shown_theme(), scale).radius();
        let cover = self.presented_cover();
        for window in wm.windows.iter().filter(|w| (w.tag_mask & tags) != 0) {
            let place = physical_rect(window.geometry, scale);
            if cover == Some(window.id) {
                solid.fullscreen = Some(place);
                solid.windows.push(place);
                continue;
            }
            let plain = self.covers_output(window.geometry);
            let parts = without_corners(place, if plain { 0 } else { radius });
            for surface in self.window_surfaces(window.id, window.geometry) {
                solid.windows.extend(
                    surface
                        .solid
                        .iter()
                        .flat_map(|s| parts.iter().filter_map(|part| intersect(*s, *part))),
                );
            }
        }
        solid
    }

    /// Whether nobody can see `surface`, because of what lies over it in `solid`.
    pub(super) fn is_behind(&self, surface: &LayerSurface, solid: &Solid) -> bool {
        if solid.windows.is_empty() {
            return false;
        }
        if is_trellis_bar(surface) {
            return solid.fullscreen.is_some();
        }
        let id = surface.wl_surface().id();
        let Some(buffer) = self.shm_for(&id) else {
            return false;
        };
        let place = physical_rect(
            self.free_layer_rect(surface, buffer),
            self.output_scale.max(1),
        );
        if above_windows(cached_state(surface).layer) {
            solid.fullscreen.is_some_and(|cover| holds(cover, place))
                && self.layers_under_fullscreen().contains(&id)
        } else {
            solid.windows.iter().any(|solid| holds(*solid, place))
        }
    }

    /// Whether the surface tree with `root` is a layer surface nobody can see.
    pub(super) fn tree_is_behind(&self, root: &WlSurface) -> bool {
        self.layer_surfaces
            .iter()
            .find(|surface| surface.wl_surface() == root)
            .is_some_and(|surface| self.is_behind(surface, &self.solid_places()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_corner_is_not_solid_and_the_rest_is() {
        let rect = |x, y, width, height| Rect {
            x,
            y,
            width,
            height,
        };
        let window = rect(100, 100, 200, 100);
        let solid = without_corners(window, 10);
        let hidden = |inner| solid.iter().any(|part| holds(*part, inner));
        assert!(hidden(rect(110, 100, 180, 100)));
        assert!(hidden(rect(100, 110, 200, 80)));
        assert!(hidden(rect(150, 120, 40, 40)));
        assert!(!hidden(rect(100, 100, 20, 20)), "a corner shows");
        assert!(!hidden(rect(90, 120, 40, 40)), "it sticks out");
        assert_eq!(without_corners(window, 0), [window]);
    }
}
