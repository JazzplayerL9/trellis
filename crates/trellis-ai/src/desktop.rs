//! The live desktop behind [`crate::mcp_server::Desktop`]: state from the supervisor, pixels
//! from the compositor's trusted capture socket.
//!
//! Both sources already enforce Privacy Blackout: the supervisor answers a snapshot request
//! during blackout with a disconnect ([`trellis_client::Answer::Blackout`]), and the compositor
//! refuses captures while blacked out or locked. This module turns those into sentences the
//! model can act on, and shapes the snapshot into the small view the model needs (the full
//! snapshot carries the whole configuration, which is noise for a model). Actions go to the
//! supervisor, which decides and passes them to the compositor ([`trellis_client::act`]).

use std::path::PathBuf;
use std::time::Duration;

use serde_json::{Value, json};
use trellis_client::Answer;
use trellis_proto::desktop_apps::{InstalledApp, application_dirs, list_apps};
use trellis_proto::documents::OpenRequest;
use trellis_proto::private_windows::is_private;
use trellis_proto::secrets::looks_like_secret;
use trellis_proto::state::{OutputState, StateSnapshot, WindowSummary};
use trellis_proto::widget_tool::{WidgetReply, WidgetRequest};
use trellis_proto::{ActionError, ActionErrorCode, ActionGroup, ActionResult, DesktopAction};

use crate::action_tools::EndArgs;
use crate::action_tools::ReportArgs;
use crate::conjure_tools;
use crate::image::Rgba;
use crate::mcp_server::{Desktop, ShotTarget};

/// How long a capture may take before the tool gives up, by default.
///
/// The GPU path answers in well under a second; the CPU path on a loaded machine can take
/// longer, so it is adjustable ([`LiveDesktop::with_capture_timeout`]).
pub const CAPTURE_TIMEOUT: Duration = Duration::from_secs(3);

/// Said when the desktop refuses because of Privacy Blackout.
pub const BLACKOUT_REASON: &str =
    "Privacy Blackout is on: the desktop is hidden from AI until the user turns it off.";

/// Said when no Trellis session is running.
pub const NO_SESSION_REASON: &str = "No Trellis session is running.";

/// The real desktop.
#[derive(Debug)]
pub struct LiveDesktop {
    supervisor_socket: PathBuf,
    capture_socket: Option<PathBuf>,
    capture_timeout: Duration,
    question: Option<String>,
    widget_program: PathBuf,
    runtime: tokio::runtime::Runtime,
}

impl LiveDesktop {
    /// A desktop reached through these sockets. `capture_socket` is `None` when the session
    /// has none (screenshots then say so).
    ///
    /// # Errors
    /// Returns the I/O error if the async runtime cannot start.
    pub fn new(
        supervisor_socket: PathBuf,
        capture_socket: Option<PathBuf>,
    ) -> std::io::Result<Self> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        Ok(Self {
            supervisor_socket,
            capture_socket,
            capture_timeout: CAPTURE_TIMEOUT,
            question: None,
            widget_program: conjure_tools::default_program(),
            runtime,
        })
    }

    /// The same desktop with a different capture timeout.
    #[must_use]
    pub const fn with_capture_timeout(mut self, timeout: Duration) -> Self {
        self.capture_timeout = timeout;
        self
    }

    /// The same desktop, answering the question with this token in the chat panel, which is
    /// where commands can be proposed.
    #[must_use]
    pub fn with_question(mut self, question: Option<String>) -> Self {
        self.question = question;
        self
    }

    /// The same desktop with another `trellis-shell` for the widget tools.
    #[must_use]
    pub fn with_widget_program(mut self, program: PathBuf) -> Self {
        self.widget_program = program;
        self
    }

    /// Carries out a widget tool for the user, whatever they allow the AI.
    ///
    /// # Errors
    /// A sentence saying why it could not be tried: blackout, no session, no answer.
    pub fn run_widget_tool(&self, tool: &str, args: &Value) -> Result<WidgetReply, String> {
        let snapshot = self.snapshot()?.ok_or(NO_SESSION_REASON)?;
        self.widget_tool(snapshot, tool, args)
    }

    fn widget_tool(
        &self,
        snapshot: StateSnapshot,
        tool: &str,
        args: &Value,
    ) -> Result<WidgetReply, String> {
        let request = WidgetRequest {
            tool: tool.to_owned(),
            args: args.clone(),
            snapshot: Box::new(snapshot),
        };
        conjure_tools::run(&self.widget_program, &request, conjure_tools::DEADLINE)
    }

    /// The supervisor's snapshot, `None` when no supervisor runs. Blackout and an unreachable
    /// supervisor are refusals.
    fn snapshot(&self) -> Result<Option<StateSnapshot>, String> {
        match self
            .runtime
            .block_on(trellis_client::query(&self.supervisor_socket))
        {
            Ok(Answer::Snapshot(snapshot)) => Ok(Some(*snapshot)),
            Ok(Answer::Blackout) => Err(BLACKOUT_REASON.to_owned()),
            Ok(Answer::NoSession) => Ok(None),
            Err(err) => Err(format!("Could not reach the Trellis supervisor: {err}")),
        }
    }
}

