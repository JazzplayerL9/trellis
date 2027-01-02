//! End-to-end tests of dark screens against an isolated headless compositor with
//! `enable_screen_power`, which only tracks whether the displays would be off.
//!
//! A real `wayland-client` window listens to its keyboard and pointer:
//! 1. With stay-awake on, the screen goes dark by timeout or `blank` and wakes unlocked; the
//!    waking key or click never reaches the window, the next one does.
//!    So does a key that wakes the lock screen: it is not the first letter of the password.
//! 2. With stay-awake off, going dark asks for the session lock, and the screen wakes to it.
//! 3. The battery valve releasing `sleep` while the screen is dark locks the session.
//! 4. An app's idle inhibitor keeps the screen on.
//!
//! Spawns are frozen (the test client is the locker), the sleep blocker and the battery are
//! fakes, and the runtime dir is a fresh temp dir: nothing touches the host.

use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use smithay::backend::input::ButtonState;
use trellis_comp::battery::BatteryReading;
use trellis_comp::screen_power::WAKE_CLICK_GRACE;
use trellis_comp::stay_awake::{InhibitGuard, ThreadedSleepBlocker, write_trigger};
use trellis_comp::{HeadlessWaylandServer, KeyModifiers, KeySymbol};
use trellis_proto::TrellisConfig;
use trellis_proto::config::PrivacyConfig;
use trellis_proto::stay_awake::{AwakeCommand, AwakeStatus, StayAwakeLevel, status_path};
use wayland_client::protocol::{
    wl_buffer, wl_compositor, wl_keyboard, wl_output, wl_pointer, wl_registry, wl_seat, wl_shm,
    wl_shm_pool, wl_surface,
};
use wayland_client::{Connection, Dispatch, EventQueue, QueueHandle, delegate_noop};
use wayland_protocols::ext::session_lock::v1::client::{
    ext_session_lock_manager_v1, ext_session_lock_surface_v1, ext_session_lock_v1,
};
use wayland_protocols::wp::idle_inhibit::zv1::client::{
    zwp_idle_inhibit_manager_v1, zwp_idle_inhibitor_v1,
};
use wayland_protocols::xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base};

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// `evdev` codes used by the tests.
const KEY_A: u32 = 30;
const KEY_LEFTSHIFT: u32 = 42;
const KEY_LEFTCTRL: u32 = 29;
const BTN_LEFT: u32 = 0x110;

#[derive(Default)]
struct Client {
    compositor: Option<wl_compositor::WlCompositor>,
    shm: Option<wl_shm::WlShm>,
    wm_base: Option<xdg_wm_base::XdgWmBase>,
    seat: Option<wl_seat::WlSeat>,
    output: Option<wl_output::WlOutput>,
    inhibit_manager: Option<zwp_idle_inhibit_manager_v1::ZwpIdleInhibitManagerV1>,
    lock_manager: Option<ext_session_lock_manager_v1::ExtSessionLockManagerV1>,
    /// `(evdev code, pressed)` for every key the window or the lock surface was sent.
    keys: Vec<(u32, bool)>,
    /// Buttons the window was sent.
    buttons: usize,
}

