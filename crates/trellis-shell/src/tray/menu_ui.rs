//! The tray's popup menu: layout, drawing, and pointer/keyboard handling, independent of
//! Wayland so it can be tested on a plain pixel buffer.
//!
//! ## Surface choice
//! The menu is drawn into a **full-output `overlay` layer surface** (anchored to all four
//! edges, `exclusive_zone = -1`, exclusive keyboard), transparent except for the menu panels;
//! [`crate::layer_shell`] creates it when a menu opens and destroys it when it closes. A
//! press anywhere outside the panels closes the menu, `Escape` too. An `xdg_popup` parented
//! to the bar's layer surface (`get_popup`) is what GTK bars (waybar) use, but Trellis's
//! compositor only places and grabs popups of toplevel windows today, while overlay layer
//! surfaces already get exclusive keyboard focus and pointer priority
//! (`trellis-comp`'s `wayland_headless/layer_shell.rs`). The full-screen overlay
//! catches outside clicks without a popup grab. The cost is one output-sized buffer while
//! a menu is open.
//!
//! ## Behaviour
//! The first panel opens under the bar (above it for a bottom bar), centred on the clicked
//! icon and kept on screen; a submenu opens beside its row (on the left if it would leave
//! the screen). Hovering a submenu row opens it; hovering another row of a parent panel
//! closes deeper panels. Separators and disabled rows never activate. Keys: `Up`/`Down`
//! move between activatable rows of the deepest panel, `Right`/`Enter` open a submenu,
//! `Left` closes one, `Escape` closes one level (the whole menu at the top), `Enter`/`Space`
//! activate. A panel with more rows than fit the screen scrolls by whole rows: the wheel moves
//! it, keyboard selection keeps the selected row in view, and a small arrow at the top or
//! bottom edge shows that rows are hidden there. The bar's own menus use the same panels; their
//! rows can have a layout's picture and a note at the right edge ([`RowExtra`]). Coordinates here are **buffer pixels** (logical × scale).

use egui::Color32;
use trellis_proto::config::BarEdge;
use trellis_proto::{LayoutId, Rect};

use super::{MenuNode, MenuSnapshot, MenuToggle};
use crate::canvas::Canvas;
use crate::layer_shell::layout_picture;
use crate::text::TextRenderer;
use crate::theme::ResolvedTheme;

/// Height of a normal row (logical px).
const ROW_H: u32 = 26;
/// Height of a separator row (logical px).
const SEP_H: u32 = 9;
/// Vertical padding inside a panel (logical px).
const PAD_Y: u32 = 6;
/// Horizontal padding inside a panel (logical px).
const PAD_X: u32 = 12;
/// Extra left column for checkboxes/radios when a panel has any (logical px).
const TOGGLE_W: u32 = 22;
/// Extra right column for submenu arrows when a panel has any (logical px).
const ARROW_W: u32 = 18;
/// Size of a layout's picture, the same as in the bar, and the gap after it (logical px).
const PICTURE_W: u32 = 22;
const PICTURE_H: u32 = 16;
const PICTURE_GAP: u32 = 10;
/// Least gap between a label and the note at the right edge (logical px).
const NOTE_GAP: u32 = 24;
/// Narrowest and widest panel (logical px).
const MIN_W: u32 = 140;
const MAX_W: u32 = 420;
/// Gap between the bar and the first panel, and from the screen edges (logical px).
const GAP: u32 = 4;
/// Panel corner radius (logical px).
const RADIUS: u32 = 8;
/// Side of the checkbox / radio mark (logical px).
const MARK: u32 = 12;

/// Keys the menu understands (mapped from evdev codes by the Wayland side).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuKey {
    /// Close one level.
    Escape,
    /// Previous row.
    Up,
    /// Next row.
    Down,
    /// Close the deepest submenu.
    Left,
    /// Open the hovered submenu.
    Right,
    /// Activate / open the hovered row.
    Enter,
}

impl MenuKey {
    /// Maps a Linux evdev key code (`wl_keyboard.key`) to a menu key, layout independent.
    #[must_use]
    pub const fn from_evdev(code: u32) -> Option<Self> {
        match code {
            1 => Some(Self::Escape),
            103 => Some(Self::Up),
            108 => Some(Self::Down),
            105 => Some(Self::Left),
            106 => Some(Self::Right),
            28 | 96 | 57 => Some(Self::Enter),
            _ => None,
        }
    }
}

/// A row for a menu of the bar's own.
pub(crate) fn own_row(id: i32, label: impl Into<String>, toggle: MenuToggle) -> MenuNode {
    MenuNode {
        id,
        label: label.into(),
        enabled: true,
        separator: false,
        toggle,
        submenu: false,
        children: Vec::new(),
    }
}

/// A menu of the bar's own with these rows, opened at logical `anchor_x`. `serial` is new for
/// every opening.
pub(crate) fn own_menu(key: &str, rows: Vec<MenuNode>, anchor_x: i32, serial: u64) -> MenuSnapshot {
    MenuSnapshot {
        item_key: key.to_owned(),
        anchor_x,
        root: MenuNode {
            children: rows,
            ..own_row(0, "", MenuToggle::None)
        },
        serial,
        revision: 0,
    }
}

/// What a row of the first panel shows besides its label. Tray menus have none of it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RowExtra {
    /// A layout whose picture is drawn before the label.
    pub layout: Option<LayoutId>,
    /// What to write there if that layout has no picture.
    pub symbol: String,
    /// Muted words at the right edge, such as a shortcut.
    pub note: String,
}

/// One laid-out row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RowRect {
    /// Top edge (buffer px).
    pub y: u32,
    /// Height (buffer px).
    pub h: u32,
}