impl Desktop for LiveDesktop {
    fn state(&mut self) -> Result<Value, String> {
        self.snapshot()?
            .map(|snapshot| view(&snapshot))
            .ok_or_else(|| NO_SESSION_REASON.to_owned())
    }

    fn screenshot(&mut self, target: &ShotTarget) -> Result<Rgba, String> {
        // Ask the supervisor first: it is the authority on blackout, and it knows which output
        // has focus. Without a supervisor the compositor still refuses captures during
        // blackout and while locked, so capturing stays safe.
        let focused_output = self.snapshot()?.and_then(|s| s.wm.focused_output);
        let Some(socket) = &self.capture_socket else {
            return Err("This session has no screen capture socket.".to_owned());
        };
        let target = match target {
            ShotTarget::Window(id) => trellis_shot::Target::Window(*id),
            ShotTarget::Output(Some(name)) => trellis_shot::Target::Output(Some(name.clone())),
            ShotTarget::Output(None) => trellis_shot::Target::Output(focused_output),
        };
        let options = trellis_shot::CaptureOptions {
            paint_cursor: false,
            timeout: self.capture_timeout,
        };
        trellis_shot::capture(socket, &target, options)
            .map(Rgba::from)
            .map_err(|err| capture_reason(&err))
    }

    fn act(&mut self, action: DesktopAction) -> ActionResult {
        if let DesktopAction::StartScene { scene } = action {
            let question = self.question.clone().unwrap_or_default();
            return self.runtime.block_on(trellis_client::start_scene(
                &self.supervisor_socket,
                question,
                scene,
            ));
        }
        if let DesktopAction::SaveScene { name } = action {
            let question = self.question.clone().unwrap_or_default();
            return self.runtime.block_on(trellis_client::save_scene(
                &self.supervisor_socket,
                question,
                name,
            ));
        }
        self.runtime
            .block_on(trellis_client::act(&self.supervisor_socket, action))
    }

    fn propose(&mut self, command: String) -> ActionResult {
        let Some(question) = self.question.clone() else {
            return Err(ActionError::new(
                ActionErrorCode::Unsupported,
                "Commands can only be proposed in the Trellis chat panel. Tell the user the \
                 command instead.",
            ));
        };
        self.runtime.block_on(trellis_client::propose(
            &self.supervisor_socket,
            question,
            command,
        ))
    }

    fn open(&mut self, what: OpenRequest) -> ActionResult {
        let question = self.question.clone().unwrap_or_default();
        self.runtime.block_on(trellis_client::open_document(
            &self.supervisor_socket,
            question,
            what,
        ))
    }

    fn conjure(&mut self, tool: &str, args: &Value) -> Result<WidgetReply, String> {
        let snapshot = self.snapshot()?.ok_or(NO_SESSION_REASON)?;
        // The supervisor's config counts, not what this server was started with.
        if !snapshot.config.ai.actions.allows(ActionGroup::Conjure) {
            return Err(
                "The user does not allow the AI to conjure widgets. They can add \"conjure\" to \
                 `allow` under [ai.actions] in trellis.toml."
                    .to_owned(),
            );
        }
        if let Some(why) = conjure_tools::refusal(args) {
            return Err(why);
        }
        // A change goes by the supervisor's rate limit and into its audit log, as every action.
        if let Some(step) = conjure_tools::step(tool) {
            let name = args.get("name").and_then(Value::as_str);
            let widget = name.and_then(trellis_proto::conjure::logged_name);
            self.act(DesktopAction::Conjure { step, widget })
                .map_err(|e| e.message)?;
        }
        self.widget_tool(snapshot, tool, args)
    }

    fn report(&mut self, what: ReportArgs) -> ActionResult {
        let question = self.question.clone().unwrap_or_default();
        self.runtime.block_on(trellis_client::system_report(
            &self.supervisor_socket,
            question,
            what.about,
            what.service,
        ))
    }

    fn end_program(&mut self, what: EndArgs) -> ActionResult {
        let question = self.question.clone().unwrap_or_default();
        self.runtime.block_on(trellis_client::end_program(
            &self.supervisor_socket,
            question,
            what.process,
            what.name,
        ))
    }

    fn web_lookup(&mut self) -> ActionResult {
        let question = self.question.clone().unwrap_or_default();
        self.runtime.block_on(trellis_client::web_lookup(
            &self.supervisor_socket,
            question,
        ))
    }