impl Dispatch<wl_registry::WlRegistry, ()> for Client {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        (): &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        let wl_registry::Event::Global {
            name, interface, ..
        } = event
        else {
            return;
        };
        match interface.as_str() {
            "wl_compositor" => state.compositor = Some(registry.bind(name, 4, qh, ())),
            "wl_shm" => state.shm = Some(registry.bind(name, 1, qh, ())),
            "xdg_wm_base" => state.wm_base = Some(registry.bind(name, 2, qh, ())),
            "wl_output" => state.output = Some(registry.bind(name, 1, qh, ())),
            "wl_seat" => state.seat = Some(registry.bind(name, 1, qh, ())),
            "zwp_idle_inhibit_manager_v1" => {
                state.inhibit_manager = Some(registry.bind(name, 1, qh, ()));
            }
            "ext_session_lock_manager_v1" => {
                state.lock_manager = Some(registry.bind(name, 1, qh, ()));
            }
            _ => {}
        }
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

impl Dispatch<ext_session_lock_surface_v1::ExtSessionLockSurfaceV1, ()> for Client {
    fn event(
        _: &mut Self,
        surface: &ext_session_lock_surface_v1::ExtSessionLockSurfaceV1,
        event: ext_session_lock_surface_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let ext_session_lock_surface_v1::Event::Configure { serial, .. } = event {
            surface.ack_configure(serial);
        }
    }
}

impl Dispatch<wl_keyboard::WlKeyboard, ()> for Client {
    fn event(
        state: &mut Self,
        _: &wl_keyboard::WlKeyboard,
        event: wl_keyboard::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_keyboard::Event::Key {
            key,
            state: pressed,
            ..
        } = event
        {
            let pressed = matches!(
                pressed,
                wayland_client::WEnum::Value(wl_keyboard::KeyState::Pressed)
            );
            state.keys.push((key, pressed));
        }
    }
}

impl Dispatch<wl_pointer::WlPointer, ()> for Client {
    fn event(
        state: &mut Self,
        _: &wl_pointer::WlPointer,
        event: wl_pointer::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if matches!(event, wl_pointer::Event::Button { .. }) {
            state.buttons += 1;
        }
    }
}

delegate_noop!(Client: wl_compositor::WlCompositor);
delegate_noop!(Client: ignore wl_shm::WlShm);
delegate_noop!(Client: wl_shm_pool::WlShmPool);
delegate_noop!(Client: ignore wl_buffer::WlBuffer);
delegate_noop!(Client: ignore wl_surface::WlSurface);
delegate_noop!(Client: ignore wl_seat::WlSeat);
delegate_noop!(Client: ignore wl_output::WlOutput);
delegate_noop!(Client: ignore xdg_wm_base::XdgWmBase);
delegate_noop!(Client: ignore xdg_toplevel::XdgToplevel);
delegate_noop!(Client: zwp_idle_inhibit_manager_v1::ZwpIdleInhibitManagerV1);
delegate_noop!(Client: zwp_idle_inhibitor_v1::ZwpIdleInhibitorV1);
delegate_noop!(Client: ext_session_lock_manager_v1::ExtSessionLockManagerV1);
delegate_noop!(Client: ignore ext_session_lock_v1::ExtSessionLockV1);

/// The compositor, one mapped and focused window, and the client that owns it, all driven from
/// the test thread.
struct Scene {
    dir: PathBuf,
    server: HeadlessWaylandServer,
    queue: EventQueue<Client>,
    client: Client,
    surface: wl_surface::WlSurface,
    backing: std::fs::File,
}

impl Drop for Scene {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn fake_blocker() -> ThreadedSleepBlocker {
    ThreadedSleepBlocker::with_call(Arc::new(|| {
        let null = std::fs::File::open("/dev/null").map_err(|err| err.to_string())?;
        Ok(Box::new(OwnedFd::from(null)) as InhibitGuard)
    }))
}

impl Scene {
    fn start(tag: &str, privacy: PrivacyConfig) -> Result<Self, Box<dyn std::error::Error>> {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "trellis-wl-dark-{tag}-{}-{nanos}",
            std::process::id()
        ));
        let config = TrellisConfig {
            privacy,
            ..TrellisConfig::default()
        };
        let mut server =
            HeadlessWaylandServer::bind_in_dir(&dir, "wayland-trellis-dark-0", config, 640, 480)?;
        server.freeze_spawns();
        server.enable_stay_awake(&dir, Box::new(fake_blocker()));
        server.enable_screen_power();
        let conn = Connection::from_socket(UnixStream::connect(server.socket_path())?)?;
        let queue = conn.new_event_queue();
        let qh = queue.handle();
        let _registry = conn.display().get_registry(&qh, ());
        let backing_path = dir.join("window.shm");
        std::fs::write(&backing_path, vec![0xff_u8; 64 * 64 * 4])?;
        let backing = std::fs::File::options()
            .read(true)
            .write(true)
            .open(&backing_path)?;

        // Globals first, then the window.
        let mut pending = (server, queue, Client::default());
        for _ in 0..20 {
            pump(&mut pending.0, &mut pending.1, &mut pending.2)?;
        }
        let (server, queue, client) = pending;
        let compositor = client.compositor.clone().ok_or("no wl_compositor")?;
        let surface = compositor.create_surface(&qh, ());
        let mut scene = Self {
            dir,
            server,
            queue,
            client,
            surface,
            backing,
        };
        scene.map_window()?;
        Ok(scene)
    }

