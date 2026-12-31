//! Starting a scene ([`trellis_proto::scene`]): `trellis-scene start NAME`.
//!
//! [`SceneServer::tick`], called once per frame, looks for a request, reads the scene's file,
//! starts what is missing and answers in words for the user. Each program is started like one
//! from the launcher, without a shell, in a systemd scope of its own; where its windows go is
//! noted at the same moment ([`crate::wayland_headless::scene_windows`]).
//!
//! # Safe to repeat
//! Nothing is closed and nothing is opened twice: a program that has a window already is moved to
//! its workspace (one window; the others stay), one that is still starting is waited for, and
//! terminals are opened only until the workspace has as many as the scene wants.
//!
//! # What it may do
//! No more than the launcher: the file has ids of installed applications and folders, no
//! commands. It does nothing while the session is locked.
//!
//! # The request
//! Two files in `$XDG_RUNTIME_DIR/trellis`, as for `trellis-awake`: the command writes
//! [`REQUEST_FILE`] with a number of its own and waits for that number in [`ANSWER_FILE`].

use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tracing::{info, warn};
use trellis_proto::desktop_apps::{InstalledApp, application_dirs, find_app};
use trellis_proto::runtime_paths::{verify_private_dir, write_private_atomic};
use trellis_proto::scene::{self, Scene, SceneWorkspace, TERMINAL};

use crate::ai_actions::{TERMINAL as APP_TERMINAL, app_command, app_env};
use crate::autostart::{AppRunner as _, SystemdScopeRunner, escape_unit_component};
use crate::launcher::program_on_path;
use crate::stay_awake::read_capped;
use crate::tags::TagMask;
use crate::terminal_app::RUNNER_PROGRAM;
use crate::wayland_headless::HeadlessWaylandServer;
use crate::wayland_headless::scene_windows::{SCENE_SCOPE_PREFIX, ScenePlace, Started};

/// Name of the request file in `$XDG_RUNTIME_DIR/trellis`.
pub const REQUEST_FILE: &str = "scene.request";
/// Name of the answer file in `$XDG_RUNTIME_DIR/trellis`.
pub const ANSWER_FILE: &str = "scene.answer";
const MAX_REQUEST_BYTES: u64 = 256;
const MAX_ANSWER_BYTES: u64 = 16 * 1024;

/// What `trellis-scene` asks for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    number: u64,
    start: String,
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
    app_dirs: Vec<PathBuf>,
    runner: SystemdScopeRunner,
    /// Prepended to an application's command line, as for the launcher.
    app_wrapper: Vec<String>,
    home: PathBuf,
}

impl SceneServer {
    /// The real session, or `None` without a home or configuration folder.
    #[must_use]
    pub fn live() -> Option<Self> {
        let path = std::env::var_os("PATH");
        let installed = |program: &str| program_on_path(program, path.as_deref());
        let config = crate::runtime_config::default_user_config_path()?;
        let home = PathBuf::from(std::env::var_os("HOME")?);
        Some(Self {
            dir: scene::scenes_dir(config.parent()?),
            app_dirs: application_dirs(),
            runner: SystemdScopeRunner::new(&installed),
            app_wrapper: if installed("trellis-shell") {
                vec!["trellis-shell".to_owned(), "--exec-app".to_owned()]
            } else {
                Vec::new()
            },
            home,
        })
    }

    /// Scenes from `dir` with applications from `app_dirs`, started without systemd (tests).
    #[must_use]
    pub fn isolated(dir: PathBuf, app_dirs: Vec<PathBuf>, home: PathBuf) -> Self {
        Self {
            dir,
            app_dirs,
            runner: SystemdScopeRunner::new(&|_| false),
            app_wrapper: Vec::new(),
            home,
        }
    }

