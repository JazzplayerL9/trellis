//! Starting a scene ([`trellis_proto::scene`]): `trellis-scene start NAME`, and saving one
//! (`scenes/save.rs`).
//!
//! [`SceneServer::tick`], called once per frame, looks for a request, reads the scene's file,
//! starts what is missing and answers in words for the user. Each program is started like one
//! from the launcher, without a shell, in a systemd scope of its own; where its windows go is
//! noted at the same moment ([`crate::wayland_headless::scene_windows`]).
//!
//! # Safe to repeat
//! Nothing is closed and nothing is opened twice: a program that has a window already is moved to
//! its workspace (one window; the others stay), one that is still starting is waited for, and
//! terminals are opened only until the workspace has as many as the scene wants. A program that the
//! scene has on two workspaces gets a window on each.
//!
//! # What it may do
//! No more than the launcher: the file has ids of installed applications and folders, no
//! commands. It does nothing while the session is locked.
//!
//! # The request
//! Two files in `$XDG_RUNTIME_DIR/trellis`, as for `trellis-awake`: the command writes
//! [`REQUEST_FILE`] with a number of its own and waits for that number in [`ANSWER_FILE`].

mod add;
mod ask_name;
mod for_ai;
mod items;
mod items_for_ai;
mod memory;
mod save;
mod save_for_ai;
mod while_on;

pub(crate) use while_on::forget as forget_settings;

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tracing::{info, warn};
use trellis_proto::clean_text::clean_line;
use trellis_proto::current_project;
use trellis_proto::desktop_apps::{InstalledApp, application_dirs, find_app_for_file, list_apps};
use trellis_proto::runtime_paths::{verify_private_dir, write_private_atomic};
use trellis_proto::scene::{self, Scene, SceneTab, SceneWorkspace, TERMINAL};
use trellis_proto::scene_plan::SavePlan;
use trellis_proto::trusted_folders::TRUSTED_FOLDERS;

use crate::app_start::{AppStarter, NotStarted};
use crate::open_document::handler::Handlers;
use crate::stay_awake::{read_capped, take_capped};
use crate::tags::TagMask;
use crate::wayland_headless::scene_windows::{
    SCENE_SCOPE_PREFIX, ScenePlace, SceneSlot, Started, Wanted,
};
use crate::wayland_headless::{HeadlessWaylandServer, HeadlessWaylandState};
use crate::workspace::Arrangement;

/// Installed applications by their ids.
type Apps = BTreeMap<String, InstalledApp>;

/// What a scene starts for the AI: as it was when it was compared with what the user saw.
#[derive(Debug)]
struct Approved {
    apps: Apps,
    /// Where links led to for the folders of its terminals.
    folders: Vec<PathBuf>,
    /// Its files, folders and pages that the AI may open.
    items: Vec<items_for_ai::ForAi>,
}

/// Name of the request file in `$XDG_RUNTIME_DIR/trellis`.
pub const REQUEST_FILE: &str = "scene.request";
/// Name of the answer file in `$XDG_RUNTIME_DIR/trellis`.
pub const ANSWER_FILE: &str = "scene.answer";
const MAX_REQUEST_BYTES: u64 = 8 * 1024;
const DID_NOT_WORK: &str = "Did not work";
const MAX_NAME_CHARS: usize = 60;
/// A request that waited longer is not carried out.
const REQUEST_GOOD_FOR: Duration = Duration::from_secs(10);
const MAX_ANSWER_BYTES: u64 = 16 * 1024;

/// What `trellis-scene` asks for.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    number: u64,
    /// Start this one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    start: Option<String>,
    /// Save what is open.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    save: Option<Save>,
    /// End the one that is on.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    end: bool,
    /// Undo the last start.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    undo: bool,
}

/// What to save as a scene.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Save {
    name: String,
    /// Over one with that name.
    replace: bool,
    /// The folder of the project it is for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    project: Option<PathBuf>,
}

/// What the compositor says to it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Answer {
    number: u64,
    ok: bool,
    text: String,
}

/// Starts scenes for one compositor.
#[derive(Debug)]
pub struct SceneServer {
    /// Where the scene files are.
    dir: PathBuf,
    /// The user's default applications.
    handlers: Handlers,
    starter: AppStarter,
    home: PathBuf,
    /// When the AI started one last.
    by_ai: Option<Instant>,
    /// Further windows of programs whose first is still to come.
    later: Vec<Later>,
    /// What the user was last asked about saving for the AI.
    to_save: Option<(SavePlan, Scene)>,
    /// The scene whose settings are in effect.
    on: Option<while_on::On>,
    /// What was on before a reload was looked for.
    looked: bool,
    /// The start that can be undone: its scene, and the windows before and after it.
    undo: Option<(String, Box<[Arrangement; 2]>)>,
}

/// A scene made of what is open.
struct Made {
    id: String,
    scene: Scene,
    /// What could not be saved, in words.
    problems: Vec<String>,
    apps: Vec<InstalledApp>,
}

/// An application that is started again when its first window is there. Two at the same moment would
/// both find that nobody is at work yet, or one's window would be taken for the other's.
#[derive(Debug)]
struct Later {
    app: InstalledApp,
    what: Wanted,
    place: ScenePlace,
    since: Instant,
    /// For the AI, which starts nothing during a privacy blackout.
    by_ai: bool,
}

