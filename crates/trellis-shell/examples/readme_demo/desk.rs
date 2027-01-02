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
use trellis_comp::clipboard_process::keeper_channel;
use trellis_comp::scenes::SceneServer;
use trellis_comp::stay_awake::ThreadedSleepBlocker;
use trellis_comp::supervisor_bridge::SupervisorBridge;
use trellis_comp::{HeadlessWaylandServer, KeyModifiers, KeySymbol};
use trellis_layout::Registry;
use trellis_proto::night_light::NightMeans;
use trellis_proto::{ClientRole, Rect, StateSnapshot};
use trellis_rhai_host::WidgetStore;
use trellis_shell::layer_shell::{BarFrame, render_bar_bgra};
use trellis_shell::text::TextRenderer;
use trellis_shell::theme::ResolvedTheme;
use trellis_supervisor::SupervisorBroker;
use trellis_supervisor::actions::{ActionDesk, ActionLog};
use trellis_supervisor::consent::Consent;
use trellis_supervisor::role_verify::{RoleVerifier, exe_matches_role};
use trellis_supervisor::server::{bind_socket, serve_with_verifier};
use trellis_supervisor::watcher::load_or_create_default_config;

use crate::AnyError;
use crate::reel::{Film, Reel};
use crate::storyboard::{SCREEN, TERMINAL};
use crate::window;

