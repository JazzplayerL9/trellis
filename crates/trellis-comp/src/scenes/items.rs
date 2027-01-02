//! The files, folders and web pages of a scene ([`SceneItem`]).
//!
//! Each is opened by an installed application, as its desktop entry says: the one the scene
//! names, or else the user's default for it. No shell reads a name. What of it the AI opens is in
//! [`super::items_for_ai`]. Without a named application, only what the AI may open too is opened ([`crate::open_document`]): plain documents, folders
//! and pages, never something that may run by itself.
//!
//! # Safe to repeat
//! A file is not opened again while a window that came for it is open, or while a program that
//! was started with it is running and has a window. A file opened from a program's own menu
//! cannot be seen from outside, so it is handed over again; most programs then show the window
//! they have.
//!
//! # Research (Rule #0; behaviour only)
//! - **KDE** Activities link files to an activity, and its session restore leaves the documents
//!   to each program. **GNOME** does the same with `GtkApplication`'s own state.
//! - **tmuxinator** has the files as part of commands, which a scene does not have.

use std::path::Path;

use trellis_proto::desktop_apps::{InstalledApp, find_app_for_file, find_app_for_page};
use trellis_proto::documents::OpenRequest;
use trellis_proto::scene::{Scene, SceneItem, SceneWorkspace};

use super::{SceneServer, Told, place_for, short};
use crate::open_document;
use crate::tags::TagMask;
use crate::wayland_headless::HeadlessWaylandServer;
use crate::wayland_headless::scene_windows::{Wanted, item_id};

impl SceneServer {
    /// Opens `item` of `scene` on `place`, unless it is open.
    pub(super) fn item(
        &mut self,
        server: &mut HeadlessWaylandServer,
        scene: &Scene,
        item: &SceneItem,
        place: &SceneWorkspace,
        tags: TagMask,
        told: &mut Told,
    ) {
        let text = item.text();
        let (name, found) = if let Some(approved) = &told.approved {
            // For the AI, which is not told what there is.
            let mut all = approved.items.iter();
            let Some(one) = all
                .find(|one| one.item == *item)
                .filter(|_| told.may.open_items)
            else {
                told.left_out = true;
                return;
            };
            let found = if one.is_unchanged() {
                Ok((one.app.clone(), one.argument.clone()))
            } else {
                Err("changed just now".to_owned())
            };
            (one.sort().to_owned(), found)
        } else {
            (called(item), self.application_for(scene, item))
        };
        let (app, argument) = match found {
            Ok(found) => found,
            Err(why) => {
                told.problems.push(format!("{name} {why}"));
                return;
            }
        };
        let state = server.state_mut();
        let here = place_for(state, place, tags, (text, 0), told.may);
        let what = Wanted {
            id: item_id(&app.id, &argument),
            names: app.window_names(),
            argv: app.argv.clone(),
        };
        if let Some(window) = state.window_with(&what, &argument) {
            if told.may.arrange {
                state.core.set_tile_share(window, here.share());
            }
            if told.may.move_windows {
                state.settle_at(window, here, &[]);
            }
            told.there.push(format!("{name} on {}", place.number));
        } else if state.scene_windows_to_come(&what.id, tags) > 0 {
            told.there.push(format!("{name} (still starting)"));
        } else {
            match self.launch(server, &app, what, here) {
                Ok(()) => told.started.push(format!("{name} on {}", place.number)),
                Err(why) => told.problems.push(format!("{name} {why}")),
            }
        }
    }

    /// The application for `item` with it in its command line, and how it is named there.
    pub(super) fn application_for(
        &self,
        scene: &Scene,
        item: &SceneItem,
    ) -> Result<(InstalledApp, String), String> {
        let cannot = |id: &str| format!("cannot be opened with {}", short(id));
        if let Some(page) = &item.page {
            let app = if let Some(id) = &item.with {
                find_app_for_page(self.starter.dirs(), id, page).ok_or_else(|| cannot(id))?
            } else {
                let app = self.handlers.for_page(page);
                app.ok_or("has no program: there is no default browser")?
            };
            return Ok((app, page.clone()));
        }
        let path = scene.path_of(item.text(), &self.home);
        let meta = std::fs::metadata(&path).map_err(|_| "is missing")?;
        if !meta.is_file() && !meta.is_dir() {
            return Err("is neither a file nor a folder".to_owned());
        }
        let argument = path.to_string_lossy().into_owned();
        let app = match &item.with {
            Some(id) => {
                find_app_for_file(self.starter.dirs(), id, &path).ok_or_else(|| cannot(id))?
            }
            None if meta.is_dir() => {
                let app = self.handlers.for_file(&["inode/directory"], &path);
                app.ok_or("has no program: there is no default file manager")?
            }
            None => self.default_for(&path)?,
        };
        Ok((app, argument))
    }

    fn default_for(&self, path: &Path) -> Result<InstalledApp, String> {
        let asked = OpenRequest {
            path: path.to_string_lossy().into_owned(),
            app: None,
            options: Vec::new(),
        };
        open_document::prepare(&self.home, &self.handlers, &asked)
            .map(|opening| opening.app)
            .map_err(|_| "needs the program it opens with (`with = ...`)".to_owned())
    }
}

/// What the user knows `item` by: a file's name, or an address.
pub(super) fn called(item: &SceneItem) -> String {
    let name = item.path.as_deref().and_then(|path| {
        let name = Path::new(path).file_name()?;
        Some(name.to_string_lossy().into_owned())
    });
    short(&match (name, &item.path) {
        (Some(name), _) => name,
        (None, Some(path)) if path == "." => "the project's folder".to_owned(),
        _ => item.text().to_owned(),
    })
}
