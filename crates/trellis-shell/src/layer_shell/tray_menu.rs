//! The tray menu's Wayland surface: a full-output `overlay` layer surface created when the
//! tray thread publishes a menu and destroyed when it closes. Layout, drawing and input
//! rules live in [`crate::tray::menu_ui`] (see there for why an overlay and not an
//! `xdg_popup`); this module only owns the surface, its buffer pool, and the event routing.

use smithay_client_toolkit::seat::pointer::{AxisScroll, PointerEvent, PointerEventKind};
use smithay_client_toolkit::shell::WaylandSurface;
use smithay_client_toolkit::shell::wlr_layer::{
    Anchor, KeyboardInteractivity, Layer, LayerSurface,
};
use smithay_client_toolkit::shm::slot::SlotPool;
use trellis_proto::{StateSnapshot, WmState};
use wayland_client::protocol::{wl_shm, wl_surface};

use super::{LayerBarState, MAX_BUFFER_SCALE, TextSource};
use crate::canvas::Canvas;
use crate::text::{TextRenderer, font_px};
use crate::theme::ResolvedTheme;
use crate::tray::menu_ui::{MenuAction, MenuKey, MenuPlacement, MenuUi, PanelRect, RowExtra};
use crate::tray::{MenuSnapshot, TrayCommand};

/// Layer-shell namespace of the menu surface.
pub const TRAY_MENU_NAMESPACE: &str = "trellis-tray-menu";

/// Whose menu it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum MenuOwner {
    /// A tray icon's: the tray thread publishes it and hears about clicks.
    Tray,
    /// The stay-awake cup's (`layer_shell/awake_menu.rs`).
    Cup,
    /// The list of layouts (`layer_shell/layout_menu.rs`).
    Layouts,
}

/// The open menu's surface and state.
pub(super) struct MenuSurface {
    owner: MenuOwner,
    anchor_x: i32,
    /// What the outputs showed when it was opened.
    view: Vec<(String, u16)>,
    layer: LayerSurface,
    pool: Option<SlotPool>,
    ui: MenuUi,
    revision: u32,
    /// Configured logical size (the whole output).
    size: (u32, u32),
    configured: bool,
    /// Panels as last drawn (buffer px), for hit-testing.
    panels: Vec<PanelRect>,
    /// Placement they were drawn with (`None` before the first frame).
    place: Option<MenuPlacement>,
    /// Scroll distance (logical px) not yet turned into whole rows.
    scroll_rest: f64,
}

/// The workspaces each output shows.
fn view_of(wm: &WmState) -> Vec<(String, u16)> {
    wm.outputs
        .iter()
        .map(|out| (out.name.clone(), out.selected_tags))
        .collect()
}

/// Scroll distance (logical px) per menu row: a wheel notch moves one or two rows.
const SCROLL_PX_PER_ROW: f64 = 10.0;

impl MenuSurface {
    pub(super) const fn owner(&self) -> MenuOwner {
        self.owner
    }

    /// Logical x the menu was opened at.
    pub(super) const fn anchor_x(&self) -> i32 {
        self.anchor_x
    }

    /// Adds one axis event and returns the whole rows to scroll by.
    fn scroll_rows(&mut self, axis: AxisScroll) -> i32 {
        if axis.discrete != 0 {
            self.scroll_rest = 0.0;
            return axis.discrete.saturating_mul(2);
        }
        if axis.stop || !axis.absolute.is_finite() {
            self.scroll_rest = 0.0;
            return 0;
        }
        let total = (self.scroll_rest + axis.absolute).clamp(-10_000.0, 10_000.0);
        let rows = (total / SCROLL_PX_PER_ROW).trunc();
        self.scroll_rest = rows.mul_add(-SCROLL_PX_PER_ROW, total);
        // Bounded by the clamp above.
        #[allow(clippy::cast_possible_truncation)]
        let rows = rows as i32;
        rows
    }
}

impl LayerBarState {
    /// Whether `surface` is the open menu's surface.
    pub(super) fn is_menu_surface(&self, surface: &wl_surface::WlSurface) -> bool {
        self.menu
            .as_ref()
            .is_some_and(|m| m.layer.wl_surface() == surface)
    }

    /// Opens, refreshes or closes the menu surface to match the tray model.
    pub(super) fn sync_tray_menu(&mut self) {
        let snapshot = self
            .tray
            .as_ref()
            .and_then(|t| t.model.lock().ok().and_then(|m| m.menu.clone()));
        let Some(snap) = snapshot else {
            self.dismissed_menu = None;
            if self
                .menu
                .as_ref()
                .is_some_and(|m| m.owner == MenuOwner::Tray)
            {
                self.close_menu(false);
            }
            return;
        };
        if self.dismissed_menu == Some(snap.serial) {
            return;
        }
        if !self.refresh_menu(&snap) {
            self.open_menu_surface(&snap, MenuOwner::Tray);
        }
    }

