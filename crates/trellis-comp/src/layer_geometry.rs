//! Pure `wlr-layer-shell-v1` geometry: the size to configure a layer surface with, where it
//! sits, and the screen-edge space its exclusive zone reserves.
//!
//! The Trellis status bar (`trellis-bar` namespace) keeps its own long-standing path in the
//! Wayland frontend; every other layer surface (`bemenu`, `fuzzel`, notification popups, a
//! third-party bar) is placed with these rules, so a centered launcher menu is drawn centered
//! instead of where the bar goes.
//!
//! ## Research notes (Rule #5)
//! The rules follow the protocol text (`wlr-layer-shell-unstable-v1.xml`, version 4) and how
//! wlroots implements it in `wlr_scene_layer_surface_v1_configure`
//! (`types/scene/wlr_scene.c` / `layer_shell_v1.c`, MIT), which sway, `dwl`, river and
//! labwc all share; reimplemented here, no code copied:
//! - **Size.** A requested width/height of 0 means "stretch between the two opposite anchors,
//!   minus their margins"; the protocol makes 0 without both anchors a client error, and
//!   wlroots then uses the full bounds, as [`configure_size`] does. A non-zero request is
//!   kept, clamped to the bounds.
//! - **Position.** Anchored to one edge: placed against it, pushed in by that edge's margin.
//!   Anchored to both or neither: centered on that axis (wlroots ignores margins when
//!   centering a fixed-size surface; so does [`position`]).
//! - **Bounds.** `exclusive_zone = -1` ([`LayerZone::DontCare`]) uses the whole output; any
//!   other value is placed inside the area left after the *other* surfaces' exclusive zones
//!   (wlroots arranges exclusive surfaces first, then the rest in the remaining area).
//! - **Exclusive zone.** Counts only when the surface is anchored to one edge, or one edge
//!   plus both perpendicular ones ([`exclusive_inset`]); a corner, two parallel edges or all
//!   four reserve nothing. `KWin`, Mutter's struts (its layer-shell-free equivalent) and COSMIC
//!   apply the same edge rule.

use trellis_proto::Rect;

use crate::workspace::OutputInsets;

/// Which output edges a layer surface is anchored to.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)]
pub struct LayerAnchor {
    /// Anchored to the top edge.
    pub top: bool,
    /// Anchored to the bottom edge.
    pub bottom: bool,
    /// Anchored to the left edge.
    pub left: bool,
    /// Anchored to the right edge.
    pub right: bool,
}

/// Margins from the anchored edges, in logical pixels (may be negative, per the protocol).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LayerMargins {
    /// Distance from the top edge.
    pub top: i32,
    /// Distance from the right edge.
    pub right: i32,
    /// Distance from the bottom edge.
    pub bottom: i32,
    /// Distance from the left edge.
    pub left: i32,
}

/// The surface's `set_exclusive_zone` request.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum LayerZone {
    /// A positive zone: reserve this many pixels from the anchored edge.
    Exclusive(u32),
    /// Zero: reserve nothing, but stay out of other surfaces' zones.
    #[default]
    Neutral,
    /// `-1`: reserve nothing and ignore other zones (extend to the output edges).
    DontCare,
}

/// Everything geometry needs from a layer surface's committed state.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LayerRequest {
    /// Anchored edges.
    pub anchor: LayerAnchor,
    /// Requested `(width, height)`; 0 on an axis means "stretch between its anchors".
    pub size: (u32, u32),
    /// Margins from the anchored edges.
    pub margins: LayerMargins,
    /// Exclusive-zone request.
    pub zone: LayerZone,
}

/// The rectangle a surface with `zone` is laid out in: the whole `output` for
/// [`LayerZone::DontCare`], otherwise `usable` (the output minus other surfaces' zones).
#[must_use]
pub const fn bounds_for(zone: LayerZone, output: Rect, usable: Rect) -> Rect {
    match zone {
        LayerZone::DontCare => output,
        LayerZone::Exclusive(_) | LayerZone::Neutral => usable,
    }
}