const DISPLAY: &str = "wayland-demo";
const LEFT_BUTTON: u32 = 0x110;
const RIGHT_BUTTON: u32 = 0x111;
const SHIFT: u32 = 42;
const SUPER: u32 = 125;
const ENTER: u32 = 28;
const ESCAPE: u32 = 1;
const CTRL: u32 = 29;
const V: u32 = 47;
const DOWN: u32 = 108;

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
    pub fn start(dir: &Path, programs: &Path, out: &Path, film: Film) -> Result<Self, AnyError> {
        let config = load_or_create_default_config(&dir.join("config/trellis/trellis.toml"))?;
        let run = dir.join("run");
        let socket = run.join("trellis/supervisor.sock");
        let home = dir.join("home").display().to_string();
        let consent = Consent::new(dir.join("state/trellis/consent"));
        let broker = SupervisorBroker::new(config.clone()).with_actions(
            ActionDesk::with_log(ActionLog::new(dir.join("state/trellis/audit")))
                .with_confirm(|desk| desk.with_dir(Some(home)).with_consent(consent)),
        );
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
        server.set_key_sheet_program(&shell);
        server.set_power_menu_program(&shell);
        server.set_locker_program(std::env::current_exe()?);
        server.set_clipboard_list_program(&shell);
        let (compositors, keepers) = keeper_channel()?;
        server.enable_clipboard_keeper(compositors);
        let keeper = Command::new(programs.join("trellis-clip"))
            .arg("--handed-over")
            .stdin(keepers)
            .spawn()?;
        // The film shows the colour itself: a real screen does it after the picture is made.
        server.enable_night_light(&run, NightMeans::Gamma);
        // The bar takes clicks once the compositor says that it listens. The real one would ask
        // logind to keep the computer awake.
        let no_logind = ThreadedSleepBlocker::with_call(Arc::new(|| Err("none here".to_owned())));
        server.enable_stay_awake(&run, Box::new(no_logind));
        server.enable_capture_socket()?;
        let server = Arc::new(Mutex::new(server));
        let stop = Arc::new(AtomicBool::new(false));
        let scenes = SceneServer::isolated(
            dir.join("config/trellis/scenes"),
            vec![dir.join("data/applications")],
            dir.join("home"),
        );
        let actions = ActionServer::isolated().with_scenes(scenes);
        let pump = pump(&server, &stop, SupervisorBridge::spawn(socket), actions);
        let mut desk = Self {
            dir: dir.to_owned(),
            reel: Reel::new(out, film, Arc::clone(&server)),
            server,
            pointer: (0, 0),
            known: BTreeMap::new(),
            stop,
            pump: Some(pump),
            programs: vec![keeper],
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
        Ok(desk)
    }

    fn lock(&self) -> Result<MutexGuard<'_, HeadlessWaylandServer>, AnyError> {
        self.server
            .lock()
            .map_err(|_| "the compositor panicked".into())
    }

    /// All windows, also those behind another tab.
    fn count_windows(&self) -> Result<usize, AnyError> {
        let wm = self.lock()?.wm_state();
        Ok(wm.windows.len() + wm.hidden_tabs.len())
    }

    /// Waits until there are `count` windows, and until they have drawn themselves.
    pub fn see_windows(&self, count: usize) -> Result<(), AnyError> {
        self.until("the windows", START_LIMIT, |desk| {
            Ok(desk.count_windows()? >= count)
        })?;
        self.rest(900);
        Ok(())
    }

    /// Opens a terminal, tiled like any window.
    pub fn open_shell(&self) -> Result<(), AnyError> {
        let before = self.count_windows()?;
        let home = self.dir.join("home");
        self.lock()?.spawn_terminal_in_dir(Some(&home));
        self.see_windows(before + 1)
    }

    /// Opens the made-up program `id`.
    pub fn open_app(&mut self, id: &str) -> Result<(), AnyError> {
        let before = self.count_windows()?;
        let me = std::env::current_exe()?.display().to_string();
        let command = window::app(id)?.command(&me);
        let (program, args) = command.split_first().ok_or("no command")?;
        let child = Command::new(program)
            .args(args)
            .env("WAYLAND_DISPLAY", DISPLAY)
            .stdin(Stdio::null())
            .spawn()?;
        self.programs.push(child);
        self.see_windows(before + 1)
    }

    /// Presses a shortcut of the desktop, with `words` for it at the lower edge.
    pub fn shortcut(
        &self,
        words: &str,
        mods: KeyModifiers,
        key: KeySymbol,
    ) -> Result<(), AnyError> {
        self.reel.caption(words)?;
        self.rest(250);
        // Some shortcuts go on until Super is let go.
        self.lock()?.inject_evdev_key(SUPER, true)?;
        self.lock()?.simulate_key(mods, key)?;
        self.rest(60);
        self.lock()?.inject_evdev_key(SUPER, false)?;
        Ok(())
    }

    /// Keeps Super down and taps `key` `times`, with `ms` milliseconds after each.
    pub fn hold_and_tap(
        &self,
        words: &str,
        key: KeySymbol,
        times: usize,
        ms: u64,
    ) -> Result<(), AnyError> {
        self.reel.caption(words)?;
        self.rest(250);
        self.lock()?.inject_evdev_key(SUPER, true)?;
        for _ in 0..times {
            self.lock()?.simulate_key(KeyModifiers::SUPER, key)?;
            self.rest(ms);
        }
        self.lock()?.inject_evdev_key(SUPER, false)?;
        Ok(())
    }

    /// Where the bar has the picture of the layout.
    pub fn layout_picture(&self) -> Result<(i32, i32), AnyError> {
        let snapshot = StateSnapshot {
            wm: self.lock()?.wm_state(),
            ..StateSnapshot::default()
        };
        let (width, height) = (SCREEN.0, u32::from(snapshot.config.bar.height_px));
        let mut pixels = vec![0; usize::try_from(width * height * 4)?];
        let frame = BarFrame {
            width,
            height,
            scale: 1,
            stay_awake: None,
            night: None,
            tray: &[],
            notify: None,
            hover: None,
        };
        let theme = ResolvedTheme::from_config(&snapshot.config.theme);
        let text = TextRenderer::system(&snapshot.config.bar.font_family);
        let places = render_bar_bgra(&mut pixels, frame, &snapshot, &theme, &text, "12:00");
        let (left, right) = places.layout.ok_or("no layout in the bar")?;
        Ok((
            i32::try_from(u32::midpoint(left, right))?,
            i32::try_from(height / 2)?,
        ))
    }

    /// The middle of the row of layout `id` in the bar's list, from the top of the screen.
    pub fn layout_row(id: &str) -> Result<i32, AnyError> {
        let row = Registry::builtin().ids().position(|other| other == id);
        Ok(38 + 26 * i32::try_from(row.ok_or("no such layout")?)? + 13)
    }

    /// Opens the terminal of the AI's demo, floating at its place.
    pub fn open_terminal(&self) -> Result<(), AnyError> {
        self.open_shell()?;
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

    /// Presses the arrow that points down.
    pub fn down(&self) -> Result<(), AnyError> {
        self.key(DOWN, false)
    }

    /// Presses Ctrl+Enter, which says yes to a card.
    pub fn approve(&self) -> Result<(), AnyError> {
        self.lock()?.inject_evdev_key(CTRL, true)?;
        self.key(ENTER, false)?;
        self.lock()?.inject_evdev_key(CTRL, false)?;
        Ok(())
    }

    /// Pastes in the terminal.
    pub fn paste(&self) -> Result<(), AnyError> {
        self.lock()?.inject_evdev_key(CTRL, true)?;
        self.key(V, true)?;
        self.lock()?.inject_evdev_key(CTRL, false)?;
        Ok(())
    }

    /// Copies `text`, as a program would.
    pub fn copy(&self, text: &str) -> Result<(), AnyError> {
        let done = Command::new("wl-copy")
            .arg(text)
            .env("WAYLAND_DISPLAY", DISPLAY)
            .stdin(Stdio::null())
            .status()?;
        if !done.success() {
            return Err("wl-copy failed".into());
        }
        self.rest(300);
        Ok(())
    }

    /// Waits until the clipboard list is there.
    pub fn see_clipboard_list(&self) -> Result<(), AnyError> {
        self.until("the clipboard list", START_LIMIT, |desk| {
            Ok(desk.lock()?.clipboard_list_buffer().is_some())
        })
    }

    /// Waits until the power menu is there.
    pub fn see_power_menu(&self) -> Result<(), AnyError> {
        self.until("the power menu", START_LIMIT, |desk| {
            Ok(desk.lock()?.power_menu_buffer().is_some())
        })
    }

    /// Waits until the screen is locked, or open again.
    pub fn see_locked(&self, locked: bool) -> Result<(), AnyError> {
        self.until("the lock screen", START_LIMIT, |desk| {
            Ok(desk.lock()?.state().is_session_locked() == locked)
        })
    }

    /// Waits until there are `count` widgets on the screen.
    pub fn see_widgets(&self, count: usize) -> Result<(), AnyError> {
        self.until("the widgets", START_LIMIT, |desk| {
            Ok(desk.widgets()?.len() == count)
        })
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

    /// Drags the window under the pointer to `(x, y)`, with Super held.
    pub fn drag_window_to(&mut self, x: i32, y: i32, ms: i32) -> Result<(), AnyError> {
        self.lock()?.inject_evdev_key(SUPER, true)?;
        self.lock()?
            .handle_pointer_button(LEFT_BUTTON, ButtonState::Pressed)?;
        self.rest(150);
        self.glide_to(x, y, ms)?;
        self.rest(350);
        self.lock()?
            .handle_pointer_button(LEFT_BUTTON, ButtonState::Released)?;
        self.lock()?.inject_evdev_key(SUPER, false)?;
        Ok(())
    }

    /// Waits until the list of shortcuts is there.
    pub fn see_key_sheet(&self) -> Result<(), AnyError> {
        self.until("the list of shortcuts", START_LIMIT, |desk| {
            Ok(desk.lock()?.key_sheet_buffer().is_some())
        })
    }

    /// Drags what is under the pointer to `(x, y)`.
    pub fn drag_to(&mut self, x: i32, y: i32, ms: i32) -> Result<(), AnyError> {
        self.lock()?
            .handle_pointer_button(LEFT_BUTTON, ButtonState::Pressed)?;
        self.rest(100);
        self.glide_to(x, y, ms)?;
        self.rest(100);
        self.lock()?
            .handle_pointer_button(LEFT_BUTTON, ButtonState::Released)?;
        Ok(())
    }

    /// Clicks where the pointer is.
    pub fn click(&self) -> Result<(), AnyError> {
        self.click_with(LEFT_BUTTON)
    }

    /// Clicks where the pointer is, with the right button.
    pub fn right_click(&self) -> Result<(), AnyError> {
        self.click_with(RIGHT_BUTTON)
    }

    fn click_with(&self, button: u32) -> Result<(), AnyError> {
        for state in [ButtonState::Pressed, ButtonState::Released] {
            self.lock()?.handle_pointer_button(button, state)?;
            self.rest(60);
        }
        Ok(())
    }

    /// Closes the panel from another window: `Super+Space` goes to it first.
    pub fn leave_chat(&self) -> Result<(), AnyError> {
        self.lock()?
            .simulate_key(KeyModifiers::SUPER, KeySymbol::Space)?;
        self.rest(400);
        self.escape()?;
        self.until("the chat panel to go", START_LIMIT, |desk| {
            Ok(desk.lock()?.chat_panel_buffer().is_none())
        })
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

    /// Waits until the AI has said all it has to say.
    pub fn see_the_ai_answer(&self) -> Result<(), AnyError> {
        self.until("the question to be asked", START_LIMIT, Self::ai_asked)?;
        self.until("the end of the answer", AI_LIMIT, |desk| {
            Ok(!desk.ai_is_busy())
        })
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
    mut actions: ActionServer,
) -> JoinHandle<()> {
    let (server, stop) = (Arc::clone(server), Arc::clone(stop));
    thread::spawn(move || {
        while !stop.load(Ordering::Acquire) {
            if let Ok(mut server) = server.lock() {
                let _ = server.pump_once();
                let privacy = server.state().core.privacy_gate().state();
                bridge.publish_if_changed(&server.bar_state(), &privacy);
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
