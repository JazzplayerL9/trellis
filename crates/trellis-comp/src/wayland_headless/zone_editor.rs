//! The compositor's side of the editor for zones (`trellis-shell --zones`, `Super+Shift+Z` and
//! "Edit zones" in the bar's list of layouts).
//!
//! It is told the layout and the output with the keyboard, and writes the file by itself. Then it
//! asks for the layout like the bar does ([`super::bar_request`]). Like the list of shortcuts
//! ([`super::key_sheet`]) it is ended by its own shortcut, by any other one, which then runs, when
//! the workspace changes by a gesture, and for the lock screen, a dark screen and the power menu.
//! What was not saved is lost then.

use tracing::{info, warn};
use trellis_proto::layout_request::ZONE_EDITOR_NAMESPACE;

use super::overlay_child::OverlayChild;
use super::{CapturedShmBuffer, HeadlessWaylandServer};

impl HeadlessWaylandServer {
    /// Whether the editor for zones is open or opening.
    #[must_use]
    pub const fn zone_editor_open(&self) -> bool {
        self.zone_editor.is_some()
    }

    /// What the editor for zones last drew; `None` while it is not on screen.
    #[must_use]
    pub fn zone_editor_buffer(&self) -> Option<&CapturedShmBuffer> {
        self.overlay_buffer(ZONE_EDITOR_NAMESPACE)
    }

    /// Opens the editor for the workspace with the keyboard, or closes it.
    pub(super) fn toggle_zone_editor(&mut self) {
        // It may have closed itself a moment ago.
        self.reap_zone_editor();
        if self.zone_editor_open() {
            self.close_zone_editor();
            return;
        }
        if self.overlays_must_not_show() {
            return;
        }
        let Some(output) = self.state.core.focused_output_name() else {
            return;
        };
        let layout = self.state.core.primary_output_view().1;
        let started = self
            .overlay_command(self.overlay_program())
            .args(["--zones", layout.as_str(), output])
            .spawn();
        match started {
            Ok(child) => {
                info!(pid = child.id(), %layout, "opened the editor for zones");
                self.zone_editor = Some(OverlayChild::new(child));
            }
            Err(err) => warn!(error = %err, "could not open the editor for zones"),
        }
    }

    fn reap_zone_editor(&mut self) {
        self.zone_editor.take_if(OverlayChild::has_ended);
    }

    /// Ends the editor, if there is one.
    pub(super) fn close_zone_editor(&mut self) {
        if let Some(editor) = self.zone_editor.take() {
            self.spawned_children.push(editor.end());
        }
    }

    /// Closes the editor when it may not stay; called once per pump.
    pub(super) fn sync_zone_editor(&mut self) {
        self.reap_zone_editor();
        let on_screen = self.zone_editor_buffer().is_some();
        let Some(editor) = &mut self.zone_editor else {
            return;
        };
        let missing = editor.is_missing(on_screen);
        if missing {
            warn!("ending an editor for zones that does not appear");
        }
        if missing || self.overlays_must_not_show() {
            self.close_zone_editor();
        }
    }
}