/// It is started after this time in any case.
const WAIT_FOR_FIRST: Duration = Duration::from_secs(30);

impl SceneServer {
    /// The real session, or `None` without a home or configuration folder.
    #[must_use]
    pub fn live() -> Option<Self> {
        let config = crate::runtime_config::default_user_config_path()?;
        let home =
            Some(PathBuf::from(std::env::var_os("HOME")?)).filter(|home| home.is_absolute())?;
        Some(Self {
            dir: scene::scenes_dir(config.parent()?),
            handlers: Handlers::live(application_dirs()),
            starter: AppStarter::live(),
            home,
            by_ai: None,
            later: Vec::new(),
            to_save: None,
            on: None,
            looked: false,
            undo: None,
        })
    }

    /// Scenes from `dir` with applications from `app_dirs`, started without systemd (tests).
    #[must_use]
    pub fn isolated(dir: PathBuf, app_dirs: Vec<PathBuf>, home: PathBuf) -> Self {
        Self {
            dir,
            handlers: Handlers::new(&[], app_dirs.clone()),
            starter: AppStarter::isolated(app_dirs),
            home,
            by_ai: None,
            later: Vec::new(),
            to_save: None,
            on: None,
            looked: false,
            undo: None,
        }
    }

    /// Carries out a waiting request. Call it once per frame.
    pub fn tick(&mut self, server: &mut HeadlessWaylandServer) {
        self.starter.reap();
        self.start_later(server);
        self.take_up(server);
        if let Some(id) = server.take_scene_asked() {
            self.start_by_shortcut(server, &id);
        }
        let Some(runtime) = server.socket_path().parent().map(Path::to_path_buf) else {
            return;
        };
        let Some(request) = take_request(&runtime) else {
            return;
        };
        let done = match (&request.start, &request.save, (request.end, request.undo)) {
            (Some(id), None, (false, false)) => self.start(server, id, May::ALL),
            (None, Some(save), (false, false)) => self.save(server, save),
            (None, None, (true, false)) => self.end(server),
            (None, None, (false, true)) => self.undo(server),
            _ => return,
        };
        let (ok, text) = match done {
            Ok(text) => (true, text),
            Err(text) => (false, text),
        };
        info!(ok, "a scene was asked for");
        let answer = Answer {
            number: request.number,
            ok,
            text,
        };
        let written = serde_json::to_vec(&answer)
            .map_err(io::Error::other)
            .and_then(|json| write_private_atomic(&file(&runtime, ANSWER_FILE), &json));
        if let Err(err) = written {
            warn!(error = %err, "the answer about a scene could not be written");
        }
    }

    /// Nobody reads an answer here: only what went wrong is shown.
    fn start_by_shortcut(&mut self, server: &mut HeadlessWaylandServer, id: &str) {
        let problem = match self.start(server, id, May::ALL) {
            Ok(told) => told
                .lines()
                .find(|line| line.starts_with(DID_NOT_WORK))
                .map(str::to_owned),
            Err(why) => Some(why),
        };
        info!(
            ok = problem.is_none(),
            "a scene was started by its shortcut"
        );
        if let Some(problem) = problem {
            server.notify_plain(&format!("Scene {id}"), &problem);
        }
    }

    /// Starts the scene `id` for the user, as far as it `may`, and says what was done. Its
    /// project is the current one then ([`current_project`]).
    ///
    /// # Errors
    /// Why nothing was done, in words for the user.
    pub fn start(
        &mut self,
        server: &mut HeadlessWaylandServer,
        id: &str,
        may: May,
    ) -> Result<String, String> {
        let scene = scene::load(&self.dir, id).map_err(|err| err.to_string())?;
        let mut told = self.set_up(server, &scene, may, None)?;
        told.push_str(&self.begin(server, &scene.name, scene.while_on));
        let project = scene
            .project
            .as_deref()
            .map(|project| scene::folder_path(project, &self.home));
        if let Some(runtime) = server.socket_path().parent()
            && let Err(err) = current_project::set(runtime, project.as_deref())
        {
            warn!(error = %err, "the project of the scene could not be noted");
        }
        Ok(told)
    }

    /// Saves what is open as a scene, and says what is in it.
    ///
    /// # Errors
    /// Why there is no such scene now, in words for the user.
    fn save(&self, server: &HeadlessWaylandServer, asked: &Save) -> Result<String, String> {
        // One that is replaced stays with its project.
        let project = asked.project.clone().or_else(|| {
            let id = save::id_for(&asked.name).filter(|_| asked.replace)?;
            let old = scene::load(&self.dir, &id).ok()?.project?;
            scene::folder_path(&old, &self.home).canonicalize().ok()
        });
        let Made {
            id,
            scene,
            problems,
            apps,
        } = self.scene_of_open(server, &asked.name, project.as_deref())?;
        save::write(&self.dir, &id, &scene, asked.replace)?;
        let mut text = format!("Saved as {id}");
        for place in &scene.workspaces {
            let name = |id: &String| {
                let app = apps.iter().find(|app| &app.id == id);
                app.map_or_else(|| short(id), |app| short(&app.name))
            };
            let mut there: Vec<String> = place.apps.iter().map(name).collect();
            there.extend(place.open.iter().map(items::called));
            match place.terminals.len() {
                0 => {}
                1 => there.push("a terminal".to_owned()),
                many => there.push(format!("{many} terminals")),
            }
            let line = format!("\n  {}: {}", place.number, there.join(", "));
            text.push_str(&line);
        }
        if !problems.is_empty() {
            text.extend(["\nLeft out: ", &problems.join(", ")]);
        }
        if asked.project.is_some() {
            text.push_str(
                "\nFiles that you opened from a program's own menu cannot be seen. Add them with: \
                 trellis-scene add ",
            );
            text.push_str(&id);
            text.push_str(" FILE");
        }
        Ok(text)
    }

