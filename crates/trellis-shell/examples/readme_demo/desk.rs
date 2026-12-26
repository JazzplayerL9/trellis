//! The desktop that is recorded, and the hands of the person using it.
//!
//! The compositor and the supervisor run in this process, as in the end-to-end tests, because
//! only then can keys be pressed and pictures be taken from inside. The bar, the chat panel, the
//! widgets, `trellis-ai`, `trellis-desktop-mcp` and `trellis-conjure` are the real programs.

use std::collections::BTreeMap;
use std::os::unix::ffi::OsStrExt as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use smithay::backend::input::ButtonState;
use trellis_comp::ai_actions::ActionServer;
use trellis_comp::supervisor_bridge::SupervisorBridge;
use trellis_comp::{HeadlessWaylandServer, KeyModifiers, KeySymbol};
use trellis_proto::{ClientRole, Rect};
use trellis_rhai_host::WidgetStore;
use trellis_supervisor::SupervisorBroker;
use trellis_supervisor::actions::{ActionDesk, ActionLog};
use trellis_supervisor::role_verify::{RoleVerifier, exe_matches_role};
use trellis_supervisor::server::{bind_socket, serve_with_verifier};
use trellis_supervisor::watcher::load_or_create_default_config;

use crate::AnyError;
use crate::reel::Reel;
use crate::storyboard::{SCREEN, TERMINAL};

const DISPLAY: &str = "wayland-demo";
const LEFT_BUTTON: u32 = 0x110;
const SHIFT: u32 = 42;
const ENTER: u32 = 28;
const ESCAPE: u32 = 1;

/// How long starting something may take.
const START_LIMIT: Duration = Duration::from_secs(20);
/// How long the AI may take.
const AI_LIMIT: Duration = Duration::from_secs(240);

/// The part of waiting for the AI that stays in real time at each end, and what is left of the
/// rest.
const WAIT_SEEN: Duration = Duration::from_millis(600);
const WAIT_SHOWN: Duration = Duration::from_millis(1400);
/// The same for the time between the widget's appearance and the end of the answer.
const ANSWER_SEEN: Duration = Duration::from_millis(1400);
const ANSWER_SHOWN: Duration = Duration::from_millis(400);

/// A running desktop.
pub struct Desk {
    dir: PathBuf,
    server: Arc<Mutex<HeadlessWaylandServer>>,
    /// The recording.
    pub reel: Reel,
    pointer: (i32, i32),
    /// The scripts of the widgets that were there before the last request.
    known: BTreeMap<i64, String>,
    stop: Arc<AtomicBool>,
    pump: Option<JoinHandle<()>>,
    programs: Vec<Child>,
    _runtime: tokio::runtime::Runtime,
}

impl Desk {
    /// Starts everything in `dir`, whose folders the environment of this process already names.
    /// Trellis's programs are taken from `programs`. Pictures go to `out`.
    pub fn start(dir: &Path, programs: &Path, out: &Path) -> Result<Self, AnyError> {
        let config = load_or_create_default_config(&dir.join("config/trellis/trellis.toml"))?;
        let run = dir.join("run");
        let socket = run.join("trellis/supervisor.sock");
        let broker = SupervisorBroker::new(config.clone()).with_actions(ActionDesk::with_log(
            ActionLog::new(dir.join("state/trellis/audit")),
        ));
        // The compositor is this program; every other one passes the usual check.
        let me = std::env::current_exe()?;
        let verifier = RoleVerifier::with_exe_policy(move |role, exe| {
            if role == ClientRole::Compositor {
                exe == me
            } else {
                exe_matches_role(role, exe)
            }
        });
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()?;
        let entered = runtime.enter();
        let serving = serve_with_verifier(bind_socket(&socket)?, socket.clone(), broker, verifier);
        runtime.spawn(async move {
            let _ = serving.await;
        });
        drop(entered);

        let mut server =
            HeadlessWaylandServer::bind_in_dir(&run, DISPLAY, config, SCREEN.0, SCREEN.1)?;
        let shell = programs.join("trellis-shell");
        server.set_chat_panel_program(&shell);
        server.enable_capture_socket()?;
        let server = Arc::new(Mutex::new(server));
        let stop = Arc::new(AtomicBool::new(false));
        let pump = pump(&server, &stop, SupervisorBridge::spawn(socket));
        let mut desk = Self {
            dir: dir.to_owned(),
            reel: Reel::new(out, Arc::clone(&server)),
            server,
            pointer: (0, 0),
            known: BTreeMap::new(),
            stop,
            pump: Some(pump),
            programs: Vec::new(),
            _runtime: runtime,
        };
        for role in ["--layer-shell", "--widgets"] {
            let program = Command::new(&shell)
                .arg(role)
                .env("WAYLAND_DISPLAY", DISPLAY)
                .stdin(Stdio::null())
                .spawn()?;
            desk.programs.push(program);
        }
        desk.until("the bar", START_LIMIT, |desk| {
            Ok(desk.lock()?.state().latest_layer_shm_buffer().is_some())
        })?;
        desk.open_terminal()?;
        Ok(desk)
    }

