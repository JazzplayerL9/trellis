//! Commands the AI proposes, with the real panel, a real supervisor and the real compositor
//! path to a (fake) terminal. The test plays the AI: it has the question's token from the fake
//! `trellis-ai`, exactly as `trellis-desktop-mcp` would.

use std::io::{BufRead as _, BufReader, Write as _};
use std::os::unix::fs::PermissionsExt as _;
use std::os::unix::net::UnixStream;
use std::process::{Child, Command, Stdio};

use trellis_comp::ai_actions::ActionServer;
use trellis_comp::open_document::handler::Handlers;
use trellis_comp::supervisor_bridge::SupervisorBridge;
use trellis_proto::ai_events::{AiEvent, MemoryOp, encode_line};
use trellis_proto::config::RgbaColor;
use trellis_proto::confirm::{ConfirmEvent, ConfirmLogEntry, is_question_token};
use trellis_proto::documents::OpenRequest;
use trellis_proto::ipc::{decode_frame, encode_frame};
use trellis_proto::{
    ActionError, ActionErrorCode, ActionGroup, ActionResult, CURRENT_PROTOCOL_VERSION, ClientRole,
    IpcRequest, IpcResponse, SupervisorEvent,
};
use trellis_rhai_host::{NewWidget, WidgetStore};
use trellis_supervisor::SupervisorBroker;
use trellis_supervisor::actions::{ActionDesk, ActionLog};
use trellis_supervisor::consent::Consent;
use trellis_supervisor::role_verify::{RoleVerifier, exe_matches_role};
use trellis_supervisor::server::{bind_socket, serve_with_verifier};

use super::*;

#[path = "idle.rs"]
mod idle;
#[path = "live_settings.rs"]
mod live_settings;
// The stand-in microphone is a variable that release builds do not read.
#[cfg(debug_assertions)]
#[path = "quiet.rs"]
mod quiet;
// The stand-in microphone is a variable that release builds do not read.
#[cfg(debug_assertions)]
#[path = "spoken.rs"]
mod spoken;

const CONFIG: &str = "[ai.actions]\nallow = [\"terminal\"]\n\
                      [ai.voice]\nenabled = true\ncommand = [\"DIR/say\", \"{text}\"]\n\
                      engine_command = [\"DIR/engine\"]\nmodel = \"DIR/heard\"\n";
const COMMAND: &str = "sudo echo \"a b\" > 'c d'";
/// A little more than what the panel waits before a decision counts.
pub const SETTLED: Duration = Duration::from_millis(1_300);

pub struct Desk {
    pub(super) h: Harness,
    stop: Arc<AtomicBool>,
    ticks: Option<JoinHandle<()>>,
    widgets: Option<Child>,
    broker: SupervisorBroker,
    runtime: tokio::runtime::Runtime,
}

impl Drop for Desk {
    fn drop(&mut self) {
        if let Some(mut widgets) = self.widgets.take() {
            let _ = widgets.kill();
            let _ = widgets.wait();
        }
        self.stop.store(true, Ordering::Release);
        if let Some(ticks) = self.ticks.take() {
            let _ = ticks.join();
        }
    }
}

fn hung_up(error: &std::io::Error) -> bool {
    use std::io::ErrorKind::{BrokenPipe, ConnectionReset};
    matches!(error.kind(), BrokenPipe | ConnectionReset)
}

impl Desk {
    /// Everything running, with a slow question asked in the open panel.
    fn start(label: &str) -> Result<Self, Box<dyn std::error::Error>> {
        Self::start_beside(label, false)
    }

    /// The same, with a window (the note popup) open since before the panel if `window`.
    fn start_beside(label: &str, window: bool) -> Result<Self, Box<dyn std::error::Error>> {
        let desk = Self::start_allowing(label, window, ActionGroup::Terminal)?;
        assert!(wait_until(|| is_question_token(&desk.token())));
        Ok(desk)
    }

    /// The same, with a config that allows the AI only `group`.
    pub(super) fn start_allowing(
        label: &str,
        window: bool,
        group: ActionGroup,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let config = CONFIG.replace("terminal", &group.to_string());
        let desk = Self::running(label, &config, vec![group])?;
        if window {
            desk.h.press(KeyModifiers::SUPER, KeySymbol::Letter('n'))?;
            assert!(wait_until(|| desk.h.note_focused()));
            thread::sleep(Duration::from_millis(250));
        }
        desk.h.open()?;
        assert!(wait_until(|| desk.h.is_lit()));
        desk.h.ask_slowly()?;
        Ok(desk)
    }