    fn apps(&mut self) -> Vec<InstalledApp> {
        list_apps(&application_dirs())
    }
}

fn capture_reason(err: &trellis_shot::ShotError) -> String {
    use trellis_shot::ShotError;
    match err {
        ShotError::NoSuchWindow(id) => {
            format!("There is no window {id}; call desktop_state for current ids.")
        }
        ShotError::NoSuchOutput(name) => format!("There is no output named {name}."),
        other => format!("The compositor did not capture it: {other}"),
    }
}

/// Workspace numbers (1-based) in a tag mask.
fn workspaces(tag_mask: u16) -> Vec<u32> {
    (0..16_u32)
        .filter(|bit| tag_mask & (1 << bit) != 0)
        .map(|bit| bit + 1)
        .collect()
}

/// Whether `window` is on a workspace its output is showing, and the output is not showing its
/// desktop instead of its windows. (Another window may still cover
/// it: a fullscreen one, or a monocle layout.)
fn on_display(window: &WindowSummary, outputs: &[OutputState]) -> bool {
    outputs
        .iter()
        .any(|o| o.name == window.output && o.window_tags() & window.tag_mask != 0)
}

fn window_view(
    window: &WindowSummary,
    focused: Option<u64>,
    visible: bool,
    private: bool,
) -> Value {
    json!({
        "id": window.id,
        "title": if private { PRIVATE_TITLE } else { told_title(&window.title) },
        "app_id": window.app_id,
        "output": window.output,
        "workspaces": workspaces(window.tag_mask),
        "visible": visible,
        "focused": focused == Some(window.id),
        "floating": window.floating,
        "fullscreen": window.fullscreen,
        "urgent": window.urgent,
        "geometry": {
            "x": window.geometry.x, "y": window.geometry.y,
            "width": window.geometry.width, "height": window.geometry.height,
        },
    })
}

/// Stands for a title that looks as if it had a password or a key in it.
const SECRET_TITLE: &str = "(title left out: it may have a secret in it)";

/// `title`, unless it may have a secret in it: a page's address, a file's name, a command. Each part
/// by itself, for "Reset password - Browser" has none.
fn told_title(title: &str) -> &str {
    if title
        .split(" - ")
        .any(|part| looks_like_secret(part).is_some())
    {
        SECRET_TITLE
    } else {
        title
    }
}

/// Stands for the title of a private window ([`trellis_proto::private_windows`]).
const PRIVATE_TITLE: &str = "(private: no title, and black in every screenshot)";

