//! Scenes for the AI: what would start, and starting exactly that once the user has agreed. See
//! [`trellis_proto::scene_plan`].

use std::path::PathBuf;
use std::time::{Duration, Instant};

use sha2::{Digest as _, Sha256};
use trellis_proto::ai_actions::{ActionGroup, AiActionsConfig};
use trellis_proto::desktop_apps::InstalledApp;
use trellis_proto::scene::{self, Scene, SceneWorkspace};
use trellis_proto::scene_plan::{MAX_PLAN_BYTES, ScenePlan};

use super::items_for_ai::{ForAi, Print, quoted};
use super::{Approved, Apps, May, SceneServer};
use crate::wayland_headless::HeadlessWaylandServer;
use trellis_proto::programs::find_program;

/// The AI waits this long between two scenes: each can start two dozen programs.
const GAP: Duration = Duration::from_secs(30);

/// A scene with the applications that were found for it, and what the user is told about both.
struct Planned {
    scene: Scene,
    approved: Approved,
    plan: ScenePlan,
}

impl SceneServer {
    /// What starting `id` for the AI would do. Names the scenes there are if there is none
    /// called that.
    ///
    /// # Errors
    /// Why it cannot be started, in words for the AI.
    pub fn plan_for_ai(&self, allowed: &AiActionsConfig, id: &str) -> Result<ScenePlan, String> {
        let planned = self.planned(may(allowed), id)?;
        // Before the user is asked, not after.
        self.not_too_soon()?;
        Ok(planned.plan)
    }

    /// Starts what `approved` says, as far as `[ai.actions]` allows each part, if it is still
    /// exactly that.
    ///
    /// # Errors
    /// Why nothing was done, in words for the AI.
    pub fn start_for_ai(
        &mut self,
        server: &mut HeadlessWaylandServer,
        approved: &ScenePlan,
    ) -> Result<String, String> {
        let may = may(&server.state().core.config().ai.actions);
        let planned = self.planned(may, &approved.scene)?;
        if planned.plan != *approved {
            return Err(
                "The scene, one of its programs or what the AI may do changed since it was looked \
                 at, so nothing was started; try again."
                    .to_owned(),
            );
        }
        self.not_too_soon()?;
        self.by_ai = Some(Instant::now());
        self.set_up(server, &planned.scene, may, Some(planned.approved))
    }

    fn not_too_soon(&self) -> Result<(), String> {
        let now = Instant::now();
        let lately = |at| now.saturating_duration_since(at) < GAP;
        if self.by_ai.is_some_and(lately) {
            return Err("A scene was started just now. Wait half a minute.".to_owned());
        }
        Ok(())
    }

    fn planned(&self, may: May, id: &str) -> Result<Planned, String> {
        let ids = scene::list(&self.dir);
        if ids.is_empty() {
            return Err("The user has not made any scenes yet.".to_owned());
        }
        if !ids.iter().any(|known| known == id) {
            return Err(format!(
                "There is no such scene. There are: {}.",
                ids.join(", ")
            ));
        }
        // What is wrong may quote the file.
        let scene = scene::load(&self.dir, id).map_err(|_| {
            format!(
                "There is a mistake in the file of {id}. The user can run trellis-scene to see it."
            )
        })?;
        let planned = self.plan_of(may, id, scene.clone())?;
        let bytes: usize = planned.plan.places.iter().map(String::len).sum();
        if may.open_items && bytes > MAX_PLAN_BYTES {
            // Rather the programs alone than nothing.
            let may = May {
                open_items: false,
                ..may
            };
            return self.plan_of(may, id, scene);
        }
        Ok(planned)
    }