    /// Everything running, with nothing asked yet. `config` is the panel's.
    pub(super) fn running(
        label: &str,
        config: &str,
        allow: Vec<ActionGroup>,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let h = Harness::start(label, config, REPLY)?;
        let mut config = TrellisConfig::default();
        config.ai.actions.allow = allow;
        let at = h.dir.display();
        // Never the installed one, which keeps notes in the user's own workshop.
        config.workshop.note_command = format!("{at}/workshop");
        let foot = h.dir.join("foot");
        install_executable(
            &foot,
            format!(
                "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{at}/ran.t'; mv '{at}/ran.t' '{at}/ran'\n"
            )
            .as_bytes(),
        )?;

        let socket = h.dir.join("trellis/supervisor.sock");
        let home = h.dir.display().to_string();
        let consent = Consent::new(h.dir.join("consent"));
        let broker = SupervisorBroker::new(config.clone()).with_actions(
            ActionDesk::with_log(ActionLog::new(h.dir.join("audit")))
                .with_confirm(|desk| desk.with_dir(Some(home)).with_consent(consent)),
        );
        // The compositor and the AI are this test; the panel passes the production check.
        let me = std::env::current_exe()?;
        let verifier = RoleVerifier::with_exe_policy(move |role, exe| {
            if role == ClientRole::Shell {
                exe_matches_role(role, exe)
            } else {
                exe == me
            }
        });
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()?;
        let guard = runtime.enter();
        let serving = serve_with_verifier(
            bind_socket(&socket)?,
            socket.clone(),
            broker.clone(),
            verifier,
        );
        runtime.spawn(async move {
            let _ = serving.await;
        });
        drop(guard);

        {
            let mut srv = h.srv.lock().map_err(|_| "compositor mutex poisoned")?;
            srv.state_mut().apply_config(config)?;
            srv.set_command_programs(foot.display().to_string(), "/bin/sh".to_owned());
        }
        let mut bridge = SupervisorBridge::spawn(socket);
        let mut actions = ActionServer::isolated().with_documents(
            h.dir.clone(),
            Handlers::new(&[], vec![h.dir.join("applications")]),
        );
        let stop = Arc::new(AtomicBool::new(false));
        let (srv, stopping) = (Arc::clone(&h.srv), Arc::clone(&stop));
        let ticks = thread::spawn(move || {
            while !stopping.load(Ordering::Acquire) {
                if let Ok(mut srv) = srv.lock() {
                    let privacy = srv.state().core.privacy_gate().state();
                    bridge.publish_if_changed(&srv.bar_state(), &privacy);
                    actions.tick(&mut srv, &mut bridge);
                }
                thread::sleep(Duration::from_millis(3));
            }
        });
        Ok(Self {
            h,
            stop,
            ticks: Some(ticks),
            widgets: None,
            broker,
            runtime,
        })
    }

    pub(super) fn token(&self) -> String {
        self.h.lines("token").concat()
    }

    /// Proposes `command` for the question named `token`, as the desktop server does. In a
    /// blackout the supervisor hangs up, before or after the request is sent.
    fn propose_for(
        &self,
        token: &str,
        command: &str,
    ) -> Result<ActionResult, Box<dyn std::error::Error>> {
        self.ask_as_ai(IpcRequest::ProposeCommand {
            question: token.to_owned(),
            command: command.to_owned(),
        })
    }

    /// Sends `request` as the desktop server does.
    fn ask_as_ai(&self, request: IpcRequest) -> Result<ActionResult, Box<dyn std::error::Error>> {
        let mut stream = UnixStream::connect(self.h.dir.join("trellis/supervisor.sock"))?;
        stream.set_read_timeout(Some(WAIT))?;
        for request in [
            IpcRequest::Hello {
                role: ClientRole::AiActions,
                protocol_version: CURRENT_PROTOCOL_VERSION,
            },
            request,
        ] {
            match stream.write_all(encode_frame(&request)?.as_bytes()) {
                Err(e) if hung_up(&e) => return Ok(Err(ActionError::blackout())),
                sent => sent?,
            }
        }
        for line in BufReader::new(stream).lines() {
            let line = match line {
                Err(e) if hung_up(&e) => return Ok(Err(ActionError::blackout())),
                line => line?,
            };
            match decode_frame(&line)? {
                SupervisorEvent::Response(IpcResponse::Action(result)) => return Ok(result),
                SupervisorEvent::Response(IpcResponse::Error { .. })
                | SupervisorEvent::PrivacyBlackoutDisconnect => {
                    return Ok(Err(ActionError::blackout()));
                }
                _ => {}
            }
        }
        Err("no answer".into())
    }

