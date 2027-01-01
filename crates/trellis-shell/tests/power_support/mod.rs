//! A headless compositor whose power menu is the real one, a stand-in logind and a program with
//! one window. Shared by the tests of the power menu, the power button and the list of shortcuts,
//! which the same program shows.
//!
//! Nothing here can reach the host: the runtime directory is a fresh one, the locker is a script
//! that only leaves a note, and requests to sleep, restart or power off end in [`FakeLogind`].

#![allow(
    dead_code,
    reason = "each test binary uses its own part of this harness"
)]
#![allow(missing_docs, reason = "test harness")]

use std::os::fd::AsFd as _;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use smithay::backend::input::ButtonState;
use smithay_client_toolkit::reexports::client::globals::{GlobalListContents, registry_queue_init};
use smithay_client_toolkit::reexports::client::protocol::{
    wl_buffer, wl_compositor, wl_registry, wl_shm, wl_shm_pool, wl_surface,
};
use smithay_client_toolkit::reexports::client::{
    Connection, Dispatch, EventQueue, QueueHandle, delegate_noop,
};
use smithay_client_toolkit::reexports::protocols::xdg::shell::client::{
    xdg_surface, xdg_toplevel, xdg_wm_base,
};
use trellis_comp::logind::LogindBus;
use trellis_comp::{ActionOutcome, HeadlessWaylandServer, KeyModifiers, KeySymbol};
use trellis_proto::TrellisConfig;
use trellis_proto::power_menu::PowerAction;
use trellis_shell::pam::Authenticator;
use trellis_shell::text::TextRenderer;
use trellis_shell::{LiveTheme, SessionLockOptions, run_session_locker};
use trellis_test_support::{FakeLogind, PrivateBus, install_executable};

pub type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

pub const ESCAPE: u32 = 1;
pub const ENTER: u32 = 28;
pub const KEY_A: u32 = 30;
pub const DOWN: u32 = 108;
pub const BTN_LEFT: u32 = 0x110;
pub const WAIT: Duration = Duration::from_secs(10);
pub const SOCKET: &str = "wayland-trellis-power-0";
pub const SCREEN_W: u32 = 1280;
pub const SCREEN_H: u32 = 720;

pub struct Harness {
    pub srv: Arc<Mutex<HeadlessWaylandServer>>,
    pub logind: FakeLogind,
    _bus: PrivateBus,
    dir: PathBuf,
    stop: Arc<AtomicBool>,
    pump: Option<JoinHandle<()>>,
}

impl Harness {
    /// A compositor whose menu is the real one.
    pub fn start(label: &str) -> TestResult<Self> {
        // The user's own config must not change the row heights.
        let real = env!("CARGO_BIN_EXE_trellis-shell");
        Self::with_menu(
            label,
            &format!(
                "exec env -i PATH=/usr/bin:/bin HOME=\"$XDG_RUNTIME_DIR\" \
                 XDG_CONFIG_HOME=\"$XDG_RUNTIME_DIR\" XDG_RUNTIME_DIR=\"$XDG_RUNTIME_DIR\" \
                 WAYLAND_DISPLAY=\"$WAYLAND_DISPLAY\" '{real}' \"$@\""
            ),
        )
    }

    /// A compositor whose menu is this shell script.
    pub fn with_menu(label: &str, script: &str) -> TestResult<Self> {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "trellis-power-e2e-{label}-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir)?;
        let menu = dir.join("menu");
        install_executable(&menu, format!("#!/bin/sh\n{script}\n").as_bytes())?;
        let locker = dir.join("locker");
        let note = dir.join("lock-asked");
        install_executable(
            &locker,
            format!("#!/bin/sh\necho x >> '{}'\n", note.display()).as_bytes(),
        )?;

        let bus = PrivateBus::start(&format!("power-{label}"))?;
        let logind = FakeLogind::start(&bus)?;
        let mut server = HeadlessWaylandServer::bind_in_dir(
            &dir,
            SOCKET,
            TrellisConfig::default(),
            SCREEN_W,
            SCREEN_H,
        )?;
        server.set_key_sheet_program(menu.clone());
        server.set_power_menu_program(menu);
        server.set_locker_program(locker);
        server.enable_power_actions(LogindBus::at(bus.address()), false);
        server.enable_screen_power();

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
        Ok(Self {
            srv,
            logind,
            _bus: bus,
            dir,
            stop,
            pump: Some(pump),
        })
    }

