//! End-to-end tests of the drawer: the real `trellis-shell --drawer` and `--widgets` against an
//! in-process headless compositor and supervisor in a throwaway home (Rule #7), opened with the
//! real key binding and worked with real keys and clicks.
//!
//! Where a control is follows from what the widget process says and the drawer's own layout, so
//! the tests ask the one and compute the other.

use std::os::unix::fs::PermissionsExt as _;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use chrono::Utc;
use smithay::backend::input::ButtonState;
use tokio::runtime::Runtime;
use trellis_comp::headless_render::Framebuffer;
use trellis_comp::{HeadlessWaylandServer, KeyModifiers, KeySymbol};
use trellis_proto::ai_events::{AiEvent, encode_line};
use trellis_proto::config::{AiProvider, RgbaColor};
use trellis_proto::{
    ClientRole, IpcRequest, IpcResponse, OutputState, PrivacyState, TrellisConfig, WmState,
};
use trellis_rhai_host::{NewWidget, WidgetStore};
use trellis_shell::ResolvedTheme;
use trellis_shell::gallery::model::{Button, Gate, Model, Target};
use trellis_shell::gallery::view::{View, render};
use trellis_shell::gallery::wire::{Act, Reply, Request, State, ask, socket_path};
use trellis_shell::text::TextRenderer;
use trellis_shell::widgets::scene::Look;
use trellis_supervisor::broker::SupervisorBroker;
use trellis_supervisor::role_verify::RoleVerifier;
use trellis_supervisor::server::{bind_socket, serve_with_verifier};
use trellis_test_support::install_executable;

type TestResult = Result<(), Box<dyn std::error::Error>>;
type Shared = Arc<Mutex<HeadlessWaylandServer>>;

const WAIT: Duration = Duration::from_secs(15);
const DISPLAY: &str = "wayland-d";
const ESCAPE: u32 = 1;
const ENTER: u32 = 28;
const CTRL: u32 = 29;
const KEY_Z: u32 = 44;

/// What an uncovered screen looks like.
const EMPTY: RgbaColor = RgbaColor {
    r: 255,
    g: 0,
    b: 255,
    a: 255,
};

/// Where the first widget goes on the 1280 pixel wide test screen.
const FIRST: (i32, i32) = (996, 24);

/// A widget that counts how often its button was pressed.
const COUNTER: &str = "fn add() { save(\"n\", load(\"n\", 0) + 1); }\n\
    ui_column([ui_button(\"Delete Delete Delete Delete\", \"add\"),\n\
    ui_button(\"Delete Delete Delete Delete\", \"add\"),\n\
    ui_button(\"Delete Delete Delete Delete\", \"add\")])";

struct Harness {
    dir: PathBuf,
    srv: Shared,
    stop: Arc<AtomicBool>,
    pump: Option<JoinHandle<()>>,
    broker: SupervisorBroker,
    runtime: Runtime,
    host: Option<Child>,
}

