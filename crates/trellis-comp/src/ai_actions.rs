//! Carrying out the AI's desktop actions ([`trellis_proto::ai_actions`]) in the compositor.
//!
//! The supervisor checks who asks and hands actions over on the connection the compositor
//! already keeps open ([`crate::supervisor_bridge`]); [`ActionServer::tick`], called once per
//! frame, carries them out and answers with what really happened.
//!
//! # Last word on permission
//! The session lock, Privacy Blackout and the live `trellis.toml` belong to this process, so
//! all three are checked here again, in the same step as the change. An action that was
//! allowed when the supervisor looked but arrives after the lock engaged is refused.
//!
//! # Never blocking a frame
//! Window changes are immediate. Volume and brightness run the same tools as the media keys
//! ([`crate::media_keys`]) and are answered when the tool exits, so the answer is the tool's
//! real result; a tool that hangs is killed after [`LEVEL_TIMEOUT`]. Each is one command, so
//! nothing is left to run if the session locks meanwhile.
//!
//! # Launching
//! Only applications found by desktop-file id ([`trellis_proto::desktop_apps`]), started
//! without a shell through session autostart's scope launcher
//! ([`crate::autostart::SystemdScopeRunner`]). Their scopes are named `app-trellisai-…`, not
//! `app-trellis-…`: the latter marks apps the session restarts itself after a reload, which
//! would lose a window launched here. The name also tells the compositor whose window it is
//! when it maps, so that it does not take the keyboard from the user
//! (`wayland_headless::ai_windows`).
//!
//! # Documents
//! They come as two steps ([`trellis_proto::documents`]), so that the supervisor can ask the user
//! in between. Opening starts an application the same way, with one argument more; which
//! documents and applications is decided in [`crate::open_document`].
//!
//! # Closing
//! Only a window on a tag that is being shown. Whether an id is "fresh" cannot be known here,
//! but this rule makes it matter less: the user sees what is asked to close, and any dialog
//! it opens about unsaved work.
//!
//! # Isolation
//! [`ActionServer::isolated`] (the default for tests) knows no applications and no volume or
//! brightness tools; only the `--drm` backend uses [`ActionServer::live`].
//!
//! # Research
//! - **niri** (`niri-ipc` `Request::Action`, GPL-3.0, behavior only): typed actions over a
//!   JSON socket with a reply per request, windows named by id, and a warning that "the
//!   focused window" can change between requests. Followed here, with a result that says what
//!   changed.
//! - **sway** (`swaymsg '[con_id=…] move …'`) and **Hyprland** (`hyprctl dispatch …
//!   address:…`): the same addressing, but with `exec` in the same vocabulary, so any client
//!   of the socket can run commands. Trellis leaves that out of the vocabulary altogether.
//! - **GNOME Shell** (`org.gnome.Shell.Eval`, disabled outside unsafe mode since GNOME 41)
//!   and its `FocusApp`/window APIs limited to known callers: why this is a closed list
//!   behind a checked role rather than a general scripting door.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use trellis_proto::ai_actions::{Arrangement, TagView, WindowMove};
use trellis_proto::desktop_apps::{InstalledApp, application_dirs, find_app};
use trellis_proto::documents::DocumentStep;
use trellis_proto::terminal_command::TerminalCommand;
use trellis_proto::{
    ActionError, ActionErrorCode, ActionGroup, ActionReport, ActionResult, DesktopAction, LayoutId,
    SupervisorEvent,
};

use crate::autostart::{AppRunner as _, SystemdScopeRunner, escape_unit_component, session_env};
use crate::launcher::program_on_path;
use crate::open_document::handler::Handlers;
use crate::open_document::{self, Opening, create_workspace};
use crate::scenes::SceneServer;
use crate::supervisor_bridge::SupervisorBridge;
use crate::tags::TagMask;
use crate::terminal_app::{RUN_IN_TERMINAL_FLAG, RUNNER_PROGRAM};
use crate::wayland_headless::HeadlessWaylandServer;
use crate::workspace::CompositorCore;

/// How long `wpctl` or `brightnessctl` may take before it is killed.
pub const LEVEL_TIMEOUT: Duration = Duration::from_secs(2);