/// `output` shrunk by `insets` (never below zero size).
#[must_use]
pub fn usable_area(output: Rect, insets: OutputInsets) -> Rect {
    let dx = i32::try_from(insets.left).unwrap_or(i32::MAX);
    let dy = i32::try_from(insets.top).unwrap_or(i32::MAX);
    Rect {
        x: output.x.saturating_add(dx),
        y: output.y.saturating_add(dy),
        width: output
            .width
            .saturating_sub(insets.left.saturating_add(insets.right)),
        height: output
            .height
            .saturating_sub(insets.top.saturating_add(insets.bottom)),
    }
}

/// The edge space `anchor` + `zone` reserves, as insets (all zero when nothing is reserved).
///
/// A margin is not added: wlroots adds it, but Trellis's bar has always reserved
/// exactly its zone, and this rule is shared with it.
#[must_use]
pub const fn exclusive_inset(anchor: LayerAnchor, zone: LayerZone) -> OutputInsets {
    let mut insets = OutputInsets {
        top: 0,
        bottom: 0,
        left: 0,
        right: 0,
    };
    let LayerZone::Exclusive(px) = zone else {
        return insets;
    };
    let horizontal_pair = anchor.left == anchor.right;
    let vertical_pair = anchor.top == anchor.bottom;
    if anchor.top && !anchor.bottom && horizontal_pair {
        insets.top = px;
    } else if anchor.bottom && !anchor.top && horizontal_pair {
        insets.bottom = px;
    } else if anchor.left && !anchor.right && vertical_pair {
        insets.left = px;
    } else if anchor.right && !anchor.left && vertical_pair {
        insets.right = px;
    }
    insets
}

/// Size to send in the surface's `configure`, inside `bounds`.
#[must_use]
pub fn configure_size(req: &LayerRequest, bounds: Rect) -> (u32, u32) {
    let axis = |requested: u32, both: bool, extent: u32, m_a: i32, m_b: i32| {
        if requested > 0 {
            requested.min(extent.max(1))
        } else if both {
            let margins = i64::from(m_a).saturating_add(i64::from(m_b));
            let inner = i64::from(extent).saturating_sub(margins);
            u32::try_from(inner.clamp(1, i64::from(extent.max(1)))).unwrap_or(1)
        } else {
            extent.max(1)
        }
    };
    (
        axis(
            req.size.0,
            req.anchor.left && req.anchor.right,
            bounds.width,
            req.margins.left,
            req.margins.right,
        ),
        axis(
            req.size.1,
            req.anchor.top && req.anchor.bottom,
            bounds.height,
            req.margins.top,
            req.margins.bottom,
        ),
    )
}

