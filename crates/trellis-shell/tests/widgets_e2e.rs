//! End-to-end tests of the desktop widgets: the real `trellis-shell --widgets` against an
//! in-process headless compositor and supervisor in a throwaway home (Rule #7).
//!
//! What is on the screen is checked by colour in the composited frame, and the pointer goes
//! through the compositor's real input path.

use std::os::unix::fs::PermissionsExt as _;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use chrono::{Local, TimeDelta, Utc};
use serde_json::{Value, json};
use smithay::backend::input::ButtonState;
use tokio::runtime::Runtime;
use trellis_ai::desktop::LiveDesktop;
use trellis_ai::mcp_server::McpServer;
use trellis_comp::HeadlessWaylandServer;
use trellis_comp::headless_render::Framebuffer;
use trellis_comp::wayland_headless::DEFAULT_HEADLESS_OUTPUT;
use trellis_proto::config::RgbaColor;
use trellis_proto::{
    ActionGroup, ClientRole, IpcRequest, IpcResponse, PrivacyState, TrellisConfig,
};
use trellis_rhai_host::widgets::Place;
use trellis_rhai_host::{BadgeTone, NewWidget, UiNode, WidgetStore};
use trellis_shell::ResolvedTheme;
use trellis_shell::text::TextRenderer;
use trellis_shell::widgets::card::{Card, Contents, Menu, Standing};
use trellis_shell::widgets::scene::{Control, Look};
use trellis_supervisor::broker::SupervisorBroker;
use trellis_supervisor::role_verify::RoleVerifier;
use trellis_supervisor::server::{bind_socket, serve_with_verifier};

type TestResult = Result<(), Box<dyn std::error::Error>>;
type Shared = Arc<Mutex<HeadlessWaylandServer>>;

const WAIT: Duration = Duration::from_secs(15);
const LEFT: u32 = 0x110;
const RIGHT: u32 = 0x111;

/// What an uncovered screen looks like.
const EMPTY: RgbaColor = RgbaColor {
    r: 255,
    g: 0,
    b: 255,
    a: 255,
};

/// Where the first widget of the default width goes on the 1280 pixel wide test screen.
const FIRST: (i32, i32) = (996, 24);

/// The program under test: the one just built, or another to compare it with.
fn shell_program() -> PathBuf {
    std::env::var_os("TRELLIS_MEASURE_SHELL")
        .map_or_else(|| env!("CARGO_BIN_EXE_trellis-shell").into(), PathBuf::from)
}

struct Harness {
    dir: PathBuf,
    srv: Shared,
    stop: Arc<AtomicBool>,
    /// The compositor sends no frame callbacks.
    no_callbacks: Arc<AtomicBool>,
    pump: Option<JoinHandle<()>>,
    broker: SupervisorBroker,
    runtime: Runtime,
    host: Option<Child>,
}