    fn map_window(&mut self) -> TestResult {
        use std::os::fd::AsFd as _;
        let qh = self.queue.handle();
        let seat = self.client.seat.clone().ok_or("no wl_seat")?;
        let _keyboard = seat.get_keyboard(&qh, ());
        let _pointer = seat.get_pointer(&qh, ());
        let wm_base = self.client.wm_base.clone().ok_or("no xdg_wm_base")?;
        let toplevel = wm_base
            .get_xdg_surface(&self.surface, &qh, ())
            .get_toplevel(&qh, ());
        toplevel.set_app_id("editor".to_owned());
        self.surface.commit();
        self.run_for(Duration::from_millis(60))?;
        let shm = self.client.shm.clone().ok_or("no wl_shm")?;
        let pool = shm.create_pool(self.backing.as_fd(), 64 * 64 * 4, &qh, ());
        let buffer = pool.create_buffer(0, 64, 64, 64 * 4, wl_shm::Format::Xrgb8888, &qh, ());
        self.surface.attach(Some(&buffer), 0, 0);
        self.surface.damage(0, 0, 64, 64);
        self.surface.commit();
        self.run_for(Duration::from_millis(60))?;
        assert_eq!(self.server.wm_state().windows.len(), 1, "window mapped");
        // Put the pointer over the window.
        self.server.handle_pointer_absolute(30.0, 60.0)?;
        self.run_for(Duration::from_millis(20))
    }

    fn run_for(&mut self, dur: Duration) -> TestResult {
        let end = Instant::now() + dur;
        while Instant::now() < end {
            pump(&mut self.server, &mut self.queue, &mut self.client)?;
            std::thread::sleep(Duration::from_millis(3));
        }
        Ok(())
    }

    /// Runs until `done`, for as long as a busy machine may need; `false` if it never came.
    fn until(&mut self, done: impl Fn(&Self) -> bool) -> Result<bool, Box<dyn std::error::Error>> {
        let end = Instant::now() + Duration::from_secs(10);
        while !done(self) {
            if Instant::now() >= end {
                return Ok(false);
            }
            self.run_for(Duration::from_millis(10))?;
        }
        Ok(true)
    }

    const fn dark(&self) -> bool {
        self.server.state().screens_dark()
    }

    const fn locks(&self) -> u64 {
        self.server.state().idle_lock_requests()
    }

    /// Runs until the screen is dark; returns how long that took.
    fn wait_dark(&mut self) -> Result<Duration, Box<dyn std::error::Error>> {
        let start = Instant::now();
        while !self.dark() {
            if start.elapsed() > Duration::from_secs(5) {
                return Err("the screen never went dark".into());
            }
            self.run_for(Duration::from_millis(10))?;
        }
        Ok(start.elapsed())
    }

    fn key(&mut self, code: u32, pressed: bool) -> TestResult {
        self.server.inject_evdev_key(code, pressed)?;
        self.run_for(Duration::from_millis(15))
    }

    fn click(&mut self, state: ButtonState) -> TestResult {
        self.server.handle_pointer_button(BTN_LEFT, state)?;
        self.run_for(Duration::from_millis(15))
    }

    fn set_level(&mut self, level: StayAwakeLevel) {
        self.server
            .state_mut()
            .apply_stay_awake(AwakeCommand::Set(level));
    }

    /// Locks the session from the test client, as `trellis-shell --lock` would.
    fn lock(
        &mut self,
    ) -> Result<ext_session_lock_v1::ExtSessionLockV1, Box<dyn std::error::Error>> {
        let manager = self.client.lock_manager.clone().ok_or("no lock manager")?;
        let qh = self.queue.handle();
        let lock = manager.lock(&qh, ());
        let compositor = self.client.compositor.clone().ok_or("no wl_compositor")?;
        let output = self.client.output.clone().ok_or("no wl_output")?;
        // The lock surface takes the keyboard; its keys land in `client.keys` like any others.
        let surface = compositor.create_surface(&qh, ());
        let _lock_surface = lock.get_lock_surface(&surface, &output, &qh, ());
        assert!(self.until(|s| s.server.state().is_session_locked())?);
        // Its surface gets the keyboard.
        self.run_for(Duration::from_millis(40))?;
        Ok(lock)
    }
}

