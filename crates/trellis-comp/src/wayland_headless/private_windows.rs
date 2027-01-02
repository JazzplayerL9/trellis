//! Which windows a picture of the screen leaves black ([`trellis_proto::private_windows`]).
//!
//! It holds for every picture alike: the AI's, screen sharing and the user's own screenshots. One
//! rule for the whole compositor cannot be got around by taking the picture another way.

use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};

use smithay::reexports::wayland_server::Resource as _;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::wayland::compositor::with_states;
use smithay::wayland::shell::wlr_layer::LayerSurface;
use trellis_proto::conjure::PRIVATE_WIDGET_NAMESPACE;
use trellis_proto::private_windows;
use trellis_proto::state::Rect;

use super::HeadlessWaylandState;
use super::layer_shell::has_namespace;
use super::scene::{SceneNode, SceneSurface};

/// Marks a surface of Trellis's own widget program.
struct OwnWidget;

/// Whether `surface` is a widget that no picture shows. A program can only give itself the name;
/// see [`is_left_out`].
pub(super) fn is_private_widget(surface: &LayerSurface) -> bool {
    has_namespace(surface, PRIVATE_WIDGET_NAMESPACE)
}

/// Whether pictures leave no trace of the widget `surface`. Only Trellis's own: otherwise any
/// program could show something that no screenshot has, and nobody would know.
pub(super) fn is_left_out(surface: &LayerSurface) -> bool {
    is_private_widget(surface)
        && with_states(surface.wl_surface(), |states| {
            states.data_map.get::<OwnWidget>().is_some()
        })
}

/// Trellis's widget program: which file it was when the compositor started, and where it is.
pub(super) type WidgetProgram = (Option<FileId>, Option<PathBuf>);

/// Which file, whatever it is called: its device and number.
pub(super) type FileId = (u64, u64);

fn file_id(path: &Path) -> Option<FileId> {
    let file = std::fs::metadata(path).ok()?;
    Some((file.dev(), file.ino()))
}

/// The one next to this compositor.
pub(super) fn widget_program() -> WidgetProgram {
    let own = std::env::current_exe().ok();
    let path = own.map(|own| own.with_file_name("trellis-shell"));
    (path.as_deref().and_then(file_id), path)
}

impl HeadlessWaylandState {
    /// Notes whether `surface`, a new one, is a private widget of Trellis's own program: the
    /// `trellis-shell` next to this one, as it is now or was when this one started. An update
    /// puts another file there while the old program goes on.
    pub(super) fn record_private_widget(&self, surface: &LayerSurface) {
        if !is_private_widget(surface) {
            return;
        }
        let client = surface.wl_surface().client();
        let theirs = client
            .and_then(|client| client.get_credentials(&self.display_handle).ok())
            .and_then(|credentials| file_id(format!("/proc/{}/exe", credentials.pid).as_ref()));
        let (at_start, path) = &self.widget_program;
        let now = path.as_deref().and_then(file_id);
        if theirs.is_some() && (theirs == *at_start || theirs == now) {
            with_states(surface.wl_surface(), |states| {
                states.data_map.insert_if_missing_threadsafe(|| OwnWidget);
            });
        }
    }

    /// Takes `program` for Trellis's own widget program instead (tests).
    pub fn set_widget_program(&mut self, program: impl Into<PathBuf>) {
        self.widget_program = (None, Some(program.into()));
    }

    /// Whether windows of the program `app_id` are private.
    pub(super) fn is_private(&self, app_id: &str) -> bool {
        private_windows::is_private(app_id, &self.core.config().privacy.private_windows)
    }

    /// Whether the window `id` is private.
    pub(super) fn is_private_window(&self, id: u64) -> bool {
        self.core
            .window_summary(id)
            .is_some_and(|window| self.is_private(&window.app_id))
    }

    /// Whether `surface` belongs to a program with a private window: its menus and lists are
    /// windows of their own.
    pub(super) fn is_of_private_program(&self, surface: &WlSurface) -> bool {
        let client = surface.client();
        client.is_some()
            && self
                .toplevels
                .values()
                .filter(|window| window.surface.wl_surface().client() == client)
                .any(|window| self.is_private_window(window.window_id))
    }

    /// Whether an X11 program with a private window runs. X11 menus do not say reliably whose
    /// they are, so while one does they all count as its own.
    pub(super) fn has_private_x11_window(&self) -> bool {
        self.x11_windows
            .values()
            .filter_map(|window| window.window_id)
            .any(|id| self.is_private_window(id))
    }

    /// Whether a tab above `window` has the title of a private window.
    pub(super) fn has_private_tab(&self, window: u64) -> bool {
        self.core
            .tabs_of(window)
            .is_some_and(|(tabs, _)| tabs.iter().any(|id| self.is_private_window(*id)))
    }
}

/// Puts black where the surfaces of `node` are.
pub(super) fn black_out(node: &mut SceneNode<'_>) {
    let covered = node.surfaces.iter().map(|surface| surface.dst);
    let covered = covered.reduce(around);
    node.backing = node.backing.or(covered);
    node.surfaces = Vec::<SceneSurface<'_>>::new();
}

/// The smallest rectangle around both.
fn around(a: Rect, b: Rect) -> Rect {
    let end = |at: i32, length: u32| i64::from(at) + i64::from(length);
    let length = |from: i32, to: i64| u32::try_from(to - i64::from(from)).unwrap_or(u32::MAX);
    let (x, y) = (a.x.min(b.x), a.y.min(b.y));
    Rect {
        x,
        y,
        width: length(x, end(a.x, a.width).max(end(b.x, b.width))),
        height: length(y, end(a.y, a.height).max(end(b.y, b.height))),
    }
}