    /// A scene called `name` of what is open now.
    fn scene_of_open(
        &self,
        server: &HeadlessWaylandServer,
        name: &str,
        project: Option<&Path>,
    ) -> Result<Made, String> {
        if server.state().is_session_locked() {
            return Err("The screen is locked.".to_owned());
        }
        let id = save::id_for(name)
            .ok_or("The name needs a letter from a to z or a digit, for its file.")?;
        // As the names of open files are.
        let home = self
            .home
            .canonicalize()
            .unwrap_or_else(|_| self.home.clone());
        if let Some(project) = project {
            if !project.is_absolute() || !project.is_dir() {
                return Err("There is no such project folder.".to_owned());
            }
            if home.starts_with(project) {
                return Err("The project needs a folder of its own.".to_owned());
            }
        }
        let core = &server.state().core;
        let (output, shown) = core.output_view(None).ok_or("There is no screen.")?;
        let show = (1..=9).find(|&number| TagMask::from_tag(number) == Some(shown));
        let apps = list_apps(self.starter.dirs());
        let open = open_windows(server);
        let memory_of = |tags, layout| core.layout_memory(&output, tags, layout);
        let making = save::Making {
            apps: &apps,
            home: &home,
            project,
            can_open: &|id, path| find_app_for_file(self.starter.dirs(), id, path).is_some(),
        };
        let now = save::Now {
            arrangement_of: &|tags| core.tag_arrangement(&output, tags),
            memory_of: &memory_of,
        };
        let (mut scene, problems) = save::scene_of(name, &open, show, &now, &making);
        if scene.workspaces.is_empty() {
            return Err("Nothing is open that a scene could start.".to_owned());
        }
        // The user wrote those, and nothing that is open tells them.
        scene.while_on = scene::load(&self.dir, &id)
            .ok()
            .and_then(|old| old.while_on);
        Ok(Made {
            id,
            scene,
            problems,
            apps,
        })
    }

    fn set_up(
        &mut self,
        server: &mut HeadlessWaylandServer,
        scene: &Scene,
        may: May,
        approved: Option<Approved>,
    ) -> Result<String, String> {
        if server.state().is_session_locked() {
            return Err("The screen is locked.".to_owned());
        }
        if server.spawns_frozen() {
            return Err("Trellis is reloading; try again in a few seconds.".to_owned());
        }
        let (output, _) = server
            .state()
            .core
            .output_view(None)
            .ok_or("There is no screen.")?;
        let mut told = Told {
            may,
            approved,
            ..Told::default()
        };
        let before = server.state().core.arrangement();
        for place in &scene.workspaces {
            let Some(tags) = TagMask::from_tag(place.number) else {
                continue;
            };
            if let Some(layout) = place.layout.filter(|_| may.arrange)
                && !server.state_mut().core.set_layout_of(&output, tags, layout)
            {
                told.problems.push(format!("there is no layout {layout}"));
            }
            if may.arrange && (place.master_size.is_some() || place.masters.is_some()) {
                server.state_mut().core.arrange_tags(
                    &output,
                    tags,
                    place.master_size,
                    place.masters,
                );
            }
            if may.arrange {
                let core = &mut server.state_mut().core;
                core.expect_scene(&output, tags, memory::to_layout(place));
            }
            for app in &place.apps {
                self.app(server, app, scene, (place, tags), &mut told);
            }
            for item in &place.open {
                self.item(server, scene, item, place, tags, &mut told);
            }
            self.terminals(server, scene, place, tags, &mut told);
        }
        if let Some(tags) = scene
            .show
            .filter(|_| may.switch_view)
            .and_then(TagMask::from_tag)
        {
            server.state_mut().core.view_tags_on(&output, tags);
        }
        server.state_mut().after_core_change();
        let both = [before, server.state().core.arrangement()];
        self.undo = Some((scene.name.clone(), Box::new(both)));
        server
            .state_mut()
            .set_scene_to_undo(Some(short(&scene.name)));
        if let Err(err) = server.flush_clients() {
            warn!(error = %err, "flushing clients after a scene started failed");
        }
        Ok(told.in_words(scene))
    }