/// One non-blocking exchange between client and compositor.
fn pump(
    server: &mut HeadlessWaylandServer,
    queue: &mut EventQueue<Client>,
    client: &mut Client,
) -> TestResult {
    queue.flush()?;
    server.pump_once()?;
    if let Some(guard) = queue.prepare_read()
        && let Err(err) = guard.read()
        && !matches!(&err, wayland_client::backend::WaylandError::Io(io)
            if io.kind() == std::io::ErrorKind::WouldBlock)
    {
        return Err(err.into());
    }
    queue.dispatch_pending(client)?;
    Ok(())
}

/// Every timeout off except the ones a test sets.
fn quiet() -> PrivacyConfig {
    PrivacyConfig {
        idle_lock_timeout_secs: 0,
        screen_off_locked_secs: 0,
        screen_off_idle_secs: 0,
        screen_off_awake_secs: 0,
        ..PrivacyConfig::default()
    }
}

#[test]
fn an_awake_screen_goes_dark_and_wakes_unlocked_without_leaking_the_waking_key() -> TestResult {
    let mut s = Scene::start(
        "awake",
        PrivacyConfig {
            screen_off_awake_secs: 1,
            ..quiet()
        },
    )?;
    s.key(KEY_A, true)?;
    s.key(KEY_A, false)?;
    assert_eq!(s.client.keys, [(KEY_A, true), (KEY_A, false)], "sanity");
    s.client.keys.clear();

    s.set_level(StayAwakeLevel::Idle);
    assert!(s.wait_dark()? >= Duration::from_millis(900));
    s.run_for(Duration::from_millis(50))?;
    let status = s.server.state().stay_awake_status();
    assert!(
        status.screen.dark && !status.screen.wakes_locked,
        "{status:?}"
    );

    s.key(KEY_A, true)?;
    assert!(!s.dark(), "any key wakes");
    s.key(KEY_A, false)?;
    assert_eq!(s.client.keys, [], "the waking key and its release are gone");
    assert_eq!(s.locks(), 0);
    assert!(!s.server.state().is_session_locked(), "wakes unlocked");
    s.key(KEY_A, true)?;
    s.key(KEY_A, false)?;
    assert_eq!(s.client.keys, [(KEY_A, true), (KEY_A, false)]);

    // Ctrl wakes: the key typed with it must not arrive bare.
    s.client.keys.clear();
    s.server.state_mut().blank_screens();
    for (key, pressed) in [
        (KEY_LEFTCTRL, true),
        (KEY_A, true),
        (KEY_A, false),
        (KEY_LEFTCTRL, false),
    ] {
        s.key(key, pressed)?;
    }
    assert!(!s.dark());
    assert_eq!(s.client.keys, []);
    Ok(())
}

#[test]
fn blank_by_chord_or_command_stays_dark_through_releases_and_wakes_on_click_or_motion() -> TestResult
{
    let mut s = Scene::start("blank", quiet())?;
    s.set_level(StayAwakeLevel::Idle);

    // Super+Shift+B, with Shift held as the client sees it: letting go does not wake.
    s.key(KEY_LEFTSHIFT, true)?;
    s.server
        .simulate_key(KeyModifiers::SUPER_SHIFT, KeySymbol::Letter('b'))?;
    assert!(s.dark(), "dark at once");
    s.key(KEY_LEFTSHIFT, false)?;
    assert!(s.dark(), "a release does not wake");
    assert_eq!(
        s.client.keys,
        [(KEY_LEFTSHIFT, true), (KEY_LEFTSHIFT, false)],
        "but the client is not left with Shift held"
    );
    s.server.handle_pointer_delta(3.0, 0.0)?;
    assert!(s.dark(), "motion right after blank is ignored");

    s.click(ButtonState::Pressed)?;
    assert!(!s.dark(), "a click wakes");
    s.click(ButtonState::Released)?;
    assert_eq!(s.client.buttons, 0, "and is not delivered");
    s.run_for(WAKE_CLICK_GRACE)?;
    s.click(ButtonState::Pressed)?;
    s.click(ButtonState::Released)?;
    assert_eq!(s.client.buttons, 2, "the next one is");

    // `trellis-awake blank`: the status file says dark, and that it wakes unlocked.
    write_trigger(&s.dir, AwakeCommand::Blank)?;
    s.wait_dark()?;
    s.run_for(Duration::from_millis(600))?;
    let on_disk = AwakeStatus::from_json(&std::fs::read_to_string(status_path(&s.dir))?)?;
    assert!(
        on_disk.screen.dark && !on_disk.screen.wakes_locked,
        "{on_disk:?}"
    );
    assert_eq!(on_disk.level, StayAwakeLevel::Idle, "the level is kept");
    s.server.handle_pointer_delta(3.0, 0.0)?;
    assert!(!s.dark(), "motion wakes");
    s.click(ButtonState::Pressed)?;
    s.click(ButtonState::Released)?;
    assert_eq!(s.client.buttons, 2, "a tap that began with motion is lost");
    assert_eq!(s.locks(), 0);
    Ok(())
}