    pub fn server(&self) -> TestResult<MutexGuard<'_, HeadlessWaylandServer>> {
        Ok(self.srv.lock().map_err(|_| "compositor mutex poisoned")?)
    }

    pub fn is_open(&self) -> bool {
        self.srv.lock().is_ok_and(|srv| srv.power_menu_open())
    }

    pub fn on_screen(&self) -> bool {
        self.srv
            .lock()
            .is_ok_and(|srv| srv.power_menu_buffer().is_some())
    }

    pub fn asks(&self) -> Option<PowerAction> {
        self.srv.lock().ok()?.power_menu_asks()
    }

    /// `Super+Escape`, and waits until the menu is drawn.
    pub fn open(&self) -> TestResult {
        // The one before may be closed but still drawn, until its process has ended.
        let gone = wait_until(|| !self.is_open() && !self.on_screen());
        assert!(gone, "the last menu is still there");
        let outcome = self
            .server()?
            .simulate_key(KeyModifiers::SUPER, KeySymbol::Escape)?;
        assert_eq!(outcome, Some(ActionOutcome::PowerMenuRequested));
        assert!(wait_until(|| self.on_screen()), "the menu never appeared");
        // Let it get the keyboard.
        thread::sleep(Duration::from_millis(100));
        Ok(())
    }

    pub fn tap(&self, code: u32) -> TestResult {
        let mut srv = self.server()?;
        srv.inject_evdev_key(code, true)?;
        srv.inject_evdev_key(code, false)?;
        drop(srv);
        thread::sleep(Duration::from_millis(30));
        Ok(())
    }

    /// Picks `action` in the open list with the keyboard.
    pub fn pick(&self, action: PowerAction) -> TestResult {
        for _ in PowerAction::ALL.iter().take_while(|a| **a != action) {
            self.tap(DOWN)?;
        }
        self.tap(ENTER)
    }

    /// The pixels of the menu's title.
    fn title(&self) -> Option<Vec<u8>> {
        let rgba = self.srv.lock().ok()?.power_menu_buffer()?.rgba.clone();
        // The list has six rows, a question at least five: less than one row of either.
        rgba.get(..rgba.len() / 8).map(<[u8]>::to_vec)
    }

    /// Picks `action` in the open list and waits until the question about it is on screen.
    /// Until the menu has read the question it ignores all keys but Escape.
    pub fn pick_and_be_asked(&self, action: PowerAction) -> TestResult {
        let list = self.title().ok_or("no menu on screen")?;
        self.pick(action)?;
        assert!(wait_until(|| self.asks() == Some(action)), "it asks first");
        let question_drawn = || self.title().is_some_and(|title| title != list);
        assert!(wait_until(question_drawn), "the question never appeared");
        Ok(())
    }

    pub fn click(&self) -> TestResult {
        let mut srv = self.server()?;
        srv.handle_pointer_button(BTN_LEFT, ButtonState::Pressed)?;
        srv.handle_pointer_button(BTN_LEFT, ButtonState::Released)?;
        drop(srv);
        Ok(())
    }

    pub fn lock_was_asked(&self) -> bool {
        self.dir.join("lock-asked").exists()
    }

    pub fn no_calls_for(&self, time: Duration) -> bool {
        thread::sleep(time);
        self.logind.power_calls().is_empty()
    }

    /// A file in this compositor's own folder, `$XDG_RUNTIME_DIR` for what it starts.
    pub fn file(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }

    pub fn socket(&self) -> PathBuf {
        self.dir.join(SOCKET)
    }

    /// Locks the session with the real locker's code, until the letter `a` is entered.
    pub fn lock(&self) -> TestResult<JoinHandle<Result<(), String>>> {
        let (ready_tx, ready) = mpsc::channel();
        let socket = self.socket().to_string_lossy().into_owned();
        let locker = thread::spawn(move || {
            run_session_locker(SessionLockOptions {
                wayland_socket: Some(socket),
                username: "tester".into(),
                theme: LiveTheme::new(TrellisConfig::default().theme),
                text: Arc::new(TextRenderer::pixel_fallback()),
                font_loader: None,
                authenticator: Arc::new(OneLetter),
                enable_fprintd: false,
                fingerprint_finger: None,
                ready_tx: Some(ready_tx),
                status_tx: None,
            })
            .map_err(|err| err.to_string())
        });
        ready.recv_timeout(WAIT)?;
        Ok(locker)
    }

    pub fn unlock(&self, locker: JoinHandle<Result<(), String>>) -> TestResult {
        self.tap(KEY_A)?;
        self.tap(ENTER)?;
        locker.join().map_err(|_| "the locker panicked")??;
        Ok(())
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(pump) = self.pump.take() {
            let _ = pump.join();
        }
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

struct OneLetter;

impl Authenticator for OneLetter {
    fn authenticate(&self, _: &str, password: &str) -> Result<(), String> {
        (password == "a").then_some(()).ok_or_else(|| "no".into())
    }
}

pub fn wait_until(mut check: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + WAIT;
    while Instant::now() < deadline {
        if check() {
            return true;
        }
        thread::sleep(Duration::from_millis(10));
    }
    check()
}

/// A program with one window.
pub struct Editor {
    queue: EventQueue<Client>,
    shm: wl_shm::WlShm,
    surface: wl_surface::WlSurface,
    toplevel: xdg_toplevel::XdgToplevel,
}

struct Client;

impl Editor {
    pub fn open(h: &Harness) -> TestResult<Self> {
        let stream = std::os::unix::net::UnixStream::connect(h.socket())?;
        let conn = Connection::from_socket(stream)?;
        let (globals, mut queue) = registry_queue_init::<Client>(&conn)?;
        let qh = queue.handle();
        let compositor: wl_compositor::WlCompositor = globals.bind(&qh, 1..=4, ())?;
        let shell: xdg_wm_base::XdgWmBase = globals.bind(&qh, 1..=1, ())?;
        let shm: wl_shm::WlShm = globals.bind(&qh, 1..=1, ())?;
        let surface = compositor.create_surface(&qh, ());
        let toplevel = shell
            .get_xdg_surface(&surface, &qh, ())
            .get_toplevel(&qh, ());
        toplevel.set_app_id("org.example.Editor".to_owned());
        surface.commit();
        queue.roundtrip(&mut Client)?;
        let editor = Self {
            queue,
            shm,
            surface,
            toplevel,
        };
        let mapped = wait_until(|| {
            h.srv.lock().is_ok_and(|srv| {
                let windows = srv.wm_state().windows;
                windows.iter().any(|w| w.app_id == "org.example.Editor")
            })
        });
        assert!(mapped, "the editor's window never appeared");
        Ok(editor)
    }

    /// Asks to be fullscreen and fills the whole screen with one opaque color.
    pub fn fill_screen(&mut self, h: &Harness, argb: u32) -> TestResult {
        let qh = self.queue.handle();
        self.toplevel.set_fullscreen(None);
        self.queue.roundtrip(&mut Client)?;
        let path = h.dir.join("window-pixels");
        let count = usize::try_from(SCREEN_W * SCREEN_H)?;
        std::fs::write(&path, argb.to_le_bytes().repeat(count))?;
        let file = std::fs::File::options()
            .read(true)
            .write(true)
            .open(&path)?;
        let (width, height) = (i32::try_from(SCREEN_W)?, i32::try_from(SCREEN_H)?);
        let size = width * height * 4;
        let pool = self.shm.create_pool(file.as_fd(), size, &qh, ());
        let format = wl_shm::Format::Argb8888;
        let buffer = pool.create_buffer(0, width, height, width * 4, format, &qh, ());
        self.surface.attach(Some(&buffer), 0, 0);
        self.surface.damage_buffer(0, 0, width, height);
        self.surface.commit();
        self.queue.roundtrip(&mut Client)?;
        Ok(())
    }

    pub fn stays(&mut self) -> TestResult {
        self.queue.roundtrip(&mut Client)?;
        Ok(())
    }
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Client {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<xdg_surface::XdgSurface, ()> for Client {
    fn event(
        _: &mut Self,
        surface: &xdg_surface::XdgSurface,
        event: xdg_surface::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            surface.ack_configure(serial);
        }
    }
}

delegate_noop!(Client: wl_compositor::WlCompositor);
delegate_noop!(Client: ignore wl_buffer::WlBuffer);
delegate_noop!(Client: ignore wl_shm::WlShm);
delegate_noop!(Client: wl_shm_pool::WlShmPool);
delegate_noop!(Client: ignore wl_surface::WlSurface);
delegate_noop!(Client: ignore xdg_wm_base::XdgWmBase);
delegate_noop!(Client: ignore xdg_toplevel::XdgToplevel);