    fn lock(&self) -> Result<MutexGuard<'_, HeadlessWaylandServer>, AnyError> {
        self.server
            .lock()
            .map_err(|_| "the compositor panicked".into())
    }

    fn open_terminal(&self) -> Result<(), AnyError> {
        let home = self.dir.join("home");
        self.lock()?.spawn_terminal_in_dir(Some(&home));
        self.until("the terminal", START_LIMIT, |desk| {
            Ok(!desk.lock()?.wm_state().windows.is_empty())
        })?;
        let (x, y, width, height) = TERMINAL;
        let mut server = self.lock()?;
        let id = server.wm_state().windows.first().ok_or("no terminal")?.id;
        let place = Rect {
            x,
            y,
            width,
            height,
        };
        server.state_mut().core.set_floating_geometry(id, place);
        // Sends the terminal its new size.
        let config = server.state().core.config().clone();
        server.state_mut().apply_config(config)?;
        drop(server);
        thread::sleep(Duration::from_secs(2));
        Ok(())
    }

    /// Waits for `what`.
    fn until(
        &self,
        what: &str,
        limit: Duration,
        done: impl Fn(&Self) -> Result<bool, AnyError>,
    ) -> Result<(), AnyError> {
        let deadline = Instant::now() + limit;
        while !done(self)? {
            if Instant::now() > deadline {
                return Err(format!("waited too long for {what}").into());
            }
            thread::sleep(Duration::from_millis(40));
        }
        Ok(())
    }

    /// Lets `ms` milliseconds pass.
    #[allow(
        clippy::unused_self,
        reason = "reads as one of the things a person does"
    )]
    pub fn rest(&self, ms: u64) {
        thread::sleep(Duration::from_millis(ms));
    }

    fn key(&self, code: u32, shift: bool) -> Result<(), AnyError> {
        let mut server = self.lock()?;
        if shift {
            server.inject_evdev_key(SHIFT, true)?;
        }
        server.inject_evdev_key(code, true)?;
        server.inject_evdev_key(code, false)?;
        if shift {
            server.inject_evdev_key(SHIFT, false)?;
        }
        drop(server);
        Ok(())
    }

    /// Types `text`, with `ms` milliseconds after each key.
    pub fn write(&self, text: &str, ms: u64) -> Result<(), AnyError> {
        for letter in text.chars() {
            let code = key_of(letter).ok_or_else(|| format!("no key for {letter:?}"))?;
            self.key(code, letter.is_ascii_uppercase())?;
            self.rest(ms.max(5));
        }
        Ok(())
    }

    /// Presses Enter, after noting which widgets there are.
    pub fn enter(&mut self) -> Result<(), AnyError> {
        self.known = self.widgets()?;
        self.key(ENTER, false)
    }

    /// Presses Escape.
    pub fn escape(&self) -> Result<(), AnyError> {
        self.key(ESCAPE, false)
    }

    /// Presses `Super+Space`, and waits until the panel is there or gone.
    pub fn toggle_chat(&self) -> Result<(), AnyError> {
        let open = self.lock()?.chat_panel_buffer().is_some();
        self.lock()?
            .simulate_key(KeyModifiers::SUPER, KeySymbol::Space)?;
        self.until("the chat panel", START_LIMIT, |desk| {
            Ok(desk.lock()?.chat_panel_buffer().is_some() != open)
        })
    }

    /// Puts the pointer at `(x, y)`.
    pub fn point_at(&mut self, x: i32, y: i32) -> Result<(), AnyError> {
        self.pointer = (x, y);
        self.lock()?
            .handle_pointer_absolute(f64::from(x), f64::from(y))?;
        Ok(())
    }

    /// Moves the pointer to `(x, y)` within `ms` milliseconds.
    pub fn glide_to(&mut self, x: i32, y: i32, ms: i32) -> Result<(), AnyError> {
        let (from_x, from_y) = self.pointer;
        let steps = (ms / 16).max(1);
        for step in 1..=steps {
            let part = f64::from(step) / f64::from(steps);
            // Starts and ends slowly.
            let eased = part * part * 2.0_f64.mul_add(-part, 3.0);
            let between = |a: i32, b: i32| f64::from(b - a).mul_add(eased, f64::from(a));
            self.lock()?
                .handle_pointer_absolute(between(from_x, x), between(from_y, y))?;
            self.rest(16);
        }
        self.pointer = (x, y);
        Ok(())
    }

    /// Clicks where the pointer is.
    pub fn click(&self) -> Result<(), AnyError> {
        for state in [ButtonState::Pressed, ButtonState::Released] {
            self.lock()?.handle_pointer_button(LEFT_BUTTON, state)?;
            self.rest(60);
        }
        Ok(())
    }

    fn widgets(&self) -> Result<BTreeMap<i64, String>, AnyError> {
        let store = WidgetStore::open(
            &self.dir.join("data/trellis/tools.db"),
            &self.dir.join("config/trellis/sprouts"),
        )?;
        let active = store.active()?;
        Ok(active.into_iter().map(|w| (w.id, w.script)).collect())
    }

    /// Whether a `trellis-ai` of this desktop is running.
    fn ai_is_busy(&self) -> bool {
        let here = format!("XDG_RUNTIME_DIR={}", self.dir.join("run").display());
        std::fs::read_dir("/proc").is_ok_and(|all| {
            all.flatten().any(|process| {
                let at = process.path();
                std::fs::read_link(at.join("exe")).is_ok_and(|exe| exe.ends_with("trellis-ai"))
                    && std::fs::read(at.join("environ")).is_ok_and(|environ| {
                        environ.split(|b| *b == 0).any(|v| v == here.as_bytes())
                    })
            })
        })
    }

    /// Waits for the answer to what was just sent, which must add or change a widget. Most of
    /// the waiting is shown faster.
    pub fn see_the_ai_change_the_widgets(&mut self) -> Result<(), AnyError> {
        let sent = self.reel.now();
        self.until("the question to be asked", START_LIMIT, Self::ai_asked)?;
        self.until("the AI to change a widget", AI_LIMIT, |desk| {
            let changed = desk.widgets()? != desk.known;
            if !changed && !desk.ai_is_busy() {
                return Err("the AI answered without making or changing a widget".into());
            }
            Ok(changed)
        })?;
        let changed = self.reel.now();
        self.until("the end of the answer", AI_LIMIT, |desk| {
            Ok(!desk.ai_is_busy())
        })?;
        let done = self.reel.now();
        self.reel.hurry(
            sent + WAIT_SEEN,
            changed.saturating_sub(Duration::from_millis(200)),
            WAIT_SHOWN,
        );
        self.reel.hurry(
            changed + WAIT_SEEN,
            done.saturating_sub(ANSWER_SEEN),
            ANSWER_SHOWN,
        );
        Ok(())
    }

    fn ai_asked(&self) -> Result<bool, AnyError> {
        Ok(self.ai_is_busy() || self.widgets()? != self.known)
    }
}