    /// Shows `snap` in the open menu if it is a newer state of the same one.
    pub(super) fn refresh_menu(&mut self, snap: &MenuSnapshot) -> bool {
        let Some(m) = self
            .menu
            .as_mut()
            .filter(|m| m.ui.serial() == snap.serial && m.ui.item_key == snap.item_key)
        else {
            return false;
        };
        if m.revision != snap.revision || m.ui.root() != &snap.root {
            m.ui.refresh(snap);
            m.revision = snap.revision;
            self.draw_menu();
        }
        true
    }

    /// Creates the overlay surface for `snap` (replacing any open menu).
    pub(super) fn open_menu_surface(&mut self, snap: &MenuSnapshot, owner: MenuOwner) {
        self.menu = None;
        let view = self
            .snapshot()
            .map(|snapshot| view_of(&snapshot.wm))
            .unwrap_or_default();
        let surface = self.compositor.create_surface(&self.qh);
        let layer = self.layer_shell.create_layer_surface(
            &self.qh,
            surface,
            Layer::Overlay,
            Some(TRAY_MENU_NAMESPACE),
            None,
        );
        layer.set_anchor(Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT);
        layer.set_size(0, 0);
        layer.set_exclusive_zone(-1);
        layer.set_keyboard_interactivity(KeyboardInteractivity::Exclusive);
        layer.commit();
        self.menu = Some(MenuSurface {
            owner,
            anchor_x: snap.anchor_x,
            view,
            layer,
            pool: None,
            ui: MenuUi::new(snap),
            revision: snap.revision,
            size: (0, 0),
            configured: false,
            panels: Vec::new(),
            place: None,
            scroll_rest: 0.0,
        });
    }

    /// Closes the open menu once another workspace is in view: what it offers was about the one
    /// before. The compositor does the same with the menus of programs when the focus moves.
    pub(super) fn leave_menu_with_its_workspace(&mut self) {
        let Some(snapshot) = self.snapshot() else {
            return;
        };
        let now = view_of(&snapshot.wm);
        if self.menu.as_ref().is_some_and(|menu| menu.view != now) {
            self.close_menu(true);
        }
    }

    /// Shows `extras` beside the rows of the open menu.
    pub(super) fn decorate_menu(&mut self, extras: Vec<RowExtra>) {
        if self
            .menu
            .as_mut()
            .is_some_and(|menu| menu.ui.set_extras(extras))
        {
            self.draw_menu();
        }
    }

    /// Does what `action` means in a menu of the bar's own. Returns the id of the chosen row,
    /// with the menu closed.
    pub(super) fn own_menu_choice(&mut self, action: MenuAction) -> Option<i32> {
        match action {
            MenuAction::None => {}
            MenuAction::Redraw | MenuAction::OpenedSubmenu(_) => self.draw_menu(),
            MenuAction::Close => self.close_menu(false),
            MenuAction::Clicked(id) => {
                self.close_menu(false);
                return Some(id);
            }
        }
        None
    }

    /// Destroys the menu surface; `notify` tells the tray thread (the user dismissed it).
    ///
    /// Flushes at once: until the compositor sees the request, the invisible full-output
    /// surface keeps swallowing the user's clicks and keys.
    pub(super) fn close_menu(&mut self, notify: bool) {
        if let Some(m) = self.menu.take() {
            let of_tray = m.owner == MenuOwner::Tray;
            if of_tray {
                self.dismissed_menu = Some(m.ui.serial());
            }
            drop(m);
            if let Err(e) = self.conn.flush() {
                tracing::debug!(error = %e, "flushing the closed tray menu failed");
            }
            if notify
                && of_tray
                && let Some(tray) = &self.tray
            {
                tray.send(TrayCommand::CloseMenu);
            }
        }
    }

    /// The compositor configured the menu surface with `size` (logical; 0 = unset).
    pub(super) fn menu_configured(&mut self, size: (u32, u32)) {
        if let Some(m) = &mut self.menu {
            m.size = (size.0.max(1), size.1.max(1));
            m.configured = true;
        }
        self.draw_menu();
    }

    /// Placement inputs for the current frame.
    fn menu_placement(&self, snapshot: &StateSnapshot, size: (u32, u32)) -> MenuPlacement {
        MenuPlacement {
            output_w: size.0,
            output_h: size.1,
            edge: snapshot.config.bar.edge,
            bar_h: u32::from(snapshot.config.bar.height_px),
            scale: self.scale.clamp(1, MAX_BUFFER_SCALE),
        }
    }

