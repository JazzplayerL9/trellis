//! `XWayland` + `X11Wm` bridge for legacy X11 GUI applications (such as VLC 3.0 Qt5,
//! Steam/Proton titles, and older GTK2/Motif utilities) inside `trellis-comp`.
//!
//! Spawns a rootless `/usr/bin/Xwayland` server wired directly to our Wayland display via
//! Smithay's [`XWayland`] + [`X11Wm`] + [`XWaylandShellState`], maps normal X11 windows into
//! [`crate::CompositorCore`] tiling slots right alongside native Wayland clients, auto-floats
//! X11 dialogs/utilities, renders override-redirect popups/menus cleanly above parent tiles,
//! and propagates `DISPLAY=:<n>` to terminals and the `Super+R` launcher.
//!
//! Fullscreen: a mapped client asks with a `_NET_WM_STATE` client message, which Smithay hands
//! over. EWMH lets a client also set the property itself before it maps (SDL games do), and
//! Smithay 0.7 does not read that, so [`X11Reader`] does.

use std::os::unix::io::OwnedFd;
use std::process::{Command, Stdio};

use smithay::reexports::calloop::{EventLoop, RegistrationToken};
use smithay::reexports::wayland_server::DisplayHandle;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::x11rb::protocol::xproto::{AtomEnum, ConnectionExt as _};
use smithay::reexports::x11rb::rust_connection::RustConnection;
use smithay::utils::{Logical, Rectangle, Size};
use smithay::wayland::selection::SelectionTarget;
use smithay::wayland::xwayland_shell::{XWaylandShellHandler, XWaylandShellState};
use smithay::xwayland::xwm::settings::Value as XSettingValue;
use smithay::xwayland::xwm::{Reorder, ResizeEdge, WmWindowProperty, WmWindowType, XwmId};
use smithay::xwayland::{X11Surface, X11Wm, XWayland, XWaylandEvent, XwmHandler};
use tracing::{debug, info, warn};
use trellis_pointer::Edges;

use crate::rules::WindowKind;
use crate::wayland_headless::{DragRequest, HeadlessWaylandState, x11_rect};
use crate::workspace::NewWindowSpec;

/// Tracked X11 window owned by the embedded [`X11Wm`].
#[derive(Debug, Clone)]
pub struct TrackedX11Window {
    /// Corresponding [`crate::CompositorCore`] window ID once mapped (always `None` for
    /// unmanaged override-redirect menus/tooltips).
    pub window_id: Option<u64>,
    /// Underlying Smithay [`X11Surface`] handle.
    pub surface: X11Surface,
    /// `true` for unmanaged X11 override-redirect windows (context menus, dropdowns, tooltips).
    pub override_redirect: bool,
    /// The process behind it ([`client_pid`]), asked for once, when it maps.
    pub pid: Option<i32>,
}

impl TrackedX11Window {
    /// The process behind it: as the X server knows it, or else as the window says.
    #[must_use]
    pub fn process(&self) -> Option<i32> {
        let said = || i32::try_from(self.surface.pid()?).ok();
        self.pid.or_else(said)
    }
}

/// A second connection to `Xwayland` that reads `_NET_WM_STATE` of windows about to map.
///
/// `Xwayland` answers it like Smithay's own property reads at the same point: at once, without
/// waiting for the compositor.
#[derive(Debug)]
pub struct X11Reader {
    connection: RustConnection,
    net_wm_state: u32,
    fullscreen: u32,
}

impl X11Reader {
    /// Connects to `display`. `None` if that fails; early fullscreen requests are missed then.
    fn connect(display: &str) -> Option<Self> {
        let (connection, _screen) = RustConnection::connect(Some(display))
            .map_err(|err| warn!(error = %err, "cannot read X11 window states"))
            .ok()?;
        let atom = |name: &[u8]| {
            let reply = connection.intern_atom(false, name).ok()?.reply().ok()?;
            Some(reply.atom)
        };
        let (net_wm_state, fullscreen) =
            (atom(b"_NET_WM_STATE")?, atom(b"_NET_WM_STATE_FULLSCREEN")?);
        Some(Self {
            connection,
            net_wm_state,
            fullscreen,
        })
    }