    /// Notes in `folder`, and an application for them that writes down what it opened.
    pub(super) fn with_notes(&self, folder: &str, names: &[&str]) -> TestResult {
        let dir = &self.h.dir;
        let (folder, apps) = (dir.join(folder), dir.join("applications"));
        std::fs::create_dir_all(&folder)?;
        std::fs::create_dir_all(&apps)?;
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o700))?;
        for name in names {
            std::fs::write(folder.join(name), "# Notes")?;
        }
        let viewer = dir.join("viewer");
        let opened = dir.join("viewed");
        install_executable(
            &viewer,
            format!("#!/bin/sh\necho \"$1\" >> '{}'\n", opened.display()).as_bytes(),
        )?;
        std::fs::write(
            apps.join("viewer.desktop"),
            format!(
                "[Desktop Entry]\nType=Application\nName=V\nExec={} %f\n",
                viewer.display()
            ),
        )?;
        std::fs::write(
            apps.join("mimeinfo.cache"),
            "[MIME Cache]\ntext/markdown=viewer.desktop;\n",
        )?;
        Ok(())
    }

    /// Asks to open `path` in answer to the question on screen.
    pub(super) fn open(&self, path: &str) -> Result<ActionResult, Box<dyn std::error::Error>> {
        self.ask_as_ai(IpcRequest::OpenDocument {
            question: self.token(),
            what: OpenRequest {
                path: path.to_owned(),
                ..OpenRequest::default()
            },
        })
    }

    /// Asks to open `path` until the panel's line to the supervisor is there, and waits for the
    /// card.
    pub(super) fn open_with_card(&self, path: &str) {
        let mut last = None;
        let asked = wait_until(|| {
            last = self.open(path).ok();
            matches!(last, Some(Ok(_)))
        });
        assert!(asked, "{last:?}");
        assert!(wait_until(|| self.shows_card()), "{last:?}");
    }

    /// Whether nothing can be proposed for the question named `token` any more.
    fn is_over(&self, token: &str) -> bool {
        self.propose_for(token, "ls")
            .is_ok_and(|told| told.is_err_and(|e| e.code == ActionErrorCode::Unsupported))
    }

    /// Proposes [`COMMAND`] and waits until the panel shows it. The panel's connection may
    /// need a moment after the question was sent.
    fn propose(&self) {
        let token = self.token();
        let mut last = None;
        let shown = wait_until(|| {
            last = self.propose_for(&token, COMMAND).ok();
            matches!(last, Some(Ok(_)))
        });
        assert!(shown, "{last:?}");
        assert!(wait_until(|| self.shows_card()), "the card is drawn");
    }

    /// The command's box has the colour of a code block; the reply is still being waited for.
    pub(super) fn shows_card(&self) -> bool {
        self.h.count(code_background()) > 1_000
    }

    /// The middle of Run and of Cancel on the 1280 px wide output: the two boxes in the first
    /// rows below the command that hold two.
    fn buttons(&self) -> Result<[(f64, f64); 2], Box<dyn std::error::Error>> {
        let found = self.boxes(true, 2)?;
        <[(f64, f64); 2]>::try_from(found).map_err(|_| "two buttons".into())
    }

    /// The middles of the boxes in the first rows that hold `count` of them, below the exact
    /// text of the card if `card`.
    pub(super) fn boxes(
        &self,
        card: bool,
        count: usize,
    ) -> Result<Vec<(f64, f64)>, Box<dyn std::error::Error>> {
        let surface = theme().panel_surface();
        let surface = [surface.r(), surface.g(), surface.b()];
        let buffer = self
            .h
            .srv
            .lock()
            .map_err(|_| "compositor mutex poisoned")?
            .chat_panel_buffer()
            .ok_or("no panel")?
            .clone();
        let (width, code) = (usize::try_from(buffer.width)?, code_background());
        let rows: Vec<&[[u8; 4]]> = buffer.rgba.as_chunks::<4>().0.chunks(width).collect();
        let below = if card {
            rows.iter()
                .rposition(|row| row.iter().any(|p| p.starts_with(&code)))
                .ok_or("no command")?
        } else {
            0
        };
        for (y, row) in rows.iter().enumerate().skip(below) {
            let mut boxes = Vec::new();
            let mut x = 0;
            for run in row.chunk_by(|a, b| a == b) {
                if run.len() > 20 && run.first().is_some_and(|p| p.starts_with(&surface)) {
                    boxes.push(x + run.len() / 2);
                }
                x += run.len();
            }
            if boxes.len() == count {
                let at = |x: usize| -> Result<(f64, f64), Box<dyn std::error::Error>> {
                    let left = 1_280 - width;
                    let y = f64::from(u32::try_from(y)?) + 4.0;
                    Ok((f64::from(u32::try_from(left + x)?), y))
                };
                return boxes.into_iter().map(at).collect();
            }
        }
        Err("no buttons".into())
    }

    /// Starts the real widget process with one floating widget, and waits until it has drawn.
    fn float_a_widget(&mut self) -> TestResult {
        let dir = &self.h.dir;
        // The widget process takes no other runtime directory.
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
        let store = WidgetStore::open(
            &dir.join("data/trellis/tools.db"),
            &dir.join("config/trellis/sprouts"),
        )?;
        let widget = store.create(
            NewWidget {
                title: "Note",
                description: "",
                script: "ui_column([ui_label(\"Press Ctrl+Enter\"), ui_label(\"to go on\")])",
            },
            chrono::Utc::now(),
        )?;
        store.set_on_top(widget.id, true)?;
        let commits = || {
            let srv = self.h.srv.lock().ok()?;
            Some(srv.state().perf_stats().shm_commits)
        };
        let before = commits();
        let child = Command::new(env!("CARGO_BIN_EXE_trellis-shell"))
            .arg("--widgets")
            .arg("--socket")
            .arg(dir.join("trellis/supervisor.sock"))
            .arg("--wayland-socket")
            .arg(dir.join("wayland-trellis-chat-0"))
            .env_clear()
            .env("HOME", dir)
            .env("XDG_RUNTIME_DIR", dir)
            .env("XDG_CONFIG_HOME", dir.join("config"))
            .env("XDG_DATA_HOME", dir.join("data"))
            .stdin(Stdio::null())
            .spawn()?;
        let drawn = wait_until(|| commits() > before);
        self.widgets = Some(child);
        assert!(drawn, "the widget is drawn");
        thread::sleep(Duration::from_millis(300));
        Ok(())
    }

    /// How many of the panel's pixels are not what is on the screen in their place.
    fn covered(&self) -> Result<usize, Box<dyn std::error::Error>> {
        let srv = self.h.srv.lock().map_err(|_| "compositor mutex poisoned")?;
        let panel = srv.chat_panel_buffer().ok_or("no panel")?.clone();
        let bg = theme().background;
        let bg = RgbaColor {
            r: bg.r(),
            g: bg.g(),
            b: bg.b(),
            a: 255,
        };
        let mut screen = Framebuffer::new(1_280, 720, bg);
        srv.state().composite_shm_overlays(&mut screen);
        drop(srv);
        // It is at the right and bottom edges.
        let (left, top) = (1_280 - panel.width, 720 - panel.height);
        let pixels = panel.rgba.as_chunks::<4>().0;
        let differs = |(at, [r, g, b, _]): (u32, &[u8; 4])| {
            screen
                .get_pixel(left + at % panel.width, top + at / panel.width)
                .is_some_and(|p| (p.r, p.g, p.b) != (*r, *g, *b))
        };
        Ok((0..).zip(pixels).filter(|p| differs(*p)).count())
    }

    /// Presses the chord that approves.
    pub(super) fn approve(&self) -> TestResult {
        self.h.chord(Some(CTRL), ENTER)
    }

    /// The reply that is still under way puts an entry on the memory review list, which
    /// Ctrl+Enter may accept if nothing else is asked, or, to `share`, a local-only entry, which
    /// takes it twice. Returns when that could be done.
    fn offer_memory(&self, share: bool) -> TestResult {
        let event = encode_line(&AiEvent::Memory {
            op: if share {
                MemoryOp::Saved
            } else {
                MemoryOp::Pending
            },
            id: Some(4),
            text: "pasted words".into(),
            local_only: share,
            undo: false,
        });
        let (part, file) = (self.h.dir.join("early.t"), self.h.dir.join("early-events"));
        std::fs::write(&part, event)?;
        std::fs::rename(&part, &file)?;
        assert!(wait_until(|| !file.exists()), "the reply said it");
        thread::sleep(SETTLED);
        Ok(())
    }

    fn ran(&self) -> bool {
        thread::sleep(Duration::from_millis(300));
        self.h.dir.join("ran").exists()
    }

    fn proposals(&self) -> Vec<ConfirmEvent> {
        self.h
            .lines("audit/proposals.jsonl")
            .iter()
            .filter_map(|l| serde_json::from_str::<ConfirmLogEntry>(l).ok())
            .map(|entry| entry.confirm_event)
            .collect()
    }

    fn withdrawn(&self) -> bool {
        wait_until(|| self.proposals().last() == Some(&ConfirmEvent::Withdrawn))
    }
}

