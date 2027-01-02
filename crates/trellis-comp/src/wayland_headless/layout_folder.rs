//! The user's own layouts: scripts in a folder of the settings (`trellis-layout-script`).
//!
//! They are read when the session starts, and again within a second when a file has changed. A
//! file with a mistake changes nothing but is told to the user. Safe mode reads none: a script
//! runs in the compositor, so it may be the reason for a crash.
//!
//! Awesome runs the user's layouts in the same way, inside the window manager (behaviour only).

use std::path::PathBuf;
use std::time::{Duration, Instant};

use tracing::{info, warn};
use trellis_layout_script::folder::{Folder, Loaded};

use super::HeadlessWaylandServer;
use crate::config_notice::{ConfigNotice, plain};

/// How often to look for changes.
const LOOK_EVERY: Duration = Duration::from_secs(1);

/// At most this many mistakes are told at once.
const TOLD: usize = 3;

/// What the compositor remembers about the folder.
#[derive(Debug, Default)]
pub(super) struct LayoutFolder {
    folder: Option<Folder>,
    looked: Option<Instant>,
    notice: ConfigNotice,
}

/// The folder in the user's settings.
#[must_use]
pub fn user_layout_folder() -> Option<PathBuf> {
    trellis_proto::xdg::trellis_path(trellis_proto::xdg::BaseDir::Config, "layouts")
}

impl HeadlessWaylandServer {
    /// Offers the layouts in `dir` besides the built-in ones, from now on. Call it before
    /// [`Self::apply_reload_checkpoint`], which puts workspaces back into them.
    pub fn enable_layout_folder(&mut self, dir: PathBuf) {
        let mut folder = Folder::new(dir);
        let now = Instant::now();
        if let Some(loaded) = folder.changed() {
            let mistakes = self.take_layouts(loaded);
            self.layout_folder.notice.at_start(mistakes, now);
        }
        self.layout_folder.folder = Some(folder);
        self.layout_folder.looked = Some(now);
    }

    /// Reads the folder again if it has changed; called by [`Self::pump_once`].
    pub(super) fn tend_layout_folder(&mut self, now: Instant) {
        let due = self
            .layout_folder
            .looked
            .is_none_or(|at| now.duration_since(at) >= LOOK_EVERY);
        if due {
            self.read_layout_folder(now);
        }
        if let Some(mistakes) = self.layout_folder.notice.take_due(now) {
            self.notify_user("A layout of yours cannot be used", &mistakes);
        }
    }

    /// Takes over what has changed in the folder, without waiting for the next look.
    pub(super) fn read_layout_folder(&mut self, now: Instant) {
        let own = &mut self.layout_folder;
        let Some(folder) = &mut own.folder else {
            return;
        };
        own.looked = Some(now);
        if let Some(loaded) = folder.changed() {
            let mistakes = self.take_layouts(loaded);
            self.layout_folder.notice.at_change(mistakes, now);
        }
    }

    /// Offers `loaded`, and returns the mistakes in the files as a text for the user.
    fn take_layouts(&mut self, loaded: Loaded) -> Option<String> {
        for (file, why) in &loaded.problems {
            warn!(file, why, "a layout script cannot be used");
        }
        info!(
            layouts = loaded.registry.len(),
            "took over the user's layouts"
        );
        self.state.take_layout_registry(loaded.registry);
        let lines: Vec<String> = loaded
            .problems
            .iter()
            .take(TOLD)
            .map(|(file, why)| plain(&format!("{file}: {why}")))
            .collect();
        (!lines.is_empty()).then(|| lines.join("\n"))
    }
}