/// The part of a snapshot the model needs.
#[must_use]
pub fn view(snapshot: &StateSnapshot) -> Value {
    let focused = snapshot.wm.focused_window_id;
    let more = &snapshot.config.privacy.private_windows;
    let private = |w: &WindowSummary| is_private(&w.app_id, more);
    let all = || snapshot.wm.windows.iter().chain(&snapshot.wm.hidden_tabs);
    // An output has the title of its window too, without saying which window that is.
    let mut outputs = snapshot.wm.outputs.clone();
    for output in &mut outputs {
        let shown = output.focused_title.as_ref();
        if all().any(|w| private(w) && Some(&w.title) == shown) {
            output.focused_title = Some(PRIVATE_TITLE.to_owned());
        } else if let Some(title) = shown.map(|title| told_title(title).to_owned()) {
            output.focused_title = Some(title);
        }
    }
    let shown = snapshot
        .wm
        .windows
        .iter()
        .map(|w| window_view(w, focused, on_display(w, &snapshot.wm.outputs), private(w)));
    let behind_tabs = snapshot.wm.hidden_tabs.iter().map(|w| {
        let mut view = window_view(w, focused, false, private(w));
        if let Some(view) = view.as_object_mut() {
            view.insert("behind_another_tab".to_owned(), Value::Bool(true));
        }
        view
    });
    json!({
        "focused_window_id": focused,
        "focused_output": snapshot.wm.focused_output,
        "outputs": outputs,
        "windows": shown.chain(behind_tabs).collect::<Vec<_>>(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use trellis_proto::state::Rect;

    #[test]
    fn titles_of_private_windows_are_not_told() {
        let window = |id, app_id: &str, title: &str| WindowSummary {
            id,
            app_id: app_id.to_owned(),
            title: title.to_owned(),
            output: String::new(),
            tag_mask: 1,
            floating: false,
            fullscreen: false,
            urgent: false,
            geometry: Rect {
                x: 0,
                y: 0,
                width: 1,
                height: 1,
            },
            pid: None,
        };
        let mut snapshot = StateSnapshot::default();
        snapshot.wm.windows = vec![
            window(1, "org.keepassxc.KeePassXC", "My bank.kdbx"),
            window(2, "foot", "shell"),
            window(4, "foot", "mysql --password=tulip42"),
        ];
        snapshot.wm.hidden_tabs = vec![window(3, "org.example.Diary", "Dear diary")];
        snapshot.wm.outputs = vec![OutputState {
            focused_title: Some("My bank.kdbx".to_owned()),
            ..OutputState::default()
        }];
        snapshot.wm.outputs.push(OutputState {
            focused_title: Some("mysql --password=tulip42".to_owned()),
            ..OutputState::default()
        });
        snapshot.config.privacy.private_windows = vec!["org.example.Diary".to_owned()];
        let told = view(&snapshot).to_string();
        assert!(
            !told.contains("bank") && !told.contains("Dear") && !told.contains("tulip"),
            "{told}"
        );
        assert!(
            told.contains("KeePassXC") && told.contains("shell"),
            "{told}"
        );
    }

    #[test]
    fn tag_masks_become_workspace_numbers() {
        assert_eq!(workspaces(0), Vec::<u32>::new());
        assert_eq!(workspaces(0b1), [1]);
        assert_eq!(workspaces(0b1_0000_0101), [1, 3, 9]);
    }

    #[test]
    fn the_view_marks_focus_and_leaves_out_the_config() {
        let mut snapshot = StateSnapshot::default();
        for (id, title) in [(4, "foot"), (9, "Example Game")] {
            snapshot.wm.windows.push(WindowSummary {
                id,
                title: title.to_owned(),
                app_id: "app".to_owned(),
                tag_mask: 0b10,
                output: "eDP-1".to_owned(),
                floating: false,
                fullscreen: false,
                urgent: false,
                geometry: Rect {
                    x: 1,
                    y: 2,
                    width: 3,
                    height: 4,
                },
                pid: None,
            });
        }
        snapshot.wm.focused_window_id = Some(9);
        let mut tab = snapshot.wm.windows.first().cloned();
        if let Some(tab) = &mut tab {
            tab.id = 11;
        }
        snapshot.wm.hidden_tabs.extend(tab);
        let v = view(&snapshot);
        let flag = "behind_another_tab";
        assert_eq!(v.pointer("/windows/2/id"), Some(&json!(11)));
        assert_eq!(v.pointer("/windows/2/visible"), Some(&json!(false)));
        assert_eq!(v.pointer(&format!("/windows/2/{flag}")), Some(&json!(true)));
        assert_eq!(v.pointer(&format!("/windows/0/{flag}")), None);
        assert_eq!(v.get("config"), None);
        assert_eq!(v.pointer("/focused_window_id"), Some(&json!(9)));
        assert_eq!(v.pointer("/windows/0/focused"), Some(&json!(false)));
        assert_eq!(v.pointer("/windows/1/focused"), Some(&json!(true)));
        assert_eq!(v.pointer("/windows/1/title"), Some(&json!("Example Game")));
        assert_eq!(v.pointer("/windows/1/workspaces"), Some(&json!([2])));
        assert_eq!(v.pointer("/windows/1/geometry/height"), Some(&json!(4)));
    }

    #[test]
    fn only_windows_on_a_shown_workspace_are_visible() {
        let mut snapshot = StateSnapshot::default();
        for (name, selected_tags) in [("eDP-1", 0b1), ("DP-1", 0b10)] {
            snapshot.wm.outputs.push(OutputState {
                name: name.to_owned(),
                selected_tags,
                ..OutputState::default()
            });
        }
        for (id, output, tag_mask) in [
            (1, "eDP-1", 0b1),
            (2, "eDP-1", 0b10),
            (3, "DP-1", 0b10),
            (4, "eDP-1", 0b11),
        ] {
            snapshot.wm.windows.push(WindowSummary {
                id,
                title: String::new(),
                app_id: String::new(),
                tag_mask,
                output: output.to_owned(),
                floating: false,
                fullscreen: false,
                urgent: false,
                geometry: Rect::default(),
                pid: None,
            });
        }
        let v = view(&snapshot);
        let visible: Vec<_> = (0..4)
            .map(|n| v.pointer(&format!("/windows/{n}/visible")).cloned())
            .collect();
        assert_eq!(
            visible,
            [true, false, true, true].map(|shown| Some(json!(shown)))
        );
    }

    #[test]
    fn a_missing_session_is_a_sentence_not_a_crash() -> Result<(), String> {
        let dir = std::env::temp_dir().join(format!("trellis-ai-nosession-{}", std::process::id()));
        let mut desktop =
            LiveDesktop::new(dir.join("supervisor.sock"), None).map_err(|e| e.to_string())?;
        assert_eq!(desktop.state(), Err(NO_SESSION_REASON.to_owned()));
        assert_eq!(
            desktop.screenshot(&ShotTarget::Output(None)),
            Err("This session has no screen capture socket.".to_owned())
        );
        Ok(())
    }
}