    /// Whether window `xid` has the fullscreen state in its property.
    fn is_fullscreen(&self, xid: u32) -> bool {
        self.connection
            .get_property(false, xid, self.net_wm_state, AtomEnum::ATOM, 0, 64)
            .ok()
            .and_then(|cookie| cookie.reply().ok())
            .is_some_and(|reply| {
                reply
                    .value32()
                    .is_some_and(|mut atoms| atoms.any(|atom| atom == self.fullscreen))
            })
    }
}

/// Owned `XWayland` runtime: the private `calloop` event loop that drives the rootless
/// `Xwayland` process source and every `X11Wm` connection source Smithay registers.
///
/// # Why this lives outside [`crate::HeadlessWaylandServer`]
/// `calloop::EventLoop` is `Rc`-based and therefore `!Send`. Keeping it out of the server
/// keeps [`crate::HeadlessWaylandServer`] `Send`, so tests and off-screen tooling can build a
/// server on one thread and pump it on another. Live backends (`--drm`, `--nested`) own this
/// value next to their server and pump it with
/// [`crate::HeadlessWaylandServer::pump_xwayland`] every frame.
pub struct XWaylandRuntime {
    event_loop: EventLoop<'static, HeadlessWaylandState>,
    /// Token of the `Xwayland` process source. Its callback captures a clone of this loop's
    /// own `LoopHandle` (needed to start `X11Wm`), which forms an `Rc` cycle; [`Drop`] removes
    /// the source explicitly to break it so Smithay's `X11Lock` runs and deletes
    /// `/tmp/.X<n>-lock` + `/tmp/.X11-unix/X<n>`.
    xwayland_source: RegistrationToken,
}

impl Drop for XWaylandRuntime {
    fn drop(&mut self) {
        self.event_loop.handle().remove(self.xwayland_source);
    }
}

impl std::fmt::Debug for XWaylandRuntime {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("XWaylandRuntime").finish_non_exhaustive()
    }
}

impl XWaylandRuntime {
    /// A duplicate of this loop's poll descriptor: readable when `Xwayland` or an X11 client
    /// has something for [`Self::dispatch`]. For waiting only.
    ///
    /// # Errors
    /// Returns the OS error if the descriptor cannot be duplicated.
    pub fn wake_fd(&self) -> std::io::Result<OwnedFd> {
        use std::os::fd::AsFd as _;
        self.event_loop.as_fd().try_clone_to_owned()
    }

    /// Dispatches all pending `Xwayland` / `X11Wm` events without blocking, first handing off
    /// any queued Wayland→X11 clipboard paste transfers onto the `XWayland` calloop handle.
    pub fn dispatch(&mut self, state: &mut HeadlessWaylandState) {
        let pending = std::mem::take(&mut state.x11_selections.pending_sends);
        if !pending.is_empty() && state.x11_display.is_some() {
            let handle = self.event_loop.handle();
            if let Some(ref mut xwm) = state.xwm {
                for (ty, mime_type, fd) in pending {
                    if let Err(err) = xwm.send_selection(ty, mime_type, fd, handle.clone()) {
                        debug!(error = %err, "failed requesting selection transfer from X11");
                    }
                }
            }
        }
        if let Err(err) = self
            .event_loop
            .dispatch(Some(std::time::Duration::ZERO), state)
        {
            warn!(error = %err, "XWayland event loop dispatch failed");
        }
    }
}