impl Harness {
    fn start(label: &str) -> Result<Self, Box<dyn std::error::Error>> {
        let dir = std::env::temp_dir().join(format!("trellis-d-{label}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("trellis"))?;
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
        let at = dir.display().to_string();
        let done = encode_line(&AiEvent::Done {
            provider: Some(AiProvider::Local),
            result: "It is there.".to_owned(),
            cost_usd: None,
        });
        // Notes what it is asked. A wish with "slow" in it waits for `go`.
        let ai = format!(
            "#!/bin/sh\nq=$(cat)\nprintf '%s|%s\\n' \"$*\" \"$q\" >> '{at}/asked'\n\
             case \"$q\" in *slow*) while [ -d '{at}' ] && [ ! -e '{at}/go' ]; do sleep 0.05; done;; esac\n\
             cat <<'E'\n{done}E\n"
        );
        install_executable(&dir.join("trellis-ai"), ai.as_bytes())?;
        let drawer = format!(
            "#!/bin/sh\necho $$ >> '{at}/drawers'\n\
             exec env -i PATH=/usr/bin:/bin HOME='{at}' XDG_CONFIG_HOME='{at}/config' \
             XDG_DATA_HOME='{at}/data' TRELLIS_AI_CMD='{at}/trellis-ai' \
             XDG_RUNTIME_DIR=\"$XDG_RUNTIME_DIR\" WAYLAND_DISPLAY=\"$WAYLAND_DISPLAY\" \
             '{}' \"$@\" --socket '{at}/supervisor.sock'\n",
            env!("CARGO_BIN_EXE_trellis-shell")
        );
        install_executable(&dir.join("shell"), drawer.as_bytes())?;
        // Stands in for `notify-send`: a test must not reach the user's own desktop.
        let notify = format!(
            "#!/bin/sh\nif [ -e '{at}/deaf' ]; then rm '{at}/deaf'; exit 1; fi\nprintf '%s|' \"$@\" >> '{at}/notified'\n"
        );
        install_executable(&dir.join("notify"), notify.as_bytes())?;
        let config = TrellisConfig::default();
        let mut server =
            HeadlessWaylandServer::bind_in_dir(&dir, DISPLAY, config.clone(), 1280, 720)?;
        server.set_chat_panel_program(dir.join("shell"));
        let menu = format!(
            "#!/bin/sh\nexec env -i PATH=/usr/bin:/bin HOME='{at}' XDG_CONFIG_HOME='{at}/config' \
             XDG_RUNTIME_DIR=\"$XDG_RUNTIME_DIR\" WAYLAND_DISPLAY=\"$WAYLAND_DISPLAY\" \
             '{}' \"$@\"\n",
            env!("CARGO_BIN_EXE_trellis-shell")
        );
        install_executable(&dir.join("menu"), menu.as_bytes())?;
        server.set_power_menu_program(dir.join("menu"));
        let srv = Arc::new(Mutex::new(server));
        let stop = Arc::new(AtomicBool::new(false));
        let (pump_srv, pump_stop) = (Arc::clone(&srv), Arc::clone(&stop));
        let pump = thread::spawn(move || {
            while !pump_stop.load(Ordering::Acquire) {
                if let Ok(mut guard) = pump_srv.lock() {
                    let _ = guard.pump_once();
                    let _ = guard.send_frame_callbacks();
                }
                thread::sleep(Duration::from_millis(2));
            }
        });
        let runtime = Runtime::new()?;
        let broker = SupervisorBroker::new(config);
        let socket = dir.join("supervisor.sock");
        let listener = runtime.block_on(async { bind_socket(&socket) })?;
        let known = PathBuf::from(env!("CARGO_BIN_EXE_trellis-shell"));
        runtime.spawn(serve_with_verifier(
            listener,
            socket,
            broker.clone(),
            RoleVerifier::with_exe_policy(move |_, exe| known == exe),
        ));
        let mut h = Self {
            dir,
            srv,
            stop,
            pump: Some(pump),
            broker,
            runtime,
            host: None,
        };
        h.run()?;
        Ok(h)
    }

    /// Starts the widget process.
    fn run(&mut self) -> TestResult {
        let host = Command::new(env!("CARGO_BIN_EXE_trellis-shell"))
            .arg("--widgets")
            .arg("--socket")
            .arg(self.dir.join("supervisor.sock"))
            .arg("--wayland-socket")
            .arg(self.dir.join(DISPLAY))
            .env_clear()
            .env("HOME", &self.dir)
            .env("XDG_RUNTIME_DIR", &self.dir)
            .env("XDG_CONFIG_HOME", self.dir.join("config"))
            .env("XDG_DATA_HOME", self.dir.join("data"))
            .env("TRELLIS_NOTIFY_CMD", self.dir.join("notify"))
            .stdin(Stdio::null())
            .spawn()?;
        self.host = Some(host);
        assert!(
            wait_until(|| self
                .ask(&Request::Undo)
                .is_ok_and(|r| r.state == State::Ready)),
            "the widget process answers"
        );
        Ok(())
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

    fn ask(&self, request: &Request) -> std::io::Result<Reply> {
        ask(&socket_path(&self.dir, DISPLAY), request)
    }

    fn frame(&self) -> Option<Framebuffer> {
        let mut fb = Framebuffer::new(1280, 720, EMPTY);
        let guard = self.srv.lock().ok()?;
        guard.state().composite_shm_overlays(&mut fb);
        drop(guard);
        Some(fb)
    }

    fn pixel(&self, x: i32, y: i32) -> Option<RgbaColor> {
        self.frame()?
            .get_pixel(u32::try_from(x).ok()?, u32::try_from(y).ok()?)
    }

    fn is_open(&self) -> bool {
        self.pixel(5, 715).is_some_and(|p| p != EMPTY)
    }

    /// Whether the edge says that the drawer has the keyboard.
    fn is_focused(&self) -> bool {
        let accent = theme().accent;
        self.pixel(439, 300)
            .is_some_and(|p| (p.r, p.g, p.b) == (accent.r(), accent.g(), accent.b()))
    }

    /// Whether a widget is at the first place.
    fn on_screen(&self) -> bool {
        self.pixel(FIRST.0 + 130, FIRST.1 + 4)
            .is_some_and(|p| p != EMPTY)
    }

    fn toggle(&self) -> TestResult {
        let mods = KeyModifiers::SUPER_SHIFT;
        self.srv
            .lock()
            .map_err(|_| "compositor mutex poisoned")?
            .simulate_key(mods, KeySymbol::Letter('d'))?;
        Ok(())
    }

    fn open(&self) -> TestResult {
        self.toggle()?;
        assert!(wait_until(|| self.is_open()), "the drawer opens");
        assert!(wait_until(|| self.is_focused()), "with the keyboard");
        Ok(())
    }

    /// `Super+Escape`, and waits until the power menu is drawn and has the keyboard.
    fn open_power_menu(&self) -> TestResult {
        self.srv
            .lock()
            .map_err(|_| "compositor mutex poisoned")?
            .simulate_key(KeyModifiers::SUPER, KeySymbol::Escape)?;
        assert!(wait_until(|| self.power_menu_shows()), "the menu appears");
        thread::sleep(Duration::from_millis(200));
        Ok(())
    }

    fn power_menu_shows(&self) -> bool {
        self.srv
            .lock()
            .is_ok_and(|srv| srv.power_menu_buffer().is_some())
    }

    fn chord(&self, held: Option<u32>, code: u32) -> TestResult {
        let mut guard = self.srv.lock().map_err(|_| "compositor mutex poisoned")?;
        if let Some(held) = held {
            guard.inject_evdev_key(held, true)?;
        }
        guard.inject_evdev_key(code, true)?;
        guard.inject_evdev_key(code, false)?;
        if let Some(held) = held {
            guard.inject_evdev_key(held, false)?;
        }
        drop(guard);
        thread::sleep(Duration::from_millis(10));
        Ok(())
    }

    fn click(&self, (x, y): (f64, f64)) -> TestResult {
        for step in 0..3 {
            let mut guard = self.srv.lock().map_err(|_| "compositor mutex poisoned")?;
            match step {
                0 => guard.handle_pointer_absolute(x, y)?,
                1 => guard.handle_pointer_button(0x110, ButtonState::Pressed)?,
                _ => guard.handle_pointer_button(0x110, ButtonState::Released)?,
            }
            drop(guard);
            thread::sleep(Duration::from_millis(40));
        }
        Ok(())
    }

    /// The drawer as it must look now, unscrolled.
    fn drawer(&self) -> Result<View, Box<dyn std::error::Error>> {
        self.drawer_with(None)
    }

    /// The same with this widget open.
    fn drawer_with(&self, open: Option<i64>) -> Result<View, Box<dyn std::error::Error>> {
        let mut model = Model::default();
        model.set_gate(Gate::Open);
        let look = |open: Option<i64>| {
            self.ask(&Request::Look {
                want: Vec::new(),
                open: open.map(|id| (id, 0)),
                scale: 1,
            })
        };
        model.take(look(None)?, Instant::now());
        if let Some(id) = open {
            let later = Instant::now() + Duration::from_secs(9);
            model.activate(Target::Widget(id, Button::Open), later);
            model.take(look(open)?, later);
        }
        let config = TrellisConfig::default().theme;
        let look = Look {
            text: TextRenderer::system(&config.font_family),
            theme: theme(),
            scale: 1,
        };
        let mut view = View::with_keyboard();
        let mut pixels = vec![0; 440 * 720 * 4];
        render(&mut pixels, (440, 720), &look, &model, &mut view, None);
        Ok(view)
    }

    fn press(&self, target: Target) -> TestResult {
        let view = self.drawer()?;
        let hit = view.hits().iter().find(|(_, t)| *t == target);
        let (area, _) = hit.ok_or_else(|| format!("no {target:?}"))?;
        self.click((
            f64::from(area.x + area.w / 2),
            f64::from(area.y + area.h / 2),
        ))
    }

    fn privacy(&self, active: bool) {
        self.set_privacy(PrivacyState {
            active,
            ..PrivacyState::default()
        });
    }

    fn set_privacy(&self, state: PrivacyState) {
        let request = IpcRequest::SetPrivacyState(state);
        let answer = self
            .runtime
            .block_on(self.broker.handle_request(ClientRole::Compositor, request));
        assert!(matches!(answer, IpcResponse::Ok), "{answer:?}");
    }

    /// Says that this is what the windows are.
    fn windows(&self, windows: &serde_json::Value) -> TestResult {
        let wm = WmState {
            outputs: vec![OutputState::default()],
            windows: serde_json::from_value(windows.clone())?,
            ..WmState::default()
        };
        let request = IpcRequest::PublishWmState(wm);
        let answer = self
            .runtime
            .block_on(self.broker.handle_request(ClientRole::Compositor, request));
        assert!(matches!(answer, IpcResponse::Ok), "{answer:?}");
        Ok(())
    }

    /// `Super+Shift+W`.
    fn hide_or_show(&self) -> TestResult {
        self.srv
            .lock()
            .map_err(|_| "compositor mutex poisoned")?
            .simulate_key(KeyModifiers::SUPER_SHIFT, KeySymbol::Letter('w'))?;
        Ok(())
    }

    /// How many pixels anything covers, the pointer included.
    fn covered(&self) -> usize {
        let Some(frame) = self.frame() else {
            return 0;
        };
        let spots = (0..1280).flat_map(|x| (0..720).map(move |y| (x, y)));
        spots
            .filter(|(x, y)| frame.get_pixel(*x, *y).is_some_and(|p| p != EMPTY))
            .count()
    }

    fn lines(&self, file: &str) -> Vec<String> {
        std::fs::read_to_string(self.dir.join(file))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    /// Whether any drawer process is left.
    fn drawer_runs(&self) -> bool {
        self.lines("drawers").iter().any(|pid| {
            std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| {
                stat.rsplit_once(')')
                    .is_some_and(|(_, rest)| !rest.trim_start().starts_with(['Z', 'X']))
            })
        })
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
        if let Some(mut host) = self.host.take() {
            let _ = host.kill();
            let _ = host.wait();
        }
        // The drawers go when the compositor does, and a waiting `trellis-ai` with the folder.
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

/// On an empty workspace, where the drawer once misbehaved.
#[test]
fn the_chord_opens_it_a_wish_reaches_the_ai_and_nothing_stays_behind() -> TestResult {
    let h = Harness::start("wish")?;
    h.open()?;
    // t, e, a
    for code in [20, 18, 30] {
        h.chord(None, code)?;
    }
    h.chord(None, ENTER)?;
    assert!(wait_until(|| !h.lines("asked").is_empty()), "asked");
    assert_eq!(
        h.lines("asked"),
        ["ask --events --origin panel-pasted|Conjure a desktop widget for me: tea"]
    );
    h.chord(None, ESCAPE)?;
    assert!(wait_until(|| !h.is_open()), "Escape closes it");
    assert!(wait_until(|| !h.drawer_runs()), "and it ends");

    // The chord closes it too, and the next one opens it again.
    h.open()?;
    h.toggle()?;
    assert!(wait_until(|| !h.is_open()), "the chord closes it");
    h.open()?;
    Ok(())
}

#[test]
fn a_kept_widget_comes_off_the_screen_stays_a_tool_and_goes_back_with_undo() -> TestResult {
    let h = Harness::start("off")?;
    let id = h.add("Test", "ui_label(\"hello\")")?;
    h.store()?.keep("test")?;
    assert!(wait_until(|| h.on_screen()));
    h.open()?;
    thread::sleep(Duration::from_millis(1500));
    let button = Target::Widget(id, Button::Screen);
    h.press(button)?;
    assert!(wait_until(|| !h.on_screen()), "off the screen");
    let widget = h.store()?.find("test")?;
    assert!(widget.kept && !widget.on_screen);
    assert!(h.dir.join("config/trellis/sprouts/test.rhai").exists());

    h.chord(Some(CTRL), KEY_Z)?;
    assert!(
        wait_until(|| h.on_screen()),
        "Ctrl+Z puts it back in its place"
    );
    // Clicks do nothing just after the lists have moved.
    thread::sleep(Duration::from_millis(1200));
    h.press(button)?;
    assert!(wait_until(|| !h.on_screen()));
    thread::sleep(Duration::from_millis(1200));
    h.press(button)?;
    assert!(wait_until(|| h.on_screen()), "and so does the button");

    // Deleting is undone with a click.
    thread::sleep(Duration::from_millis(1200));
    h.press(Target::Widget(id, Button::Delete))?;
    assert!(wait_until(|| !h.on_screen()));
    assert_eq!(h.store()?.active()?.len(), 0);
    thread::sleep(Duration::from_millis(1200));
    h.press(Target::Undo)?;
    assert!(wait_until(|| h.on_screen()));
    assert!(h.store()?.find("test")?.kept);
    Ok(())
}

/// Every button in this widget is where the picture's middle is, and all of them say Delete.
#[test]
fn a_click_on_a_picture_does_nothing() -> TestResult {
    let h = Harness::start("picture")?;
    let id = h.add("Counter", COUNTER)?;
    assert!(wait_until(|| h.on_screen()));
    h.open()?;
    thread::sleep(Duration::from_millis(1500));
    let view = h.drawer()?;
    let (well, _) = view.wells().first().ok_or("no picture")?;
    let (w, h_) = (f64::from(well.w), f64::from(well.h));
    let corner = (f64::from(well.x), f64::from(well.y));
    let bg = theme().background;
    let middle = h.pixel(
        whole(w.mul_add(0.5, corner.0)),
        whole(h_.mul_add(0.5, corner.1)),
    );
    assert!(
        middle.is_some_and(|p| (p.r, p.g, p.b) != (bg.r(), bg.g(), bg.b())),
        "a picture is there"
    );
    for part in [0.1, 0.3, 0.5, 0.7, 0.9] {
        h.click((w.mul_add(0.5, corner.0), h_.mul_add(part, corner.1)))?;
    }
    thread::sleep(Duration::from_millis(300));
    let widget = h.store()?.get(id)?;
    assert_eq!(widget.storage, trellis_rhai_host::WidgetStorage::default());
    assert!(widget.on_screen);
    Ok(())
}

const fn whole(v: f64) -> i32 {
    #[allow(clippy::cast_possible_truncation)]
    let whole = v.round() as i32;
    whole
}

#[test]
fn a_blackout_hides_the_widgets_from_the_drawer_and_refuses_every_change() -> TestResult {
    let h = Harness::start("blackout")?;
    let secret = "ui_label(\"secret plan\")";
    let id = h.add("Secret", secret)?;
    h.open()?;
    let look = Request::Look {
        want: vec![(id, 0)],
        open: None,
        scale: 1,
    };
    assert!(wait_until(|| h
        .ask(&look)
        .is_ok_and(|r| r.pictures.len() == 1)));
    let open = h.ask(&look)?;
    let sent = serde_json::to_string(&open)?;
    assert!(
        sent.contains("Secret") && !sent.contains("secret plan"),
        "{sent}"
    );

    h.privacy(true);
    let red = theme().privacy_indicator;
    let stripe = || {
        h.pixel(438, 300)
            .is_some_and(|p| (p.r, p.g, p.b) == (red.r(), red.g(), red.b()))
    };
    assert!(wait_until(stripe), "the drawer says so");
    let hidden = Reply::default();
    for request in [
        look.clone(),
        Request::Do {
            id,
            act: Act::Delete,
        },
        Request::Do {
            id,
            act: Act::Close,
        },
        Request::Add {
            title: "System".to_owned(),
            on_screen: true,
        },
        Request::Undo,
    ] {
        assert_eq!(h.ask(&request)?, hidden, "{request:?}");
    }
    assert_eq!(h.store()?.active()?.len(), 1);
    // A wish goes nowhere.
    h.chord(None, 20)?;
    h.chord(None, ENTER)?;
    thread::sleep(Duration::from_millis(300));
    assert_eq!(h.lines("asked").len(), 0);
    h.privacy(false);
    assert!(wait_until(|| !stripe()));
    assert_eq!(h.ask(&look)?.tools.len(), 1);
    Ok(())
}

#[test]
fn a_widget_off_the_screen_costs_nothing_until_the_drawer_shows_it() -> TestResult {
    let h = Harness::start("idle")?;
    let id = h.add("Clock", "refresh_every(1); ui_label(format_time(\"%S\"))")?;
    h.store()?.keep("clock")?;
    h.store()?.close("clock")?;
    assert!(wait_until(|| h
        .ask(&Request::Look {
            want: vec![],
            open: None,
            scale: 1
        })
        .is_ok_and(|r| r.tools.iter().any(|t| !t.on_screen))));
    thread::sleep(Duration::from_millis(3500));
    let before = h.wakeups().ok_or("no process")?;
    thread::sleep(Duration::from_secs(4));
    let after = h.wakeups().ok_or("no process")?;
    assert!(after - before <= 2, "{} wake-ups in 4 s", after - before);

    let picture = || {
        let look = Request::Look {
            want: vec![(id, 0)],
            open: None,
            scale: 1,
        };
        let reply = h.ask(&look).ok()?;
        reply.pictures.first().map(|p| p.version)
    };
    let first = picture().ok_or("no picture")?;
    assert!(
        wait_until(|| picture().is_some_and(|v| v != first)),
        "its picture lives"
    );
    Ok(())
}

#[test]
fn the_ai_finishes_a_wish_while_the_drawer_is_closed() -> TestResult {
    let h = Harness::start("closed")?;
    h.open()?;
    // s, l, o, w
    for code in [31, 38, 24, 17] {
        h.chord(None, code)?;
    }
    h.chord(None, ENTER)?;
    assert!(wait_until(|| !h.lines("asked").is_empty()));
    h.chord(None, ESCAPE)?;
    assert!(wait_until(|| !h.is_open()));
    thread::sleep(Duration::from_millis(300));
    assert!(h.drawer_runs(), "it waits for the AI");
    // The same process opens again.
    h.open()?;
    h.chord(None, ESCAPE)?;
    assert!(wait_until(|| !h.is_open()));
    std::fs::write(h.dir.join("go"), "")?;
    assert!(wait_until(|| !h.drawer_runs()), "then it ends");
    Ok(())
}

#[test]
fn the_power_menu_has_the_keyboard_whichever_of_the_two_opened_last() -> TestResult {
    let h = Harness::start("power")?;
    h.open()?;
    h.open_power_menu()?;
    h.chord(None, ESCAPE)?;
    assert!(wait_until(|| !h.power_menu_shows()), "Escape is the menu's");
    assert!(h.is_open(), "the drawer is still there");
    assert!(wait_until(|| h.is_focused()), "and has the keyboard again");
    h.chord(None, ESCAPE)?;
    assert!(wait_until(|| !h.drawer_runs()));

    h.open_power_menu()?;
    h.toggle()?;
    assert!(wait_until(|| h.drawer_runs()));
    // Long enough for the drawer to appear and want the keyboard.
    thread::sleep(Duration::from_secs(1));
    assert!(h.power_menu_shows(), "nothing hides the menu");
    h.chord(None, ESCAPE)?;
    assert!(wait_until(|| !h.power_menu_shows()));
    assert!(h.drawer_runs(), "Escape was the menu's");
    Ok(())
}

/// With `blackout_on_screen_lock = false` a lock is no blackout, and hides them all the same.
#[test]
fn a_locked_screen_hides_the_widgets_and_refuses_every_change() -> TestResult {
    let h = Harness::start("locked")?;
    let id = h.add("Secret", "ui_label(\"plan\")")?;
    assert!(wait_until(|| h.on_screen()));
    h.open()?;
    // The AI is at work: s, l, o, w
    for code in [31, 38, 24, 17] {
        h.chord(None, code)?;
    }
    h.chord(None, ENTER)?;
    assert!(wait_until(|| !h.lines("asked").is_empty()));
    h.set_privacy(PrivacyState {
        session_locked: true,
        ..PrivacyState::default()
    });
    assert!(wait_until(|| !h.on_screen()), "off the desktop");
    h.chord(None, ESCAPE)?;
    assert!(
        wait_until(|| !h.drawer_runs()),
        "the AI was stopped, so nothing is left to wait for"
    );
    let look = Request::Look {
        want: vec![(id, 0)],
        open: None,
        scale: 1,
    };
    let delete = Request::Do {
        id,
        act: Act::Delete,
    };
    for request in [look.clone(), delete] {
        assert_eq!(h.ask(&request)?, Reply::default(), "{request:?}");
    }
    h.privacy(false);
    assert!(wait_until(|| h.on_screen()));
    assert_eq!(h.ask(&look)?.tools.len(), 1);
    Ok(())
}

/// It comes to the screen after the drawer opened, at the place where the drawer is.
#[test]
fn a_floating_widget_never_covers_the_drawer() -> TestResult {
    let h = Harness::start("cover")?;
    let id = h.add(
        "Cover",
        "ui_column([ui_big(\"Close\"), ui_big(\"Delete\")])",
    )?;
    assert!(wait_until(|| h.on_screen()));
    h.open()?;
    let head = || -> Vec<Option<RgbaColor>> {
        (30..280)
            .step_by(3)
            .flat_map(|x| (26..40).step_by(3).map(move |y| (x, y)))
            .map(|(x, y)| h.pixel(x, y))
            .collect()
    };
    let before = head();
    // Long enough to have seen it.
    thread::sleep(Duration::from_millis(1600));
    for act in [
        Act::Keep {
            seen: h.ask(&Request::Undo)?.tools.first().map_or(0, |t| t.seen),
        },
        Act::Place("top-left".to_owned()),
        Act::Float(true),
        Act::Close,
        Act::Show,
    ] {
        let reply = h.ask(&Request::Do { id, act })?;
        assert!(!reply.refused, "{:?}", reply.said);
        thread::sleep(Duration::from_millis(300));
    }
    assert!(!h.on_screen(), "it has moved");
    thread::sleep(Duration::from_millis(500));
    assert!(head() == before, "the drawer is on top");
    h.toggle()?;
    assert!(wait_until(|| !h.is_open()));
    assert!(
        wait_until(|| h.pixel(100, 34).is_some_and(|p| p != EMPTY)),
        "and there it is"
    );
    Ok(())
}

/// Someone who sends their request a byte at a time holds the others up for two seconds at most.
#[test]
fn a_dribbling_client_does_not_lock_the_drawer_out() -> TestResult {
    let h = Harness::start("dribble")?;
    let slow = std::os::unix::net::UnixStream::connect(socket_path(&h.dir, DISPLAY))?;
    let dribble = thread::spawn(move || {
        let end = Instant::now() + Duration::from_secs(8);
        while Instant::now() < end && std::io::Write::write_all(&mut &slow, b" ").is_ok() {
            thread::sleep(Duration::from_millis(100));
        }
    });
    thread::sleep(Duration::from_millis(200));
    let answer = h.ask(&Request::Undo);
    dribble.join().map_err(|_| "the client broke")?;
    assert_eq!(answer?.state, State::Ready);
    Ok(())
}

#[test]
fn neither_process_uses_a_folder_others_can_get_into() -> TestResult {
    let h = Harness::start("open")?;
    let open = h.dir.join("open");
    std::fs::create_dir(&open)?;
    std::fs::set_permissions(&open, std::fs::Permissions::from_mode(0o755))?;
    for part in ["--widgets", "--drawer"] {
        let mut child = Command::new(env!("CARGO_BIN_EXE_trellis-shell"))
            .arg(part)
            .arg("--socket")
            .arg(h.dir.join("supervisor.sock"))
            .arg("--wayland-socket")
            .arg(h.dir.join(DISPLAY))
            .env_clear()
            .env("HOME", &h.dir)
            .env("XDG_RUNTIME_DIR", &open)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        let mut status = None;
        let ended = wait_until(|| {
            status = child.try_wait().ok().flatten();
            status.is_some()
        });
        let _ = child.kill();
        let _ = child.wait();
        assert!(ended && status.is_some_and(|s| !s.success()), "{part}");
        assert_eq!(std::fs::read_dir(&open)?.count(), 0, "{part} made nothing");
    }
    Ok(())
}

/// How often the [`COUNTER`] was pressed.
fn count(h: &Harness, id: i64) -> Option<i64> {
    let storage = h.store().ok()?.get(id).ok()?.storage;
    storage.get("n").and_then(serde_json::Value::as_i64)
}

/// The middle of the open widget's picture on the screen.
fn middle_of_picture(view: &View) -> Option<(f64, f64)> {
    let ys: Vec<u32> = (0..720)
        .filter(|y| view.picture_at((220.0, f64::from(*y))).is_some())
        .collect();
    let (first, last) = (ys.first()?, ys.last()?);
    Some((220.0, f64::from(u32::midpoint(*first, *last))))
}

#[test]
fn a_tools_only_widget_is_used_inside_the_drawer_and_is_the_same_one_on_the_screen() -> TestResult {
    let h = Harness::start("use")?;
    let id = h.add("Counter", COUNTER)?;
    h.store()?.keep("counter")?;
    h.store()?.close("counter")?;
    h.open()?;
    thread::sleep(Duration::from_millis(1500));
    h.press(Target::Widget(id, Button::Open))?;
    thread::sleep(Duration::from_millis(1500));
    let view = h.drawer_with(Some(id))?;
    let at = middle_of_picture(&view).ok_or("no picture")?;
    h.click(at)?;
    assert!(wait_until(|| count(&h, id) == Some(1)), "it was pressed");
    // Keys are not for the widget.
    h.chord(None, 31)?;
    thread::sleep(Duration::from_millis(300));
    assert!(!h.on_screen(), "it is in the drawer only");
    h.click(at)?;
    assert!(wait_until(|| count(&h, id) == Some(2)));

    // The AI swaps the script: the click that was on its way does nothing.
    let other = COUNTER.replace("+ 1", "+ 100");
    let look = Request::Look {
        want: Vec::new(),
        open: Some((id, 0)),
        scale: 1,
    };
    let picture = h.ask(&look)?.large.ok_or("no picture")?;
    let middle = (picture.size.0 / 2, picture.size.1 / 2);
    let on_its_way = Request::Click {
        id,
        version: picture.version,
        from: middle,
        to: middle,
        scale: 1,
    };
    h.store()?.set_script("counter", &other, Utc::now())?;
    // At once, before the widget process has looked for changes by itself.
    let reply = h.ask(&on_its_way)?;
    assert!(reply.refused, "{:?}", reply.said);
    h.click(at)?;
    thread::sleep(Duration::from_millis(100));
    assert_eq!(count(&h, id), Some(2));
    thread::sleep(Duration::from_millis(2000));
    h.click(at)?;
    assert!(wait_until(|| count(&h, id) == Some(102)), "seen by now");

    // Escape goes back, and only then closes.
    h.chord(None, ESCAPE)?;
    thread::sleep(Duration::from_millis(500));
    assert!(h.is_open());
    h.chord(None, ESCAPE)?;
    assert!(wait_until(|| !h.is_open()));
    // On the screen it goes on from there.
    h.store()?.show(id, Utc::now())?;
    assert!(wait_until(|| h.on_screen()));
    assert_eq!(count(&h, id), Some(102));
    Ok(())
}

#[test]
fn a_timer_set_in_the_drawer_ends_after_it_closed() -> TestResult {
    let h = Harness::start("timer")?;
    let script = "fn begin() { alert_at(now().unix + 6, \"Tea & <b>cake</b>\"); save(\"n\", 1); }\n\
                  refresh_every(1); ui_column([ui_button(\"Go Go Go\", \"begin\"), ui_label(format_time(\"%S\"))])";
    let id = h.add("Timer", script)?;
    h.store()?.keep("timer")?;
    h.store()?.close("timer")?;
    h.open()?;
    thread::sleep(Duration::from_millis(1500));
    h.press(Target::Widget(id, Button::Open))?;
    thread::sleep(Duration::from_millis(1500));
    // On a busy computer the picture may not be there yet, or not take the first click.
    let mut began = false;
    for _ in 0..3 {
        let view = h.drawer_with(Some(id))?;
        let top = (0..720).find(|y| view.picture_at((220.0, f64::from(*y))).is_some());
        let button = top.map(|top| f64::from(top) + 28.0);
        let left = button.and_then(|button| {
            (0..440).find(|x| view.picture_at((f64::from(*x), button)).is_some())
        });
        if let Some((left, button)) = left.zip(button) {
            h.click((f64::from(left) + 40.0, button))?;
        }
        began = wait_until(|| count(&h, id) == Some(1));
        if began {
            break;
        }
    }
    assert!(began, "the button of the widget");
    h.chord(None, ESCAPE)?;
    thread::sleep(Duration::from_millis(100));
    h.chord(None, ESCAPE)?;
    assert!(wait_until(|| !h.is_open()));
    assert_eq!(h.lines("notified").len(), 0);
    // The first try fails.
    std::fs::write(h.dir.join("deaf"), "")?;
    assert!(wait_until(|| !h.dir.join("deaf").exists()), "it is tried");
    assert!(wait_until(|| !h.lines("notified").is_empty()), "it ends");
    let said = h.lines("notified").concat();
    assert!(
        said.contains("Widget \u{201c}Timer\u{201d}|Tea &amp; &lt;b&gt;cake&lt;/b&gt;|"),
        "{said}"
    );
    Ok(())
}

#[test]
fn one_key_hides_the_widgets_and_brings_the_same_ones_back() -> TestResult {
    let mut h = Harness::start("hide")?;
    let bare = h.covered();
    h.add("Clock", "refresh_every(1); ui_label(format_time(\"%S\"))")?;
    assert!(wait_until(|| h.on_screen()));
    let before = h.store()?.find("clock")?;
    h.hide_or_show()?;
    assert!(wait_until(|| h.covered() == bare), "nothing is left");
    assert_eq!(h.store()?.find("clock")?, before, "nothing else changed");
    thread::sleep(Duration::from_millis(500));
    let slept = h.wakeups().ok_or("no process")?;
    thread::sleep(Duration::from_secs(4));
    let slept = h.wakeups().ok_or("no process")? - slept;
    assert!(slept <= 2, "{slept} wake-ups in 4 s");

    // A new one appears, and leaves the hidden one its place.
    h.add("New", "ui_label(\"new\")")?;
    assert!(wait_until(|| h.covered() > bare));
    assert!(!h.on_screen());
    // A reload changes nothing about that.
    if let Some(mut host) = h.host.take() {
        host.kill()?;
        host.wait()?;
    }
    assert!(wait_until(|| h.covered() == bare));
    h.run()?;
    assert!(wait_until(|| h.covered() > bare));
    thread::sleep(Duration::from_millis(500));
    assert!(!h.on_screen(), "still hidden");
    h.hide_or_show()?;
    assert!(wait_until(|| h.on_screen()), "back in its place");

    // Hidden again, the drawer says so and has the way back.
    h.hide_or_show()?;
    assert!(wait_until(|| h.covered() == bare));
    h.open()?;
    thread::sleep(Duration::from_millis(1500));
    h.press(Target::BringBack)?;
    assert!(wait_until(|| h.on_screen()));
    // Not behind the lock.
    h.set_privacy(PrivacyState {
        session_locked: true,
        ..PrivacyState::default()
    });
    assert!(wait_until(|| !h.on_screen()));
    h.hide_or_show()?;
    thread::sleep(Duration::from_millis(500));
    h.privacy(false);
    assert!(wait_until(|| h.on_screen()), "the key did nothing there");
    Ok(())
}

/// Two widgets, one floating; the drawer and the power menu are open as well.
#[test]
fn only_floating_widgets_make_way_for_a_full_screen_window() -> TestResult {
    let h = Harness::start("aside")?;
    let bare = h.covered();
    let id = h.add("Float", "ui_label(\"float\")")?;
    h.store()?.set_on_top(id, true)?;
    assert!(wait_until(|| h.on_screen()));
    let alone = h.covered();
    h.add("Behind", "ui_label(\"behind\")")?;
    assert!(wait_until(|| h.covered() > alone));
    let behind = h.covered() - alone;
    let film = serde_json::json!([{
        "id": 1, "app_id": "x", "title": "", "output": "default", "tag_mask": 1,
        "floating": false, "fullscreen": true, "urgent": false, "pid": null,
        "geometry": { "x": 0, "y": 0, "width": 1920, "height": 1080 },
    }]);
    let none = serde_json::json!([]);

    // A flash of full screen moves nothing.
    h.windows(&film)?;
    thread::sleep(Duration::from_millis(60));
    h.windows(&none)?;
    for _ in 0..20 {
        assert!(h.on_screen(), "no flicker");
        thread::sleep(Duration::from_millis(20));
    }
    h.windows(&film)?;
    assert!(wait_until(|| !h.on_screen()), "out of the way");
    assert_eq!(h.covered(), bare + behind, "the other one stays");
    assert!(h.store()?.get(id)?.on_screen, "in its record too");
    // Short breaks do not bring it back.
    h.windows(&none)?;
    thread::sleep(Duration::from_millis(300));
    h.windows(&film)?;
    for _ in 0..30 {
        assert!(!h.on_screen(), "no flicker");
        thread::sleep(Duration::from_millis(20));
    }

    h.open()?;
    h.open_power_menu()?;
    thread::sleep(Duration::from_millis(500));
    assert!(h.power_menu_shows() && h.is_open(), "both stay over it");
    h.chord(None, ESCAPE)?;
    assert!(wait_until(|| !h.power_menu_shows()));
    h.toggle()?;
    assert!(wait_until(|| !h.is_open()));
    h.windows(&none)?;
    assert!(wait_until(|| h.on_screen()), "back in its place");

    // Not wanted.
    h.runtime
        .block_on(h.broker.apply_config_toml("[conjure]\nstep_aside = false"))?;
    h.windows(&film)?;
    thread::sleep(Duration::from_millis(600));
    assert!(h.on_screen());
    Ok(())
}