#[test]
fn ctrl_enter_runs_exactly_what_was_shown_but_not_at_once() -> TestResult {
    let desk = Desk::start("cmd-enter")?;
    desk.propose();
    // Meant for the message box: the last key is a moment ago, or the box has text.
    desk.h.type_text("a")?;
    thread::sleep(SETTLED);
    desk.approve()?;
    assert!(!desk.ran(), "a message was being written");
    desk.h.key(BACKSPACE)?;
    desk.approve()?;
    assert!(!desk.ran(), "too soon after another key");
    assert!(desk.shows_card());

    thread::sleep(SETTLED);
    desk.approve()?;
    assert!(wait_until(|| desk.h.dir.join("ran").exists()), "it runs");
    let ran = desk.h.lines("ran");
    assert_eq!(ran.last().map(String::as_str), Some(COMMAND));
    assert!(wait_until(|| !desk.shows_card()));
    std::fs::remove_file(desk.h.dir.join("ran"))?;
    thread::sleep(SETTLED);
    desk.approve()?;
    assert!(!desk.ran(), "once");
    Ok(())
}

/// While a command waits Ctrl+Enter is for it alone, and what memory offered before or
/// meanwhile is not one press away afterwards.
#[test]
fn one_press_never_answers_for_memory_too() -> TestResult {
    let desk = Desk::start("cmd-memory")?;
    let asked = || desk.h.lines("asked");
    for share in [false, true] {
        desk.offer_memory(share)?;
        if share {
            // The first of two: the user is about to press it again.
            desk.approve()?;
        }
        desk.propose();
        // The card takes clicks only, however long it is there.
        for _ in 0..2 {
            thread::sleep(SETTLED);
            desk.approve()?;
            assert!(!desk.ran(), "that press was for memory");
            assert!(desk.shows_card());
        }
        let [run, _] = desk.buttons()?;
        desk.h.click(run)?;
        assert!(wait_until(|| desk.h.dir.join("ran").exists()));
        std::fs::remove_file(desk.h.dir.join("ran"))?;
        thread::sleep(SETTLED);
        desk.approve()?;
        assert!(!desk.ran());
        assert_eq!(asked().len(), 1, "offered before: {:?}", asked());
    }

    desk.propose();
    desk.offer_memory(false)?;
    desk.h.key(ESCAPE)?;
    assert!(wait_until(|| !desk.shows_card()));
    thread::sleep(SETTLED);
    desk.approve()?;
    assert!(!desk.ran());
    assert_eq!(asked().len(), 1, "offered meanwhile: {:?}", asked());

    // One that comes later is offered as usual.
    desk.offer_memory(false)?;
    // It counts once the offer was on the screen for a moment, which a busy machine delays.
    assert!(
        press_until(|| desk.approve(), || asked().len() == 2),
        "{:?}",
        asked()
    );
    let last = asked().pop();
    assert_eq!(last.as_deref(), Some("memory accept 4|pasted words"));
    assert!(!desk.ran());
    Ok(())
}