/// Toolkit hints every app started by Trellis gets, so it opens a Wayland window.
const WAYLAND_ENV: &[(&str, &str)] = &[
    ("ELECTRON_OZONE_PLATFORM_HINT", "wayland"),
    ("MOZ_ENABLE_WAYLAND", "1"),
    ("QT_QPA_PLATFORM", "wayland;xcb"),
    ("QT_WAYLAND_RECONNECT", "1"),
    ("GDK_BACKEND", "wayland,x11"),
    ("SDL_VIDEODRIVER", "wayland"),
];

/// Carries out actions for one compositor.
#[derive(Debug)]
pub struct ActionServer {
    app_dirs: Vec<PathBuf>,
    runner: SystemdScopeRunner,
    /// Prepended to an app's command line (`trellis-shell --exec-app`, which adds the flags
    /// Chromium browsers need, as for `Super+R`).
    app_wrapper: Vec<String>,
    /// `wpctl`, when volume may be changed.
    volume_tool: Option<PathBuf>,
    /// `brightnessctl`, when brightness may be changed.
    brightness_tool: Option<PathBuf>,
    running: Vec<LevelChange>,
    /// The user's home and default applications, when documents may be opened.
    documents: Option<(PathBuf, Handlers)>,
    /// The user's scenes.
    scenes: Option<SceneServer>,
}

/// A volume or brightness change whose tool is still running.
#[derive(Debug)]
struct LevelChange {
    id: u64,
    child: Child,
    summary: String,
    deadline: Instant,
}

/// What performing an action led to.
enum Step {
    /// It is over.
    Done(ActionResult),
    /// Run this command, then report the summary.
    Run(Vec<String>, String),
}

impl ActionServer {
    /// Window actions only: no applications to launch, no volume or brightness.
    #[must_use]
    pub fn isolated() -> Self {
        Self {
            app_dirs: Vec::new(),
            runner: SystemdScopeRunner::new(&|_| false),
            app_wrapper: Vec::new(),
            volume_tool: None,
            brightness_tool: None,
            running: Vec::new(),
            documents: None,
            scenes: None,
        }
    }

    /// The real session: installed applications in `systemd --user` scopes, `wpctl` and
    /// `brightnessctl` from `$PATH`.
    #[must_use]
    pub fn live() -> Self {
        let path = std::env::var_os("PATH");
        let installed = |program: &str| program_on_path(program, path.as_deref());
        Self {
            app_dirs: application_dirs(),
            runner: SystemdScopeRunner::new(&installed),
            app_wrapper: if installed("trellis-shell") {
                vec!["trellis-shell".to_owned(), "--exec-app".to_owned()]
            } else {
                Vec::new()
            },
            volume_tool: Some("wpctl".into()),
            brightness_tool: Some("brightnessctl".into()),
            running: Vec::new(),
            documents: std::env::var_os("HOME")
                .map(PathBuf::from)
                .filter(|home| home.is_absolute())
                .map(|home| (home, Handlers::live(application_dirs()))),
            scenes: SceneServer::live(),
        }
    }

    /// Launches applications from these directories (tests: a temporary one).
    #[must_use]
    pub fn with_app_dirs(mut self, dirs: Vec<PathBuf>) -> Self {
        self.app_dirs = dirs;
        self
    }

    /// Opens documents in the trusted folders below `home` with `handlers` (tests: a temporary
    /// one).
    #[must_use]
    pub fn with_documents(mut self, home: PathBuf, handlers: Handlers) -> Self {
        self.documents = Some((home, handlers));
        self
    }

    /// Starts scenes with `scenes` (tests: from a temporary folder).
    #[must_use]
    pub fn with_scenes(mut self, scenes: SceneServer) -> Self {
        self.scenes = Some(scenes);
        self
    }

    /// Uses these programs for volume and brightness (tests: recording scripts).
    #[must_use]
    pub fn with_level_tools(mut self, volume: PathBuf, brightness: PathBuf) -> Self {
        self.volume_tool = Some(volume);
        self.brightness_tool = Some(brightness);
        self
    }

    /// Whether an action is waiting for a system tool to finish. [`Self::tick`] must keep
    /// being called promptly meanwhile; otherwise it only needs calling when the bridge has
    /// handed over a new action.
    #[must_use]
    pub const fn is_busy(&self) -> bool {
        !self.running.is_empty()
    }