#[test]
fn with_stay_awake_off_a_dark_screen_wakes_locked_and_unlocking_lights_it() -> TestResult {
    // The idle lock is off on purpose: going dark must lock by itself.
    let mut s = Scene::start(
        "off",
        PrivacyConfig {
            screen_off_idle_secs: 1,
            ..quiet()
        },
    )?;
    assert_eq!(s.locks(), 0);
    s.wait_dark()?;
    assert!(s.until(|s| s.locks() > 0)?);
    s.run_for(Duration::from_millis(30))?;
    assert_eq!(s.locks(), 1, "going dark asks for the lock, once");
    let lock = s.lock()?;
    assert!(s.dark(), "locking does not light the screen");
    assert!(s.server.state().stay_awake_status().screen.wakes_locked);

    s.key(KEY_A, true)?;
    s.key(KEY_A, false)?;
    assert!(!s.dark());
    assert!(s.server.state().is_session_locked(), "wakes locked");
    assert_eq!(
        s.client.keys,
        [],
        "not even the password field sees the key"
    );
    s.key(KEY_A, true)?;
    s.key(KEY_A, false)?;
    assert_eq!(
        s.client.keys,
        [(KEY_A, true), (KEY_A, false)],
        "the next key is typed into the lock screen"
    );

    // Dark again on the lock screen, then unlocked without any input (a fingerprint).
    s.server.state_mut().blank_screens();
    s.run_for(Duration::from_millis(30))?;
    assert!(s.dark());
    lock.unlock_and_destroy();
    assert!(s.until(|s| !s.server.state().is_session_locked())?);
    assert!(!s.dark(), "unlocking lights the screen");
    Ok(())
}

#[test]
fn input_that_beats_the_locker_sees_and_does_nothing_until_the_session_is_locked() -> TestResult {
    let mut s = Scene::start("race", quiet())?;
    s.server.state_mut().blank_screens();
    // Woken in the same instant, before the compositor even asked for the lock.
    for (key, pressed) in [(KEY_A, true), (KEY_A, false)] {
        s.server.inject_evdev_key(key, pressed)?;
    }
    s.run_for(Duration::from_millis(100))?;
    s.click(ButtonState::Pressed)?;
    s.click(ButtonState::Released)?;
    assert!(s.dark(), "not lit while unlocked");
    assert!(s.server.state().awaits_lock());
    assert_eq!((s.client.keys.len(), s.client.buttons), (0, 0));
    assert_eq!(s.locks(), 1);

    let lock = s.lock()?;
    assert!(!s.dark(), "the lock screen lights up by itself");
    lock.unlock_and_destroy();
    s.run_for(Duration::from_millis(100))?;
    assert!(!s.server.state().is_session_locked() && !s.dark());
    assert_eq!(s.locks(), 1, "unlocking settles it");
    Ok(())
}