/// One laid-out panel (a menu level).
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PanelRect {
    /// Left edge (buffer px).
    pub x: u32,
    /// Top edge (buffer px).
    pub y: u32,
    /// Width (buffer px).
    pub w: u32,
    /// Height (buffer px).
    pub h: u32,
    /// Rows in order (same indices as the level's nodes). Rows scrolled out of view have
    /// height 0: they are neither drawn nor hit.
    pub rows: Vec<RowRect>,
    /// Whether the toggle column is shown.
    pub toggles: bool,
    /// Whether the arrow column is shown.
    pub arrows: bool,
    /// Whether the column of layout pictures is shown.
    pub pictures: bool,
    /// Whether rows are hidden above the first visible one.
    pub more_above: bool,
    /// Whether rows are hidden below the last visible one.
    pub more_below: bool,
}

impl PanelRect {
    const fn contains(&self, x: u32, y: u32) -> bool {
        x >= self.x
            && x < self.x.saturating_add(self.w)
            && y >= self.y
            && y < self.y.saturating_add(self.h)
    }
}

/// Where a pointer position falls.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuHit {
    /// On row `row` of panel `level`.
    Row {
        /// Panel (0 = top level).
        level: usize,
        /// Row index in that panel.
        row: usize,
    },
    /// Inside a panel but not on a row (padding).
    Panel,
    /// Outside every panel.
    Outside,
}

/// What the Wayland side should do after an input event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuAction {
    /// Nothing changed.
    None,
    /// Redraw (hover or open submenus changed).
    Redraw,
    /// A submenu with this id opened (send `AboutToShow`, then redraw).
    OpenedSubmenu(i32),
    /// The row with this id was activated (send `Event "clicked"`, close the menu).
    Clicked(i32),
    /// Close the menu.
    Close,
}

/// Output geometry the menu is placed in (logical px) and the bar's position.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MenuPlacement {
    /// Output width (logical px).
    pub output_w: u32,
    /// Output height (logical px).
    pub output_h: u32,
    /// Bar edge.
    pub edge: BarEdge,
    /// Bar height (logical px).
    pub bar_h: u32,
    /// Integer buffer scale.
    pub scale: u32,
}

/// Interactive state of one open menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MenuUi {
    /// Item the menu belongs to.
    pub item_key: String,
    serial: u64,
    root: MenuNode,
    anchor_x: i32,
    /// `open[k]` is the row of level `k` whose submenu is level `k + 1`.
    open: Vec<usize>,
    hover: Option<(usize, usize)>,
    /// First visible row of each level (0 where missing).
    first: Vec<usize>,
    /// By row of the first panel.
    extras: Vec<RowExtra>,
}

impl MenuUi {
    /// A fresh menu (nothing hovered, no submenu open) from a snapshot.
    #[must_use]
    pub fn new(snapshot: &MenuSnapshot) -> Self {
        Self {
            item_key: snapshot.item_key.clone(),
            serial: snapshot.serial,
            root: snapshot.root.clone(),
            anchor_x: snapshot.anchor_x,
            open: Vec::new(),
            hover: None,
            first: Vec::new(),
            extras: Vec::new(),
        }
    }

    /// Sets what the rows of the first panel show besides their labels, one entry per row.
    /// Whether that is a change.
    pub fn set_extras(&mut self, extras: Vec<RowExtra>) -> bool {
        let changed = self.extras != extras;
        self.extras = extras;
        changed
    }

    /// The extras of panel `level`.
    fn extras(&self, level: usize) -> &[RowExtra] {
        if level == 0 { &self.extras } else { &[] }
    }

    /// Applies a newer snapshot: a different `serial` (another menu) resets the state; the
    /// same serial (a layout refresh) keeps open submenus and hover where they still fit.
    pub fn refresh(&mut self, snapshot: &MenuSnapshot) {
        if snapshot.serial != self.serial || snapshot.item_key != self.item_key {
            *self = Self::new(snapshot);
            return;
        }
        self.root = snapshot.root.clone();
        let mut valid = 0;
        while valid < self.open.len()
            && self
                .level(valid)
                .and_then(|nodes| nodes.get(*self.open.get(valid)?))
                .is_some_and(|n| n.submenu && n.enabled)
        {
            valid += 1;
        }
        self.open.truncate(valid);
        if let Some((level, row)) = self.hover
            && self.level(level).is_none_or(|nodes| row >= nodes.len())
        {
            self.hover = None;
        }
    }

    /// The nodes of panel `level` (0 = top level), if that panel is open.
    #[must_use]
    pub fn level(&self, level: usize) -> Option<&[MenuNode]> {
        let mut nodes = self.root.children.as_slice();
        for k in 0..level {
            nodes = nodes.get(*self.open.get(k)?)?.children.as_slice();
        }
        Some(nodes)
    }

    /// The snapshot serial this menu was opened from.
    #[must_use]
    pub const fn serial(&self) -> u64 {
        self.serial
    }

    /// The menu tree being shown.
    #[must_use]
    pub const fn root(&self) -> &MenuNode {
        &self.root
    }

    /// Number of open panels.
    #[must_use]
    pub const fn depth(&self) -> usize {
        self.open.len() + 1
    }

    /// The hovered `(level, row)`.
    #[must_use]
    pub const fn hover(&self) -> Option<(usize, usize)> {
        self.hover
    }

    /// Lays out every open panel. `measure` returns a label's width in buffer px.
    #[must_use]
    pub fn layout(&self, place: MenuPlacement, measure: &dyn Fn(&str) -> u32) -> Vec<PanelRect> {
        let mut panels: Vec<PanelRect> = Vec::new();
        for level in 0..self.depth() {
            let Some(nodes) = self.level(level) else {
                break;
            };
            let mut panel = panel_shape(
                nodes,
                self.extras(level),
                self.first_row(level),
                place,
                measure,
            );
            let (left, top) = self.panel_origin(level, &panels, &panel, place);
            panel.x = left;
            panel.y = top;
            for row in &mut panel.rows {
                row.y = row.y.saturating_add(top);
            }
            panels.push(panel);
        }
        panels
    }

