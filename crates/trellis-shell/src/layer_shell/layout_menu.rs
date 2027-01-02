//! The layout's picture as a button: a click opens a list of all layouts, the wheel goes to the
//! next or previous one.
//!
//! The list has a line per layout with its picture, its name and its shortcut; the active one is
//! marked. Below them are the ways to the editor for zones ([`crate::zone_editor`]) and to the list
//! of all shortcuts ([`crate::key_sheet`]). The surface, the keys and the scrolling are the tray menu's (`layer_shell/tray_menu.rs`,
//! [`crate::tray::menu_ui`]). The shortcuts are the compositor's own words
//! ([`trellis_proto::WmState::layout_keys`]), and so is what is active: a choice goes to the
//! compositor ([`trellis_proto::layout_request`]) and is shown when the compositor has made it.
//!
//! Everything here is about the output whose layout the picture shows, the focused one.
//!
//! # Research (Rule #0; see `ATTRIBUTION.md`)
//! **Awesome** (GPL, behaviour only): the `layoutbox` in the bar takes the wheel, up for the
//! previous layout and down for the next; the `layoutlist` popup shows every layout with its
//! picture and name and marks the active one. A click there steps on, too; here it opens the
//! list, and the right button does nothing, since in this bar it only ever opens menus.

use smithay_client_toolkit::seat::pointer::{AxisScroll, BTN_LEFT};
use trellis_proto::layout_request::{LayoutChange, LayoutRequest, layout_request_path};
use trellis_proto::{LayoutId, OutputState, StateSnapshot, WmState};

use super::layout_picture::layouts;
use super::tray_menu::MenuOwner;
use super::{LayerBarState, shown_output};
use crate::tray::menu_ui::{MenuAction, RowExtra, own_menu, own_row};
use crate::tray::{MenuSnapshot, MenuToggle};

/// Touchpad distance (logical px) for one layout.
const SCROLL_PX_PER_LAYOUT: f64 = 40.0;

/// The row below the layouts that opens the editor for zones.
const EDIT_ZONES: i32 = 0x1_0000;
/// The last row, which opens the list of all shortcuts.
const SHOW_KEYS: i32 = 0x1_0001;

/// What the bar keeps about the picture.
#[derive(Default)]
pub(super) struct Picture {
    /// Serial of the newest list.
    serial: u64,
    /// The layouts in the open list, in the order of its rows.
    listed: Vec<LayoutId>,
    /// The output the open list is for.
    output: String,
    /// Touchpad distance not yet turned into a step.
    scroll_rest: f64,
}

/// The list for `out`, opened at logical `anchor_x`, and what its rows show beside the names.
/// Row `n` has the id `n + 1`; the last two are [`EDIT_ZONES`] and [`SHOW_KEYS`].
fn menu(
    out: &OutputState,
    wm: &WmState,
    anchor_x: i32,
    serial: u64,
) -> (MenuSnapshot, Vec<RowExtra>) {
    let layouts = layouts();
    let rows = layouts.infos().zip(1..).map(|(info, id)| {
        let active = MenuToggle::Radio(info.id == out.layout);
        own_row(id, info.short_name(), active)
    });
    let extras = layouts.infos().map(|info| RowExtra {
        layout: Some(info.id),
        symbol: info.symbol.clone(),
        note: wm.layout_keys.get(&info.id).cloned().unwrap_or_default(),
    });
    let edit = own_row(EDIT_ZONES, "Edit zones\u{2026}", MenuToggle::None);
    let keys = own_row(SHOW_KEYS, "Keyboard shortcuts\u{2026}", MenuToggle::None);
    let menu = own_menu(
        "trellis-layouts",
        rows.chain([edit, keys]).collect(),
        anchor_x,
        serial,
    );
    (
        menu,
        extras
            .chain([RowExtra::default(), RowExtra::default()])
            .collect(),
    )
}

/// The layout of row `id`.
fn layout_of_row(listed: &[LayoutId], id: i32) -> Option<LayoutId> {
    let at = usize::try_from(id).ok()?.checked_sub(1)?;
    listed.get(at).copied()
}

