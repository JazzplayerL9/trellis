//! The compositor's half of AI actions without a supervisor: what each action changes, that
//! its undo puts it back, and what is refused. Launches and level changes run scripts in a
//! temporary directory; nothing reaches the real session. The whole path is tested in
//! `trellis-ai`'s `desktop_actions_e2e`.

use trellis_proto::documents::{Document, DocumentRisk, OpenRequest};
use trellis_proto::terminals::Terminal;
use trellis_proto::{ActionGroup, Rect, TrellisConfig, WmState};

use super::*;
use crate::app_start::{app_command, scope_in_cgroup, scope_name};
use crate::rules::WindowKind;
use crate::workspace::NewWindowSpec;
use trellis_proto::programs::program_on_path;

/// The terminal these tests open.
const TERMINAL: &str = "foot";

type TestResult = Result<(), Box<dyn std::error::Error>>;

struct Desk {
    dir: PathBuf,
    server: HeadlessWaylandServer,
    actions: ActionServer,
}

impl Drop for Desk {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl Desk {
    fn new(name: &str, config: TrellisConfig) -> Result<Self, Box<dyn std::error::Error>> {
        let dir = std::env::temp_dir().join(format!("trellis-act-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let server =
            HeadlessWaylandServer::bind_in_dir(&dir, "wayland-act-test", config, 1280, 720)?;
        Ok(Self {
            dir,
            server,
            actions: ActionServer::isolated(),
        })
    }

    fn map(&mut self, app_id: &str) -> u64 {
        self.server.state_mut().core.map_window(NewWindowSpec {
            app_id: app_id.to_owned(),
            title: format!("secret title of {app_id}"),
            initial_size: (400, 300),
            kind: WindowKind::Normal,
            parent_terminal_id: None,
        })
    }

    /// The window state, without the geometry of windows that are not on screen: that is only
    /// brought up to date when their tag is viewed.
    fn wm(&self) -> WmState {
        let mut wm = self.server.wm_state();
        let shown = wm.outputs.first().map_or(0, |o| o.selected_tags);
        for window in &mut wm.windows {
            if window.tag_mask & shown == 0 {
                window.geometry = Rect::default();
            }
        }
        wm
    }

    /// Performs `action`, waiting for a tool if it runs one.
    fn act(&mut self, action: &DesktopAction) -> ActionResult {
        match self.actions.perform(&mut self.server, action) {
            Step::Done(result) => result,
            Step::Run(argv, summary) => {
                let mut change = LevelChange {
                    id: 0,
                    child: start_tool(&argv)?,
                    summary,
                    deadline: Instant::now() + LEVEL_TIMEOUT,
                };
                loop {
                    if let Some(result) = poll_level(&mut change) {
                        return result;
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
        }
    }

    fn code(&mut self, action: &DesktopAction) -> Option<ActionErrorCode> {
        self.act(action).err().map(|e| e.code)
    }

    /// Performs `action`, checks it changed the window state, undoes it, and checks the state
    /// is what it was.
    fn round_trip(&mut self, action: &DesktopAction) -> TestResult {
        let before = self.wm();
        let report = self.act(action)?;
        assert_ne!(self.wm(), before, "{action:?} changed nothing");
        assert!(!report.summary.contains("secret"), "{}", report.summary);
        let undo = report.undo.ok_or("no undo")?;
        self.act(&undo)?;
        assert_eq!(self.wm(), before, "{undo:?} did not undo {action:?}");
        Ok(())
    }

    fn script(&self, name: &str, body: &str) -> std::io::Result<PathBuf> {
        let path = self.dir.join(name);
        trellis_test_support::install_executable(&path, format!("#!/bin/sh\n{body}\n").as_bytes())?;
        Ok(path)
    }
}

const fn focus_action(window_id: u64) -> DesktopAction {
    DesktopAction::FocusWindow { window_id }
}

const fn switch(tag_mask: u16) -> DesktopAction {
    DesktopAction::SwitchTag(TagView {
        output: None,
        tag_mask,
    })
}

#[test]
fn every_window_action_can_be_undone_exactly() -> TestResult {
    let mut desk = Desk::new("undo", TrellisConfig::default())?;
    let ids: Vec<u64> = ["a", "b", "c"].iter().map(|n| desk.map(n)).collect();
    let [a, b, c] = ids.as_slice() else {
        return Err("three windows".into());
    };
    let to = |window_id: u64| WindowMove {
        window_id,
        ..WindowMove::default()
    };
    // On other tags the window's own focus does not matter; `c` has it throughout.
    for action in [
        focus_action(*a),
        switch(0b10),
        DesktopAction::MoveWindow(WindowMove {
            tag_mask: Some(0b100),
            ..to(*b)
        }),
        DesktopAction::MoveWindow(WindowMove {
            position: Some(1),
            ..to(*c)
        }),
        DesktopAction::MoveWindow(WindowMove {
            floating: Some(true),
            ..to(*a)
        }),
        DesktopAction::MoveWindow(WindowMove {
            tag_mask: Some(0b1000),
            floating: Some(true),
            ..to(*b)
        }),
        DesktopAction::Arrange(Arrangement {
            master_pct: Some(75),
            master_count: Some(2),
            view: None,
        }),
    ] {
        desk.round_trip(&action)?;
    }
    // A floating window's own geometry survives tiling it.
    desk.act(&DesktopAction::MoveWindow(WindowMove {
        floating: Some(true),
        geometry: Some(Rect {
            x: 30,
            y: 60,
            width: 333,
            height: 222,
        }),
        ..to(*a)
    }))?;
    desk.round_trip(&DesktopAction::MoveWindow(WindowMove {
        floating: Some(false),
        ..to(*a)
    }))?;
    // Focusing a window on another tag shows that tag; undoing goes back.
    desk.act(&DesktopAction::MoveWindow(WindowMove {
        tag_mask: Some(0b100),
        ..to(*b)
    }))?;
    desk.round_trip(&focus_action(*b))
}

#[test]
fn moving_to_a_tag_and_position_is_what_the_state_shows() -> TestResult {
    let mut desk = Desk::new("move", TrellisConfig::default())?;
    let (browser, editor) = (desk.map("browser"), desk.map("editor"));
    let moved = desk.act(&DesktopAction::MoveWindow(WindowMove {
        window_id: browser,
        tag_mask: Some(0b100),
        ..WindowMove::default()
    }))?;
    assert!(moved.summary.contains("on tag 3"), "{}", moved.summary);
    assert!(moved.summary.contains("not on screen"), "{}", moved.summary);
    let mask = |wm: &WmState, id| wm.windows.iter().find(|w| w.id == id).map(|w| w.tag_mask);
    assert_eq!(mask(&desk.wm(), browser), Some(0b100));
    assert_eq!(mask(&desk.wm(), editor), Some(0b1));
    assert_eq!(desk.wm().focused_window_id, Some(editor));

    let shown = desk.act(&switch(0b100))?;
    assert_eq!(shown.summary, "Tag 3 is on screen.");
    assert_eq!(desk.wm().focused_window_id, Some(browser));
    // Doing it again changes nothing, so there is nothing to undo.
    assert_eq!(desk.act(&switch(0b100))?.undo, None);
    Ok(())
}

#[test]
fn impossible_targets_are_refused_and_change_nothing() -> TestResult {
    let mut desk = Desk::new("targets", TrellisConfig::default())?;
    let id = desk.map("a");
    desk.act(&DesktopAction::MoveWindow(WindowMove {
        window_id: id,
        floating: Some(true),
        ..WindowMove::default()
    }))?;
    let before = desk.wm();
    let elsewhere = TagView {
        output: Some("HDMI-9".to_owned()),
        tag_mask: 1,
    };
    for (action, code) in [
        (focus_action(999), ActionErrorCode::NotFound),
        (
            DesktopAction::MoveWindow(WindowMove {
                window_id: 999,
                tag_mask: Some(1),
                ..WindowMove::default()
            }),
            ActionErrorCode::NotFound,
        ),
        (
            DesktopAction::MoveWindow(WindowMove {
                window_id: id,
                position: Some(1),
                ..WindowMove::default()
            }),
            ActionErrorCode::Invalid,
        ),
        (
            DesktopAction::SwitchTag(elsewhere.clone()),
            ActionErrorCode::NotFound,
        ),
        (
            DesktopAction::Arrange(Arrangement {
                view: Some(elsewhere),
                master_pct: Some(50),
                master_count: None,
            }),
            ActionErrorCode::NotFound,
        ),
        // The supervisor already refused these; the compositor does not rely on it.
        (switch(0), ActionErrorCode::Invalid),
        (switch(1 << 12), ActionErrorCode::Invalid),
        (
            DesktopAction::CloseWindow { window_id: id },
            ActionErrorCode::NotAllowed,
        ),
        // An isolated server has no way to reach the host.
        (
            DesktopAction::SetVolume { percent: 10 },
            ActionErrorCode::Unsupported,
        ),
        (
            DesktopAction::SetBrightness { percent: 10 },
            ActionErrorCode::Unsupported,
        ),
        (
            DesktopAction::LaunchApp {
                app_id: "foot".to_owned(),
            },
            ActionErrorCode::NotFound,
        ),
    ] {
        assert_eq!(desk.code(&action), Some(code), "{action:?}");
    }
    assert_eq!(desk.wm(), before);
    Ok(())
}

#[test]
fn blackout_and_the_users_config_have_the_last_word() -> TestResult {
    let mut desk = Desk::new("blackout", TrellisConfig::default())?;
    let id = desk.map("a");
    let gate = desk.server.state_mut().core.privacy_gate_mut();
    let _ = gate.toggle_user_hotkey();
    let before = desk.wm();
    for action in [focus_action(id), switch(0b10)] {
        assert_eq!(desk.code(&action), Some(ActionErrorCode::PrivacyBlackout));
    }
    assert_eq!(desk.wm(), before);

    let mut desk = Desk::new("locked", TrellisConfig::default())?;
    desk.server.state_mut().lock_without_blackout();
    assert_eq!(desk.code(&switch(0b10)), Some(ActionErrorCode::Locked));

    let mut config = TrellisConfig::default();
    config.ai.actions.allow = vec![ActionGroup::Focus, ActionGroup::Close];
    let mut desk = Desk::new("tiers", config)?;
    let id = desk.map("a");
    assert_eq!(desk.code(&focus_action(id)), None);
    assert_eq!(desk.code(&switch(0b10)), Some(ActionErrorCode::NotAllowed));
    // Allowed, but this window has no client to ask.
    assert_eq!(
        desk.code(&DesktopAction::CloseWindow { window_id: id }),
        Some(ActionErrorCode::NotFound)
    );
    Ok(())
}

fn read_when_done(path: &Path) -> Result<String, Box<dyn std::error::Error>> {
    for _ in 0..1000 {
        if let Ok(text) = std::fs::read_to_string(path)
            && text.ends_with("end\n")
        {
            return Ok(text);
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    Err(format!("{} was not written", path.display()).into())
}

/// Real windows are asked to close in `trellis-ai`'s `desktop_actions_e2e`; these have no
/// client, so one that passes the check ends as "no such window".
#[test]
fn only_a_window_on_screen_is_closed() -> TestResult {
    let mut config = TrellisConfig::default();
    config.ai.actions.allow = ActionGroup::ALL.to_vec();
    let mut desk = Desk::new("close", config)?;
    let id = desk.map("a");
    let close = DesktopAction::CloseWindow { window_id: id };
    desk.act(&switch(0b10))?;
    assert_eq!(desk.code(&close), Some(ActionErrorCode::Invalid));
    desk.act(&switch(0b1))?;
    assert_eq!(desk.code(&close), Some(ActionErrorCode::NotFound));
    Ok(())
}

#[test]
fn only_known_applications_start_and_without_a_shell() -> TestResult {
    let mut desk = Desk::new("launch", TrellisConfig::default())?;
    let out = desk.dir.join("out");
    let app = desk.script(
        "app",
        &format!(
            "{{ printf '%s|' \"$@\"; echo; echo \"$WAYLAND_DISPLAY $XDG_RUNTIME_DIR\"; echo end; }} > '{}'",
            out.display()
        ),
    )?;
    let apps = desk.dir.join("applications");
    std::fs::create_dir_all(&apps)?;
    let entry = |name: &str, exec: &str| {
        std::fs::write(
            apps.join(format!("{name}.desktop")),
            format!("[Desktop Entry]\nType=Application\nName={name}\nExec={exec}\n"),
        )
    };
    entry(
        "good",
        &format!("{} --new \"a b\" ;$(id) %U", app.display()),
    )?;
    entry("broken", "/nonexistent/program")?;
    desk.actions = ActionServer::isolated().with_app_dirs(vec![apps]);
    let launch = |id: &str| DesktopAction::LaunchApp {
        app_id: id.to_owned(),
    };

    let report = desk.act(&launch("good"))?;
    assert!(report.summary.starts_with("Started good."));
    assert_eq!(report.undo, None);
    // Its window is known by its id, and will not take the focus from the user's.
    desk.map("editor");
    let state = desk.server.state();
    assert_eq!(
        state.focus_on_map(None, "Good"),
        (false, Some("good".into()))
    );
    assert_eq!(state.focus_on_map(None, "other"), (true, None));
    let text = read_when_done(&out)?;
    let mut lines = text.lines();
    assert_eq!(lines.next(), Some("--new|a b|;$(id)|"));
    let expected = format!("wayland-act-test {}", desk.dir.display());
    assert_eq!(lines.next(), Some(expected.as_str()));

    std::fs::remove_file(&out)?;
    for (id, code) in [
        ("absent", ActionErrorCode::NotFound),
        ("broken", ActionErrorCode::Failed),
        ("../app", ActionErrorCode::Invalid),
        ("/bin/sh", ActionErrorCode::Invalid),
    ] {
        assert_eq!(desk.code(&launch(id)), Some(code), "{id}");
    }
    desk.server.freeze_spawns();
    assert_eq!(desk.code(&launch("good")), Some(ActionErrorCode::Failed));
    assert!(!out.exists());
    Ok(())
}

/// A request for the default application.
fn plain(path: &str) -> OpenRequest {
    OpenRequest {
        path: path.to_owned(),
        ..OpenRequest::default()
    }
}

impl Desk {
    fn inspect(&mut self, path: &str) -> Result<Document, ActionError> {
        self.inspect_with(plain(path))
    }

    fn inspect_with(&mut self, asked: OpenRequest) -> Result<Document, ActionError> {
        let step = DocumentStep::Inspect(asked);
        let report = self.actions.document(&mut self.server, &step)?;
        report
            .document
            .map(|document| *document)
            .ok_or_else(|| ActionError::new(ActionErrorCode::Failed, "no document"))
    }

    fn open(&mut self, document: &Document) -> ActionResult {
        let step = DocumentStep::Open(document.clone());
        self.actions.document(&mut self.server, &step)
    }

    /// An application for plain text that writes its arguments to a file, and a home folder:
    /// `(file, home, handlers)`.
    fn viewer(&self) -> Result<(PathBuf, PathBuf, Handlers), Box<dyn std::error::Error>> {
        use std::os::unix::fs::PermissionsExt as _;
        let out = self.dir.join("out");
        let script = format!("{{ printf '%s|' \"$@\"; echo end; }} > '{}'", out.display());
        let program = self.script("viewer", &script)?;
        let (apps, home) = (self.dir.join("applications"), self.dir.join("home"));
        std::fs::create_dir_all(&apps)?;
        std::fs::create_dir_all(home.join("Projects"))?;
        let private = std::fs::Permissions::from_mode(0o700);
        std::fs::set_permissions(home.join("Projects"), private)?;
        let entry = format!(
            "[Desktop Entry]\nType=Application\nName=V\nExec={} --view %f\n",
            program.display()
        );
        std::fs::write(apps.join("viewer.desktop"), entry)?;
        std::fs::write(
            apps.join("mimeinfo.cache"),
            "[MIME Cache]\ntext/plain=viewer.desktop;\n",
        )?;
        Ok((out, home, Handlers::new(&[], vec![apps])))
    }
}

/// A document inside a trusted folder opens in the user's default application, as one argument,
/// and only if it is still the one that was looked at.
#[test]
fn a_document_opens_in_the_default_application() -> TestResult {
    let mut desk = Desk::new("open", TrellisConfig::default())?;
    let (out, home, handlers) = desk.viewer()?;
    let ask = "~/Projects/a b;$(id).txt";
    let code = |found: Result<Document, ActionError>| found.err().map(|e| e.code);
    assert_eq!(code(desk.inspect(ask)), Some(ActionErrorCode::Unsupported));

    desk.actions = ActionServer::isolated().with_documents(home.clone(), handlers);
    let file = home.join("Projects/a b;$(id).txt");
    assert_eq!(code(desk.inspect(ask)), Some(ActionErrorCode::NotFound));
    assert!(home.join("TrellisWorkspace").is_dir(), "made on first use");
    std::fs::write(&file, "hi")?;
    let document = desk.inspect(ask)?;
    let real = file.canonicalize()?.display().to_string();
    assert_eq!((&document.path, document.app.as_str()), (&real, "viewer"));
    assert_eq!(document.risk, DocumentRisk::None);
    std::fs::write(home.join("Projects/t.csv"), "1,=2")?;
    let table = desk.inspect("~/Projects/t.csv")?;
    assert_eq!(table.risk, DocumentRisk::Formulas, "to warn the user of");
    std::fs::write(home.join("Projects/p.txt"), "![](HTTPS://e.org/?q=x)")?;
    let pictures = desk.inspect("~/Projects/p.txt")?;
    assert_eq!(pictures.risk, DocumentRisk::RemotePictures);
    // As an action it is refused: nobody would have asked the user.
    let action = DesktopAction::OpenDocument {
        path: ask.to_owned(),
    };
    assert_eq!(desk.code(&action), Some(ActionErrorCode::Unsupported));
    std::thread::sleep(Duration::from_millis(200));
    assert!(!out.exists(), "looking opens nothing");

    let report = desk.open(&document)?;
    assert!(
        report.summary.contains("a b;$(id).txt in viewer"),
        "{}",
        report.summary
    );
    assert_eq!(read_when_done(&out)?, format!("--view|{real}|end\n"));

    // Its window will not take the focus from the user's.
    desk.map("editor");
    assert!(!desk.server.state().focus_on_map(None, "viewer").0);

    std::fs::remove_file(&out)?;
    std::fs::write(home.join("secret.txt"), "secret")?;
    let outside = desk.inspect("~/secret.txt");
    assert_eq!(code(outside), Some(ActionErrorCode::NotFound));
    // Anything about it is not what the user was asked about.
    for other in [
        Document {
            app: "other".to_owned(),
            ..document.clone()
        },
        Document {
            risk: DocumentRisk::Office,
            ..document.clone()
        },
        Document {
            stamp: "1".to_owned(),
            ..document.clone()
        },
    ] {
        let opened = desk.open(&other).map_err(|e| e.code);
        assert_eq!(opened.err(), Some(ActionErrorCode::Failed), "{other:?}");
    }
    // Changed while a card waited: another text of the same kind and length.
    std::fs::write(&file, "ho")?;
    assert_eq!(
        desk.open(&document).err().map(|e| e.code),
        Some(ActionErrorCode::Failed)
    );
    let mut config = TrellisConfig::default();
    config
        .ai
        .actions
        .allow
        .retain(|group| *group != ActionGroup::Open);
    desk.server.state_mut().apply_config(config)?;
    assert_eq!(code(desk.inspect(ask)), Some(ActionErrorCode::NotAllowed));
    let opened = desk.open(&document).err().map(|e| e.code);
    assert_eq!(opened, Some(ActionErrorCode::NotAllowed));
    std::thread::sleep(Duration::from_millis(200));
    assert!(!out.exists(), "nothing else was started");
    Ok(())
}

/// A folder opens in the application asked for, with its options, and only as it was looked at.
#[test]
fn a_folder_opens_in_a_listed_application() -> TestResult {
    let mut desk = Desk::new("open-folder", TrellisConfig::default())?;
    let (_, home, handlers) = desk.viewer()?;
    std::fs::create_dir_all(home.join("Documents"))?;
    std::fs::write(
        desk.dir.join("applications/foot.desktop"),
        "[Desktop Entry]\nType=Application\nName=Foot\nExec=foot\n",
    )?;
    desk.actions = ActionServer::isolated().with_documents(home, handlers);
    let asked = OpenRequest {
        app: Some("foot".to_owned()),
        options: vec!["--maximized".to_owned()],
        ..plain("~/Documents")
    };
    let folder = desk.inspect_with(asked.clone())?;
    assert_eq!(folder.how, trellis_proto::documents::OpenAs::Shell);
    // Anything about it that differs is not what the user was asked about.
    for other in [
        Document {
            app_name: "Other".to_owned(),
            ..folder.clone()
        },
        Document {
            how: trellis_proto::documents::OpenAs::Folder,
            ..folder.clone()
        },
        Document {
            place: trellis_proto::documents::DocumentPlace::Trusted,
            ..folder.clone()
        },
    ] {
        let opened = desk.open(&other).map_err(|e| e.code);
        assert_eq!(opened.err(), Some(ActionErrorCode::Failed), "{other:?}");
    }
    // The user types in such a window. That is no reason against another one of its own.
    desk.map("foot");
    desk.server.freeze_spawns();
    let why = desk.open(&folder).err().map(|e| e.message);
    assert!(why.is_some_and(|why| why.contains("reloading")));
    let mut config = TrellisConfig::default();
    config
        .ai
        .actions
        .allow
        .retain(|group| *group != ActionGroup::Open);
    desk.server.state_mut().apply_config(config)?;
    let refused = desk.inspect_with(asked).err().map(|e| e.code);
    assert_eq!(refused, Some(ActionErrorCode::NotAllowed));
    Ok(())
}

/// The last look, just before the application starts.
#[test]
fn a_document_that_changed_at_the_last_moment_does_not_open() -> TestResult {
    let mut desk = Desk::new("open-late", TrellisConfig::default())?;
    let (out, home, handlers) = desk.viewer()?;
    let ask = "~/Projects/a.txt";
    let file = home.join("Projects/a.txt");
    std::fs::write(home.join("secret.txt"), "secret")?;
    std::fs::write(&file, "ho")?;
    // Changed, then swapped, between the last look and the start.
    let opening = open_document::prepare(&home, &handlers, &plain(ask))?;
    std::fs::write(&file, "hi")?;
    let started = desk
        .actions
        .start(&mut desk.server, &Launch::Document(&opening));
    assert_eq!(started.map_err(|e| e.code), Err(ActionErrorCode::Failed));
    let opening = open_document::prepare(&home, &handlers, &plain(ask))?;
    std::fs::remove_file(&file)?;
    std::os::unix::fs::symlink(home.join("secret.txt"), &file)?;
    let started = desk
        .actions
        .start(&mut desk.server, &Launch::Document(&opening));
    assert_eq!(started.map_err(|e| e.code), Err(ActionErrorCode::Failed));
    std::thread::sleep(Duration::from_millis(200));
    assert!(!out.exists(), "nothing was started");
    // Unchanged it does start.
    std::fs::remove_file(&file)?;
    std::fs::write(&file, "hi")?;
    let opening = open_document::prepare(&home, &handlers, &plain(ask))?;
    desk.actions
        .start(&mut desk.server, &Launch::Document(&opening))?;
    assert!(read_when_done(&out)?.ends_with("a.txt|end\n"));
    Ok(())
}

/// "Open btop": the entry says `Terminal=true`, and a real `foot` opens a window running it.
#[test]
fn a_terminal_program_opens_in_a_terminal_of_its_own() -> TestResult {
    if trellis_proto::terminals::usual().program() != TERMINAL
        || !program_on_path(TERMINAL, std::env::var_os("PATH").as_deref())
    {
        return Ok(());
    }
    let mut desk = Desk::new("terminal", TrellisConfig::default())?;
    let out = desk.dir.join("out");
    let program = desk.script(
        "monitor",
        &format!("{{ tty; echo end; }} > '{}'; exec sleep 60", out.display()),
    )?;
    let apps = desk.dir.join("applications");
    std::fs::create_dir_all(&apps)?;
    std::fs::write(
        apps.join("monitor.desktop"),
        format!(
            "[Desktop Entry]\nType=Application\nName=Monitor\nTerminal=true\nExec={}\n",
            program.display()
        ),
    )?;
    desk.actions = ActionServer::isolated().with_app_dirs(vec![apps]);
    desk.act(&DesktopAction::LaunchApp {
        app_id: "monitor".to_owned(),
    })?;
    let deadline = Instant::now() + Duration::from_secs(10);
    while desk.wm().windows.is_empty() && Instant::now() < deadline {
        desk.server.pump_once()?;
        desk.server.send_frame_callbacks()?;
        std::thread::sleep(Duration::from_millis(5));
    }
    let windows = desk.wm().windows;
    assert_eq!(windows.len(), 1);
    assert_eq!(windows.first().map(|w| w.app_id.as_str()), Some(TERMINAL));
    let text = read_when_done(&out)?;
    assert!(text.starts_with("/dev/pts/"), "not in a terminal: {text}");
    Ok(())
}

#[test]
fn launched_apps_get_their_own_kind_of_scope() {
    let scope = scope_name(SCOPE_PREFIX, "org.kde.dolphin", 7);
    assert_eq!(
        scope,
        "app-trellisai-org.kde.dolphin-0000000000000007.scope"
    );
    // Not one the session restarts by itself after a reload.
    assert!(!crate::autostart::cgroup_is_trellis_app_scope(&format!(
        "0::/user.slice/app.slice/{scope}\n"
    )));
    // But one the compositor recognizes a window's process by.
    let ours = format!("0::/user.slice/user-1000.slice/app.slice/{scope}\n");
    assert_eq!(scope_in_cgroup(&ours, SCOPE_PREFIX), Some(scope.clone()));
    for other in [
        "",
        "0::/user.slice/app.slice/app-trellis-foot-0000000000000007.scope\n",
        "0::/user.slice/app.slice/app-trellisai-foot-1.service\n",
        &format!("1:name=systemd:/{scope}\n"),
    ] {
        assert_eq!(scope_in_cgroup(other, SCOPE_PREFIX), None, "{other}");
    }
    let app = InstalledApp {
        id: "btop".to_owned(),
        name: "btop".to_owned(),
        description: String::new(),
        argv: vec!["btop".to_owned()],
        terminal: true,
        is_terminal: false,
        window_class: None,
    };
    let wrapper = ["w".to_owned()];
    assert_eq!(
        app_command(&app, &wrapper, Some(&Terminal::new("foot"))),
        ["w", "foot", "-e", "btop"]
    );
    // With sessions it survives a reload, like one picked in the launcher.
    assert_eq!(
        app_command(&app, &wrapper, None),
        [
            "w",
            "trellis-comp",
            "--run-in-terminal",
            "--title=btop",
            "--",
            "btop"
        ]
    );
    let window_app = InstalledApp {
        terminal: false,
        is_terminal: false,
        window_class: None,
        ..app
    };
    assert_eq!(app_command(&window_app, &wrapper, None), ["w", "btop"]);
}

#[test]
fn levels_are_set_by_the_media_key_tools_and_their_failure_is_told() -> TestResult {
    let mut desk = Desk::new("levels", TrellisConfig::default())?;
    let log = desk.dir.join("calls");
    let tool = desk.script("tool", &format!("echo \"$@\" >> '{}'", log.display()))?;
    let failing = desk.script("failing", "exit 3")?;
    desk.actions = ActionServer::isolated().with_level_tools(tool.clone(), tool);
    let volume = DesktopAction::SetVolume { percent: 40 };
    assert_eq!(desk.act(&volume)?.summary, "The volume is 40%.");
    desk.act(&DesktopAction::SetBrightness { percent: 55 })?;
    assert_eq!(
        std::fs::read_to_string(&log)?,
        "set-volume -l 1.0 @DEFAULT_AUDIO_SINK@ 40%\n\
         -q set 55%\n"
    );
    let missing = desk.dir.join("missing");
    desk.actions = ActionServer::isolated().with_level_tools(failing, missing);
    assert_eq!(desk.code(&volume), Some(ActionErrorCode::Failed));
    assert_eq!(
        desk.code(&DesktopAction::SetBrightness { percent: 55 }),
        Some(ActionErrorCode::Failed)
    );
    Ok(())
}

#[test]
fn a_hanging_tool_is_given_up_on() -> TestResult {
    let mut change = LevelChange {
        id: 1,
        child: Command::new("sleep").arg("60").spawn()?,
        summary: String::new(),
        deadline: Instant::now(),
    };
    let result = poll_level(&mut change).ok_or("still waiting")?;
    assert_eq!(result.err().map(|e| e.code), Some(ActionErrorCode::Failed));
    assert!(change.child.try_wait()?.is_some(), "it was killed");
    Ok(())
}

/// A desk that may run commands, in a fake `foot` that writes down how it was started.
fn command_desk(
    name: &str,
) -> Result<(Desk, PathBuf, TerminalCommand), Box<dyn std::error::Error>> {
    let mut config = TrellisConfig::default();
    config.ai.actions.allow = vec![ActionGroup::Terminal];
    let mut desk = Desk::new(name, config)?;
    let out = desk.dir.join("out");
    let foot = desk.script(
        "foot",
        &format!(
            "{{ pwd; printf '%s\\n' \"$@\"; echo end; }} > '{}'",
            out.display()
        ),
    )?;
    desk.server
        .set_command_programs(foot.display().to_string(), "/bin/sh".to_owned());
    let what = TerminalCommand {
        command: "echo \"a b\" > 'c d'".to_owned(),
        dir: std::fs::canonicalize(&desk.dir)?.display().to_string(),
    };
    Ok((desk, out, what))
}

#[test]
fn an_approved_command_opens_a_new_terminal_in_its_folder() -> TestResult {
    let (mut desk, out, what) = command_desk("command")?;
    run_command(&mut desk.server, &what)?;
    let text = read_when_done(&out)?;
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.first(), Some(&what.dir.as_str()));
    assert_eq!(
        lines.get(lines.len().saturating_sub(4)..),
        Some(&["/bin/sh", "-c", what.command.as_str(), "end"][..])
    );
    Ok(())
}

#[test]
fn a_command_is_checked_once_more_as_it_starts() -> TestResult {
    let (mut desk, out, what) = command_desk("command-refused")?;
    let code = |desk: &mut Desk, what: &TerminalCommand| {
        run_command(&mut desk.server, what).err().map(|e| e.code)
    };
    let two_lines = TerminalCommand {
        command: "ls\nrm x".to_owned(),
        ..what.clone()
    };
    assert_eq!(code(&mut desk, &two_lines), Some(ActionErrorCode::Invalid));
    let nowhere = TerminalCommand {
        dir: "/nonexistent".to_owned(),
        ..what.clone()
    };
    assert_eq!(code(&mut desk, &nowhere), Some(ActionErrorCode::Failed));
    desk.server.freeze_spawns();
    assert_eq!(code(&mut desk, &what), Some(ActionErrorCode::Failed));
    desk.server.unfreeze_spawns();

    let mut config = TrellisConfig::default();
    config.ai.actions.allow = ActionGroup::DEFAULT.to_vec();
    desk.server.state_mut().core.apply_config(config.clone())?;
    assert_eq!(code(&mut desk, &what), Some(ActionErrorCode::NotAllowed));
    config.ai.actions.allow = ActionGroup::ALL.to_vec();
    desk.server.state_mut().core.apply_config(config)?;

    let gate = desk.server.state_mut().core.privacy_gate_mut();
    let _ = gate.toggle_user_hotkey();
    assert_eq!(
        code(&mut desk, &what),
        Some(ActionErrorCode::PrivacyBlackout)
    );
    let gate = desk.server.state_mut().core.privacy_gate_mut();
    let _ = gate.toggle_user_hotkey();
    desk.server.state_mut().lock_without_blackout();
    assert_eq!(code(&mut desk, &what), Some(ActionErrorCode::Locked));
    std::thread::sleep(Duration::from_millis(100));
    assert!(!out.exists(), "nothing started");
    Ok(())
}

/// A real `foot`, in which the command itself changes the application id (OSC 176) to pass for
/// an application, which a reload would start again with all its arguments.
#[test]
fn a_reload_never_runs_a_command_again() -> TestResult {
    let path = std::env::var_os("PATH");
    if !program_on_path(TERMINAL, path.as_deref()) {
        return Ok(());
    }
    let (mut desk, _, mut what) = command_desk("command-reload")?;
    let out = desk.dir.join("ran");
    what.command = format!(
        "printf '\\033]176;odd\\007'; echo x >> '{}'; sleep 60",
        out.display()
    );
    desk.server
        .set_command_programs(TERMINAL.to_owned(), "/bin/sh".to_owned());
    run_command(&mut desk.server, &what)?;
    let deadline = Instant::now() + Duration::from_secs(10);
    let odd = |desk: &Desk| desk.wm().windows.iter().any(|w| w.app_id == "odd");
    while !(odd(&desk) && out.exists()) && Instant::now() < deadline {
        desk.server.pump_once()?;
        desk.server.send_frame_callbacks()?;
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(odd(&desk), "{:?}", desk.wm().windows);
    let saved = desk.server.build_reload_checkpoint();
    assert_eq!(saved.apps, []);
    assert_eq!(saved.terminals.len(), 1);
    assert!(!serde_json::to_string(&saved)?.contains("sleep 60"));
    Ok(())
}