    /// Takes the last start back: windows that were open, layouts, the workspace shown, and the
    /// scene's settings. What it opened stays open.
    ///
    /// # Errors
    /// In words for the user if there is nothing to take back.
    fn undo(&mut self, server: &mut HeadlessWaylandServer) -> Result<String, String> {
        if server.state().is_session_locked() {
            return Err("The screen is locked.".to_owned());
        }
        let (name, both) = self.undo.take().ok_or("No start of a scene to undo.")?;
        let [before, after] = *both;
        // Nothing of it should start now.
        self.later.clear();
        if self.on.as_ref().is_some_and(|on| on.name == name) {
            let _ = self.end(server);
        }
        let state = server.state_mut();
        state.set_scene_to_undo(None);
        state.core.undo_arrangement(&before, &after);
        state.after_core_change();
        Ok(format!(
            "The start of {} is undone. The windows it opened stay open.",
            short(&name)
        ))
    }

    fn app(
        &mut self,
        server: &mut HeadlessWaylandServer,
        id: &str,
        scene: &Scene,
        (place, tags): (&SceneWorkspace, TagMask),
        told: &mut Told,
    ) {
        let app = match &told.approved {
            Some(approved) => approved.apps.get(id).cloned(),
            None => self.starter.find(id),
        };
        let Some(app) = app else {
            told.problems
                .push(format!("{} is not installed", short(id)));
            return;
        };
        let state = server.state_mut();
        let here = place_for(state, place, tags, (id, 0), told.may);
        let what = Wanted {
            id: id.to_owned(),
            names: app.window_names(),
            argv: app.argv.clone(),
        };
        let name = short(&app.name);
        // Windows that another workspace of the scene has, or that are where it wants them.
        let mut taken = told.taken.clone();
        let others = scene.workspaces.iter().filter(|other| {
            other.number != place.number && other.apps.iter().any(|other| other == id)
        });
        let others = others.filter_map(|other| TagMask::from_tag(other.number));
        taken.extend(others.filter_map(|there| state.scene_window_only_on(&what, there, tags)));
        let waits = |one: &Later| one.what.id == id && one.place.tags == tags;
        if let Some(window) = state.window_for_scene(&what, tags, &taken) {
            told.taken.push(window);
            if told.may.arrange {
                state.core.set_tile_share(window, here.share());
            }
            if told.may.move_windows {
                state.settle_at(window, here, &[]);
                told.there.push(format!("{name} on {}", place.number));
            } else {
                told.there.push(format!("{name} (not moved)"));
            }
        } else if state.scene_windows_to_come(id, tags) > 0 || self.later.iter().any(waits) {
            told.there.push(format!("{name} (still starting)"));
        } else if state.scene_waits_for(id) {
            told.started.push(format!("{name} on {}", place.number));
            self.later.push(Later {
                app,
                what,
                place: here,
                since: Instant::now(),
                by_ai: told.approved.is_some(),
            });
        } else {
            match self.launch(server, &app, what, here) {
                Ok(()) => told.started.push(format!("{name} on {}", place.number)),
                Err(why) => told.problems.push(format!("{name} {why}")),
            }
        }
    }

    /// Starts what waited for the first window of its program.
    fn start_later(&mut self, server: &mut HeadlessWaylandServer) {
        let hidden = server.state().core.privacy_gate().is_active();
        if server.state().is_session_locked() {
            // Nothing starts behind the lock.
            self.later.clear();
        } else if hidden {
            self.later.retain(|one| !one.by_ai);
        }
        if self.later.is_empty() || server.spawns_frozen() {
            return;
        }
        let waits = |one: &mut Later| {
            one.since.elapsed() >= WAIT_FOR_FIRST || !server.state().scene_waits_for(&one.what.id)
        };
        // One at a time: the next waits for this one.
        let Some(at) = self.later.iter_mut().position(waits) else {
            return;
        };
        let Later {
            app, what, place, ..
        } = self.later.remove(at);
        if let Err(why) = self.launch(server, &app, what, place) {
            let problem = format!("{} {why}", short(&app.name));
            server.notify_plain("Scene", &problem);
        }
    }

    fn launch(
        &mut self,
        server: &mut HeadlessWaylandServer,
        app: &InstalledApp,
        what: Wanted,
        place: ScenePlace,
    ) -> Result<(), String> {
        let sessions = server.terminal_sessions_enabled();
        let scope = self
            .starter
            .start(server, app, SCENE_SCOPE_PREFIX, sessions)
            .map_err(|why| match why {
                NotStarted::Missing(program) => {
                    format!("needs {}, which is missing", short(&program))
                }
                NotStarted::Refused(err) => format!("could not be started ({})", err.kind()),
            })?;
        server
            .state_mut()
            .expect_scene_window(Started::App(scope), what, place);
        Ok(())
    }

    /// Whether `folder`, wherever links lead, is the home folder or in one for projects.
    fn is_trusted(&self, folder: &Path) -> bool {
        let (Ok(folder), Ok(home)) = (folder.canonicalize(), self.home.canonicalize()) else {
            return false;
        };
        let mut trusted = TRUSTED_FOLDERS.iter().map(|name| home.join(name));
        folder == home || trusted.any(|place| folder.starts_with(place))
    }