    /// Carries out the actions waiting on `bridge` and answers the finished ones, and starts the
    /// scene `trellis-scene` asked for. Call it once per frame.
    ///
    /// The new window state is published before the answer, so whoever asked sees it in the
    /// next snapshot.
    pub fn tick(&mut self, server: &mut HeadlessWaylandServer, bridge: &mut SupervisorBridge) {
        if let Some(scenes) = &mut self.scenes {
            scenes.tick(server);
        }
        let mut answers: Vec<(u64, ActionResult)> = Vec::new();
        for request in bridge.take_actions() {
            let request = match request {
                SupervisorEvent::Action(request) => request,
                SupervisorEvent::Document(request) => {
                    answers.push((request.id, self.document(server, &request.step)));
                    continue;
                }
                SupervisorEvent::RunCommand(request) => {
                    answers.push((request.id, run_command(server, &request.what)));
                    continue;
                }
                _ => continue,
            };
            match self.perform(server, &request.action) {
                Step::Done(result) => answers.push((request.id, result)),
                Step::Run(argv, summary) => match start_tool(&argv) {
                    Ok(child) => self.running.push(LevelChange {
                        id: request.id,
                        child,
                        summary,
                        deadline: Instant::now() + LEVEL_TIMEOUT,
                    }),
                    Err(error) => answers.push((request.id, Err(error))),
                },
            }
        }
        self.poll_running(&mut answers);
        let _ = self.runner.reap();
        if answers.is_empty() {
            return;
        }
        if let Err(err) = server.flush_clients() {
            tracing::warn!(error = %err, "flushing clients after an AI action failed");
        }
        let privacy = server.state().core.privacy_gate().state();
        bridge.publish_if_changed(&server.wm_state_for_bar(), &privacy);
        for (id, result) in answers {
            bridge.answer(id, result);
        }
    }

    fn poll_running(&mut self, answers: &mut Vec<(u64, ActionResult)>) {
        self.running.retain_mut(|change| match poll_level(change) {
            Some(result) => {
                answers.push((change.id, result));
                false
            }
            None => true,
        });
    }

    fn perform(&mut self, server: &mut HeadlessWaylandServer, action: &DesktopAction) -> Step {
        if let Err(error) = may_act(server, action) {
            return Step::Done(Err(error));
        }
        match action {
            DesktopAction::LaunchApp { app_id } => Step::Done(self.launch(server, app_id)),
            DesktopAction::StartScene { scene } => Step::Done(self.start_scene(server, scene)),
            DesktopAction::CloseWindow { window_id }
                if server.state().core.has_window(*window_id)
                    && !server.state().core.is_on_display(*window_id) =>
            {
                Step::Done(Err(ActionError::new(
                    ActionErrorCode::Invalid,
                    format!(
                        "Window {window_id} is not on screen, and only windows the user can see \
                         are closed. Show its tag with switch_tag first."
                    ),
                )))
            }
            DesktopAction::CloseWindow { window_id } => {
                Step::Done(if server.request_close(*window_id) {
                    Ok(done(
                        format!(
                            "Asked window {window_id} to close. It may first ask the user about \
                             unsaved work."
                        ),
                        None,
                    ))
                } else {
                    Err(no_window(*window_id))
                })
            }
            DesktopAction::SetVolume { percent } => self.volume_tool.as_deref().map_or_else(
                || Step::Done(Err(no_tool("volume"))),
                |tool| {
                    Step::Run(
                        volume_command(tool, *percent),
                        format!("The volume is {percent}%."),
                    )
                },
            ),
            DesktopAction::SetBrightness { percent } => {
                self.brightness_tool.as_deref().map_or_else(
                    || Step::Done(Err(no_tool("brightness"))),
                    |tool| {
                        Step::Run(
                            brightness_command(tool, *percent),
                            format!("The brightness is {percent}%."),
                        )
                    },
                )
            }
            window_action => {
                let result = change_windows(&mut server.state_mut().core, window_action);
                if result.is_ok() {
                    server.state_mut().after_core_change();
                }
                Step::Done(result)
            }
        }
    }

    fn start_scene(&mut self, server: &mut HeadlessWaylandServer, id: &str) -> ActionResult {
        let started = self
            .scenes
            .as_mut()
            .ok_or_else(|| "There are no scenes here.".to_owned())
            .and_then(|scenes| scenes.start_or_list(server, id));
        started
            .map(|text| done(text, None))
            .map_err(|text| ActionError::new(ActionErrorCode::NotFound, text))
    }