    /// The first visible row of `level`, as last scrolled.
    fn first_row(&self, level: usize) -> usize {
        self.first.get(level).copied().unwrap_or(0)
    }

    fn set_first_row(&mut self, level: usize, row: usize) {
        self.first.resize(level.saturating_add(1), 0);
        if let Some(first) = self.first.get_mut(level) {
            *first = row;
        }
    }

    /// Scrolls the panel at buffer position `(x, y)` by `rows` (positive: down), closing any
    /// submenu opened from it.
    pub fn scroll_at(
        &mut self,
        panels: &[PanelRect],
        (x, y): (u32, u32),
        rows: i32,
        place: MenuPlacement,
    ) -> MenuAction {
        let Some(level) = panels.iter().rposition(|p| p.contains(x, y)) else {
            return MenuAction::None;
        };
        let Some(nodes) = self.level(level) else {
            return MenuAction::None;
        };
        let last = last_first_row(nodes, place);
        let current = self.first_row(level).min(last);
        let step = usize::try_from(rows.unsigned_abs()).unwrap_or(usize::MAX);
        let next = if rows < 0 {
            current.saturating_sub(step)
        } else {
            current.saturating_add(step).min(last)
        };
        if next == current {
            return MenuAction::None;
        }
        self.open.truncate(level);
        self.hover = None;
        self.set_first_row(level, next);
        MenuAction::Redraw
    }

    /// Scrolls the hovered row's panel just enough to show that row (after a key press).
    pub fn reveal_hover(&mut self, place: MenuPlacement) {
        let Some((level, row)) = self.hover else {
            return;
        };
        let Some(nodes) = self.level(level) else {
            return;
        };
        let current = self.first_row(level).min(last_first_row(nodes, place));
        let up_to_row = nodes.get(..=row).unwrap_or(nodes);
        // The lowest start that still leaves room for the row, but never past the row itself.
        let next = current.max(last_first_row(up_to_row, place)).min(row);
        if next != current {
            self.set_first_row(level, next);
        }
    }

    /// Where panel `level` (already sized as `panel`) goes, given the panels before it.
    fn panel_origin(
        &self,
        level: usize,
        panels: &[PanelRect],
        panel: &PanelRect,
        place: MenuPlacement,
    ) -> (u32, u32) {
        let scale = place.scale.max(1);
        let px = |l: u32| l.saturating_mul(scale);
        let (out_w, out_h) = (px(place.output_w), px(place.output_h));
        let max_x = out_w.saturating_sub(panel.w).saturating_sub(px(GAP));
        let max_y = out_h.saturating_sub(panel.h);
        let parent = level.checked_sub(1).and_then(|l| panels.get(l));
        let Some(parent) = parent else {
            let anchor = px(u32::try_from(self.anchor_x.max(0)).unwrap_or(0));
            let left = anchor
                .saturating_sub(panel.w / 2)
                .clamp(px(GAP), max_x.max(px(GAP)));
            let top = match place.edge {
                BarEdge::Top => px(place.bar_h + GAP),
                BarEdge::Bottom => out_h
                    .saturating_sub(px(place.bar_h + GAP))
                    .saturating_sub(panel.h),
            };
            return (left, top.min(max_y));
        };
        // Beside the parent row (overlapping by 2 px), on the left if the right overflows,
        // with the submenu's first row level with its parent row.
        let row_y = level
            .checked_sub(1)
            .and_then(|l| self.open.get(l))
            .and_then(|r| parent.rows.get(*r))
            .map_or(parent.y, |r| r.y);
        let right = parent.x.saturating_add(parent.w).saturating_sub(px(2));
        let left = if right.saturating_add(panel.w) <= out_w {
            right
        } else {
            parent.x.saturating_add(px(2)).saturating_sub(panel.w)
        };
        (left, row_y.saturating_sub(px(PAD_Y)).min(max_y))
    }

    /// Hit-tests buffer position `(x, y)` against `panels` (topmost = deepest first).
    #[must_use]
    pub fn hit(&self, panels: &[PanelRect], x: u32, y: u32) -> MenuHit {
        for (level, panel) in panels.iter().enumerate().rev() {
            if !panel.contains(x, y) {
                continue;
            }
            return panel
                .rows
                .iter()
                .position(|r| y >= r.y && y < r.y.saturating_add(r.h))
                .map_or(MenuHit::Panel, |row| MenuHit::Row { level, row });
        }
        MenuHit::Outside
    }

    fn node(&self, level: usize, row: usize) -> Option<&MenuNode> {
        self.level(level)?.get(row)
    }

    /// Opens the submenu at `(level, row)` (closing deeper ones); returns its id.
    fn open_submenu(&mut self, level: usize, row: usize) -> MenuAction {
        let Some(node) = self.node(level, row) else {
            return MenuAction::None;
        };
        if !node.submenu || !node.enabled {
            return MenuAction::None;
        }
        let id = node.id;
        if self.open.get(level) == Some(&row) && self.open.len() == level + 1 {
            return MenuAction::None;
        }
        self.open.truncate(level);
        self.open.push(row);
        // The new panel starts at its top.
        self.first.truncate(level.saturating_add(1));
        MenuAction::OpenedSubmenu(id)
    }

    /// Pointer moved to `hit`: updates hover, opens a hovered submenu, closes panels deeper
    /// than a hovered sibling row.
    pub fn pointer_motion(&mut self, hit: MenuHit) -> MenuAction {
        let MenuHit::Row { level, row } = hit else {
            return MenuAction::None;
        };
        let Some(node) = self.node(level, row) else {
            return MenuAction::None;
        };
        let hoverable = !node.separator && node.enabled;
        let submenu = node.submenu;
        let new_hover = hoverable.then_some((level, row));
        let mut changed = new_hover != self.hover;
        self.hover = new_hover;
        if submenu && hoverable {
            if let MenuAction::OpenedSubmenu(id) = self.open_submenu(level, row) {
                return MenuAction::OpenedSubmenu(id);
            }
        } else if self.open.len() > level {
            self.open.truncate(level);
            changed = true;
        }
        if changed {
            MenuAction::Redraw
        } else {
            MenuAction::None
        }
    }