/// Enter is for messages: whoever sends one more must not find that it ran something.
#[test]
fn plain_enter_never_approves() -> TestResult {
    let desk = Desk::start("cmd-plain")?;
    desk.propose();
    for _ in 0..2 {
        thread::sleep(SETTLED);
        desk.h.key(ENTER)?;
        assert!(!desk.ran());
        assert!(desk.shows_card(), "and does not cancel");
    }
    assert_eq!(desk.proposals(), [ConfirmEvent::Proposed]);
    Ok(())
}

/// The keys used just before the panel got the keyboard back were for something else.
#[test]
fn ctrl_enter_waits_after_the_keyboard_came_back() -> TestResult {
    let desk = Desk::start_beside("cmd-focus", true)?;
    desk.h.click(desk.h.note_middle()?)?;
    assert!(wait_until(|| !desk.h.is_lit()));
    desk.propose();
    thread::sleep(SETTLED);
    // Even on Run the click only turns to the panel.
    let [run, _] = desk.buttons()?;
    desk.h.click(run)?;
    assert!(!desk.ran(), "the panel did not have the keyboard");
    assert!(desk.shows_card());
    desk.approve()?;
    assert!(!desk.ran(), "too soon");
    thread::sleep(SETTLED);
    desk.approve()?;
    assert!(wait_until(|| desk.h.dir.join("ran").exists()));
    Ok(())
}