/// Where a surface of `size` (what the client actually committed, or the configured size)
/// goes inside `bounds`.
///
/// Per axis: anchored to the near edge only, `near margin` in from it; to the far edge only,
/// against it minus the far margin; to both with a requested size of 0 (stretched), after the
/// near margin; otherwise (both with a fixed size, or neither) centered.
#[must_use]
pub fn position(req: &LayerRequest, size: (u32, u32), bounds: Rect) -> Rect {
    let axis = |start: i32,
                extent: u32,
                len: u32,
                requested: u32,
                near: bool,
                far: bool,
                m_near: i32,
                m_far: i32| {
        let start = i64::from(start);
        let free = i64::from(extent).saturating_sub(i64::from(len));
        let pos = match (near, far) {
            (true, false) => start.saturating_add(i64::from(m_near)),
            (false, true) => start.saturating_add(free).saturating_sub(i64::from(m_far)),
            (true, true) if requested == 0 => start.saturating_add(i64::from(m_near)),
            (true, true) | (false, false) => start.saturating_add(free / 2),
        };
        i32::try_from(pos.clamp(i64::from(i32::MIN), i64::from(i32::MAX))).unwrap_or(0)
    };
    Rect {
        x: axis(
            bounds.x,
            bounds.width,
            size.0,
            req.size.0,
            req.anchor.left,
            req.anchor.right,
            req.margins.left,
            req.margins.right,
        ),
        y: axis(
            bounds.y,
            bounds.height,
            size.1,
            req.size.1,
            req.anchor.top,
            req.anchor.bottom,
            req.margins.top,
            req.margins.bottom,
        ),
        width: size.0,
        height: size.1,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OUTPUT: Rect = Rect {
        x: 0,
        y: 0,
        width: 1920,
        height: 1080,
    };

    const ALL: LayerAnchor = LayerAnchor {
        top: true,
        bottom: true,
        left: true,
        right: true,
    };
    const TOP_BAR: LayerAnchor = LayerAnchor {
        top: true,
        bottom: false,
        left: true,
        right: true,
    };

    fn req(anchor: LayerAnchor, size: (u32, u32)) -> LayerRequest {
        LayerRequest {
            anchor,
            size,
            ..LayerRequest::default()
        }
    }

    fn rect(x: i32, y: i32, width: u32, height: u32) -> Rect {
        Rect {
            x,
            y,
            width,
            height,
        }
    }

    #[test]
    fn bemenu_center_menu_is_centered_in_the_area_below_the_bar() {
        // `bemenu -c` (seen with WAYLAND_DEBUG): anchors all four edges, asks for 1920x88,
        // exclusive zone 0.
        let usable = usable_area(
            OUTPUT,
            OutputInsets {
                top: 28,
                ..OutputInsets::default()
            },
        );
        assert_eq!(usable, rect(0, 28, 1920, 1052));
        let menu = req(ALL, (1920, 88));
        let bounds = bounds_for(menu.zone, OUTPUT, usable);
        let size = configure_size(&menu, bounds);
        assert_eq!(size, (1920, 88));
        assert_eq!(position(&menu, size, bounds), rect(0, 28 + 482, 1920, 88));
    }

    #[test]
    fn a_top_bar_stretches_across_and_sits_at_the_top() {
        let bar = LayerRequest {
            zone: LayerZone::Exclusive(28),
            ..req(TOP_BAR, (0, 28))
        };
        let size = configure_size(&bar, OUTPUT);
        assert_eq!(size, (1920, 28));
        assert_eq!(position(&bar, size, OUTPUT), rect(0, 0, 1920, 28));
        assert_eq!(
            exclusive_inset(bar.anchor, bar.zone),
            OutputInsets {
                top: 28,
                ..OutputInsets::default()
            }
        );
    }

    #[test]
    fn single_edge_anchors_use_their_margin_and_far_edges_count_from_the_end() {
        let margins = LayerMargins {
            top: 10,
            right: 20,
            bottom: 30,
            left: 40,
        };
        let top_left = LayerRequest {
            margins,
            ..req(
                LayerAnchor {
                    top: true,
                    left: true,
                    ..LayerAnchor::default()
                },
                (300, 100),
            )
        };
        assert_eq!(
            position(&top_left, (300, 100), OUTPUT),
            rect(40, 10, 300, 100)
        );
        let bottom_right = LayerRequest {
            margins,
            ..req(
                LayerAnchor {
                    bottom: true,
                    right: true,
                    ..LayerAnchor::default()
                },
                (300, 100),
            )
        };
        assert_eq!(
            position(&bottom_right, (300, 100), OUTPUT),
            rect(1920 - 300 - 20, 1080 - 100 - 30, 300, 100)
        );
    }

    #[test]
    fn unanchored_surfaces_are_centered_and_margins_ignored() {
        let popup = LayerRequest {
            margins: LayerMargins {
                top: 99,
                right: 99,
                bottom: 99,
                left: 99,
            },
            ..req(LayerAnchor::default(), (400, 200))
        };
        assert_eq!(
            position(&popup, (400, 200), OUTPUT),
            rect(760, 440, 400, 200)
        );
        let odd = rect(5, 7, 101, 51);
        assert_eq!(
            position(&popup, (10, 10), odd),
            rect(5 + 45, 7 + 20, 10, 10)
        );
    }

    #[test]
    fn zero_size_stretches_between_anchors_minus_margins() {
        let stretched = LayerRequest {
            margins: LayerMargins {
                top: 5,
                right: 7,
                bottom: 11,
                left: 13,
            },
            ..req(ALL, (0, 0))
        };
        let size = configure_size(&stretched, OUTPUT);
        assert_eq!(size, (1920 - 13 - 7, 1080 - 5 - 11));
        assert_eq!(position(&stretched, size, OUTPUT), rect(13, 5, 1900, 1064));
    }

    #[test]
    fn zero_size_without_both_anchors_takes_the_bounds() {
        let lone = req(
            LayerAnchor {
                top: true,
                ..LayerAnchor::default()
            },
            (0, 0),
        );
        assert_eq!(configure_size(&lone, OUTPUT), (1920, 1080));
    }

    #[test]
    fn oversized_requests_and_margins_are_clamped() {
        let huge = req(ALL, (u32::MAX, 5000));
        assert_eq!(configure_size(&huge, OUTPUT), (1920, 1080));
        let squeezed = LayerRequest {
            margins: LayerMargins {
                top: i32::MAX,
                right: i32::MAX,
                bottom: i32::MAX,
                left: i32::MAX,
            },
            ..req(ALL, (0, 0))
        };
        assert_eq!(configure_size(&squeezed, OUTPUT), (1, 1));
        let negative = LayerRequest {
            margins: LayerMargins {
                top: i32::MIN,
                right: i32::MIN,
                bottom: i32::MIN,
                left: i32::MIN,
            },
            ..req(ALL, (0, 0))
        };
        assert_eq!(configure_size(&negative, OUTPUT), (1920, 1080));
        let empty = rect(0, 0, 0, 0);
        assert_eq!(configure_size(&req(ALL, (0, 0)), empty), (1, 1));
        assert_eq!(configure_size(&req(ALL, (50, 50)), empty), (1, 1));
        // Extreme margins on a single-edge anchor saturate instead of overflowing.
        let far = LayerRequest {
            margins: LayerMargins {
                left: i32::MAX,
                ..LayerMargins::default()
            },
            ..req(
                LayerAnchor {
                    left: true,
                    ..LayerAnchor::default()
                },
                (10, 10),
            )
        };
        let edge = rect(i32::MAX - 5, 0, 100, 100);
        assert_eq!(position(&far, (10, 10), edge).x, i32::MAX);
    }

    #[test]
    fn dont_care_surfaces_use_the_whole_output() {
        let usable = rect(0, 28, 1920, 1052);
        assert_eq!(bounds_for(LayerZone::DontCare, OUTPUT, usable), OUTPUT);
        assert_eq!(bounds_for(LayerZone::Neutral, OUTPUT, usable), usable);
        assert_eq!(bounds_for(LayerZone::Exclusive(3), OUTPUT, usable), usable);
    }

    #[test]
    fn exclusive_zone_counts_only_for_an_edge_or_edge_plus_both_sides() {
        let px = LayerZone::Exclusive(40);
        let a = |top, bottom, left, right| LayerAnchor {
            top,
            bottom,
            left,
            right,
        };
        let only = |edge: &str| {
            let mut i = OutputInsets::default();
            match edge {
                "top" => i.top = 40,
                "bottom" => i.bottom = 40,
                "left" => i.left = 40,
                "right" => i.right = 40,
                _ => {}
            }
            i
        };
        assert_eq!(
            exclusive_inset(a(true, false, false, false), px),
            only("top")
        );
        assert_eq!(exclusive_inset(a(true, false, true, true), px), only("top"));
        assert_eq!(
            exclusive_inset(a(false, true, true, true), px),
            only("bottom")
        );
        assert_eq!(
            exclusive_inset(a(false, false, true, false), px),
            only("left")
        );
        assert_eq!(
            exclusive_inset(a(true, true, true, false), px),
            only("left")
        );
        assert_eq!(
            exclusive_inset(a(true, true, false, true), px),
            only("right")
        );
        // Corners, parallel pairs, all four, none: nothing reserved.
        for anchor in [
            a(true, false, true, false),
            a(false, true, false, true),
            a(true, true, false, false),
            a(false, false, true, true),
            a(true, true, true, true),
            a(false, false, false, false),
        ] {
            assert_eq!(
                exclusive_inset(anchor, px),
                OutputInsets::default(),
                "{anchor:?}"
            );
        }
        assert_eq!(
            exclusive_inset(a(true, false, true, true), LayerZone::Neutral),
            OutputInsets::default()
        );
        assert_eq!(
            exclusive_inset(a(true, false, true, true), LayerZone::DontCare),
            OutputInsets::default()
        );
    }

    #[test]
    fn usable_area_never_goes_negative() {
        let all = OutputInsets {
            top: u32::MAX,
            bottom: u32::MAX,
            left: u32::MAX,
            right: u32::MAX,
        };
        let shrunk = usable_area(OUTPUT, all);
        assert_eq!((shrunk.width, shrunk.height), (0, 0));
        let sides = OutputInsets {
            top: 0,
            bottom: 10,
            left: 20,
            right: 30,
        };
        assert_eq!(usable_area(OUTPUT, sides), rect(20, 0, 1870, 1070));
    }
}
