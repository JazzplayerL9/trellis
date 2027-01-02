//! Saving what is open as a scene because the AI asked for it.
//!
//! The AI says only what to call it. What would be written is made and kept here, the user sees all
//! of it on a card ([`SavePlan`]), and after a yes exactly that is written, whatever is open by then.
//! Starting it later has a card of its own ([`super::for_ai`]).

use sha2::{Digest as _, Sha256};
use trellis_proto::desktop_apps::InstalledApp;
use trellis_proto::scene::Scene;
use trellis_proto::scene_plan::{SavePlan, ScenePlan};

use super::for_ai::named;
use super::items_for_ai::quoted;
use super::{Made, SceneServer, save};
use crate::wayland_headless::HeadlessWaylandServer;

impl SceneServer {
    /// What a scene called `name` of what is open now would be. Writes nothing.
    ///
    /// # Errors
    /// Why there can be none, in words for the AI.
    pub fn plan_save(
        &mut self,
        server: &HeadlessWaylandServer,
        name: &str,
    ) -> Result<SavePlan, String> {
        self.to_save = None;
        let Made {
            id,
            scene,
            problems,
            apps,
        } = self.scene_of_open(server, name, self.project_of(name).as_deref())?;
        // Also one that is broken, or a link to nowhere.
        let replaces = self
            .dir
            .join(format!("{id}.toml"))
            .symlink_metadata()
            .is_ok();
        let text = serde_json::to_vec(&(&id, replaces, &scene))
            .map_err(|_| "What is open cannot be written down.".to_owned())?;
        let mut lines = places(&scene, &apps);
        // It is the user's, and stays as it was in the scene that is replaced.
        if scene.project.is_some() {
            lines.push("Its project stays; files without a folder are in there.".to_owned());
        }
        if scene.while_on.is_some() {
            lines.push("Its settings while it is on stay.".to_owned());
        }
        let plan = SavePlan {
            name: name.to_owned(),
            plan: ScenePlan {
                places: lines,
                leaves_out: !problems.is_empty(),
                opens: scene.workspaces.iter().any(|place| !place.open.is_empty()),
                pinned: false,
                stamp: format!("{:x}", Sha256::digest(&text)),
                scene: id,
            },
            replaces,
        };
        self.to_save = Some((plan.clone(), scene));
        Ok(plan)
    }

    /// Writes the scene that the user has `approved`.
    ///
    /// # Errors
    /// Why nothing was written, in words for the user.
    pub fn save_for_ai(
        &mut self,
        server: &HeadlessWaylandServer,
        approved: &SavePlan,
    ) -> Result<String, String> {
        if server.state().is_session_locked() {
            return Err("The screen is locked.".to_owned());
        }
        let (_, scene) = self
            .to_save
            .take()
            .filter(|(shown, _)| shown == approved)
            .ok_or("Something else was asked since, so nothing was saved; try again.")?;
        let id = &approved.plan.scene;
        save::write(&self.dir, id, &scene, approved.replaces)?;
        Ok(format!("Saved as {id}."))
    }
}

/// `text` in quotation marks, or a mark that no card shows, so that nothing is saved.
fn shown(text: &str) -> String {
    quoted(text).unwrap_or_else(|| "\u{fffd}".to_owned())
}

/// Everything in `scene` that starting it does, one line for each workspace.
fn places(scene: &Scene, apps: &[InstalledApp]) -> Vec<String> {
    let app = |id: &String| {
        let app = apps.iter().find(|app| &app.id == id);
        app.map_or_else(|| id.clone(), named)
    };
    let places = scene.workspaces.iter().map(|place| {
        let mut there: Vec<String> = place.apps.iter().map(app).collect();
        for item in &place.open {
            let text = shown(item.text());
            let with = item.with.as_ref().map(app);
            let with = with.map(|with| format!(" in {with}")).unwrap_or_default();
            there.push(format!("{text}{with}"));
        }
        let mut folders: Vec<(&String, usize)> = Vec::new();
        for folder in &place.terminals {
            match folders.iter_mut().find(|(known, _)| *known == folder) {
                Some((_, count)) => *count = count.saturating_add(1),
                None => folders.push((folder, 1)),
            }
        }
        for (folder, count) in folders {
            let folder = shown(folder);
            there.push(match count {
                1 => format!("a terminal in {folder}"),
                _ => format!("{count} terminals in {folder}"),
            });
        }
        format!("{}: {}", place.number, there.join(", "))
    });
    places.collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_card_lists_every_program_file_and_terminal() -> Result<(), Box<dyn std::error::Error>> {
        let scene = Scene::parse(
            "name = \"A\"\n[[workspace]]\nnumber = 1\napps = [\"editor\"]\n\
             terminals = [\"~\", \"~/a\", \"~\"]\n\
             [[workspace]]\nnumber = 3\nopen = [{ path = \"~/b.pdf\", with = \"viewer\" }, \
             { page = \"https://a.org/\" }]\n\
             [[workspace]]\nnumber = 4\nopen = [{ path = \"~/say \\\"hi\\\".txt\" }]\n",
        )?;
        let lines = places(&scene, &[]);
        let wanted = [
            "1: editor, 2 terminals in \"~\", a terminal in \"~/a\"",
            "3: \"~/b.pdf\" in viewer, \"https://a.org/\"",
        ];
        assert_eq!(lines.get(..2), Some(&wanted.map(str::to_owned)[..]));
        let last = lines.get(2).ok_or("no line")?;
        assert!(!last.is_ascii(), "no card shows it: {last}");
        Ok(())
    }
}