/// The power menu takes the keys: none of them decides about the command, nor does one pressed
/// just after the menu closed. (It does not reach the panel on this screen; that such a menu is
/// in front where they meet is tested in `trellis-comp`'s `layer_shell_e2e`.)
#[test]
fn keys_for_the_power_menu_are_not_for_the_card() -> TestResult {
    let desk = Desk::start("cmd-power")?;
    {
        let mut srv = desk.h.srv.lock().map_err(|_| "compositor mutex poisoned")?;
        srv.set_power_menu_program(env!("CARGO_BIN_EXE_trellis-shell"));
        srv.set_locker_program("/bin/true");
    }
    desk.propose();
    thread::sleep(SETTLED);
    let on_screen = || {
        let srv = desk.h.srv.lock();
        srv.is_ok_and(|srv| srv.power_menu_buffer().is_some())
    };
    let press_in_menu = |key| -> TestResult {
        desk.h.press(KeyModifiers::SUPER, KeySymbol::Escape)?;
        assert!(wait_until(on_screen), "the menu is open");
        thread::sleep(SETTLED);
        desk.h.chord(Some(CTRL), key)?;
        assert!(wait_until(|| !on_screen()), "the menu took the key");
        Ok(())
    };
    // Escape closes the menu, not the card.
    let [run, _] = desk.buttons()?;
    press_in_menu(ESCAPE)?;
    // Nor does a click count yet: the menu may have covered the card until now.
    desk.h.click(run)?;
    desk.approve()?;
    assert!(!desk.ran(), "too soon after the menu");
    assert!(desk.shows_card());
    assert_eq!(desk.proposals(), [ConfirmEvent::Proposed]);
    thread::sleep(SETTLED);
    assert!(press_until(
        || desk.approve(),
        || desk.h.dir.join("ran").exists()
    ));
    std::fs::remove_file(desk.h.dir.join("ran"))?;

    // Ctrl+Enter there is the menu's Enter: Lock, which closes the panel.
    desk.propose();
    thread::sleep(SETTLED);
    press_in_menu(ENTER)?;
    assert!(desk.withdrawn(), "{:?}", desk.proposals());
    assert!(!desk.ran());
    Ok(())
}

/// A real widget process, started while the card is up, with a floating widget in the corner
/// where the panel is. (That nothing else gets in front either, once the panel is on the layer
/// it goes to, is tested in `trellis-comp`'s `layer_shell_e2e`.)
#[test]
fn a_widget_made_later_is_below_the_card() -> TestResult {
    let mut desk = Desk::start("cmd-widget")?;
    let in_front = |desk: &Desk| {
        let srv = desk.h.srv.lock();
        srv.is_ok_and(|srv| srv.chat_panel_is_in_front())
    };
    assert!(!in_front(&desk));
    desk.propose();
    assert!(in_front(&desk));
    thread::sleep(SETTLED);
    assert!(desk.covered()? < 1_000);
    desk.float_a_widget()?;
    assert!(desk.covered()? < 1_000, "nothing is over the panel");
    let [run, _] = desk.buttons()?;
    desk.h.click(run)?;
    assert!(wait_until(|| desk.h.dir.join("ran").exists()));
    // Without the card the panel is where it was.
    assert!(wait_until(|| !desk.shows_card()));
    assert!(wait_until(|| !in_front(&desk)));
    Ok(())
}