    fn launch(&mut self, server: &mut HeadlessWaylandServer, app_id: &str) -> ActionResult {
        let app = find_app(&self.app_dirs, app_id).ok_or_else(|| {
            ActionError::new(
                ActionErrorCode::NotFound,
                "No installed application has that id. Call list_apps and use one of its ids.",
            )
        })?;
        // As for the launcher: a terminal program survives a reload in a session of its own.
        let sessions = server.terminal_sessions_enabled();
        self.start(
            server,
            &Launch::App {
                app: &app,
                sessions,
            },
        )?;
        Ok(done(
            format!(
                "Started {app_id}. Its window opens on the tag being viewed, without taking the \
                 focus from the window the user is in; call desktop_state in a moment for its id."
            ),
            None,
        ))
    }

    /// Looks at a document or opens it; see [`crate::open_document`].
    fn document(
        &mut self,
        server: &mut HeadlessWaylandServer,
        step: &DocumentStep,
    ) -> ActionResult {
        let asked = match step {
            DocumentStep::Inspect(asked) => asked.clone(),
            DocumentStep::Open(document) => document.request(),
        };
        may_act(server, &asked.clone().into_action())?;
        let Some((home, handlers)) = &self.documents else {
            return Err(ActionError::new(
                ActionErrorCode::Unsupported,
                "Documents cannot be opened in this session.",
            ));
        };
        create_workspace(home);
        let opening = open_document::prepare(home, handlers, &asked)?;
        let now = opening.describe();
        let report = |summary: String| ActionReport {
            document: Some(Box::new(now.clone())),
            ..done(summary, None)
        };
        let DocumentStep::Open(document) = step else {
            return Ok(report("Found it.".to_owned()));
        };
        if now != *document {
            return Err(ActionError::new(
                ActionErrorCode::Failed,
                "The document changed since it was looked at, so it was not opened; try again.",
            ));
        }
        let app = &opening.app;
        // A running application shows it in the window the user is typing into, perhaps, and no
        // compositor can keep it from doing that.
        if !app.terminal && !opening.own_window && server.state().user_is_in(&app.window_names()) {
            return Err(ActionError::new(
                ActionErrorCode::Failed,
                "The user is working in the application that would open it, and what they type \
                 could end up in the document. It was not opened. Tell them where it is.",
            ));
        }
        self.start(server, &Launch::Document(&opening))?;
        Ok(report(format!(
            "Opened {} in {}. If it opens a new window, that is on the tag being viewed and does \
             not take the focus.",
            now.label(),
            app.id
        )))
    }

    /// Starts an application. A document is looked at once more at the last moment.
    fn start(
        &mut self,
        server: &mut HeadlessWaylandServer,
        what: &Launch<'_>,
    ) -> Result<(), ActionError> {
        let (app, sessions) = match *what {
            Launch::App { app, sessions } => (app, sessions),
            Launch::Document(opening) => (&opening.app, false),
        };
        let failed = |why: String| Err(ActionError::new(ActionErrorCode::Failed, why));
        if server.spawns_frozen() {
            return failed("Trellis is reloading; try again in a few seconds.".to_owned());
        }
        let app_id = &app.id;
        let env = app_env(server);
        let path = env.get("PATH").map(std::ffi::OsStr::new);
        let sessions = sessions && program_on_path(RUNNER_PROGRAM, path);
        let argv = app_command(app, &self.app_wrapper, sessions);
        for program in [
            app.argv.first().map(String::as_str),
            app.terminal.then_some(TERMINAL),
        ]
        .into_iter()
        .flatten()
        {
            if !program_on_path(program, path) {
                return failed(format!(
                    "`{app_id}` needs the program `{program}`, which is not installed."
                ));
            }
        }
        if let Launch::Document(opening) = what
            && !opening.found.is_still_there()
        {
            return failed("The document changed just now; try again.".to_owned());
        }
        let unit = scope_name(app_id, self.runner.random());
        match self.runner.start(&unit, &argv, &env) {
            Ok(pid) => {
                tracing::info!(app_id, pid, %unit, "launched an application for the AI");
                for name in app.window_names() {
                    server.state_mut().expect_ai_window(&name);
                }
                Ok(())
            }
            Err(err) => failed(format!("`{app_id}` could not be started: {err}")),
        }
    }
}