/// Spawns a rootless `XWayland` server and returns the [`XWaylandRuntime`] that must be
/// pumped alongside the Wayland server.
///
/// When `export_display_to_systemd` is `true`, the ready `DISPLAY` is pushed into the user's
/// `systemd --user` manager environment. Only the bare-metal `--drm` session may do this:
/// nested compositors and tests would otherwise clobber the *host* session's `DISPLAY`.
///
/// # Errors
/// Returns a descriptive error string if `/usr/bin/Xwayland` cannot be spawned or the
/// calloop event loop cannot be initialized.
pub fn spawn_xwayland_runtime(
    dh: &DisplayHandle,
    export_display_to_systemd: bool,
) -> Result<XWaylandRuntime, String> {
    let event_loop: EventLoop<'static, HeadlessWaylandState> =
        EventLoop::try_new().map_err(|err| format!("XWayland event loop init failed: {err}"))?;
    let loop_handle = event_loop.handle();
    let wm_handle = loop_handle.clone();

    let (xwayland, client) = XWayland::spawn(
        dh,
        None,
        std::iter::empty::<(String, String)>(),
        true,
        Stdio::null(),
        Stdio::null(),
        |_| {},
    )
    .map_err(|err| format!("failed spawning Xwayland binary: {err}"))?;

    let xwayland_source = loop_handle
        .insert_source(xwayland, move |event, (), state| match event {
            XWaylandEvent::Ready {
                x11_socket,
                display_number,
            } => match X11Wm::start_wm(wm_handle.clone(), x11_socket, client.clone()) {
                Ok(mut wm) => {
                    // XWayland rootless surfaces render at 1x logical pixels and are upscaled
                    // by the compositor for HiDPI, so keep standard 96 DPI in XSETTINGS.
                    let _ = wm.set_xsettings(std::iter::once((
                        "Xft/DPI".to_owned(),
                        XSettingValue::Integer(96 * 1024),
                    )));
                    let display_name = format!(":{display_number}");
                    info!(display = %display_name, "XWayland ready and X11Wm attached");
                    state.xwm = Some(wm);
                    state.x11_reader = None;
                    state.x11_display = Some(display_name.clone());
                    if export_display_to_systemd {
                        export_display_to_user_systemd(&display_name);
                    }
                }
                Err(err) => {
                    warn!(error = %err, "failed starting Smithay X11Wm on ready XWayland socket");
                }
            },
            XWaylandEvent::Error => {
                // Keep `state.xwm` (see its invariant); `XwmHandler::disconnected` drops the
                // dead X11 tiles once the WM connection reports closed.
                warn!("XWayland server exited with an error");
                state.x11_display = None;
            }
        })
        .map_err(|err| format!("failed inserting XWayland source into calloop: {err}"))?;

    Ok(XWaylandRuntime {
        event_loop,
        xwayland_source,
    })
}