#[test]
fn run_and_cancel_can_be_clicked() -> TestResult {
    let desk = Desk::start("cmd-click")?;
    desk.propose();
    let shown = Instant::now();
    let [run, cancel] = desk.buttons()?;
    desk.h.click(run)?;
    if shown.elapsed() < Duration::from_millis(700) {
        assert!(!desk.ran(), "a click meant for something else");
        assert!(desk.shows_card());
    }
    thread::sleep(SETTLED);
    desk.h.click(cancel)?;
    assert!(wait_until(|| !desk.shows_card()));
    assert!(wait_until(
        || desk.proposals().last() == Some(&ConfirmEvent::Cancelled)
    ));
    assert!(!desk.ran());

    desk.propose();
    thread::sleep(SETTLED);
    let [run, _] = desk.buttons()?;
    desk.h.click(run)?;
    assert!(wait_until(|| desk.h.dir.join("ran").exists()));
    Ok(())
}

#[test]
fn escape_cancels_and_closing_or_stopping_withdraws() -> TestResult {
    let desk = Desk::start("cmd-escape")?;
    desk.propose();
    desk.h.key(ESCAPE)?;
    assert!(wait_until(|| !desk.shows_card()));
    assert!(desk.h.is_open(), "the first Escape is for the command");
    assert!(wait_until(
        || desk.proposals().last() == Some(&ConfirmEvent::Cancelled)
    ));

    desk.propose();
    let token = desk.token();
    desk.h.toggle()?;
    assert!(wait_until(|| !desk.h.is_open()));
    assert!(desk.withdrawn(), "{:?}", desk.proposals());
    desk.h.open()?;
    assert!(!desk.shows_card(), "it does not come back");
    assert!(desk.propose_for(&token, COMMAND)?.is_err());
    assert!(!desk.ran());

    let desk = Desk::start("cmd-stop")?;
    desk.propose();
    desk.h.chord(Some(CTRL), PERIOD)?;
    assert!(desk.withdrawn(), "{:?}", desk.proposals());
    assert!(wait_until(|| !desk.shows_card()));
    Ok(())
}

#[test]
fn blackout_and_a_new_question_withdraw() -> TestResult {
    let desk = Desk::start("cmd-blackout")?;
    desk.propose();
    let _ = desk
        .h
        .press(KeyModifiers::SUPER_SHIFT, KeySymbol::Letter('p'))?;
    assert!(desk.withdrawn(), "{:?}", desk.proposals());
    assert!(wait_until(|| !desk.shows_card()));
    let token = desk.token();
    assert!(desk.propose_for(&token, COMMAND)?.is_err());

    // The answer is there, its command still waits, and another question is asked.
    let desk = Desk::start("cmd-next")?;
    desk.propose();
    let first = desk.token();
    let card_only = desk.h.count(code_background());
    std::fs::write(desk.h.dir.join("go"), "")?;
    thread::sleep(SETTLED);
    assert_eq!(desk.proposals(), [ConfirmEvent::Proposed], "still waiting");
    assert_eq!(
        desk.h.count(code_background()),
        card_only,
        "the reply is not shown beside the card"
    );
    assert_eq!(desk.h.lines("said"), Vec::<String>::new(), "nor spoken");
    desk.h.type_text("next")?;
    desk.h.key(ENTER)?;
    assert!(desk.withdrawn(), "{:?}", desk.proposals());
    assert!(wait_until(|| desk.h.lines("asked").len() == 2));
    assert!(wait_until(
        || is_question_token(&desk.token()) && desk.token() != first
    ));
    assert!(desk.propose_for(&first, COMMAND)?.is_err());
    assert!(!desk.ran());
    assert!(
        wait_until(|| desk.h.lines("said") == [SPOKEN]),
        "this one is"
    );
    // It has ended without a card, and its question with it.
    let token = desk.token();
    thread::sleep(Duration::from_millis(500));
    assert!(desk.is_over(&token));
    Ok(())
}

/// The reply's text is hidden only while its command waits.
#[test]
fn the_reply_comes_back_after_the_decision() -> TestResult {
    let desk = Desk::start("cmd-back")?;
    desk.propose();
    let card_only = desk.h.count(code_background());
    std::fs::write(desk.h.dir.join("go"), "")?;
    thread::sleep(SETTLED);
    assert_eq!(desk.h.count(code_background()), card_only, "hidden");
    desk.h.key(ESCAPE)?;
    assert!(wait_until(
        || desk.proposals().last() == Some(&ConfirmEvent::Cancelled)
    ));
    // The reply ended before the decision, so with that the question is over.
    let token = desk.token();
    assert!(wait_until(|| desk.is_over(&token)), "nothing more for it");
    // Long enough for the card to be off the screen: what is left is the reply's code block.
    thread::sleep(SETTLED);
    let reply_only = desk.h.count(code_background());
    assert!(desk.h.shows_reply(), "it is back");
    assert_ne!(reply_only, card_only, "and the card is gone");
    assert!(!desk.ran());
    Ok(())
}