    /// Redraws the menu surface (no-op until configured).
    pub(super) fn draw_menu(&mut self) {
        let snapshot = self
            .shared
            .lock()
            .map_or_else(|_| StateSnapshot::default(), |g| g.snapshot.clone());
        let theme = ResolvedTheme::current(&snapshot.config.theme);
        let text = match &self.text {
            TextSource::System => TextRenderer::system(&snapshot.config.bar.font_family),
            TextSource::Fixed(fixed) => std::sync::Arc::clone(fixed),
        };
        let Some(size) = self.menu.as_ref().filter(|m| m.configured).map(|m| m.size) else {
            return;
        };
        let place = self.menu_placement(&snapshot, size);
        let scale = place.scale;
        let size_px = font_px(snapshot.config.bar.font_size_pt, scale);
        let Some(m) = &mut self.menu else {
            return;
        };
        let (buf_w, buf_h) = (size.0.saturating_mul(scale), size.1.saturating_mul(scale));
        let (Ok(w_i32), Ok(h_i32), Ok(stride), Ok(scale_i32)) = (
            i32::try_from(buf_w),
            i32::try_from(buf_h),
            i32::try_from(buf_w.saturating_mul(4)),
            i32::try_from(scale),
        ) else {
            return;
        };
        let needed = usize::try_from(u64::from(buf_w) * u64::from(buf_h) * 4).unwrap_or(0);
        if m.pool.is_none() {
            m.pool = SlotPool::new(needed.max(4096), &self.shm).ok();
        }
        let Some(pool) = &mut m.pool else {
            return;
        };
        if needed > pool.len() && pool.resize(needed).is_err() {
            return;
        }
        let Ok((buffer, pixels)) =
            pool.create_buffer(w_i32, h_i32, stride, wl_shm::Format::Argb8888)
        else {
            return;
        };
        m.place = Some(place);
        m.panels = m.ui.layout(place, &|label| text.measure(label, size_px));
        let mut canvas = Canvas::new(pixels, buf_w, buf_h);
        m.ui.render(&mut canvas, &m.panels, &theme, &text, size_px, scale);
        let surface = m.layer.wl_surface();
        surface.set_buffer_scale(scale_i32);
        surface.damage_buffer(0, 0, w_i32, h_i32);
        if buffer.attach_to(surface).is_ok() {
            m.layer.commit();
        }
    }

    /// Pointer input on the menu surface.
    pub(super) fn menu_pointer(&mut self, ev: &PointerEvent) {
        let scale = f64::from(self.scale.clamp(1, MAX_BUFFER_SCALE));
        let Some(m) = &mut self.menu else {
            return;
        };
        let to_buf = |v: f64| {
            // Clamped to the u32 range before the cast.
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let px = (v * scale).clamp(0.0, f64::from(u32::MAX)) as u32;
            px
        };
        let at = (to_buf(ev.position.0), to_buf(ev.position.1));
        let hit = m.ui.hit(&m.panels, at.0, at.1);
        let action = match ev.kind {
            PointerEventKind::Axis { vertical, .. } => {
                let rows = m.scroll_rows(vertical);
                match m.place {
                    Some(place) if rows != 0 => m.ui.scroll_at(&m.panels, at, rows, place),
                    _ => MenuAction::None,
                }
            }
            PointerEventKind::Enter { .. } | PointerEventKind::Motion { .. } => {
                m.ui.pointer_motion(hit)
            }
            PointerEventKind::Press { .. } => m.ui.press(hit),
            _ => MenuAction::None,
        };
        self.apply_menu_action(action);
    }

    /// A key press (raw evdev code) while the menu has keyboard focus.
    pub(super) fn menu_key(&mut self, code: u32) {
        let Some(key) = MenuKey::from_evdev(code) else {
            return;
        };
        let action = match &mut self.menu {
            Some(m) => {
                let action = m.ui.key(key);
                if let Some(place) = m.place {
                    m.ui.reveal_hover(place);
                }
                action
            }
            None => return,
        };
        self.apply_menu_action(action);
    }

    /// The keyboard left `surface`. The menu holds the keyboard exclusively, so losing it means
    /// the session was locked or another launcher or menu took over: close, rather than
    /// reappear over the desktop after the unlock.
    pub(super) fn keyboard_left(&mut self, surface: &wl_surface::WlSurface) {
        if self.is_menu_surface(surface) {
            self.close_menu(true);
        }
    }

    fn apply_menu_action(&mut self, action: MenuAction) {
        match self.menu.as_ref().map(MenuSurface::owner) {
            Some(MenuOwner::Cup) => return self.awake_menu_action(action),
            Some(MenuOwner::Layouts) => return self.layout_menu_action(action),
            Some(MenuOwner::Tray) | None => {}
        }
        let key = self.menu.as_ref().map(|m| m.ui.item_key.clone());
        let (Some(key), Some(tray)) = (key, self.tray.clone()) else {
            return;
        };
        match action {
            MenuAction::None => {}
            MenuAction::Redraw => self.draw_menu(),
            MenuAction::OpenedSubmenu(id) => {
                tray.send(TrayCommand::MenuAboutToShow { key, id });
                self.draw_menu();
            }
            MenuAction::Clicked(id) => {
                tray.send(TrayCommand::MenuClicked { key, id });
                self.close_menu(false);
            }
            MenuAction::Close => self.close_menu(true),
        }
    }
}