fn export_display_to_user_systemd(display_name: &str) {
    // Best-effort non-blocking propagation so `trellis-shell` and user services see `DISPLAY`.
    if let Ok(mut child) = Command::new("systemctl")
        .args([
            "--user",
            "set-environment",
            &format!("DISPLAY={display_name}"),
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        // Reap it off-thread so it never lingers as a zombie.
        let _ = std::thread::Builder::new()
            .name("trellis-display-export".to_owned())
            .spawn(move || {
                let _ = child.wait();
            });
    }
}

fn classify_x11_window_kind(window: &X11Surface) -> WindowKind {
    if window.is_popup() || window.is_transient_for().is_some() {
        return WindowKind::DialogOrModal;
    }
    match window.window_type() {
        Some(
            WmWindowType::Dialog
            | WmWindowType::Utility
            | WmWindowType::Splash
            | WmWindowType::Toolbar
            | WmWindowType::Menu
            | WmWindowType::PopupMenu
            | WmWindowType::DropdownMenu
            | WmWindowType::Tooltip
            | WmWindowType::Notification,
        ) => WindowKind::DialogOrModal,
        _ => WindowKind::Normal,
    }
}

impl XWaylandShellHandler for HeadlessWaylandState {
    fn xwayland_shell_state(&mut self) -> &mut XWaylandShellState {
        &mut self.xwayland_shell_state
    }

    fn surface_associated(&mut self, _xwm: XwmId, surface: WlSurface, window: X11Surface) {
        self.output.enter(&surface);
        debug!(
            x11_id = window.window_id(),
            "associated wl_surface with X11Surface"
        );
        self.sync_keyboard_focus();
        self.sync_pointer_focus();
        self.surface_dirty = true;
    }
}

/// The process behind an X11 window, as the X server knows it.
///
/// Used to decide whose window it is (X-Resource `LocalClientPID`): `_NET_WM_PID` is optional,
/// and the client writes it itself.
pub fn client_pid(window: &X11Surface) -> Option<i32> {
    let pid = window.get_client_pid().ok().filter(|pid| *pid != 0)?;
    i32::try_from(pid).ok()
}

impl HeadlessWaylandState {
    /// Whether X11 window `window`, about to map, asked to be fullscreen.
    fn x11_asks_for_fullscreen(&mut self, window: &X11Surface) -> bool {
        if window.is_fullscreen() {
            return true;
        }
        if self.x11_reader.is_none() {
            self.x11_reader = self.x11_display.as_deref().and_then(X11Reader::connect);
        }
        self.x11_reader
            .as_ref()
            .is_some_and(|reader| reader.is_fullscreen(window.window_id()))
    }

    /// Answers a `_NET_WM_STATE` client message about fullscreen.
    fn x11_fullscreen_message(&mut self, window: &X11Surface, on: bool) {
        let managed = self.x11_windows.get(&window.window_id());
        if let Some(id) = managed.and_then(|tracked| tracked.window_id) {
            self.request_x11_fullscreen(id, on);
        } else {
            // Kept in the window's state until it maps.
            let _ = window.set_fullscreen(on);
        }
    }
}

/// The least and greatest content size an X11 window declares; `0` for none.
pub fn x11_size_limits(window: &X11Surface) -> ((u32, u32), (u32, u32)) {
    let sides = |size: Option<Size<i32, Logical>>| {
        size.map_or((0, 0), |size| {
            (
                u32::try_from(size.w).unwrap_or(0),
                u32::try_from(size.h).unwrap_or(0),
            )
        })
    };
    (sides(window.min_size()), sides(window.max_size()))
}

const fn edges_of(edge: ResizeEdge) -> Edges {
    match edge {
        ResizeEdge::Top => Edges::TOP,
        ResizeEdge::Bottom => Edges::BOTTOM,
        ResizeEdge::Left => Edges::LEFT,
        ResizeEdge::Right => Edges::RIGHT,
        ResizeEdge::TopLeft => Edges::TOP_LEFT,
        ResizeEdge::TopRight => Edges::TOP_RIGHT,
        ResizeEdge::BottomLeft => Edges::BOTTOM_LEFT,
        ResizeEdge::BottomRight => Edges::BOTTOM_RIGHT,
    }
}

impl HeadlessWaylandState {
    /// `_NET_WM_MOVERESIZE`, sent for a press the client just got.
    fn x11_asks_for_drag(&mut self, window: &X11Surface, request: DragRequest) {
        if let Some(id) = self
            .x11_windows
            .get(&window.window_id())
            .and_then(|tracked| tracked.window_id)
            && let Some(root) = window.wl_surface()
        {
            self.begin_client_drag(id, &root, None, request);
        }
    }
}

impl XwmHandler for HeadlessWaylandState {
    fn xwm_state(&mut self, _xwm: XwmId) -> &mut X11Wm {
        // Smithay only invokes this from the event source registered by `X11Wm::start_wm`,
        // and that source exists only after we store the WM in `self.xwm`, which is never
        // cleared afterwards (see the field invariant). The trait demands `&mut X11Wm`, so
        // there is no fallible return path; this arm cannot be reached.
        #[allow(clippy::unreachable)]
        self.xwm
            .as_mut()
            .unwrap_or_else(|| unreachable!("X11Wm event source fired before X11Wm was stored"))
    }

    fn disconnected(&mut self, _xwm: XwmId) {
        warn!("X11Wm lost its connection to Xwayland; removing X11 windows");
        self.x11_display = None;
        self.x11_reader = None;
        let mut any_unmapped = false;
        let dead: Vec<TrackedX11Window> = self.x11_windows.drain().map(|(_, t)| t).collect();
        self.x11_menus.clear();
        for tracked in dead {
            if let Some(wl) = tracked.surface.wl_surface() {
                self.purge_surface_tree_buffers(&wl);
            }
            if let Some(win_id) = tracked.window_id {
                self.core.unmap_window(win_id);
                any_unmapped = true;
            }
        }
        if any_unmapped {
            self.sync_keyboard_focus();
            self.sync_pointer_focus();
            self.push_all_toplevel_configures();
        }
        self.on_x11_disconnected_selection();
        self.surface_dirty = true;
    }

    fn new_window(&mut self, _xwm: XwmId, window: X11Surface) {
        let xid = window.window_id();
        self.x11_windows.insert(
            xid,
            TrackedX11Window {
                window_id: None,
                surface: window,
                override_redirect: false,
                pid: None,
            },
        );
    }

    fn new_override_redirect_window(&mut self, _xwm: XwmId, window: X11Surface) {
        let xid = window.window_id();
        self.x11_windows.insert(
            xid,
            TrackedX11Window {
                window_id: None,
                surface: window,
                override_redirect: true,
                pid: None,
            },
        );
        self.x11_menus.in_front(xid);
    }

    fn map_window_request(&mut self, _xwm: XwmId, window: X11Surface) {
        let xid = window.window_id();
        let wants_fullscreen = self.x11_asks_for_fullscreen(&window);
        self.clear_placeholders_if_present();

        let existing_win_id = self
            .x11_windows
            .get(&xid)
            .and_then(|tracked| tracked.window_id);
        // `true` when a post-reload restore already placed and focused this window.
        let mut restored = false;
        let class = window.class();
        let app_id = if class.is_empty() {
            window.instance()
        } else {
            class
        };
        let pid = window.pid().and_then(|p| i32::try_from(p).ok());
        let real_pid = client_pid(&window);
        let (may_focus, owner) = self.focus_on_map(real_pid.or(pid), &app_id);
        let user_opened = owner.is_none();
        let win_id = if let Some(id) = existing_win_id {
            id
        } else {
            let geo = window.geometry();
            let init_w = u32::try_from(geo.size.w).unwrap_or(800).clamp(240, 1400);
            let init_h = u32::try_from(geo.size.h).unwrap_or(600).clamp(160, 900);
            let frame = self.frame_rect(trellis_proto::Rect {
                x: 0,
                y: 0,
                width: init_w,
                height: init_h,
            });
            let title = window.title();
            let kind = classify_x11_window_kind(&window);
            let (id, was_restored) = self.map_window_with_pending_restore(
                NewWindowSpec {
                    app_id,
                    title,
                    // The size it asks for is its content's; the layout deals in frames.
                    initial_size: (frame.width, frame.height),
                    kind,
                    parent_terminal_id: None,
                },
                pid,
                real_pid,
                may_focus,
            );
            self.note_window_owner(id, owner);
            restored = was_restored;
            self.x11_windows.insert(
                xid,
                TrackedX11Window {
                    window_id: Some(id),
                    surface: window.clone(),
                    override_redirect: false,
                    pid: real_pid,
                },
            );
            self.note_size_limits(id);
            id
        };

        if let Err(err) = window.set_mapped(true) {
            warn!(x11_id = xid, error = %err, "failed mapping X11 window");
        }
        if may_focus && !restored {
            if user_opened {
                self.release_on_demand_layer();
            }
            self.core.focus_window(Some(win_id));
        }
        if wants_fullscreen {
            let _ = self.core.set_fullscreen(win_id, true);
        }
        self.push_all_toplevel_configures();
        self.sync_keyboard_focus();
        self.sync_pointer_focus();
        self.surface_dirty = true;
    }

    fn mapped_override_redirect_window(&mut self, _xwm: XwmId, window: X11Surface) {
        let xid = window.window_id();
        self.x11_windows.insert(
            xid,
            TrackedX11Window {
                window_id: None,
                surface: window,
                override_redirect: true,
                pid: None,
            },
        );
        self.x11_menus.in_front(xid);
        self.sync_pointer_focus();
        self.surface_dirty = true;
    }

    fn unmapped_window(&mut self, _xwm: XwmId, window: X11Surface) {
        let xid = window.window_id();
        if let Some(wl) = window.wl_surface() {
            if let Some(win_id) = self.x11_windows.get(&xid).and_then(|t| t.window_id) {
                self.ghost_closing_window(win_id, &wl);
            }
            self.purge_surface_tree_buffers(&wl);
        }
        if let Some(tracked) = self.x11_windows.get_mut(&xid)
            && let Some(win_id) = tracked.window_id.take()
        {
            self.core.unmap_window(win_id);
            self.sync_keyboard_focus();
            self.sync_pointer_focus();
            self.push_all_toplevel_configures();
        }
        self.surface_dirty = true;
    }

    fn destroyed_window(&mut self, _xwm: XwmId, window: X11Surface) {
        let xid = window.window_id();
        self.x11_menus.gone(xid);
        if let Some(wl) = window.wl_surface() {
            if let Some(win_id) = self.x11_windows.get(&xid).and_then(|t| t.window_id) {
                self.ghost_closing_window(win_id, &wl);
            }
            self.purge_surface_tree_buffers(&wl);
        }
        if let Some(removed) = self.x11_windows.remove(&xid)
            && let Some(win_id) = removed.window_id
        {
            self.core.unmap_window(win_id);
            self.sync_keyboard_focus();
            self.sync_pointer_focus();
            self.push_all_toplevel_configures();
        }
        self.surface_dirty = true;
    }

    fn configure_request(
        &mut self,
        _xwm: XwmId,
        window: X11Surface,
        x: Option<i32>,
        y: Option<i32>,
        w: Option<u32>,
        h: Option<u32>,
        _reorder: Option<Reorder>,
    ) {
        let xid = window.window_id();
        let managed = self
            .x11_windows
            .get(&xid)
            .and_then(|t| t.window_id)
            .and_then(|wid| {
                self.core
                    .export_wm_state()
                    .windows
                    .into_iter()
                    .find(|s| s.id == wid)
            });

        let target = if let Some(summary) = managed.as_ref()
            && (!summary.floating || summary.fullscreen)
        {
            x11_rect(self.content_rect(summary.geometry))
        } else {
            let mut geo = window.geometry();
            if let Some(nx) = x {
                geo.loc.x = nx;
            }
            if let Some(ny) = y {
                geo.loc.y = ny;
            }
            if let Some(nw) = w {
                geo.size.w = i32::try_from(nw).unwrap_or(geo.size.w).max(1);
            }
            if let Some(nh) = h {
                geo.size.h = i32::try_from(nh).unwrap_or(geo.size.h).max(1);
            }
            // Floating managed windows: the core owns the geometry we draw and hit-test with,
            // so record the request there (clamped on-screen) and configure X to match. X11
            // speaks of the content, the core of the frame around it.
            let frame = self.frame_rect(trellis_proto::Rect {
                x: geo.loc.x,
                y: geo.loc.y,
                width: u32::try_from(geo.size.w).unwrap_or(1),
                height: u32::try_from(geo.size.h).unwrap_or(1),
            });
            if let Some(summary) = managed.as_ref()
                && let Some(applied) = self.core.set_floating_geometry(summary.id, frame)
            {
                geo = x11_rect(self.content_rect(applied));
            }
            geo
        };
        let _ = window.configure(target);
        self.surface_dirty = true;
    }

    fn configure_notify(
        &mut self,
        _xwm: XwmId,
        window: X11Surface,
        _geometry: Rectangle<i32, Logical>,
        above: Option<u32>,
    ) {
        self.x11_menus.restacked(window.window_id(), above);
        self.surface_dirty = true;
    }

    fn property_notify(&mut self, _xwm: XwmId, window: X11Surface, property: WmWindowProperty) {
        if matches!(property, WmWindowProperty::NormalHints) {
            let managed = self.x11_windows.get(&window.window_id());
            if let Some(id) = managed.and_then(|tracked| tracked.window_id)
                && self.note_size_limits(id)
            {
                self.after_core_change();
            }
            return;
        }
        if !matches!(property, WmWindowProperty::Title | WmWindowProperty::Class) {
            return;
        }
        let xid = window.window_id();
        let Some(win_id) = self.x11_windows.get(&xid).and_then(|t| t.window_id) else {
            return;
        };
        let class = window.class();
        let app_id = if class.is_empty() { None } else { Some(class) };
        let title = Some(window.title());
        let (changed, relayout) = self.core.update_window_metadata(win_id, title, app_id);
        if relayout {
            self.push_all_toplevel_configures();
        }
        if changed || relayout {
            self.surface_dirty = true;
        }
    }

    fn fullscreen_request(&mut self, _xwm: XwmId, window: X11Surface) {
        self.x11_fullscreen_message(&window, true);
    }

    fn unfullscreen_request(&mut self, _xwm: XwmId, window: X11Surface) {
        self.x11_fullscreen_message(&window, false);
    }

    fn resize_request(
        &mut self,
        _xwm: XwmId,
        window: X11Surface,
        _button: u32,
        resize_edge: ResizeEdge,
    ) {
        self.x11_asks_for_drag(&window, DragRequest::Resize(edges_of(resize_edge)));
    }

    fn move_request(&mut self, _xwm: XwmId, window: X11Surface, _button: u32) {
        self.x11_asks_for_drag(&window, DragRequest::Move);
    }

    fn allow_selection_access(&mut self, _xwm: XwmId, _selection: SelectionTarget) -> bool {
        self.is_focused_window_x11()
    }

    fn new_selection(&mut self, _xwm: XwmId, selection: SelectionTarget, mime_types: Vec<String>) {
        self.on_x11_new_selection(selection, mime_types);
    }

    fn cleared_selection(&mut self, _xwm: XwmId, selection: SelectionTarget) {
        self.on_x11_cleared_selection(selection);
    }

    fn send_selection(
        &mut self,
        _xwm: XwmId,
        selection: SelectionTarget,
        mime_type: String,
        fd: OwnedFd,
    ) {
        self.on_x11_send_selection(selection, mime_type, fd);
    }
}