    fn terminals(
        &self,
        server: &mut HeadlessWaylandServer,
        scene: &Scene,
        place: &SceneWorkspace,
        tags: TagMask,
        told: &mut Told,
    ) {
        let state = server.state();
        let names = crate::wayland_headless::terminal_names();
        let there = state
            .terminals_on(&names, tags)
            .saturating_add(state.scene_windows_to_come(TERMINAL, tags));
        if there > 0 && !place.terminals.is_empty() {
            told.there.push(format!("a terminal on {}", place.number));
        }
        if told.may.arrange {
            let core = &mut server.state_mut().core;
            let open = core.windows_named_on(&names, tags);
            for (index, (window, folder)) in open.into_iter().zip(&place.terminals).enumerate() {
                core.set_tile_share(window, f32::from(place.size_of(folder)) / 100.0);
                if let Some(slot) = slot_for(place, folder, nth_of(place, index, folder)) {
                    core.take_scene_slot(window, slot.own, slot.master);
                }
            }
        }
        for (index, text) in place.terminals.iter().enumerate().skip(there) {
            let folder = scene.path_of(text, &self.home);
            if !folder.is_dir() {
                told.problems
                    .push(format!("a folder for {} is missing", place.number));
                continue;
            }
            let folder = match &told.approved {
                Some(approved) => folder
                    .canonicalize()
                    .ok()
                    .filter(|real| approved.folders.contains(real)),
                None => Some(folder),
            };
            let Some(folder) =
                folder.filter(|folder| told.may.any_folder || self.is_trusted(folder))
            else {
                told.problems.push(format!(
                    "only the user can open the folder of a terminal on {}",
                    place.number
                ));
                continue;
            };
            let Some(pid) = server.spawn_terminal_in_dir(Some(&folder)) else {
                told.problems
                    .push("no terminal program was found".to_owned());
                return;
            };
            let nth = nth_of(place, index, text);
            let mut here = place_for(server.state_mut(), place, tags, (text, nth), told.may);
            here.master |= index == 0 && place.master() == Some(TERMINAL);
            let what = Wanted {
                id: TERMINAL.to_owned(),
                names: names.clone(),
                argv: Vec::new(),
            };
            server
                .state_mut()
                .expect_scene_window(Started::Terminal(pid), what, here);
            told.started.push(format!("a terminal on {}", place.number));
        }
    }
}

/// How many of the terminals before the one at `index` are in the same `folder`.
fn nth_of(place: &SceneWorkspace, index: usize, folder: &str) -> usize {
    let earlier = place.terminals.iter().take(index);
    earlier.filter(|&other| other == folder).count()
}

/// The place in the order of `place` of the `nth` (from 0) of what is called `text`.
fn slot_for(place: &SceneWorkspace, text: &str, nth: usize) -> Option<SceneSlot> {
    let master = place.master().and_then(|master| {
        let terminal = (master == TERMINAL).then(|| place.terminals.first());
        place.slot_of(terminal.flatten().map_or(master, String::as_str), 0)
    });
    let own = place.slot_of(text, nth)?;
    Some(SceneSlot { own, master })
}

/// Where the `nth` (from 0) of what is called `text` in `place` belongs.
fn place_for(
    state: &mut HeadlessWaylandState,
    place: &SceneWorkspace,
    tags: TagMask,
    (text, nth): (&str, usize),
    may: May,
) -> ScenePlace {
    let own = place.tab_of(text, nth).filter(|_| may.arrange);
    let tab = own.and_then(|tab| {
        let group = state.scene_group(tags, &place.groups.get(tab.group)?.tabs);
        Some(SceneTab { group, ..tab })
    });
    let with_master = own.is_some_and(|tab| place.master_group() == Some(tab.group));
    ScenePlace {
        tags,
        master: with_master || place.master() == Some(text),
        size: place.size_of(text),
        tab,
        slot: slot_for(place, text, nth).filter(|_| may.arrange),
    }
}

/// The windows a scene could have, in tiling order.
fn open_windows(server: &HeadlessWaylandServer) -> Vec<save::Open> {
    let all = server.build_reload_checkpoint();
    // As the checkpoint counts them.
    let windows = server.state().core.windows_with_tabs();
    let id_at = |slot: usize| windows.get(slot).copied().unwrap_or_default();
    // What a scene opened in the window at `slot`, if that is one of process `pid`.
    let by_scene = |slot: usize, pid: Option<i32>| {
        let id = *windows.get(slot)?;
        let (app, what) = server.state().scene_item_of(id)?;
        let what = if what.starts_with('/') {
            save::Document::Path(what.into())
        } else {
            save::Document::Page(what.to_owned())
        };
        let same = pid.is_some() && server.client_pid_for_window(id) == pid;
        same.then(|| (app.to_owned(), what))
    };
    let terminals = all.terminals.into_iter().map(|one| {
        let folder = one
            .session
            .as_deref()
            .and_then(crate::power_losses::session_folder)
            .unwrap_or(one.cwd);
        let open = save::Open {
            tag_mask: one.tag_mask,
            what: save::What::Terminal(folder),
            floating: one.floating,
            share: one.share,
            tab: one.tab,
            id: id_at(one.slot_index),
        };
        (one.slot_index, open)
    });
    let apps = all.apps.into_iter().map(|one| {
        let mut args = one.argv;
        let program = (!args.is_empty()).then(|| args.remove(0));
        let what = save::What::App {
            app_id: one.app_id,
            program: program.unwrap_or_default(),
            documents: save::Documents {
                by_scene: by_scene(one.slot_index, one.pid),
                given: save::files_in(&args, one.cwd.as_deref()),
            },
        };
        let open = save::Open {
            tag_mask: one.tag_mask,
            what,
            floating: one.floating,
            share: one.share,
            tab: one.tab,
            id: id_at(one.slot_index),
        };
        (one.slot_index, open)
    });
    let mut open: Vec<_> = terminals.chain(apps).collect();
    open.sort_by_key(|(slot, _)| *slot);
    open.into_iter().map(|(_, open)| open).collect()
}