/// What [`ActionServer::start`] starts.
enum Launch<'a> {
    /// An application, if it is a terminal program and `sessions` is set, in a session.
    App {
        app: &'a InstalledApp,
        sessions: bool,
    },
    /// The application of a document. Never in a shell session: those are given their command as
    /// one line of text.
    Document(&'a Opening),
}

/// The terminal `Terminal=true` applications run in, as for `Super+R`'s fallback launcher.
pub(crate) const TERMINAL: &str = "foot";

/// The full command line for `app`. With `sessions`, a terminal program runs in a shpool session
/// ([`crate::terminal_app`]).
pub(crate) fn app_command(app: &InstalledApp, wrapper: &[String], sessions: bool) -> Vec<String> {
    let mut argv = wrapper.to_vec();
    if app.terminal && sessions {
        argv.extend([
            RUNNER_PROGRAM.to_owned(),
            RUN_IN_TERMINAL_FLAG.to_owned(),
            format!("--title={}", app.name),
            "--".to_owned(),
        ]);
    } else if app.terminal {
        argv.extend([TERMINAL.to_owned(), "-e".to_owned()]);
    }
    argv.extend(app.argv.iter().cloned());
    argv
}

/// How the names of all scopes for applications the AI starts begin.
const SCOPE_PREFIX: &str = "app-trellisai-";

/// The AI scope process `pid` runs in, if it does.
#[must_use]
pub fn scope_of_process(pid: i32) -> Option<String> {
    scope_of_process_named(pid, SCOPE_PREFIX)
}

/// The scope whose name begins with `prefix` that process `pid` runs in, if it does.
pub(crate) fn scope_of_process_named(pid: i32, prefix: &str) -> Option<String> {
    let contents = std::fs::read_to_string(format!("/proc/{pid}/cgroup")).ok()?;
    scope_in_cgroup(&contents, prefix)
}

/// The scope in the contents of a `/proc/PID/cgroup` (cgroup v2, the `0::` line).
fn scope_in_cgroup(contents: &str, prefix: &str) -> Option<String> {
    contents
        .lines()
        .find_map(|line| line.strip_prefix("0::"))?
        .split('/')
        .find(|part| {
            part.strip_suffix(".scope")
                .is_some_and(|name| name.starts_with(prefix))
        })
        .map(str::to_owned)
}

fn scope_name(app_id: &str, random: u64) -> String {
    format!(
        "{SCOPE_PREFIX}{}-{random:016x}.scope",
        escape_unit_component(app_id)
    )
}

pub(crate) fn app_env(server: &HeadlessWaylandServer) -> BTreeMap<String, String> {
    let mut env = session_env(
        std::env::vars_os(),
        server.socket_name(),
        server.x11_display(),
    );
    if let Some(dir) = server.socket_path().parent().and_then(Path::to_str) {
        env.insert("XDG_RUNTIME_DIR".to_owned(), dir.to_owned());
    }
    env.extend(
        WAYLAND_ENV
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned())),
    );
    env
}

/// The checks only the compositor can make for certain, and the user's `[ai.actions]`.
/// Opens a terminal for a command the user approved, unless that changed since.
fn run_command(server: &mut HeadlessWaylandServer, what: &TerminalCommand) -> ActionResult {
    not_hidden(server)?;
    let actions = &server.state().core.config().ai.actions;
    actions.require(ActionGroup::Terminal)?;
    what.validate()?;
    let failed = |why: &str| Err(ActionError::new(ActionErrorCode::Failed, why));
    if server.spawns_frozen() {
        return failed("Trellis is reloading; ask again in a few seconds.");
    }
    if !Path::new(&what.dir).is_dir() {
        return failed("The folder it should run in is not there.");
    }
    if server.spawn_command_terminal(what).is_none() {
        return failed("No terminal could be opened (foot, kitty or alacritty is needed).");
    }
    Ok(done("Running in a new terminal.".to_owned(), None))
}

fn may_act(server: &HeadlessWaylandServer, action: &DesktopAction) -> Result<(), ActionError> {
    not_hidden(server)?;
    server.state().core.config().ai.actions.check(action)
}

/// Refuses while the session is locked or blacked out.
fn not_hidden(server: &HeadlessWaylandServer) -> Result<(), ActionError> {
    let state = server.state();
    if state.session_locked() {
        return Err(ActionError::new(
            ActionErrorCode::Locked,
            "The session is locked: the AI cannot act until the user unlocks it.",
        ));
    }
    if state.core.privacy_gate().is_active() {
        return Err(ActionError::blackout());
    }
    Ok(())
}