#[test]
fn a_lock_starts_lit_and_stays_locked_with_stay_awake_on() -> TestResult {
    let mut s = Scene::start(
        "manual",
        PrivacyConfig {
            screen_off_locked_secs: 1,
            ..quiet()
        },
    )?;
    s.set_level(StayAwakeLevel::Sleep);
    // Already idle for longer than the lock screen's timeout when the lock engages.
    s.run_for(Duration::from_millis(1200))?;
    let locked_at = Instant::now();
    let _lock = s.lock()?;
    assert!(!s.dark(), "the lock screen starts lit");
    s.wait_dark()?;
    assert!(locked_at.elapsed() >= Duration::from_millis(950));
    s.key(KEY_A, true)?;
    assert!(!s.dark());
    assert!(s.server.state().is_session_locked());
    Ok(())
}

#[test]
fn an_app_inhibitor_keeps_the_awake_screen_on() -> TestResult {
    let mut s = Scene::start(
        "video",
        PrivacyConfig {
            screen_off_awake_secs: 1,
            ..quiet()
        },
    )?;
    s.set_level(StayAwakeLevel::Idle);
    let manager = s.client.inhibit_manager.clone().ok_or("no manager")?;
    let inhibitor = manager.create_inhibitor(&s.surface, &s.queue.handle(), ());
    s.run_for(Duration::from_millis(1500))?;
    assert!(!s.dark(), "a playing video keeps the screen on");
    inhibitor.destroy();
    assert!(s.wait_dark()? >= Duration::from_millis(900), "full timeout");
    Ok(())
}

#[test]
fn a_battery_release_while_dark_locks_and_stays_dark() -> TestResult {
    let mut s = Scene::start("battery", quiet())?;
    s.server.set_battery_reader(Arc::new(|| {
        Some(BatteryReading {
            pct: 9,
            discharging: true,
        })
    }));
    s.set_level(StayAwakeLevel::Sleep);
    s.server.state_mut().blank_screens();
    s.run_for(Duration::from_millis(300))?;
    let status = s.server.state().stay_awake_status();
    assert!(status.battery.warning && status.sleep_inhibitor_held);
    assert_eq!(s.locks(), 0);

    let deadline = Instant::now() + Duration::from_secs(8);
    while s.server.state().stay_awake_status().level != StayAwakeLevel::Off {
        assert!(Instant::now() < deadline, "the valve never released");
        s.run_for(Duration::from_millis(20))?;
    }
    s.run_for(Duration::from_millis(30))?;
    let status = s.server.state().stay_awake_status();
    assert!(!status.sleep_inhibitor_held);
    assert_eq!(status.battery.released_at_pct, Some(9));
    assert!(s.dark());
    assert_eq!(s.locks(), 1, "unlocked and dark without stay-awake: lock");
    Ok(())
}

#[test]
fn a_backend_without_screen_power_ignores_blank() -> TestResult {
    let dir = std::env::temp_dir().join(format!("trellis-wl-dark-none-{}", std::process::id()));
    let mut server = HeadlessWaylandServer::bind_in_dir(
        &dir,
        "wayland-trellis-dark-n",
        TrellisConfig::default(),
        64,
        64,
    )?;
    server.freeze_spawns();
    server.simulate_key(KeyModifiers::SUPER_SHIFT, KeySymbol::Letter('b'))?;
    server.pump_once()?;
    assert!(!server.state().screens_dark());
    assert_eq!(server.state().idle_lock_requests(), 0);
    drop(server);
    let _ = std::fs::remove_dir_all(&dir);
    Ok(())
}

#[test]
fn the_screen_level_keeps_an_awake_screen_on_and_the_sleep_level_does_not() -> TestResult {
    let mut s = Scene::start(
        "screen-level",
        PrivacyConfig {
            screen_off_awake_secs: 1,
            ..quiet()
        },
    )?;
    s.set_level(StayAwakeLevel::Screen);
    s.run_for(Duration::from_millis(1_600))?;
    assert!(!s.dark(), "the screen stays on");
    assert_eq!(s.locks(), 0);
    // Asked for by hand, it goes dark all the same.
    s.server.state_mut().blank_screens();
    assert!(s.dark());
    s.key(KEY_A, true)?;
    s.key(KEY_A, false)?;
    assert!(!s.dark());

    s.set_level(StayAwakeLevel::Sleep);
    let _ = s.wait_dark()?;
    Ok(())
}
