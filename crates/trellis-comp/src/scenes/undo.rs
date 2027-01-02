//! Taking the last start of a scene back.

use std::path::PathBuf;

use tracing::warn;
use trellis_proto::current_project;

use super::{SceneServer, short, while_on::Settings};
use crate::wayland_headless::HeadlessWaylandServer;
use crate::workspace::Arrangement;

/// A start, and how everything was before and after it.
#[derive(Debug)]
pub(super) struct Undo {
    /// The name of the scene.
    pub name: String,
    /// Its number among the starts.
    pub start: u64,
    pub windows: Box<[Arrangement; 2]>,
    /// `None` for a start by the AI, which changes nothing of this.
    pub chosen: Option<[Chosen; 2]>,
}

/// What the user chooses with a start, besides windows.
#[derive(Debug)]
pub(super) struct Chosen {
    settings: Settings,
    project: Option<PathBuf>,
}

impl SceneServer {
    /// The settings and the project as they are now.
    pub(super) fn chosen(&self, server: &HeadlessWaylandServer) -> Chosen {
        Chosen {
            settings: self.settings(server.state()),
            project: server.socket_path().parent().and_then(current_project::get),
        }
    }

    /// Takes the last start back: windows that were open, layouts, the workspace shown, and, if the
    /// user started it, the settings and the current project. What it opened stays open, and what
    /// was changed since stays as it is.
    ///
    /// # Errors
    /// In words for the user if there is nothing to take back.
    pub(super) fn undo(&mut self, server: &mut HeadlessWaylandServer) -> Result<String, String> {
        if server.state().is_session_locked() {
            return Err("The screen is locked.".to_owned());
        }
        let undo = self.undo.take().ok_or("No start of a scene to undo.")?;
        // Nothing of it should start now.
        self.later.retain(|one| one.start != undo.start);
        if let Some([before, after]) = undo.chosen {
            self.undo_settings(server, before.settings, &after.settings);
            if let Some(runtime) = server.socket_path().parent()
                && before.project != after.project
                && current_project::get(runtime) == after.project
                && let Err(err) = current_project::set(runtime, before.project.as_deref())
            {
                warn!(error = %err, "the project from before the scene could not be noted");
            }
        }
        let [before, after] = *undo.windows;
        let state = server.state_mut();
        state.set_scene_to_undo(None);
        state.core.undo_arrangement(&before, &after);
        state.after_core_change();
        Ok(format!(
            "The start of {} is undone. The windows it opened stay open.",
            short(&undo.name)
        ))
    }
}