    /// Button pressed at `hit`.
    pub fn press(&mut self, hit: MenuHit) -> MenuAction {
        match hit {
            MenuHit::Outside => MenuAction::Close,
            MenuHit::Panel => MenuAction::None,
            MenuHit::Row { level, row } => self.activate(level, row),
        }
    }

    fn activate(&mut self, level: usize, row: usize) -> MenuAction {
        let Some(node) = self.node(level, row) else {
            return MenuAction::None;
        };
        if node.separator || !node.enabled {
            return MenuAction::None;
        }
        if node.submenu {
            return match self.open_submenu(level, row) {
                MenuAction::None => MenuAction::Redraw,
                other => other,
            };
        }
        MenuAction::Clicked(node.id)
    }

    /// Rows of `level` that can be hovered with the keyboard.
    fn selectable(&self, level: usize) -> Vec<usize> {
        self.level(level).map_or_else(Vec::new, |nodes| {
            nodes
                .iter()
                .enumerate()
                .filter(|(_, n)| !n.separator && n.enabled)
                .map(|(i, _)| i)
                .collect()
        })
    }

    /// A key press.
    pub fn key(&mut self, key: MenuKey) -> MenuAction {
        let level = self
            .hover
            .map_or(0, |(l, _)| l)
            .max(
                self.open
                    .len()
                    .saturating_sub(usize::from(self.hover.is_some())),
            )
            .min(self.open.len());
        match key {
            MenuKey::Escape | MenuKey::Left => {
                if let Some(row) = self.open.pop() {
                    self.hover = Some((self.open.len(), row));
                    MenuAction::Redraw
                } else if key == MenuKey::Escape {
                    MenuAction::Close
                } else {
                    MenuAction::None
                }
            }
            MenuKey::Up | MenuKey::Down => {
                let rows = self.selectable(level);
                if rows.is_empty() {
                    return MenuAction::None;
                }
                let current = self.hover.filter(|(l, _)| *l == level).map(|(_, r)| r);
                let pos = current.and_then(|r| rows.iter().position(|x| *x == r));
                let next = match (pos, key) {
                    (None, MenuKey::Up) => rows.len() - 1,
                    (None, _) => 0,
                    (Some(p), MenuKey::Up) => (p + rows.len() - 1) % rows.len(),
                    (Some(p), _) => (p + 1) % rows.len(),
                };
                let Some(&row) = rows.get(next) else {
                    return MenuAction::None;
                };
                self.open.truncate(level);
                self.hover = Some((level, row));
                MenuAction::Redraw
            }
            MenuKey::Right | MenuKey::Enter => {
                let Some((l, row)) = self.hover else {
                    return MenuAction::None;
                };
                let is_sub = self.node(l, row).is_some_and(|n| n.submenu);
                if key == MenuKey::Right && !is_sub {
                    return MenuAction::None;
                }
                let action = self.activate(l, row);
                if is_sub {
                    // Move the keyboard into the submenu's first row.
                    if let Some(&first) = self.selectable(l + 1).first() {
                        self.hover = Some((l + 1, first));
                    }
                }
                action
            }
        }
    }