fn no_window(id: u64) -> ActionError {
    ActionError::new(
        ActionErrorCode::NotFound,
        format!("There is no window {id}; call desktop_state for current ids."),
    )
}

fn no_output() -> ActionError {
    ActionError::new(
        ActionErrorCode::NotFound,
        "That output is not connected; call desktop_state for the current ones.",
    )
}

fn no_tool(what: &str) -> ActionError {
    ActionError::new(
        ActionErrorCode::Unsupported,
        format!("This session cannot change the {what}."),
    )
}

const fn done(summary: String, undo: Option<DesktopAction>) -> ActionReport {
    ActionReport {
        summary,
        undo,
        document: None,
    }
}

/// Tag numbers in `tags`, for people: `3`, or `1 and 4`.
fn tag_names(tags: TagMask) -> String {
    let names: Vec<String> = (1..=9_u8)
        .filter(|tag| tags.contains_tag(*tag))
        .map(|tag| tag.to_string())
        .collect();
    names.join(" and ")
}

/// Focus, move, tag and arrange: pure changes to the window-management core.
fn change_windows(core: &mut CompositorCore, action: &DesktopAction) -> ActionResult {
    match action {
        DesktopAction::FocusWindow { window_id } => focus(core, *window_id),
        DesktopAction::MoveWindow(to) => move_window(core, to),
        DesktopAction::SwitchTag(view) => switch_tag(core, view),
        DesktopAction::Arrange(arrangement) => arrange(core, arrangement),
        DesktopAction::LaunchApp { .. }
        | DesktopAction::StartScene { .. }
        | DesktopAction::OpenDocument { .. }
        | DesktopAction::OpenWith { .. }
        | DesktopAction::CloseWindow { .. }
        | DesktopAction::SetVolume { .. }
        | DesktopAction::SetBrightness { .. }
        | DesktopAction::Conjure { .. } => Err(ActionError::new(
            ActionErrorCode::Unsupported,
            "That is not a window action.",
        )),
    }
}

fn focus(core: &mut CompositorCore, id: u64) -> ActionResult {
    let Some((output, viewed)) = core.window_output_view(id) else {
        return Err(no_window(id));
    };
    let previous = core.focused_window_id();
    if !core.show_and_focus_window(id) {
        return Err(no_window(id));
    }
    let now = core
        .output_view(Some(&output))
        .map_or(viewed, |(_, tags)| tags);
    // Going back to the old view also brings back the window that had focus there.
    let undo = if now == viewed {
        previous
            .filter(|p| *p != id)
            .map(|window_id| DesktopAction::FocusWindow { window_id })
    } else {
        Some(DesktopAction::SwitchTag(TagView {
            output: Some(output),
            tag_mask: viewed.bits(),
        }))
    };
    Ok(done(
        format!(
            "Window {id} has the focus; tag {} is on screen.",
            tag_names(now)
        ),
        undo,
    ))
}

fn move_window(core: &mut CompositorCore, to: &WindowMove) -> ActionResult {
    let id = to.window_id;
    let before = core.window_placement(id).ok_or_else(|| no_window(id))?;
    if to.position.is_some() && to.floating.unwrap_or(before.floating) {
        return Err(ActionError::new(
            ActionErrorCode::Invalid,
            format!(
                "Window {id} is floating and has no place in the tiling order; pass \
                 floating: false together with the position."
            ),
        ));
    }
    if !core.place_window(to) {
        return Err(no_window(id));
    }
    let after = core.window_placement(id).ok_or_else(|| no_window(id))?;
    if after == before {
        return Ok(done(format!("Window {id} was already there."), None));
    }
    let undo = DesktopAction::MoveWindow(WindowMove {
        window_id: id,
        tag_mask: Some(before.tags.bits()),
        floating: Some(before.floating),
        position: before.position.map(|(at, _)| at),
        geometry: before.floating.then_some(before.geometry),
    });
    let place = after.position.map_or_else(
        || {
            if after.floating {
                "floating".to_owned()
            } else {
                "tiled".to_owned()
            }
        },
        |(at, of)| format!("tiled at position {at} of {of}"),
    );
    let fullscreen = if core.is_fullscreen(id) {
        " (fullscreen now)"
    } else {
        ""
    };
    let hidden = if core.is_window_shown(id) {
        ""
    } else {
        " That tag is not on screen; switch_tag shows it."
    };
    Ok(done(
        format!(
            "Window {id} is on tag {}, {place}{fullscreen}.{hidden}",
            tag_names(after.tags)
        ),
        Some(undo),
    ))
}