/// The words for the picture of `layout`; `usable`: clicks do something.
pub(super) fn tooltip(layout: LayoutId, usable: bool) -> String {
    let name = layouts()
        .info(layout)
        .map_or_else(|| layout.to_string(), |info| info.name.clone());
    if usable {
        format!("{name}\nClick: choose a layout \u{b7} Scroll: next or previous")
    } else {
        name
    }
}

/// The step one scroll event makes: down is the next layout. A wheel makes one step per event,
/// a touchpad one per [`SCROLL_PX_PER_LAYOUT`], collected in `rest`.
fn step(axis: AxisScroll, rest: &mut f64) -> Option<LayoutChange> {
    let moved = if axis.discrete != 0 {
        *rest = 0.0;
        f64::from(axis.discrete)
    } else if axis.stop || !axis.absolute.is_finite() {
        *rest = 0.0;
        return None;
    } else {
        *rest += axis.absolute;
        if rest.abs() < SCROLL_PX_PER_LAYOUT {
            return None;
        }
        std::mem::take(rest)
    };
    Some(if moved > 0.0 {
        LayoutChange::Next
    } else {
        LayoutChange::Previous
    })
}

impl LayerBarState {
    /// Whether logical `x` is on the picture.
    fn on_layout_picture(&self, x: f64) -> Option<(u32, u32)> {
        self.hit_regions
            .layout
            .filter(|(x0, x1)| x >= f64::from(*x0) && x < f64::from(*x1))
    }

    /// The desktop as last heard of.
    pub(super) fn snapshot(&self) -> Option<StateSnapshot> {
        self.shared.lock().ok().map(|guard| guard.snapshot.clone())
    }

    /// A press at logical `x`; `false` if it is not on the picture.
    pub(super) fn layout_press(&mut self, x: f64, button: u32) -> bool {
        let Some(span) = self.on_layout_picture(x) else {
            return false;
        };
        if button != BTN_LEFT || !self.compositor_listens() {
            return true;
        }
        let Some(snapshot) = self.snapshot() else {
            return true;
        };
        let Some(out) = shown_output(&snapshot.wm) else {
            return true;
        };
        self.picture.serial = self.picture.serial.wrapping_add(1);
        self.picture.output.clone_from(&out.name);
        let x = i32::try_from(u32::midpoint(span.0, span.1)).unwrap_or(0);
        let (menu, extras) = menu(out, &snapshot.wm, x, self.picture.serial);
        self.open_menu_surface(&menu, MenuOwner::Layouts);
        self.picture.listed = extras.iter().filter_map(|row| row.layout).collect();
        self.decorate_menu(extras);
        true
    }

    /// The wheel or a touchpad moved at logical `x`; `false` if that is not on the picture.
    pub(super) fn layout_scroll(&mut self, x: f64, vertical: AxisScroll) -> bool {
        if self.on_layout_picture(x).is_none() {
            return false;
        }
        let output = self
            .snapshot()
            .and_then(|snapshot| shown_output(&snapshot.wm).map(|out| out.name.clone()));
        if let Some(output) = output
            && let Some(change) = step(vertical, &mut self.picture.scroll_rest)
        {
            self.ask_layout(change, output);
        }
        true
    }

    fn ask_layout(&mut self, change: LayoutChange, output: String) {
        if self.compositor_listens() {
            let request = LayoutRequest { change, output };
            self.ask_compositor(layout_request_path, &request.encode());
        }
    }

    /// Brings an open list up to date: another layout or other shortcuts since it opened.
    pub(super) fn sync_layout_menu(&mut self) {
        let Some(open) = self
            .menu
            .as_ref()
            .filter(|menu| menu.owner() == MenuOwner::Layouts)
        else {
            return;
        };
        let x = open.anchor_x();
        let Some(snapshot) = self.snapshot() else {
            return;
        };
        let mut outputs = snapshot.wm.outputs.iter();
        let Some(out) = outputs.find(|out| out.name == self.picture.output) else {
            self.close_menu(false);
            return;
        };
        let (menu, extras) = menu(out, &snapshot.wm, x, self.picture.serial);
        self.refresh_menu(&menu);
        self.picture.listed = extras.iter().filter_map(|row| row.layout).collect();
        self.decorate_menu(extras);
    }