/// Writes a menu entry for each usable scene in `scenes` below `runtime`.
///
/// Returns the `XDG_DATA_DIRS` with which a launcher finds them, or `None` if there are none.
/// `data_dirs` is the value so far. With `can_ask` there is one for saving a scene
/// too, and with `undo` one for undoing the start of the scene with that name.
///
/// They are for Trellis's own launcher only. In the user's applications folder they would show
/// up on other desktops, where they cannot work, and stay behind when a scene is deleted.
#[must_use]
pub fn menu_data_dirs(
    scenes: &Path,
    runtime: &Path,
    data_dirs: Option<&OsStr>,
    can_ask: bool,
    undo: Option<&str>,
) -> Option<OsString> {
    let base = runtime.join("trellis").join("menu");
    let folder = base.join("applications");
    let mut written = Vec::new();
    let mut add = |id: &str, name: &str, command: &str| {
        // The one character with a meaning of its own in such a file.
        let name = name.replace('\\', "");
        let entry = format!(
            "[Desktop Entry]\nType=Application\nName={name}\n\
             Exec=trellis-scene {command}\nIcon=preferences-desktop\n"
        );
        let file = format!("trellis-scene-{id}.desktop");
        match write_private_atomic(&folder.join(&file), entry.as_bytes()) {
            Ok(()) => written.push(OsString::from(file)),
            Err(err) => warn!(error = %err, "a scene is missing from the launcher"),
        }
    };
    for id in scene::list(scenes) {
        let Ok(scene) = scene::load(scenes, &id) else {
            continue;
        };
        let name = format!("Scene: {}", short(&scene.name));
        add(&id, &name, &format!("start {id}"));
    }
    // No scene's file is called like these: an id has no upper-case letters.
    if let Some(on) = while_on::noted(runtime) {
        add("END", &format!("End scene: {}", short(&on.name)), "end");
    }
    if let Some(name) = undo {
        add("UNDO", &format!("Undo start of scene: {name}"), "undo");
    }
    if can_ask {
        add("SAVE", "Save as a scene", "save --ask");
    }
    for old in std::fs::read_dir(&folder).into_iter().flatten().flatten() {
        if !written.contains(&old.file_name()) {
            let _ = std::fs::remove_file(old.path());
        }
    }
    if written.is_empty() {
        return None;
    }
    let mut all = data_dirs
        .filter(|dirs| !dirs.is_empty())
        .unwrap_or_else(|| OsStr::new("/usr/local/share:/usr/share"))
        .to_owned();
    all.push(":");
    all.push(base);
    Some(all)
}

/// What a scene may do besides opening windows out of the way.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "permissions that do not depend on each other"
)]
pub struct May {
    /// Move windows that are open already.
    pub move_windows: bool,
    /// Show the workspace the scene names.
    pub switch_view: bool,
    /// Set layouts.
    pub arrange: bool,
    /// Open the scene's files, folders and pages. For the AI only some of them (`items_for_ai`).
    pub open_items: bool,
    /// Open terminals in any folder, not only at home and where projects are: a shell can run
    /// what a folder brings along, such as the settings of a git repository. Not for the AI.
    pub any_folder: bool,
}

impl May {
    /// Everything, as for the user.
    pub const ALL: Self = Self {
        move_windows: true,
        switch_view: true,
        arrange: true,
        open_items: true,
        any_folder: true,
    };
}

/// `text`, which others wrote, fit for an answer: one line and not too long.
fn short(text: &str) -> String {
    clean_line(text, MAX_NAME_CHARS)
}

/// What was done, for the answer.
#[derive(Debug, Default)]
struct Told {
    may: May,
    /// What the user was asked about, if they were.
    approved: Option<Approved>,
    /// The scene has files or pages that were not opened.
    left_out: bool,
    /// Windows that have their place in the scene.
    taken: Vec<u64>,
    started: Vec<String>,
    there: Vec<String>,
    problems: Vec<String>,
}

impl Told {
    fn in_words(&self, scene: &Scene) -> String {
        // The AI knows it by its id.
        let mut text = if self.approved.is_some() {
            "The scene".to_owned()
        } else {
            short(&scene.name)
        };
        for (what, list) in [
            ("Starting", &self.started),
            ("Already there", &self.there),
            (DID_NOT_WORK, &self.problems),
        ] {
            if !list.is_empty() {
                text.extend(["\n", what, ": ", &list.join(", ")]);
            }
        }
        if self.left_out {
            text.push_str("\nSome of its files, folders or pages are left for the user to open.");
        }
        text
    }
}

fn file(runtime: &Path, name: &str) -> PathBuf {
    runtime.join("trellis").join(name)
}