    fn plan_of(&self, may: May, id: &str, scene: Scene) -> Result<Planned, String> {
        let wanted = scene.workspaces.iter().flat_map(|place| &place.apps);
        let apps: Apps = wanted
            .filter_map(|id| Some((id.clone(), self.starter.find(id)?)))
            .collect();
        // Settings are for the user to change.
        let mut leaves_out = scene.while_on.is_some();
        let mut folders = Vec::new();
        let mut items: Vec<ForAi> = Vec::new();
        let mut places = Vec::new();
        for place in &scene.workspaces {
            let mut there: Vec<String> = place.apps.iter().map(|id| called(id, &apps)).collect();
            for item in &place.open {
                let found = self.for_ai(&scene, item).filter(|_| may.open_items);
                let Some((found, line)) =
                    found.and_then(|one| one.on_card().map(|line| (one, line)))
                else {
                    leaves_out = true;
                    continue;
                };
                items.push(found);
                there.push(line);
            }
            for folder in self.trusted_terminals(&scene, place, &mut leaves_out) {
                let Some(name) = folder.to_str().and_then(quoted) else {
                    leaves_out = true;
                    continue;
                };
                there.push(format!("a terminal in {name}"));
                folders.push(folder);
            }
            let there = match there.as_slice() {
                [] => "only its layout".to_owned(),
                _ => there.join(", "),
            };
            places.push(format!("{}: {there}", place.number));
        }
        let plan = ScenePlan {
            scene: id.to_owned(),
            places,
            leaves_out,
            opens: !items.is_empty(),
            pinned: items.iter().any(ForAi::is_pinned),
            stamp: stamp(may, id, &scene, &apps, (&folders, &items))?,
        };
        let approved = Approved {
            apps,
            folders,
            items,
        };
        Ok(Planned {
            scene,
            approved,
            plan,
        })
    }

    /// Where links lead to for the folders of the terminals of `place` that the AI may open.
    fn trusted_terminals(
        &self,
        scene: &Scene,
        place: &SceneWorkspace,
        leaves_out: &mut bool,
    ) -> Vec<PathBuf> {
        let mut folders = Vec::new();
        for text in &place.terminals {
            let folder = scene.path_of(text, &self.home);
            match folder.canonicalize() {
                Ok(real) if self.is_trusted(&real) => folders.push(real),
                _ => *leaves_out = true,
            }
        }
        folders
    }
}

/// The application `id` on the card: by its name too if that can be shown exactly.
fn called(id: &str, apps: &Apps) -> String {
    let app = apps.get(id);
    app.map_or_else(|| format!("{id} (not installed)"), named)
}

/// `app` on the card.
pub(super) fn named(app: &InstalledApp) -> String {
    let id = &app.id;
    let plain = !app.name.is_empty() && app.name.bytes().all(|b| matches!(b, b' '..=b'~'));
    if plain {
        format!("{} ({id})", app.name)
    } else {
        id.clone()
    }
}

/// What starting an application runs: its command line, which file the program is, whether it needs a
/// terminal, and how its windows are known.
pub(super) type Runs<'a> = (
    &'a str,
    &'a str,
    &'a [String],
    Option<PathBuf>,
    bool,
    &'a Option<String>,
);

pub(super) fn runs(app: &InstalledApp) -> Runs<'_> {
    let path = std::env::var_os("PATH");
    let program = app.argv.first();
    let program = program.and_then(|program| find_program(program, path.as_deref()));
    (
        &app.id,
        &app.name,
        &app.argv,
        program,
        app.terminal,
        &app.window_class,
    )
}

/// How far a scene may go for the AI.
fn may(allowed: &AiActionsConfig) -> May {
    May {
        move_windows: allowed.allows(ActionGroup::Move),
        switch_view: allowed.allows(ActionGroup::Tags),
        arrange: allowed.allows(ActionGroup::Arrange),
        open_items: allowed.allows(ActionGroup::Open),
        any_folder: false,
    }
}

/// Changes with anything about the scene, with what its applications and folders are, which file
/// each program is, with the files and pages it opens, and how far the AI may go.
fn stamp(
    may: May,
    id: &str,
    scene: &Scene,
    apps: &Apps,
    (folders, items): (&[PathBuf], &[ForAi]),
) -> Result<String, String> {
    let apps: Vec<_> = apps.iter().map(|(id, app)| (id, runs(app))).collect();
    let items: Vec<Print<'_>> = items.iter().map(ForAi::print).collect();
    let may = (
        may.move_windows,
        may.switch_view,
        may.arrange,
        may.open_items,
    );
    let all = serde_json::to_vec(&(may, id, scene, apps, folders, items))
        .map_err(|_| "What is in the scene cannot be compared.".to_owned())?;
    Ok(format!("{:x}", Sha256::digest(&all)))
}