impl Drop for Desk {
    fn drop(&mut self) {
        for program in &mut self.programs {
            let _ = program.kill();
            let _ = program.wait();
        }
        self.stop.store(true, Ordering::Release);
        if let Some(pump) = self.pump.take() {
            let _ = pump.join();
        }
    }
}

/// The compositor's loop, in the order of the `--drm` one: clients, state, the AI's actions,
/// and the frame callbacks that `trellis-comp --headless` does not send.
fn pump(
    server: &Arc<Mutex<HeadlessWaylandServer>>,
    stop: &Arc<AtomicBool>,
    mut bridge: SupervisorBridge,
) -> JoinHandle<()> {
    let (server, stop) = (Arc::clone(server), Arc::clone(stop));
    thread::spawn(move || {
        let mut actions = ActionServer::isolated();
        while !stop.load(Ordering::Acquire) {
            if let Ok(mut server) = server.lock() {
                let _ = server.pump_once();
                let privacy = server.state().core.privacy_gate().state();
                bridge.publish_if_changed(&server.wm_state(), &privacy);
                actions.tick(&mut server, &mut bridge);
                let _ = server.send_frame_callbacks();
            }
            thread::sleep(Duration::from_millis(4));
        }
    })
}

/// The evdev code of the key for `letter` on a US keyboard.
fn key_of(letter: char) -> Option<u32> {
    const ROWS: [(u32, &str); 4] = [
        (2, "1234567890-="),
        (16, "qwertyuiop[]"),
        (30, "asdfghjkl;'"),
        (44, "zxcvbnm,./"),
    ];
    if letter == ' ' {
        return Some(57);
    }
    let letter = letter.to_ascii_lowercase();
    ROWS.iter().find_map(|(first, row)| {
        let at = row.find(letter)?;
        Some(first + u32::try_from(at).ok()?)
    })
}

/// `path` as a word for `/bin/sh`.
pub fn quoted(path: &Path) -> String {
    let text = String::from_utf8_lossy(path.as_os_str().as_bytes()).replace('\'', r"'\''");
    format!("'{text}'")
}