/// Takes the request, if there is one. One that cannot be read is dropped.
fn take_request(runtime: &Path) -> Option<Request> {
    let path = file(runtime, REQUEST_FILE);
    if !path.exists() || verify_private_dir(path.parent()?).is_err() {
        return None;
    }
    let written = std::fs::symlink_metadata(&path).and_then(|meta| meta.modified());
    let text = take_capped(&path, MAX_REQUEST_BYTES);
    // Whoever asked has given up waiting, perhaps before a reload.
    let too_old = |at: std::time::SystemTime| at.elapsed().is_ok_and(|age| age > REQUEST_GOOD_FOR);
    if written.is_ok_and(too_old) {
        warn!("ignoring an old request for a scene");
        return None;
    }
    text.ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .or_else(|| {
            warn!("ignoring an unreadable request for a scene");
            None
        })
}

/// `trellis-scene --help` text.
pub const CLI_USAGE: &str = "\
Usage: trellis-scene [list | start NAME |
                      save [--replace] [--project FOLDER] NAME | save --ask | undo | end |
                      add [--workspace N] [--with APP] NAME FILE...]

Sets the desktop up for a kind of work: programs and terminals, each on its
workspace. A scene is a file, ~/.config/trellis/scenes/NAME.toml.

  list         The scenes there are. This is the default.
  start NAME   Start one. What runs already is moved to its workspace, not
               opened again, and nothing is closed.
  save NAME    Make one of what is open now: programs, folders of terminals,
               layouts, masters, groups and sizes. With --replace over the one of
               that name, which is kept as NAME.toml.old. With --project for the
               project in FOLDER: also its files that programs were started with.
  save --ask   Ask for the name in the launcher's menu (its entry: Save as a scene).
  undo         Take the last start back: windows that were open, layouts and settings are
               as before. What the scene opened stays open.
  end          Put the settings back that the scene has only while it is on. Its
               windows stay open.
  add NAME FILE...
               Also open these files, folders or web addresses, on workspace N or
               the one the scene shows, with APP (the name of its .desktop file)
               or what usually opens them. Nothing else in the file changes.
";

/// Runs `trellis-scene` with `args` (without the program name): what to print, and whether it
/// worked. Waits up to `wait` for the compositor.
///
/// # Errors
/// What went wrong, for standard error.
pub fn run_cli(
    args: &[String],
    scenes: &Path,
    runtime: &Path,
    wait: Duration,
) -> Result<String, String> {
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    match words.as_slice() {
        [] | ["list"] => Ok(list_text(scenes)),
        ["-h" | "--help" | "help"] => Ok(CLI_USAGE.to_owned()),
        ["start", id] => {
            // A mistake in the file is told at once, also without a running session.
            scene::load(scenes, id).map_err(|err| format!("{err}\n"))?;
            let request = Request {
                start: Some((*id).to_owned()),
                ..Request::default()
            };
            ask(request, runtime, wait)
        }
        ["save", "--ask"] => {
            let config = crate::runtime_config::default_user_config_path();
            let config = crate::runtime_config::load_config_or_default(config.as_deref());
            ask_name::save_asking(
                &config,
                scenes,
                runtime,
                wait,
                ask_name::Programs::default(),
            )
        }
        ["save", rest @ ..] => {
            let request = Request {
                save: Some(save_asked(rest)?),
                ..Request::default()
            };
            ask(request, runtime, wait)
        }
        ["undo"] => {
            let request = Request {
                undo: true,
                ..Request::default()
            };
            ask(request, runtime, wait)
        }
        ["end"] => {
            let request = Request {
                end: true,
                ..Request::default()
            };
            ask(request, runtime, wait)
        }
        ["add", rest @ ..] => {
            let asked = add::Add::asked(rest).ok_or_else(|| CLI_USAGE.to_owned())?;
            let home = std::env::home_dir().ok_or("error: no home folder\n")?;
            add::add(scenes, &home, &asked).map_err(|err| format!("{err}\n"))
        }
        _ => Err(CLI_USAGE.to_owned()),
    }
}

/// What the words after `save` ask for.
fn save_asked(mut words: &[&str]) -> Result<Save, String> {
    let mut asked = Save {
        name: String::new(),
        replace: false,
        project: None,
    };
    loop {
        words = match words {
            ["--replace", rest @ ..] => {
                asked.replace = true;
                rest
            }
            ["--project", folder, rest @ ..] => {
                let found = std::fs::canonicalize(folder);
                asked.project = Some(found.map_err(|err| format!("{folder}: {err}\n"))?);
                rest
            }
            name => {
                asked.name = name.join(" ");
                break;
            }
        };
    }
    if asked.name.trim().is_empty() || asked.name.starts_with('-') {
        return Err(CLI_USAGE.to_owned());
    }
    Ok(asked)
}

fn list_text(scenes: &Path) -> String {
    let ids = scene::list(scenes);
    if ids.is_empty() {
        return format!("There are no scenes in {} yet.\n", scenes.display());
    }
    ids.iter()
        .map(|id| match scene::load(scenes, id) {
            Ok(scene) => format!("{id}  {}\n", scene.name.trim()),
            Err(err) => format!("{id}  (not usable: {err})\n"),
        })
        .collect()
}