/// Without the user's permission for commands or documents the panel does not even open a line.
#[test]
fn without_the_permission_there_is_no_token() -> TestResult {
    let h = Harness::start("cmd-off", "[ai.actions]\nallow = [\"focus\"]\n", REPLY)?;
    h.open()?;
    h.type_text("a")?;
    h.key(ENTER)?;
    assert!(wait_until(|| h.shows_reply()));
    assert_eq!(h.lines("token").concat(), "");
    Ok(())
}

/// The first document gets a card in the real panel; after a yes it and the next one open, and
/// the panel says so.
#[test]
fn a_first_document_is_asked_about_and_each_opened_document_is_shown() -> TestResult {
    let desk = Desk::start_allowing("opened", false, ActionGroup::Open)?;
    desk.with_notes("Projects", &["notes.md"])?;
    assert!(wait_until(|| is_question_token(&desk.token())));
    let open = |path: &str| desk.open(path);
    let times = || desk.h.lines("viewed").len();
    // The panel's line to the supervisor may need a moment.
    let mut last = None;
    let asked = wait_until(|| {
        last = open("~/Projects/notes.md").ok();
        matches!(last, Some(Ok(_)))
    });
    assert!(asked, "{last:?}");
    assert!(wait_until(|| desk.shows_card()));
    thread::sleep(SETTLED);
    assert_eq!(times(), 0, "asked first");
    desk.approve()?;
    assert!(wait_until(|| times() == 1), "it opens");
    assert!(wait_until(|| !desk.shows_card()));

    let picture = || -> Option<Vec<u8>> {
        let srv = desk.h.srv.lock().ok()?;
        Some(srv.chat_panel_buffer()?.rgba.clone())
    };
    thread::sleep(Duration::from_millis(700));
    let before = picture();
    thread::sleep(Duration::from_millis(700));
    assert!(picture() == before, "nothing moves by itself");
    assert!(open("~/Projects/absent.md")?.is_err());
    thread::sleep(Duration::from_millis(300));
    assert!(picture() == before, "nothing was opened");
    open("~/Projects/notes.md")??;
    assert!(wait_until(|| picture() != before), "it says so");
    assert!(wait_until(|| times() == 2), "without asking");
    assert!(!desk.shows_card());
    Ok(())
}

/// The second button of the card, in the real panel: the rest of the chat, and no longer.
#[test]
fn for_this_chat_ends_with_new() -> TestResult {
    let desk = Desk::start_allowing("for-chat", false, ActionGroup::Open)?;
    desk.with_notes("Documents", &["a.md", "b.md"])?;
    assert!(wait_until(|| is_question_token(&desk.token())));
    let times = || desk.h.lines("viewed").len();
    desk.open_with_card("~/Documents/a.md");
    let shown = Instant::now();
    let [for_chat, _, _] = desk.boxes(true, 3)?[..] else {
        return Err("three buttons".into());
    };
    if shown.elapsed() < Duration::from_millis(500) {
        desk.h.click(for_chat)?;
        thread::sleep(Duration::from_millis(200));
        assert!(desk.shows_card(), "a click meant for something else");
        assert_eq!(times(), 0);
    }
    thread::sleep(SETTLED);
    desk.h.click(for_chat)?;
    assert!(wait_until(|| times() == 1), "it opens");
    assert!(wait_until(|| !desk.shows_card()));
    desk.open("~/Documents/b.md")??;
    assert!(wait_until(|| times() == 2), "without asking");
    assert!(!desk.shows_card());

    // New, and another question.
    let first = desk.token();
    let pid = desk.h.lines("provider").concat();
    let new = desk.boxes(false, 2)?.pop().ok_or("Stop and New")?;
    desk.h.click(new)?;
    assert!(wait_until(|| !running(&pid)), "New ends the reply");
    desk.h.type_text("slow")?;
    desk.h.key(ENTER)?;
    assert!(wait_until(
        || is_question_token(&desk.token()) && desk.token() != first
    ));
    desk.open_with_card("~/Documents/b.md");
    thread::sleep(Duration::from_millis(300));
    assert_eq!(times(), 2, "asked again");
    Ok(())
}