    /// Something happened in the open list.
    pub(super) fn layout_menu_action(&mut self, action: MenuAction) {
        let row = self.own_menu_choice(action);
        let window = match row {
            Some(EDIT_ZONES) => Some(LayoutChange::EditZones),
            Some(SHOW_KEYS) => Some(LayoutChange::ShowKeys),
            _ => None,
        };
        if let Some(window) = window {
            let output = self.picture.output.clone();
            self.ask_layout(window, output);
        } else if let Some(layout) = row.and_then(|row| layout_of_row(&self.picture.listed, row)) {
            let output = self.picture.output.clone();
            self.ask_layout(LayoutChange::Set(layout), output);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_list_has_every_layout_with_its_shortcut_and_marks_the_active_one() {
        let out = OutputState {
            layout: LayoutId::MONOCLE,
            ..OutputState::default()
        };
        let mut wm = WmState::default();
        let fair = LayoutId::literal("fair");
        wm.layout_keys.insert(fair, "Super+Alt+F".to_owned());
        let (menu, extras) = menu(&out, &wm, 260, 7);
        assert_eq!((menu.anchor_x, menu.serial), (260, 7));
        let rows = &menu.root.children;
        let layouts = layouts();
        let listed: Vec<LayoutId> = layouts.ids().collect();
        let count = listed.len() + 2;
        assert_eq!((rows.len(), extras.len()), (count, count));
        let last: Vec<i32> = rows.iter().rev().take(2).map(|row| row.id).collect();
        assert_eq!(last, [SHOW_KEYS, EDIT_ZONES]);
        for id in last {
            assert_eq!(layout_of_row(&listed, id), None);
        }
        for ((info, row), extra) in layouts.infos().zip(rows).zip(&extras) {
            assert_eq!(layout_of_row(&listed, row.id), Some(info.id));
            assert_eq!(extra.layout, Some(info.id));
            assert!(row.enabled && !row.label.contains(':'), "{}", row.label);
            let active = info.id == LayoutId::MONOCLE;
            assert_eq!(row.toggle, MenuToggle::Radio(active), "{}", info.id);
            let note = if info.id == fair { "Super+Alt+F" } else { "" };
            assert_eq!(extra.note, note, "{}", info.id);
        }
        for id in [i32::MIN, -1, 0, 1000] {
            assert_eq!(layout_of_row(&listed, id), None);
        }
    }

    #[test]
    fn a_wheel_steps_once_per_event_and_a_touchpad_after_a_distance() {
        let wheel = |discrete| AxisScroll {
            absolute: f64::from(discrete) * 15.0,
            discrete,
            stop: false,
        };
        let finger = |absolute| AxisScroll {
            absolute,
            ..AxisScroll::default()
        };
        let mut rest = 30.0;
        assert_eq!(step(wheel(2), &mut rest), Some(LayoutChange::Next));
        assert_eq!(step(wheel(-1), &mut rest), Some(LayoutChange::Previous));
        assert_eq!(step(finger(39.0), &mut rest), None);
        assert_eq!(step(finger(1.0), &mut rest), Some(LayoutChange::Next));
        assert_eq!(step(finger(-39.0), &mut rest), None);
        let lifted = AxisScroll {
            stop: true,
            ..AxisScroll::default()
        };
        assert_eq!(step(lifted, &mut rest), None);
        assert_eq!(step(finger(-39.0), &mut rest), None, "a new movement");
        assert_eq!(step(finger(-1.0), &mut rest), Some(LayoutChange::Previous));
        assert_eq!(step(finger(f64::NAN), &mut rest), None);
    }

    #[test]
    fn the_tooltip_says_what_a_click_does_if_it_does_anything() {
        assert!(tooltip(LayoutId::TILE, true).contains("Click"));
        assert!(!tooltip(LayoutId::TILE, false).contains("Click"));
        let unknown = LayoutId::literal("nonesuch");
        assert_eq!(tooltip(unknown, false), "nonesuch");
    }
}