impl Harness {
    fn start(label: &str) -> Result<Self, Box<dyn std::error::Error>> {
        let dir = std::env::temp_dir().join(format!("trellis-w-{label}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir)?;
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
        let config = TrellisConfig::default();
        let server =
            HeadlessWaylandServer::bind_in_dir(&dir, "wayland-w", config.clone(), 1280, 720)?;
        let srv = Arc::new(Mutex::new(server));
        let stop = Arc::new(AtomicBool::new(false));
        let (pump_srv, pump_stop) = (Arc::clone(&srv), Arc::clone(&stop));
        let no_callbacks = Arc::new(AtomicBool::new(false));
        let pump_silent = Arc::clone(&no_callbacks);
        let pump = thread::spawn(move || {
            while !pump_stop.load(Ordering::Acquire) {
                if let Ok(mut guard) = pump_srv.lock() {
                    let _ = guard.pump_once();
                    if !pump_silent.load(Ordering::Acquire) {
                        let _ = guard.send_frame_callbacks();
                    }
                }
                thread::sleep(Duration::from_millis(2));
            }
        });
        let runtime = Runtime::new()?;
        let broker = SupervisorBroker::new(config);
        let socket = dir.join("supervisor.sock");
        // The widget process, and this one: the AI's side runs inside the test.
        let known = [shell_program(), std::env::current_exe()?];
        let listener = runtime.block_on(async { bind_socket(&socket) })?;
        runtime.spawn(serve_with_verifier(
            listener,
            socket,
            broker.clone(),
            RoleVerifier::with_exe_policy(move |_, exe| known.iter().any(|k| k == exe)),
        ));
        Ok(Self {
            dir,
            srv,
            stop,
            no_callbacks,
            pump: Some(pump),
            broker,
            runtime,
            host: None,
        })
    }

    fn store(&self) -> Result<WidgetStore, Box<dyn std::error::Error>> {
        Ok(WidgetStore::open(
            &self.dir.join("data/trellis/tools.db"),
            &self.dir.join("config/trellis/sprouts"),
        )?)
    }

    fn add(&self, title: &str, script: &str) -> Result<i64, Box<dyn std::error::Error>> {
        let new = NewWidget {
            title,
            description: "",
            script,
        };
        Ok(self.store()?.create(new, Utc::now())?.id)
    }

    fn command(&self) -> Command {
        let mut command = Command::new(shell_program());
        command
            .arg("--widgets")
            .arg("--socket")
            .arg(self.dir.join("supervisor.sock"))
            .arg("--wayland-socket")
            .arg(self.dir.join("wayland-w"))
            .env_clear()
            .env("HOME", &self.dir)
            .env("XDG_RUNTIME_DIR", &self.dir)
            .env("XDG_CONFIG_HOME", self.dir.join("config"))
            .env("XDG_DATA_HOME", self.dir.join("data"))
            .stdin(Stdio::null());
        command
    }

    fn run(&mut self) -> TestResult {
        self.host = Some(self.command().spawn()?);
        Ok(())
    }

    fn end(&mut self) {
        if let Some(mut host) = self.host.take() {
            let _ = host.kill();
            let _ = host.wait();
        }
    }

    fn pixel(&self, x: i32, y: i32) -> Option<RgbaColor> {
        let mut fb = Framebuffer::new(1280, 720, EMPTY);
        self.srv
            .lock()
            .ok()?
            .state()
            .composite_shm_overlays(&mut fb);
        fb.get_pixel(u32::try_from(x).ok()?, u32::try_from(y).ok()?)
    }

    /// Whether a widget's top edge is at `(x, y)`: background just inside, nothing above.
    fn at(&self, (x, y): (i32, i32)) -> bool {
        let bg = theme().background;
        let inside = self.pixel(x + 130, y + 4);
        inside.is_some_and(|p| (p.r, p.g, p.b) == (bg.r(), bg.g(), bg.b()))
            && self.pixel(x + 130, y - 2) == Some(EMPTY)
            && self.pixel(x - 2, y + 20) == Some(EMPTY)
    }

    fn hover(&self, x: i32, y: i32) -> TestResult {
        let mut guard = self.srv.lock().map_err(|_| "compositor mutex poisoned")?;
        guard.handle_pointer_absolute(f64::from(x), f64::from(y))?;
        drop(guard);
        thread::sleep(Duration::from_millis(40));
        Ok(())
    }

    fn button(&self, code: u32, state: ButtonState) -> TestResult {
        let mut guard = self.srv.lock().map_err(|_| "compositor mutex poisoned")?;
        guard.handle_pointer_button(code, state)?;
        drop(guard);
        thread::sleep(Duration::from_millis(40));
        Ok(())
    }

    fn click(&self, code: u32, x: i32, y: i32) -> TestResult {
        self.hover(x, y)?;
        self.button(code, ButtonState::Pressed)?;
        self.button(code, ButtonState::Released)
    }

    /// Right-clicks the first widget and waits until its menu is drawn below the row at `y`: the
    /// pointer must not leave the widget on its way there.
    fn open_menu(&self, y: i32) -> TestResult {
        self.click(RIGHT, FIRST.0 + 130, FIRST.1 + 6)?;
        let below = || self.pixel(FIRST.0 + 8, FIRST.1 + y + 40);
        if wait_until(|| below().is_some_and(|p| p != EMPTY)) {
            Ok(())
        } else {
            Err("no menu".into())
        }
    }

    fn privacy(&self, active: bool) {
        let state = PrivacyState {
            active,
            ..PrivacyState::default()
        };
        let request = IpcRequest::SetPrivacyState(state);
        let answer = self
            .runtime
            .block_on(self.broker.handle_request(ClientRole::Compositor, request));
        assert!(matches!(answer, IpcResponse::Ok), "{answer:?}");
    }

    /// How many frames clients have committed.
    fn commits(&self) -> Option<u64> {
        Some(self.srv.lock().ok()?.state().perf_stats().shm_commits)
    }

    /// How often the widget process's main thread has gone to sleep.
    fn wakeups(&self) -> Option<u64> {
        let pid = self.host.as_ref()?.id();
        std::fs::read_to_string(format!("/proc/{pid}/task/{pid}/status"))
            .ok()?
            .lines()
            .find_map(|l| l.strip_prefix("voluntary_ctxt_switches:"))?
            .trim()
            .parse()
            .ok()
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        self.end();
        self.stop.store(true, Ordering::Release);
        if let Some(pump) = self.pump.take() {
            let _ = pump.join();
        }
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn theme() -> ResolvedTheme {
    ResolvedTheme::from_config(&TrellisConfig::default().theme)
}

fn wait_until(mut pred: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + WAIT;
    while Instant::now() < deadline {
        if pred() {
            return true;
        }
        thread::sleep(Duration::from_millis(20));
    }
    pred()
}

/// The middle of `control` on a hovered widget showing `tree`, relative to the widget.
fn position_of(control: &Control, tree: UiNode, menu: Menu) -> Option<(i32, i32)> {
    let mut card = Card::at_rest("Test", Contents::Tree(tree), None);
    card.menu = menu;
    position_on(card, control)
}

/// The middle of `control` on `card` while the pointer is on it.
fn position_on(mut card: Card, control: &Control) -> Option<(i32, i32)> {
    let config = TrellisConfig::default().theme;
    let look = Look {
        text: TextRenderer::system(&config.font_family),
        theme: theme(),
        scale: 1,
    };
    card.hovered = true;
    let scene = card.compose(&look);
    let (area, _) = scene.hits.iter().find(|(_, c)| c == control)?;
    let middle = |start: u32, len: u32| i32::try_from(start + len / 2).ok();
    Some((middle(area.x, area.w)?, middle(area.y, area.h)?))
}

fn label(text: &str) -> UiNode {
    UiNode::Label {
        text: text.to_owned(),
        tone: BadgeTone::Neutral,
    }
}

#[test]
fn widgets_appear_can_be_dragged_and_stay_where_they_were_put() -> TestResult {
    let mut h = Harness::start("drag")?;
    let id = h.add("Test", "ui_label(\"hello\")")?;
    h.run()?;
    assert!(wait_until(|| h.at(FIRST)), "it appears at the top right");
    // A second start for the same display ends by itself.
    let mut second = h.command().spawn()?;
    let ended = wait_until(|| second.try_wait().is_ok_and(|status| status.is_some()));
    let _ = second.kill();
    assert!(second.wait()?.success() && ended, "only one host runs");

    // A new one appears without a restart, below the first.
    h.add("Second", "ui_label(\"hello\")")?;
    assert!(
        wait_until(|| (60..200).any(|y| h.at((FIRST.0, y)))),
        "the second"
    );
    h.store()?.close("second")?;
    assert!(
        wait_until(|| !(60..200).any(|y| h.at((FIRST.0, y)))),
        "gone"
    );

    // Pressed on the frame, moved in steps, released.
    h.hover(FIRST.0 + 6, FIRST.1 + 20)?;
    h.button(LEFT, ButtonState::Pressed)?;
    for step in 1..=10 {
        h.hover(FIRST.0 + 6 - 60 * step, FIRST.1 + 20 + 30 * step)?;
    }
    let target = (FIRST.0 - 600, FIRST.1 + 300);
    assert!(wait_until(|| h.at(target)), "it follows the pointer");
    h.button(LEFT, ButtonState::Released)?;
    h.hover(5, 5)?;
    let place = Place {
        x: target.0,
        y: target.1,
    };
    let store = h.store()?;
    let stored = || store.place(id, DEFAULT_HEADLESS_OUTPUT).ok().flatten();
    assert!(wait_until(|| stored() == Some(place)), "{:?}", stored());

    h.end();
    assert!(wait_until(|| !h.at(target)));
    h.run()?;
    assert!(wait_until(|| h.at(target)), "it is there after a restart");
    Ok(())
}

#[test]
fn buttons_checkboxes_and_the_menu_work_with_the_mouse() -> TestResult {
    let mut h = Harness::start("click")?;
    h.add(
        "Test",
        "fn add() { save(\"n\", load(\"n\", 0) + 1); }\n\
         ui_column([ui_button(\"Add\", \"add\"), ui_checkbox(\"Done\", \"done\")])",
    )?;
    h.run()?;
    assert!(wait_until(|| h.at(FIRST)));
    let tree = |checked| UiNode::Column {
        children: vec![
            UiNode::Button {
                label: "Add".to_owned(),
                action: "add".to_owned(),
                arg: None,
            },
            UiNode::Checkbox {
                label: "Done".to_owned(),
                key: "done".to_owned(),
                checked,
            },
        ],
    };
    let press = |control: &Control, checked: bool, menu: Menu| -> TestResult {
        let (x, y) = position_of(control, tree(checked), menu).ok_or("no such control")?;
        h.click(LEFT, FIRST.0 + x, FIRST.1 + y)
    };
    let add = Control::Button {
        action: "add".to_owned(),
        arg: None,
    };
    press(&add, false, Menu::Closed)?;
    press(&add, false, Menu::Closed)?;
    let tick = Control::Checkbox {
        key: "done".to_owned(),
        checked: false,
    };
    press(&tick, false, Menu::Closed)?;
    let store = h.store()?;
    let storage = || store.find("test").map(|w| w.storage).unwrap_or_default();
    assert!(wait_until(|| storage().is_on("done")));
    assert_eq!(
        storage().get("n").and_then(serde_json::Value::as_i64),
        Some(2)
    );

    // The menu: keep it, then float it.
    let keep = position_of(&Control::Keep, tree(true), Menu::Open).ok_or("not in the menu")?;
    // Long enough to have seen it.
    thread::sleep(Duration::from_millis(1600));
    h.open_menu(keep.1)?;
    press(&Control::Keep, true, Menu::Open)?;
    let widget = || store.find("test").ok();
    assert!(wait_until(|| widget().is_some_and(|w| w.kept)));
    assert!(h.dir.join("config/trellis/sprouts/test.rhai").exists());
    Ok(())
}

#[test]
fn the_menu_takes_back_what_the_ai_did_to_a_kept_widget() -> TestResult {
    let mut h = Harness::start("undo")?;
    h.add("Test", "ui_label(\"hello\")")?;
    let store = h.store()?;
    store.keep("test")?;
    store.set_script("test", "ui_label(\"changed\")", Utc::now())?;
    h.run()?;
    assert!(wait_until(|| h.at(FIRST)));
    let mut card = Card::at_rest("Test", Contents::Tree(label("changed")), None);
    (card.standing, card.menu) = (Standing::ChangedByAi, Menu::Open);
    let (x, y) = position_on(card, &Control::UndoAi).ok_or("not in the menu")?;
    h.open_menu(y)?;
    h.click(LEFT, FIRST.0 + x, FIRST.1 + y)?;
    assert!(wait_until(|| store.find("test").is_ok_and(|w| {
        w.script.contains("hello") && !w.changed_by_ai
    })));
    Ok(())
}

/// The process that tries the AI's scripts out limits itself before it reads any.
#[test]
fn the_widget_tool_has_a_memory_limit() -> TestResult {
    let mut tool = Command::new(env!("CARGO_BIN_EXE_trellis-shell"))
        .arg("--widget-tool")
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()?;
    let limits = format!("/proc/{}/limits", tool.id());
    let limited = wait_until(|| {
        std::fs::read_to_string(&limits).is_ok_and(|text| {
            text.lines().any(|line| {
                let words: Vec<&str> = line.split_whitespace().collect();
                words.starts_with(&["Max", "data", "size", "268435456", "268435456"])
            })
        })
    });
    let _ = tool.kill();
    let _ = tool.wait();
    assert!(limited, "no limit on its memory");
    Ok(())
}

#[test]
fn a_blackout_or_a_lost_supervisor_hides_everything() -> TestResult {
    let mut h = Harness::start("hide")?;
    h.privacy(true);
    h.add("Test", "ui_label(\"hello\")")?;
    h.run()?;
    thread::sleep(Duration::from_secs(1));
    assert!(
        !h.at(FIRST),
        "nothing is shown when it starts in a blackout"
    );
    h.privacy(false);
    assert!(wait_until(|| h.at(FIRST)));
    h.privacy(true);
    assert!(wait_until(
        || h.pixel(FIRST.0 + 130, FIRST.1 + 4) == Some(EMPTY)
    ));
    h.privacy(false);
    assert!(wait_until(|| h.at(FIRST)), "and it comes back");
    Ok(())
}

/// `Super+Ctrl+D` held and tapped on the real compositor, with the real widget process: widgets
/// the user had hidden are there for the step that is about seeing the widgets, gone at the
/// next, and hidden as before at the end, also when a reload of the widget process comes in
/// between.
#[test]
fn showing_the_desktop_shows_hidden_widgets_for_one_step_and_hides_them_again() -> TestResult {
    use trellis_comp::actions::{KeyModifiers, KeySymbol};
    use trellis_proto::ShowDesktop;
    use trellis_shell::gallery::wire::{Request, ask, socket_path};

    let mut h = Harness::start("desktop")?;
    h.add("Test", "ui_label(\"hello\")")?;
    h.run()?;
    assert!(wait_until(|| h.at(FIRST)));
    let gone = |h: &Harness| h.pixel(FIRST.0 + 130, FIRST.1 + 4) == Some(EMPTY);
    // What the compositor's bridge does in a session after every change.
    let step = |h: &Harness| -> Result<ShowDesktop, Box<dyn std::error::Error>> {
        let mut guard = h.srv.lock().map_err(|_| "poisoned")?;
        guard.simulate_key(KeyModifiers::SUPER_CTRL, KeySymbol::Letter('d'))?;
        // The letter goes up and Super+Ctrl stay down: every call is one more tap of one hold.
        guard.inject_evdev_key(32, false)?;
        let wm = guard.wm_state();
        drop(guard);
        let now = wm.outputs.first().map(|o| o.show_desktop);
        let publish = IpcRequest::PublishWmState(wm);
        let answer = h
            .runtime
            .block_on(h.broker.handle_request(ClientRole::Compositor, publish));
        assert!(matches!(answer, IpcResponse::Ok), "{answer:?}");
        now.ok_or_else(|| "no output".into())
    };

    // Shown widgets: there, gone with the wallpaper step, there again.
    assert_eq!(step(&h)?, ShowDesktop::Widgets);
    thread::sleep(Duration::from_millis(300));
    assert!(h.at(FIRST));
    assert_eq!(step(&h)?, ShowDesktop::Wallpaper);
    assert!(gone(&h), "the compositor takes them out of view at once");
    assert_eq!(step(&h)?, ShowDesktop::Off);
    assert!(h.at(FIRST), "and shows them again at once");

    // The user hides them (`Super+Shift+W`).
    let display = h.dir.join("wayland-w");
    let socket = socket_path(&h.dir, &display.to_string_lossy());
    let look = Request::Look {
        want: Vec::new(),
        open: None,
        scale: 1,
    };
    let said = ask(&socket, &Request::HideAll(Some(true)))?;
    assert!(said.hidden, "{said:?}");
    assert!(wait_until(|| gone(&h)));

    assert_eq!(step(&h)?, ShowDesktop::Widgets);
    assert!(
        wait_until(|| h.at(FIRST)),
        "hidden widgets are shown to be looked at"
    );
    assert!(ask(&socket, &look).is_ok_and(|reply| reply.hidden));
    assert_eq!(step(&h)?, ShowDesktop::Wallpaper);
    assert!(gone(&h));
    // The widget process puts them away again behind that, so none shows on the way back.
    thread::sleep(Duration::from_millis(500));
    assert_eq!(step(&h)?, ShowDesktop::Off);
    assert!(gone(&h));
    thread::sleep(Duration::from_millis(500));
    assert!(gone(&h), "they are hidden as they were");

    // A new widget process in the middle of it (a reload) still knows what was hidden.
    assert_eq!(step(&h)?, ShowDesktop::Widgets);
    assert!(wait_until(|| h.at(FIRST)));
    h.end();
    assert!(wait_until(|| gone(&h)));
    h.run()?;
    assert!(
        wait_until(|| h.at(FIRST)),
        "still the step for looking at them"
    );
    let _ = step(&h)?;
    assert_eq!(step(&h)?, ShowDesktop::Off);
    assert!(wait_until(|| gone(&h)));
    assert!(ask(&socket, &look).is_ok_and(|reply| reply.hidden));
    Ok(())
}

#[test]
fn a_still_widget_costs_nothing_and_a_broken_one_harms_no_other() -> TestResult {
    let mut h = Harness::start("idle")?;
    h.add("Test", "ui_label(\"hello\")")?;
    h.add("Loop", "loop { }")?;
    h.add("Typo", "let = 5")?;
    h.run()?;
    assert!(wait_until(|| h.at(FIRST)));
    let store = h.store()?;
    let failed = |slug: &str| store.find(slug).is_ok_and(|w| w.error.is_some());
    assert!(wait_until(|| failed("loop") && failed("typo")));
    // Past the first frames, only the looping widget's few retries wake the process.
    thread::sleep(Duration::from_millis(500));
    let before = h.wakeups().ok_or("no process")?;
    thread::sleep(Duration::from_secs(3));
    let woken = h.wakeups().ok_or("it died")? - before;
    assert!(woken <= 12, "{woken} wake-ups in 3 s");
    Ok(())
}

/// On a desktop where nothing else happens, a clock ticks every second, and a widget that shows
/// the same as before draws nothing. A compositor that sends no frame callbacks says that nobody
/// can see it: then it rests, and it is right again at once when they come.
#[test]
fn a_clock_keeps_time_on_an_idle_desktop_and_a_still_widget_draws_nothing() -> TestResult {
    let mut h = Harness::start("clock")?;
    h.add("Still", "ui_label(\"hello\")")?;
    // Runs every second, but always looks the same.
    h.add("Same", "refresh_every(1); ui_label(format_time(\"%Y\"))")?;
    h.run()?;
    assert!(wait_until(|| h.commits().is_some_and(|n| n >= 2)));
    thread::sleep(Duration::from_millis(1200));
    let before = h.commits().ok_or("no compositor")?;
    thread::sleep(Duration::from_millis(3100));
    let still = h.commits().ok_or("no compositor")? - before;
    assert_eq!(still, 0, "frames for contents that did not change");

    h.add("Clock", "ui_label(format_time(\"%S\"))")?;
    assert!(wait_until(|| h.commits().is_some_and(|n| n > before)));
    // Just after a tick, so that the seconds to come are counted whole.
    let start = h.commits().ok_or("no compositor")?;
    assert!(wait_until(|| h.commits().is_some_and(|n| n > start)));
    let start = h.commits().ok_or("no compositor")?;
    thread::sleep(Duration::from_millis(4500));
    let ticks = h.commits().ok_or("no compositor")? - start;
    assert!((4..=5).contains(&ticks), "{ticks} frames in 4.5 s");

    h.no_callbacks.store(true, Ordering::Release);
    // The picture that gets no answer.
    thread::sleep(Duration::from_millis(1600));
    let dark = h.commits().ok_or("no compositor")?;
    thread::sleep(Duration::from_millis(3100));
    assert_eq!(h.commits(), Some(dark), "frames that nobody can see");
    h.no_callbacks.store(false, Ordering::Release);
    let seen = Instant::now();
    assert!(wait_until(|| h.commits().is_some_and(|n| n > dark)));
    assert!(
        seen.elapsed() < Duration::from_millis(300),
        "slow to return"
    );
    Ok(())
}

/// What widgets cost while nothing else happens: the bundled ones, or those in the folder
/// `TRELLIS_MEASURE_WIDGETS`. `TRELLIS_MEASURE_SHELL` names another `trellis-shell` to compare
/// with, such as the installed one.
#[test]
#[ignore = "a measurement, not a check"]
#[allow(clippy::print_stdout)]
fn what_widgets_cost() -> TestResult {
    let mut h = Harness::start("cost")?;
    let bundled =
        || PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../trellis-rhai-host/examples/widgets");
    let from = std::env::var_os("TRELLIS_MEASURE_WIDGETS").map_or_else(bundled, PathBuf::from);
    for (n, entry) in std::fs::read_dir(from)?.enumerate() {
        h.add(&format!("W{n}"), &std::fs::read_to_string(entry?.path())?)?;
    }
    h.run()?;
    let pid = h.host.as_ref().ok_or("no process")?.id();
    // Time on a processor in nanoseconds, of all threads.
    let busy = || -> Result<u64, Box<dyn std::error::Error>> {
        let mut sum = 0;
        for thread in std::fs::read_dir(format!("/proc/{pid}/task"))? {
            let text = std::fs::read_to_string(thread?.path().join("schedstat"))?;
            sum += text.split(' ').next().unwrap_or_default().parse::<u64>()?;
        }
        Ok(sum)
    };
    let work = |h: &Harness| -> Result<(u64, u64), &str> {
        let guard = h.srv.lock().map_err(|_| "compositor mutex poisoned")?;
        let stats = guard.state().perf_stats();
        let work = (stats.shm_commits, stats.shm_bytes_copied);
        drop(guard);
        Ok(work)
    };
    assert!(wait_until(|| h.commits().is_some_and(|n| n >= 3)));
    thread::sleep(Duration::from_secs(3));
    let (cpu, (commits, bytes), woken) = (busy()?, work(&h)?, h.wakeups());
    let seconds = 20;
    thread::sleep(Duration::from_secs(seconds));
    let (cpu, now, later) = (busy()? - cpu, work(&h)?, h.wakeups());
    let woken = later.zip(woken).map_or(0, |(b, a)| b - a);
    println!(
        "{}: per second {} us of CPU, {woken} wake-ups, {} commits and {} bytes copied in {seconds} s",
        shell_program().display(),
        cpu / 1000 / seconds,
        now.0 - commits,
        now.1 - bytes,
    );
    Ok(())
}

/// The AI's MCP server on this desktop, spoken to line by line as a model's client would.
struct Model {
    server: McpServer,
    desktop: LiveDesktop,
}

impl Model {
    /// The widget tools run the real `trellis-shell` with the test's home, never the user's.
    fn new(h: &Harness) -> Result<Self, Box<dyn std::error::Error>> {
        let shell = h.dir.join("shell");
        let at = h.dir.display();
        let script = format!(
            "#!/bin/sh\nexec env -i HOME='{at}' XDG_RUNTIME_DIR='{at}' XDG_CONFIG_HOME='{at}/config' \
             XDG_DATA_HOME='{at}/data' WAYLAND_DISPLAY=wayland-w '{}' \"$@\"\n",
            env!("CARGO_BIN_EXE_trellis-shell")
        );
        trellis_test_support::install_executable(&shell, script.as_bytes())?;
        Ok(Self {
            server: McpServer::with_actions(vec![ActionGroup::Conjure]),
            desktop: LiveDesktop::new(h.dir.join("supervisor.sock"), None)?
                .with_widget_program(shell),
        })
    }

    /// The tool's result: `isError`, its text and whether there is a picture.
    fn call(
        &mut self,
        tool: &str,
        args: &Value,
    ) -> Result<(bool, String, bool), Box<dyn std::error::Error>> {
        let line = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                           "params": { "name": tool, "arguments": args } });
        let reply = self
            .server
            .handle_line(&line.to_string(), &mut self.desktop)
            .ok_or("no reply")?;
        let reply: Value = serde_json::from_str(&reply)?;
        let text = reply
            .pointer("/result/content/0/text")
            .and_then(Value::as_str)
            .ok_or_else(|| format!("no text in {reply}"))?;
        Ok((
            reply.pointer("/result/isError") == Some(&json!(true)),
            text.to_owned(),
            reply.pointer("/result/content/1/mimeType") == Some(&json!("image/png")),
        ))
    }
}

#[test]
fn the_model_conjures_a_widget_and_it_appears() -> TestResult {
    let mut h = Harness::start("model")?;
    h.run()?;
    // What the compositor's bridge does in a session.
    let wm = h.srv.lock().map_err(|_| "poisoned")?.wm_state();
    let publish = IpcRequest::PublishWmState(wm);
    h.runtime
        .block_on(h.broker.handle_request(ClientRole::Compositor, publish));
    let mut model = Model::new(&h)?;
    let (error, reference, _) = model.call("widget_reference", &json!({}))?;
    assert!(!error && reference.contains("ui_ring"), "{reference}");

    let script = "ui_column([ui_big(\"x\")";
    let (error, why, _) = model.call(
        "create_widget",
        &json!({ "name": "Test", "script": script }),
    )?;
    assert!(error && why.contains("line 1"), "{why}");
    assert_eq!(h.store()?.active()?.len(), 0);

    let args = json!({ "name": "Test", "script": "ui_big(format_time(\"%H:%M\"))" });
    let (error, text, picture) = model.call("create_widget", &args)?;
    assert!(!error && picture, "{text}");
    assert!(wait_until(|| h.at(FIRST)), "the running process shows it");

    let args = json!({ "name": "test", "keep": true });
    let (error, text, _) = model.call("update_widget", &args)?;
    assert!(error && text.contains("Only the user"), "{text}");
    assert!(!h.store()?.find("test")?.kept);
    h.store()?.keep("test")?;
    let args = json!({ "name": "test", "place": "top-left" });
    let (error, text, _) = model.call("update_widget", &args)?;
    assert!(!error, "{text}");
    assert!(
        wait_until(|| h.at((24, 24)) && !h.at(FIRST)),
        "it moves: {text}"
    );
    assert!(h.dir.join("config/trellis/sprouts/test.rhai").exists());

    let (error, text, _) = model.call("remove_widget", &json!({ "name": "test" }))?;
    assert!(!error, "{text}");
    assert!(wait_until(|| !h.at((24, 24))));
    let (error, text, _) = model.call("restore_widget", &json!({ "name": "test" }))?;
    assert!(!error, "{text}");
    assert!(wait_until(|| h.at((24, 24))), "back in its place");

    h.privacy(true);
    let (error, text, _) = model.call("read_widget", &json!({ "name": "test" }))?;
    assert!(error && text.contains("Blackout"), "{text}");
    h.privacy(false);
    // What the user turns off while the model talks is off at once.
    h.runtime
        .block_on(h.broker.apply_config_toml("[ai.actions]\nallow = []\n"))?;
    let (error, text, _) = model.call("list_widgets", &json!({}))?;
    assert!(error && text.contains("conjure"), "{text}");
    Ok(())
}

#[test]
fn a_new_theme_repaints_widgets_already_shown() -> TestResult {
    let mut h = Harness::start("theme")?;
    h.add("Test", "ui_label(\"hello\")")?;
    h.run()?;
    assert!(wait_until(|| h.at(FIRST)));
    h.runtime.block_on(
        h.broker
            .apply_config_toml("[theme]\nbackground = \"#223344\"\n"),
    )?;
    let new = RgbaColor {
        r: 0x22,
        g: 0x33,
        b: 0x44,
        a: 255,
    };
    assert!(wait_until(
        || h.pixel(FIRST.0 + 130, FIRST.1 + 4) == Some(new)
    ));
    Ok(())
}

/// A config whose accent changes from green to amber at night, and whose night starts and ends
/// so many minutes from now.
fn night_config(starts: i64, ends: i64) -> String {
    let at = |minutes| {
        let (time, _) = Local::now()
            .time()
            .overflowing_add_signed(TimeDelta::minutes(minutes));
        time.format("%H:%M")
    };
    format!(
        "[theme]\naccent = \"#11aa22\"\naccent_night = \"#f0b067\"\n\
         [theme.daylight]\nnight_starts = \"{}\"\nday_starts = \"{}\"\n",
        at(starts),
        at(ends)
    )
}

const DAY: RgbaColor = RgbaColor {
    r: 0x11,
    g: 0xaa,
    b: 0x22,
    a: 255,
};
const NIGHT: RgbaColor = RgbaColor {
    r: 0xf0,
    g: 0xb0,
    b: 0x67,
    a: 255,
};

/// A widget that is mostly accent: a full progress bar.
fn shows_accent(h: &Harness, color: RgbaColor) -> bool {
    (0..60).any(|dy| h.pixel(FIRST.0 + 130, FIRST.1 + dy) == Some(color))
}

#[test]
fn widgets_use_the_accent_of_the_time_of_day() -> TestResult {
    let mut h = Harness::start("night")?;
    h.add("Test", "ui_progress(\"\", 1.0)")?;
    let night = |h: &Harness, starts, ends| {
        h.runtime
            .block_on(h.broker.apply_config_toml(&night_config(starts, ends)))
    };
    night(&h, 120, -120)?;
    h.run()?;
    assert!(wait_until(|| shows_accent(&h, DAY)));
    night(&h, -120, 120)?;
    assert!(wait_until(|| shows_accent(&h, NIGHT)));
    assert!(!shows_accent(&h, DAY));
    Ok(())
}

/// Nothing tells the widgets that evening has come: they have to look themselves.
#[test]
#[ignore = "waits up to two minutes for a real change from day to night"]
fn the_accent_changes_when_night_falls() -> TestResult {
    let mut h = Harness::start("dusk")?;
    h.add("Test", "ui_progress(\"\", 1.0)")?;
    h.runtime
        .block_on(h.broker.apply_config_toml(&night_config(1, 120)))?;
    h.run()?;
    assert!(wait_until(|| shows_accent(&h, DAY)));
    let deadline = Instant::now() + Duration::from_secs(120);
    while !shows_accent(&h, NIGHT) {
        assert!(Instant::now() < deadline, "still in the day's accent");
        thread::sleep(Duration::from_millis(200));
    }
    Ok(())
}

#[test]
fn turning_conjure_off_hides_the_widgets() -> TestResult {
    let mut h = Harness::start("off")?;
    h.add("Test", "ui_label(\"hello\")")?;
    h.run()?;
    assert!(wait_until(|| h.at(FIRST)));
    h.runtime
        .block_on(h.broker.apply_config_toml("[conjure]\nenabled = false\n"))?;
    assert!(wait_until(
        || h.pixel(FIRST.0 + 130, FIRST.1 + 4) == Some(EMPTY)
    ));
    Ok(())
}

/// The label helper is used by the geometry check: a hovered widget only grows downwards.
#[test]
fn the_footer_is_below_the_contents() {
    let menu = position_of(&Control::Menu, label("x"), Menu::Closed);
    assert!(menu.is_some_and(|(x, y)| x > 200 && y > 40), "{menu:?}");
}