fn ask(mut request: Request, runtime: &Path, wait: Duration) -> Result<String, String> {
    let since_epoch = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let number = u64::from(std::process::id()) << 32 | u64::from(since_epoch.subsec_nanos());
    request.number = number;
    let path = file(runtime, REQUEST_FILE);
    serde_json::to_vec(&request)
        .map_err(io::Error::other)
        .and_then(|json| write_private_atomic(&path, &json))
        .map_err(|err| format!("error: {err}\n"))?;
    let deadline = Instant::now() + wait;
    loop {
        let answer = read_capped(&file(runtime, ANSWER_FILE), MAX_ANSWER_BYTES)
            .ok()
            .and_then(|text| serde_json::from_str::<Answer>(&text).ok())
            .filter(|answer| answer.number == number);
        if let Some(answer) = answer {
            let text = format!("{}\n", answer.text);
            return if answer.ok { Ok(text) } else { Err(text) };
        }
        if Instant::now() >= deadline {
            // Nobody should start it an hour later.
            let _ = std::fs::remove_file(&path);
            return Err("error: Trellis did not answer; is it running?\n".to_owned());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[cfg(test)]
mod tests {
    use trellis_test_support::scratch::ScratchDir;

    use super::*;

    #[test]
    fn the_launcher_is_told_the_usable_scenes_there_are_now() -> io::Result<()> {
        let dir = ScratchDir::new("scene-menu")?;
        let (scenes, runtime) = (dir.join("scenes"), dir.join("run"));
        std::fs::create_dir_all(&scenes)?;
        assert_eq!(menu_data_dirs(&scenes, &runtime, None, false, None), None);
        let scene = "name = \"3D \\\\ printing\"\n[[workspace]]\nnumber = 1\napps = [\"a\"]\n";
        std::fs::write(scenes.join("print.toml"), scene)?;
        std::fs::write(scenes.join("broken.toml"), "x")?;

        let dirs = menu_data_dirs(&scenes, &runtime, Some(OsStr::new("/a:/b")), false, None);
        let base = runtime.join("trellis/menu");
        let expected = format!("/a:/b:{}", base.display());
        assert_eq!(dirs, Some(OsString::from(expected)));
        let folder = base.join("applications");
        let app = trellis_proto::desktop_apps::find_app(
            std::slice::from_ref(&folder),
            "trellis-scene-print",
        )
        .ok_or_else(|| io::Error::other("no entry"))?;
        assert_eq!(app.name, "Scene: 3D  printing");
        assert_eq!(app.argv, ["trellis-scene", "start", "print"]);
        assert_eq!(std::fs::read_dir(&folder)?.count(), 1);

        std::fs::remove_file(scenes.join("print.toml"))?;
        assert_eq!(menu_data_dirs(&scenes, &runtime, None, false, None), None);
        assert_eq!(std::fs::read_dir(&folder)?.count(), 0);
        assert!(menu_data_dirs(&scenes, &runtime, None, true, Some("Lamp")).is_some());
        let apps = std::slice::from_ref(&folder);
        let app = trellis_proto::desktop_apps::find_app(apps, "trellis-scene-SAVE")
            .ok_or_else(|| io::Error::other("no entry"))?;
        assert_eq!(app.argv, ["trellis-scene", "save", "--ask"]);
        assert!(trellis_proto::desktop_apps::find_app(apps, "trellis-scene-UNDO").is_some());
        Ok(())
    }

    #[test]
    fn the_ai_gets_terminals_only_at_home_and_in_projects() -> Result<(), Box<dyn std::error::Error>>
    {
        let dir = trellis_test_support::scratch::ScratchDir::new("scene-trust")?;
        let home = dir.join("home");
        for folder in ["Projects/lamp", "TrellisWorkspace", "Downloads/clone"] {
            std::fs::create_dir_all(home.join(folder))?;
        }
        std::fs::create_dir(dir.join("elsewhere"))?;
        std::os::unix::fs::symlink(dir.join("elsewhere"), home.join("Projects/link"))?;
        let scenes = SceneServer::isolated(dir.join("scenes"), Vec::new(), home.clone());
        for folder in ["", "Projects", "Projects/lamp", "TrellisWorkspace"] {
            assert!(scenes.is_trusted(&home.join(folder)), "{folder}");
        }
        for folder in [
            "Downloads/clone",
            "Projects/link",
            "Projects/../Downloads",
            "Projects/no",
        ] {
            assert!(!scenes.is_trusted(&home.join(folder)), "{folder}");
        }
        assert!(!scenes.is_trusted(Path::new("/")));
        Ok(())
    }

    #[test]
    fn a_request_nobody_waits_for_any_more_is_dropped() -> Result<(), Box<dyn std::error::Error>> {
        let dir = trellis_test_support::scratch::ScratchDir::new("scene-old")?;
        let path = file(&dir, REQUEST_FILE);
        let json = br#"{"number":1,"start":"lamp"}"#;
        write_private_atomic(&path, json)?;
        assert!(take_request(&dir).is_some());
        write_private_atomic(&path, json)?;
        let earlier = std::time::SystemTime::now() - Duration::from_secs(60);
        std::fs::File::options()
            .write(true)
            .open(&path)?
            .set_modified(earlier)?;
        assert!(take_request(&dir).is_none());
        assert!(!path.exists(), "and it does not come back");
        Ok(())
    }

    #[test]
    fn a_name_cannot_hide_or_turn_around_what_it_says() {
        assert_eq!(short(" a\u{202e}b\u{200b}c\nd "), "abc d");
    }
}