fn switch_tag(core: &mut CompositorCore, view: &TagView) -> ActionResult {
    let (output, before) = core
        .output_view(view.output.as_deref())
        .ok_or_else(no_output)?;
    let tags = TagMask::from_raw(view.tag_mask);
    if !core.view_tags_on(&output, tags) {
        return Err(no_output());
    }
    let undo = (before != tags).then(|| {
        DesktopAction::SwitchTag(TagView {
            output: Some(output),
            tag_mask: before.bits(),
        })
    });
    Ok(done(format!("Tag {} is on screen.", tag_names(tags)), undo))
}

fn arrange(core: &mut CompositorCore, wanted: &Arrangement) -> ActionResult {
    let asked = wanted.view.as_ref();
    let (output, viewed) = core
        .output_view(asked.and_then(|v| v.output.as_deref()))
        .ok_or_else(no_output)?;
    let tags = asked.map_or(viewed, |v| TagMask::from_raw(v.tag_mask));
    let before = core.tag_arrangement(&output, tags).ok_or_else(no_output)?;
    if !core.arrange_tags(&output, tags, wanted.master_pct, wanted.master_count) {
        return Err(no_output());
    }
    let after = core.tag_arrangement(&output, tags).ok_or_else(no_output)?;
    let undo = (after != before).then(|| {
        DesktopAction::Arrange(Arrangement {
            view: Some(TagView {
                output: Some(output),
                tag_mask: tags.bits(),
            }),
            master_pct: Some(percent(before.mfact)),
            master_count: Some(before.nmaster),
        })
    });
    let note = if after.layout == LayoutId::TILE {
        ""
    } else {
        " This tag is not in the tiling layout, so it shows once the user switches back to it."
    };
    Ok(done(
        format!(
            "On tag {}, the master area takes {}% of the width and holds {} window(s).{note}",
            tag_names(tags),
            percent(after.mfact),
            after.nmaster
        ),
        undo,
    ))
}

/// A `0.1..=0.9` share as a whole percentage.
fn percent(share: f32) -> u8 {
    (10..=90_u8)
        .min_by(|a, b| {
            let off = |p: u8| f32::from(p).mul_add(-0.01, share).abs();
            off(*a).total_cmp(&off(*b))
        })
        .unwrap_or(50)
}

fn command(tool: &Path, args: &[&str]) -> Vec<String> {
    std::iter::once(tool.to_string_lossy().into_owned())
        .chain(args.iter().map(|a| (*a).to_owned()))
        .collect()
}

/// Leaves mute alone: an output the user silenced stays silent.
fn volume_command(tool: &Path, percent: u8) -> Vec<String> {
    let level = format!("{percent}%");
    command(
        tool,
        &["set-volume", "-l", "1.0", "@DEFAULT_AUDIO_SINK@", &level],
    )
}

fn brightness_command(tool: &Path, percent: u8) -> Vec<String> {
    command(tool, &["-q", "set", &format!("{percent}%")])
}

fn start_tool(argv: &[String]) -> Result<Child, ActionError> {
    let (program, rest) = argv
        .split_first()
        .ok_or_else(|| ActionError::new(ActionErrorCode::Failed, "There is nothing to run."))?;
    Command::new(program)
        .args(rest)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|err| {
            ActionError::new(
                ActionErrorCode::Failed,
                format!("`{program}` could not be run: {err}"),
            )
        })
}

/// `Some` once the change is over.
fn poll_level(change: &mut LevelChange) -> Option<ActionResult> {
    let failed = |message: &str| Some(Err(ActionError::new(ActionErrorCode::Failed, message)));
    match change.child.try_wait() {
        Ok(None) if Instant::now() < change.deadline => None,
        Ok(None) => {
            let _ = change.child.kill();
            let _ = change.child.wait();
            failed("The system tool did not answer in time; nothing may have changed.")
        }
        Ok(Some(status)) if status.success() => Some(Ok(done(change.summary.clone(), None))),
        Ok(Some(_)) | Err(_) => {
            failed("The system tool reported a failure; tell the user it did not work.")
        }
    }
}

#[cfg(test)]
mod tests;