    /// Carries out a waiting request. Call it once per frame.
    pub fn tick(&mut self, server: &mut HeadlessWaylandServer) {
        let _ = self.runner.reap();
        let Some(runtime) = server.socket_path().parent().map(Path::to_path_buf) else {
            return;
        };
        let Some(request) = take_request(&runtime) else {
            return;
        };
        let (ok, text) = match self.start(server, &request.start) {
            Ok(text) => (true, text),
            Err(text) => (false, text),
        };
        info!(scene = %request.start, ok, "a scene was asked for");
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

    /// [`Self::start`], naming the scenes there are if there is none called `id`.
    ///
    /// # Errors
    /// As for [`Self::start`].
    pub fn start_or_list(
        &mut self,
        server: &mut HeadlessWaylandServer,
        id: &str,
    ) -> Result<String, String> {
        let ids = scene::list(&self.dir);
        if ids.iter().any(|known| known == id) {
            return self.start(server, id);
        }
        Err(if ids.is_empty() {
            "The user has not made any scenes yet.".to_owned()
        } else {
            format!("There is no such scene. There are: {}.", ids.join(", "))
        })
    }

    /// Starts the scene `id` and says what was done.
    ///
    /// # Errors
    /// Why nothing was done, in words for the user.
    pub fn start(
        &mut self,
        server: &mut HeadlessWaylandServer,
        id: &str,
    ) -> Result<String, String> {
        if server.state().is_session_locked() {
            return Err("The screen is locked.".to_owned());
        }
        if server.spawns_frozen() {
            return Err("Trellis is reloading; try again in a few seconds.".to_owned());
        }
        let scene = scene::load(&self.dir, id).map_err(|err| err.to_string())?;
        let (output, _) = server
            .state()
            .core
            .output_view(None)
            .ok_or("There is no screen.")?;
        let mut told = Told::default();
        for place in &scene.workspaces {
            let Some(tags) = TagMask::from_tag(place.number) else {
                continue;
            };
            if let Some(layout) = place.layout
                && !server.state_mut().core.set_layout_of(&output, tags, layout)
            {
                told.problems.push(format!("there is no layout {layout}"));
            }
            for app in &place.apps {
                self.app(server, app, place, tags, &mut told);
            }
            self.terminals(server, place, tags, &mut told);
        }
        if let Some(tags) = scene.show.and_then(TagMask::from_tag) {
            server.state_mut().core.view_tags_on(&output, tags);
        }
        server.state_mut().after_core_change();
        if let Err(err) = server.flush_clients() {
            warn!(error = %err, "flushing clients after a scene started failed");
        }
        Ok(told.in_words(&scene))
    }

    fn app(
        &mut self,
        server: &mut HeadlessWaylandServer,
        id: &str,
        place: &SceneWorkspace,
        tags: TagMask,
        told: &mut Told,
    ) {
        let Some(app) = find_app(&self.app_dirs, id) else {
            told.problems.push(format!("{id} is not installed"));
            return;
        };
        let here = ScenePlace {
            tags,
            master: place.master() == Some(id),
        };
        let names = app.window_names();
        let state = server.state_mut();
        if let Some(window) = state.core.window_named(&names, tags) {
            state.core.settle_in_scene(window, here.tags, here.master);
            told.there.push(format!("{} on {}", app.name, place.number));
        } else if state.scene_windows_to_come(Some(&names), tags) > 0 {
            told.there.push(format!("{} (still starting)", app.name));
        } else {
            match self.launch(server, &app, here) {
                Ok(()) => told
                    .started
                    .push(format!("{} on {}", app.name, place.number)),
                Err(why) => told.problems.push(why),
            }
        }
    }

    fn launch(
        &mut self,
        server: &mut HeadlessWaylandServer,
        app: &InstalledApp,
        place: ScenePlace,
    ) -> Result<(), String> {
        let env = app_env(server);
        let path = env.get("PATH").map(std::ffi::OsStr::new);
        let program = app.argv.first().map(String::as_str);
        let needed = [program, app.terminal.then_some(APP_TERMINAL)];
        if let Some(missing) = needed
            .into_iter()
            .flatten()
            .find(|program| !program_on_path(program, path))
        {
            return Err(format!("{} needs {missing}, which is missing", app.name));
        }
        let sessions = server.terminal_sessions_enabled() && program_on_path(RUNNER_PROGRAM, path);
        let argv = app_command(app, &self.app_wrapper, sessions);
        let scope = format!(
            "{SCENE_SCOPE_PREFIX}{}-{:016x}.scope",
            escape_unit_component(&app.id),
            self.runner.random()
        );
        self.runner
            .start(&scope, &argv, &env)
            .map_err(|err| format!("{} could not be started: {err}", app.name))?;
        let names = app.window_names();
        server
            .state_mut()
            .expect_scene_window(Started::App { scope, names }, place);
        Ok(())
    }

    fn terminals(
        &self,
        server: &mut HeadlessWaylandServer,
        place: &SceneWorkspace,
        tags: TagMask,
        told: &mut Told,
    ) {
        let state = server.state();
        let names = crate::wayland_headless::terminal_names();
        let there = state
            .core
            .count_named(&names, tags)
            .saturating_add(state.scene_windows_to_come(None, tags));
        if there > 0 && !place.terminals.is_empty() {
            told.there.push(format!("a terminal on {}", place.number));
        }
        let master = place.master() == Some(TERMINAL);
        for (index, text) in place.terminals.iter().enumerate().skip(there) {
            let folder = scene::folder_path(text, &self.home);
            if !folder.is_dir() {
                told.problems.push(format!("there is no folder {text}"));
                continue;
            }
            let Some(pid) = server.spawn_terminal_in_dir(Some(&folder)) else {
                told.problems
                    .push("no terminal program was found".to_owned());
                return;
            };
            let here = ScenePlace {
                tags,
                master: master && index == 0,
            };
            server
                .state_mut()
                .expect_scene_window(Started::Terminal(pid), here);
            told.started.push(format!("a terminal on {}", place.number));
        }
    }
}

/// What was done, for the answer.
#[derive(Debug, Default)]
struct Told {
    started: Vec<String>,
    there: Vec<String>,
    problems: Vec<String>,
}

impl Told {
    fn in_words(&self, scene: &Scene) -> String {
        let mut text = scene.name.trim().to_owned();
        for (what, list) in [
            ("Starting", &self.started),
            ("Already there", &self.there),
            ("Did not work", &self.problems),
        ] {
            if !list.is_empty() {
                text.extend(["\n", what, ": ", &list.join(", ")]);
            }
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
    let text = read_capped(&path, MAX_REQUEST_BYTES);
    let _ = std::fs::remove_file(&path);
    text.ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .or_else(|| {
            warn!("ignoring an unreadable request for a scene");
            None
        })
}

/// `trellis-scene --help` text.
pub const CLI_USAGE: &str = "\
Usage: trellis-scene [list | start NAME]

Sets the desktop up for a kind of work: programs and terminals, each on its
workspace. A scene is a file, ~/.config/trellis/scenes/NAME.toml.

  list         The scenes there are. This is the default.
  start NAME   Start one. What runs already is moved to its workspace, not
               opened again, and nothing is closed.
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
            ask(id, runtime, wait)
        }
        _ => Err(CLI_USAGE.to_owned()),
    }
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

fn ask(id: &str, runtime: &Path, wait: Duration) -> Result<String, String> {
    let since_epoch = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let number = u64::from(std::process::id()) << 32 | u64::from(since_epoch.subsec_nanos());
    let request = Request {
        number,
        start: id.to_owned(),
    };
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