    /// Draws the open panels into `canvas` (cleared to transparent first).
    pub fn render(
        &self,
        canvas: &mut Canvas<'_>,
        panels: &[PanelRect],
        theme: &ResolvedTheme,
        text: &TextRenderer,
        size_px: f32,
        scale: u32,
    ) {
        canvas.fill_rect(0, 0, canvas.width(), canvas.height(), Color32::TRANSPARENT);
        let s = scale.max(1);
        let px = |l: u32| l.saturating_mul(s);
        #[allow(clippy::cast_precision_loss)]
        let radius = px(RADIUS) as f32;
        for (level, panel) in panels.iter().enumerate() {
            canvas.fill_rounded_rect(panel.x, panel.y, panel.w, panel.h, radius, theme.muted);
            canvas.fill_rounded_rect(
                panel.x.saturating_add(s),
                panel.y.saturating_add(s),
                panel.w.saturating_sub(s * 2),
                panel.h.saturating_sub(s * 2),
                radius,
                theme.panel_surface(),
            );
            let mid = panel.x.saturating_add(panel.w / 2);
            if panel.more_above {
                draw_more_arrow(canvas, mid, panel.y.saturating_add(px(1)), s, true, theme);
            }
            if panel.more_below {
                let bottom = panel.y.saturating_add(panel.h);
                let y = bottom.saturating_sub(px(1 + MORE_H));
                draw_more_arrow(canvas, mid, y, s, false, theme);
            }
            let Some(nodes) = self.level(level) else {
                continue;
            };
            for (i, (node, row)) in nodes.iter().zip(&panel.rows).enumerate() {
                if row.h == 0 {
                    continue;
                }
                let hovered = self.hover == Some((level, i)) || self.open.get(level) == Some(&i);
                let extra = self.extras(level).get(i);
                self.render_row(
                    canvas, panel, node, extra, *row, hovered, theme, text, size_px, s,
                );
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn render_row(
        &self,
        canvas: &mut Canvas<'_>,
        panel: &PanelRect,
        node: &MenuNode,
        extra: Option<&RowExtra>,
        row: RowRect,
        hovered: bool,
        theme: &ResolvedTheme,
        text: &TextRenderer,
        size_px: f32,
        s: u32,
    ) {
        let _ = self;
        let px = |l: u32| l.saturating_mul(s);
        let inner_x = panel.x.saturating_add(px(4));
        let inner_w = panel.w.saturating_sub(px(8));
        if node.separator {
            let y = row.y.saturating_add(row.h / 2);
            canvas.fill_rect(
                inner_x.saturating_add(px(4)),
                y,
                inner_w.saturating_sub(px(8)),
                s,
                theme.muted,
            );
            return;
        }
        let fg = if !node.enabled {
            theme.muted
        } else if hovered {
            #[allow(clippy::cast_precision_loss)]
            let r = px(6) as f32;
            canvas.fill_rounded_rect(
                inner_x,
                row.y.saturating_add(s),
                inner_w,
                row.h.saturating_sub(s * 2),
                r,
                theme.accent,
            );
            theme.background
        } else {
            theme.foreground
        };
        let mut x = panel.x.saturating_add(px(PAD_X));
        if panel.toggles {
            let behind = if hovered && node.enabled {
                theme.accent
            } else {
                theme.panel_surface()
            };
            paint_toggle(canvas, node.toggle, x, row, s, [fg, behind]);
            x = x.saturating_add(px(TOGGLE_W));
        }
        let baseline = text.metrics(size_px).centered_baseline(row.y, row.h);
        let weak = if hovered { fg } else { theme.muted };
        if panel.pictures {
            if let Some(extra) = extra {
                // On the highlight, the others are the highlight seen through the ink.
                let others = if hovered { mix(fg, theme.accent) } else { weak };
                let drawn = extra
                    .layout
                    .is_some_and(|layout| paint_layout(canvas, layout, x, row, s, [fg, others]));
                if !drawn {
                    // It may reach into the gap, but not into the label.
                    let widest = px(PICTURE_W + PICTURE_GAP / 2);
                    let symbol = text.ellipsize(&extra.symbol, size_px, widest);
                    text.draw(canvas, x, baseline, &symbol, size_px, weak);
                }
            }
            x = x.saturating_add(px(PICTURE_W + PICTURE_GAP));
        }
        let mut right = panel
            .x
            .saturating_add(panel.w)
            .saturating_sub(px(PAD_X))
            .saturating_sub(if panel.arrows { px(ARROW_W) } else { 0 });
        if let Some(note) = extra.map(|extra| extra.note.as_str())
            && !note.is_empty()
        {
            right = right.saturating_sub(text.measure(note, size_px));
            text.draw(canvas, right, baseline, note, size_px, weak);
            right = right.saturating_sub(px(NOTE_GAP) / 2);
        }
        let label = text.ellipsize(&node.label, size_px, right.saturating_sub(x));
        text.draw(canvas, x, baseline, &label, size_px, fg);
        if node.submenu {
            // A small right-pointing triangle.
            let h = px(8);
            let ax = panel
                .x
                .saturating_add(panel.w)
                .saturating_sub(px(PAD_X))
                .saturating_sub(px(5));
            let ay = row.y.saturating_add(row.h.saturating_sub(h) / 2);
            for i in 0..h {
                let half = h / 2;
                let w = if i < half { i + 1 } else { h - i };
                canvas.fill_rect(ax, ay + i, w.min(px(5)), 1, fg);
            }
        }
    }
}

/// Draws the checkbox or radio mark of a row at `x`, in `ink` on `behind`.
fn paint_toggle(
    canvas: &mut Canvas<'_>,
    toggle: MenuToggle,
    x: u32,
    row: RowRect,
    s: u32,
    [ink, behind]: [Color32; 2],
) {
    let px = |l: u32| l.saturating_mul(s);
    let mark = px(MARK);
    let my = row.y.saturating_add(row.h.saturating_sub(mark) / 2);
    #[allow(clippy::cast_precision_loss)]
    let (outer_r, inner_r) = match toggle {
        MenuToggle::None => return,
        MenuToggle::Radio(_) => (mark as f32 / 2.0, (mark - px(4)) as f32 / 2.0),
        MenuToggle::Check(_) => (px(2) as f32, px(1) as f32),
    };
    canvas.fill_rounded_rect(x, my, mark, mark, outer_r, ink);
    let inner = mark - 2 * s;
    canvas.fill_rounded_rect(x + s, my + s, inner, inner, inner_r, behind);
    if matches!(toggle, MenuToggle::Check(true) | MenuToggle::Radio(true)) {
        let dot = mark - px(6);
        canvas.fill_rounded_rect(x + px(3), my + px(3), dot, dot, inner_r, ink);
    }
}

/// Draws the picture of `layout` at `x` in a row; `false` if it has none.
fn paint_layout(
    canvas: &mut Canvas<'_>,
    layout: LayoutId,
    x: u32,
    row: RowRect,
    s: u32,
    colors: [Color32; 2],
) -> bool {
    let height = PICTURE_H.saturating_mul(s);
    let top = row.y.saturating_add(row.h.saturating_sub(height) / 2);
    let (Ok(x), Ok(y)) = (i32::try_from(x), i32::try_from(top)) else {
        return false;
    };
    let area = Rect {
        x,
        y,
        width: PICTURE_W.saturating_mul(s),
        height,
    };
    let gap = u16::try_from(s).unwrap_or(1);
    layout_picture::paint(canvas, layout, area, gap, colors)
}

/// The colour halfway between two.
fn mix(a: Color32, b: Color32) -> Color32 {
    let half = |a: u8, b: u8| u8::midpoint(a, b);
    Color32::from_rgb(half(a.r(), b.r()), half(a.g(), b.g()), half(a.b(), b.b()))
}

/// Height of the "more rows" arrows (logical px); fits in [`PAD_Y`].
const MORE_H: u32 = 4;

/// Draws a small up or down triangle centred on `mid`, with its top at `y`.
fn draw_more_arrow(
    canvas: &mut Canvas<'_>,
    mid: u32,
    y: u32,
    scale: u32,
    up: bool,
    theme: &ResolvedTheme,
) {
    let height = MORE_H.saturating_mul(scale);
    for line in 0..height {
        let half = if up { line } else { height - 1 - line };
        canvas.fill_rect(
            mid.saturating_sub(half),
            y.saturating_add(line),
            half.saturating_mul(2).saturating_add(1),
            1,
            theme.foreground,
        );
    }
}

/// Height of `node`'s row (buffer px).
const fn row_height(node: &MenuNode, scale: u32) -> u32 {
    (if node.separator { SEP_H } else { ROW_H }).saturating_mul(scale)
}

/// Height available for a panel's rows (buffer px): the output minus the bar, gaps and padding,
/// but always at least one row.
fn rows_room(place: MenuPlacement) -> u32 {
    place
        .output_h
        .saturating_sub(place.bar_h)
        .saturating_sub(2 * (GAP + PAD_Y))
        .max(ROW_H)
        .saturating_mul(place.scale.max(1))
}

/// The first visible row with which the last of `nodes` is just in view (0 if all fit).
fn last_first_row(nodes: &[MenuNode], place: MenuPlacement) -> usize {
    let room = rows_room(place);
    let mut used = 0_u32;
    let fitting = nodes
        .iter()
        .rev()
        .take_while(|n| {
            used = used.saturating_add(row_height(n, place.scale.max(1)));
            used <= room
        })
        .count();
    nodes.len().saturating_sub(fitting)
}

/// Sizes a panel for `nodes` with row `first` at the top (origin 0, 0; row `y` relative to the
/// panel).
fn panel_shape(
    nodes: &[MenuNode],
    extras: &[RowExtra],
    first: usize,
    place: MenuPlacement,
    measure: &dyn Fn(&str) -> u32,
) -> PanelRect {
    let scale = place.scale.max(1);
    let px = |l: u32| l.saturating_mul(scale);
    let (out_w, out_h) = (px(place.output_w), px(place.output_h));
    let toggles = nodes.iter().any(|n| n.toggle != MenuToggle::None);
    let arrows = nodes.iter().any(|n| n.submenu);
    let label_w = nodes.iter().map(|n| measure(&n.label)).max().unwrap_or(0);
    let pictures = extras.iter().any(|extra| extra.layout.is_some());
    let shortcuts = extras.iter().map(|extra| measure(&extra.note)).max();
    let shortcuts = shortcuts.filter(|width| *width > 0);
    let extra = px(PAD_X * 2)
        .saturating_add(if pictures {
            px(PICTURE_W + PICTURE_GAP)
        } else {
            0
        })
        .saturating_add(shortcuts.map_or(0, |width| width.saturating_add(px(NOTE_GAP))))
        .saturating_add(if toggles { px(TOGGLE_W) } else { 0 })
        .saturating_add(if arrows { px(ARROW_W) } else { 0 });
    let width = label_w
        .saturating_add(extra)
        .clamp(px(MIN_W), px(MAX_W))
        .min(out_w.saturating_sub(px(GAP * 2)).max(1));
    let first = first.min(last_first_row(nodes, place));
    let bottom = px(PAD_Y).saturating_add(rows_room(place));
    let mut rows = Vec::with_capacity(nodes.len());
    let mut cursor = px(PAD_Y);
    let mut more_below = false;
    for (i, n) in nodes.iter().enumerate() {
        let wanted = row_height(n, scale);
        more_below |= i >= first && cursor.saturating_add(wanted) > bottom;
        let h = if i < first || more_below { 0 } else { wanted };
        rows.push(RowRect { y: cursor, h });
        cursor = cursor.saturating_add(h);
    }
    PanelRect {
        x: 0,
        y: 0,
        w: width,
        h: cursor.saturating_add(px(PAD_Y)).min(out_h.max(1)),
        rows,
        toggles,
        arrows,
        pictures,
        more_above: first > 0,
        more_below,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tray::menu::parse_node;
    use crate::tray::testing::sample_layout;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn snapshot(serial: u64) -> Result<MenuSnapshot, Box<dyn std::error::Error>> {
        Ok(MenuSnapshot {
            item_key: "k".to_owned(),
            anchor_x: 1200,
            root: parse_node(&sample_layout()).ok_or("layout")?,
            serial,
            revision: 1,
        })
    }

    fn place(scale: u32) -> MenuPlacement {
        MenuPlacement {
            output_w: 1280,
            output_h: 800,
            edge: BarEdge::Top,
            bar_h: 28,
            scale,
        }
    }

    fn measure(label: &str) -> u32 {
        u32::try_from(label.len()).unwrap_or(0) * 7
    }

    #[test]
    fn layout_places_the_menu_under_the_bar_on_screen() -> TestResult {
        let ui = MenuUi::new(&snapshot(1)?);
        for scale in [1, 2] {
            let panels = ui.layout(place(scale), &measure);
            let p = panels.first().ok_or("panel")?;
            assert_eq!(panels.len(), 1);
            assert_eq!(p.y, (28 + GAP) * scale, "just below the bar");
            assert!(p.x + p.w <= 1280 * scale - GAP * scale, "kept on screen");
            assert_eq!(p.rows.len(), 6);
            assert_eq!(p.rows.get(1).map(|r| r.h), Some(SEP_H * scale));
            assert!(p.toggles && p.arrows);
            // Widest label ("Show _hidden", 84 px) + padding, toggle and arrow columns, but
            // never under the minimum width.
            let wanted = 84 + (PAD_X * 2 + TOGGLE_W + ARROW_W) * scale;
            assert_eq!(p.w, wanted.max(MIN_W * scale));
        }
        let mut bottom = place(1);
        bottom.edge = BarEdge::Bottom;
        let panels = ui.layout(bottom, &measure);
        let p = panels.first().ok_or("panel")?;
        assert_eq!(p.y + p.h, 800 - 28 - GAP, "just above a bottom bar");
        Ok(())
    }

    #[test]
    fn hover_opens_submenus_and_clicks_respect_disabled_and_separators() -> TestResult {
        let mut ui = MenuUi::new(&snapshot(1)?);
        let panels = ui.layout(place(1), &measure);
        let p = panels.first().ok_or("panel")?;
        let row_mid = |i: usize| p.rows.get(i).map(|r| r.y + r.h / 2).ok_or("row");
        let x = p.x + 20;
        assert_eq!(
            ui.hit(&panels, x, row_mid(0)?),
            MenuHit::Row { level: 0, row: 0 }
        );
        assert_eq!(ui.hit(&panels, x, p.y + 1), MenuHit::Panel);
        assert_eq!(ui.hit(&panels, 0, 0), MenuHit::Outside);
        // Separator and disabled rows: no hover, no activation.
        assert_eq!(
            ui.press(MenuHit::Row { level: 0, row: 1 }),
            MenuAction::None
        );
        assert_eq!(
            ui.press(MenuHit::Row { level: 0, row: 2 }),
            MenuAction::None
        );
        assert_eq!(
            ui.pointer_motion(MenuHit::Row { level: 0, row: 2 }),
            MenuAction::None
        );
        assert_eq!(
            ui.press(MenuHit::Row { level: 0, row: 0 }),
            MenuAction::Clicked(1)
        );
        assert_eq!(
            ui.press(MenuHit::Row { level: 0, row: 3 }),
            MenuAction::Clicked(4)
        );
        // Hovering the submenu row opens level 1 beside it.
        assert_eq!(
            ui.pointer_motion(MenuHit::Row { level: 0, row: 5 }),
            MenuAction::OpenedSubmenu(7)
        );
        assert_eq!(ui.depth(), 2);
        let panels = ui.layout(place(1), &measure);
        let (top, sub) = (panels.first().ok_or("p0")?, panels.get(1).ok_or("p1")?);
        assert!(
            sub.x >= top.x + top.w - 2 || sub.x + sub.w <= top.x + 2,
            "beside the parent"
        );
        let sub_row = sub.rows.first().ok_or("row")?;
        assert_eq!(
            ui.hit(&panels, sub.x + 10, sub_row.y + 2),
            MenuHit::Row { level: 1, row: 0 }
        );
        assert_eq!(
            ui.press(MenuHit::Row { level: 1, row: 0 }),
            MenuAction::Clicked(8)
        );
        // Hovering a plain row of the parent closes the submenu.
        assert_eq!(
            ui.pointer_motion(MenuHit::Row { level: 0, row: 0 }),
            MenuAction::Redraw
        );
        assert_eq!(ui.depth(), 1);
        assert_eq!(ui.press(MenuHit::Outside), MenuAction::Close);
        Ok(())
    }

    #[test]
    fn keyboard_navigation_skips_unselectable_rows() -> TestResult {
        let mut ui = MenuUi::new(&snapshot(1)?);
        assert_eq!(ui.key(MenuKey::Down), MenuAction::Redraw);
        assert_eq!(ui.hover(), Some((0, 0)));
        assert_eq!(ui.key(MenuKey::Down), MenuAction::Redraw);
        assert_eq!(
            ui.hover(),
            Some((0, 3)),
            "separator and disabled rows skipped"
        );
        assert_eq!(ui.key(MenuKey::Up), MenuAction::Redraw);
        assert_eq!(ui.hover(), Some((0, 0)));
        assert_eq!(ui.key(MenuKey::Up), MenuAction::Redraw);
        assert_eq!(ui.hover(), Some((0, 5)), "wraps");
        assert_eq!(ui.key(MenuKey::Right), MenuAction::OpenedSubmenu(7));
        assert_eq!(ui.hover(), Some((1, 0)));
        assert_eq!(ui.key(MenuKey::Enter), MenuAction::Clicked(8));
        assert_eq!(ui.key(MenuKey::Left), MenuAction::Redraw);
        assert_eq!(ui.depth(), 1);
        assert_eq!(ui.hover(), Some((0, 5)));
        assert_eq!(ui.key(MenuKey::Escape), MenuAction::Close);
        assert_eq!(MenuKey::from_evdev(1), Some(MenuKey::Escape));
        assert_eq!(MenuKey::from_evdev(28), Some(MenuKey::Enter));
        assert_eq!(MenuKey::from_evdev(30), None);
        Ok(())
    }

    #[test]
    fn refresh_keeps_state_for_the_same_menu_and_resets_for_a_new_one() -> TestResult {
        let mut ui = MenuUi::new(&snapshot(1)?);
        let _ = ui.pointer_motion(MenuHit::Row { level: 0, row: 5 });
        assert_eq!(ui.depth(), 2);
        ui.refresh(&snapshot(1)?);
        assert_eq!(ui.depth(), 2, "same serial keeps the open submenu");
        let mut shrunk = snapshot(1)?;
        shrunk.root.children.truncate(2);
        ui.refresh(&shrunk);
        assert_eq!(ui.depth(), 1, "the submenu row vanished");
        assert_eq!(ui.hover(), None);
        let _ = ui.key(MenuKey::Down);
        ui.refresh(&snapshot(2)?);
        assert_eq!(ui.hover(), None, "a new menu starts fresh");
        Ok(())
    }

    /// A menu of `count` plain rows with ids from 0.
    fn long_menu(count: i32) -> Result<MenuUi, Box<dyn std::error::Error>> {
        let mut snap = snapshot(1)?;
        let row = snap.root.children.first().cloned().ok_or("row")?;
        snap.root.children = (0..count)
            .map(|id| MenuNode { id, ..row.clone() })
            .collect();
        Ok(MenuUi::new(&snap))
    }

    fn visible(panel: &PanelRect) -> Vec<usize> {
        let rows = panel.rows.iter().enumerate();
        rows.filter(|(_, r)| r.h > 0).map(|(i, _)| i).collect()
    }

    #[test]
    fn pictures_and_notes_get_room_beside_the_labels() -> TestResult {
        let mut ui = long_menu(2)?;
        let plain = ui.layout(place(2), &measure);
        let extra = RowExtra {
            layout: Some(LayoutId::TILE),
            symbol: "[]=".to_owned(),
            note: "Super+T".to_owned(),
        };
        assert!(ui.set_extras(vec![extra.clone(), RowExtra::default()]));
        assert!(!ui.set_extras(vec![extra, RowExtra::default()]));
        let wide = ui.layout(place(2), &measure);
        let (plain, wide) = (plain.first().ok_or("panel")?, wide.first().ok_or("panel")?);
        assert!(wide.pictures && !plain.pictures);
        let label = ui.level(0).and_then(|rows| rows.first()).ok_or("row")?;
        let columns = 2 * (PAD_X * 2 + PICTURE_W + PICTURE_GAP + NOTE_GAP);
        let toggle = if wide.toggles { 2 * TOGGLE_W } else { 0 };
        assert_eq!(
            wide.w,
            (columns + toggle + measure(&label.label) + measure("Super+T")).max(2 * MIN_W)
        );
        assert_eq!(wide.rows, plain.rows, "the same lines");
        Ok(())
    }

    #[test]
    fn a_menu_taller_than_the_screen_scrolls_and_every_row_can_be_reached() -> TestResult {
        for (scale, edge) in [(1, BarEdge::Top), (2, BarEdge::Top), (1, BarEdge::Bottom)] {
            let mut ui = long_menu(60)?;
            let place = MenuPlacement {
                edge,
                ..place(scale)
            };
            let panels = ui.layout(place, &measure);
            let p = panels.first().ok_or("panel")?;
            // (800 - 28 - 2 * (4 + 6)) / 26 = 28 rows.
            assert_eq!(visible(p), (0..28).collect::<Vec<_>>());
            assert!(!p.more_above && p.more_below);
            let bar = 28 * scale;
            let (top, bottom) = match edge {
                BarEdge::Top => (bar, 800 * scale),
                BarEdge::Bottom => (0, 800 * scale - bar),
            };
            assert!(p.y >= top && p.y + p.h <= bottom, "clear of the bar: {p:?}");
            assert!(p.rows.iter().all(|r| r.y + r.h <= p.y + p.h));

            // Wheel: down three rows, then far past the end, then back up.
            let at = (p.x + 20, p.y + 20);
            assert_eq!(ui.scroll_at(&panels, at, 3, place), MenuAction::Redraw);
            let panels = ui.layout(place, &measure);
            let p = panels.first().ok_or("panel")?;
            assert_eq!(visible(p), (3..31).collect::<Vec<_>>());
            assert!(p.more_above && p.more_below);
            let hit = ui.hit(&panels, p.x + 20, p.y + (PAD_Y + 2) * scale);
            assert_eq!(hit, MenuHit::Row { level: 0, row: 3 });
            assert_eq!(ui.press(hit), MenuAction::Clicked(3));
            assert_eq!(ui.scroll_at(&panels, at, 1000, place), MenuAction::Redraw);
            assert_eq!(ui.scroll_at(&panels, at, 1, place), MenuAction::None);
            let panels = ui.layout(place, &measure);
            let p = panels.first().ok_or("panel")?;
            assert_eq!(visible(p), (32..60).collect::<Vec<_>>());
            assert!(p.more_above && !p.more_below);
            assert_eq!(ui.scroll_at(&panels, (0, 0), -1, place), MenuAction::None);
            assert_eq!(ui.scroll_at(&panels, at, -1000, place), MenuAction::Redraw);

            // Keyboard: wrapping up to the last row, and stepping back, keeps it in view.
            for want in (30..60).rev().chain([29, 28, 27]) {
                let _ = ui.key(MenuKey::Up);
                ui.reveal_hover(place);
                assert_eq!(ui.hover(), Some((0, want)));
                let panels = ui.layout(place, &measure);
                assert!(visible(panels.first().ok_or("panel")?).contains(&want));
            }
        }
        // A menu that fits does not scroll.
        let mut ui = long_menu(28)?;
        let panels = ui.layout(place(1), &measure);
        let p = panels.first().ok_or("panel")?;
        assert_eq!(
            (visible(p).len(), p.more_above, p.more_below),
            (28, false, false)
        );
        let at = (p.x + 20, p.y + 20);
        assert_eq!(ui.scroll_at(&panels, at, 1, place(1)), MenuAction::None);
        Ok(())
    }

    #[test]
    fn render_draws_panels_rows_and_leaves_the_rest_transparent() -> TestResult {
        let text = crate::text::test_renderer()?;
        let mut ui = MenuUi::new(&snapshot(1)?);
        let theme = ResolvedTheme::from_config(&trellis_proto::config::ThemeConfig::default());
        let _ = ui.pointer_motion(MenuHit::Row { level: 0, row: 0 });
        let (w, h) = (1280_u32, 800_u32);
        let mut buf = vec![7_u8; usize::try_from(w * h * 4)?];
        let measure_text = |l: &str| text.measure(l, 14.0);
        let panels = ui.layout(place(1), &measure_text);
        let mut canvas = Canvas::new(&mut buf, w, h);
        ui.render(&mut canvas, &panels, &theme, &text, 14.0, 1);
        let p = panels.first().ok_or("panel")?;
        let bgra = |c: Color32| [c.b(), c.g(), c.r(), c.a()];
        assert_eq!(canvas.pixel(2, 2), Some([0; 4]), "outside is transparent");
        assert_eq!(
            canvas.pixel(p.x + p.w / 2, p.y + 2),
            Some(bgra(theme.panel_surface()))
        );
        let row0 = p.rows.first().ok_or("row")?;
        assert_eq!(
            canvas.pixel(p.x + p.w - 10, row0.y + row0.h / 2),
            Some(bgra(theme.accent)),
            "hovered row highlighted"
        );
        let sep = p.rows.get(1).ok_or("sep")?;
        assert_eq!(
            canvas.pixel(p.x + p.w / 2, sep.y + sep.h / 2),
            Some(bgra(theme.muted))
        );
        Ok(())
    }
}
