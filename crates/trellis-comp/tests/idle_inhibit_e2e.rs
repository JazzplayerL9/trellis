//! End-to-end stay-awake tests against an isolated headless compositor.
//!
//! A real `wayland-client` maps a toplevel and creates a `zwp_idle_inhibitor_v1` on it:
//! 1. While the window is shown, the idle lock does not fire after its timeout and an
//!    `ext_idle_notification_v1` is never told "idled"; destroying the inhibitor restarts the
//!    countdown and the lock fires after a full timeout.
//! 2. An inhibitor counts on whichever tag its window is, on a subsurface it counts for its
//!    window, and a client that disconnects without destroying
//!    it stops counting.
//! 3. The `Super+Shift+A` chord holds idle off by hand, Privacy Blackout hides app ids but
//!    keeps stay-awake on, and the `trellis-awake` trigger file drives the `sleep` level,
//!    whose (fake) sleep inhibitor is released by `off` and when the compositor exits.
//!
//! Nothing here touches the host: the runtime dir is a fresh temp dir, spawns are frozen (so
//! the idle lock never runs a real locker) and the sleep blocker is a counting fake.

use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use smithay::backend::input::KeyState;
use trellis_comp::stay_awake::{HeldInhibitor, InhibitGuard, ThreadedSleepBlocker, write_trigger};
use trellis_comp::{HeadlessWaylandServer, KeyModifiers, KeySymbol};
use trellis_proto::TrellisConfig;
use trellis_proto::stay_awake::{AwakeCommand, AwakeStatus, StayAwakeLevel, status_path};
use wayland_client::protocol::{
    wl_compositor, wl_registry, wl_seat, wl_subcompositor, wl_subsurface, wl_surface,
};
use wayland_client::{Connection, Dispatch, EventQueue, QueueHandle};
use wayland_protocols::ext::idle_notify::v1::client::{
    ext_idle_notification_v1, ext_idle_notifier_v1,
};
use wayland_protocols::wp::idle_inhibit::zv1::client::{
    zwp_idle_inhibit_manager_v1, zwp_idle_inhibitor_v1,
};
use wayland_protocols::xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base};

type TestResult = Result<(), Box<dyn std::error::Error>>;
type Shared = Arc<Mutex<HeadlessWaylandServer>>;

#[derive(Default)]
struct Client {
    compositor: Option<wl_compositor::WlCompositor>,
    subcompositor: Option<wl_subcompositor::WlSubcompositor>,
    wm_base: Option<xdg_wm_base::XdgWmBase>,
    seat: Option<wl_seat::WlSeat>,
    inhibit_manager: Option<zwp_idle_inhibit_manager_v1::ZwpIdleInhibitManagerV1>,
    idle_notifier: Option<ext_idle_notifier_v1::ExtIdleNotifierV1>,
    idled: usize,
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
        if let wl_registry::Event::Global {
            name, interface, ..
        } = event
        {
            match interface.as_str() {
                "wl_compositor" => state.compositor = Some(registry.bind(name, 4, qh, ())),
                "wl_subcompositor" => state.subcompositor = Some(registry.bind(name, 1, qh, ())),
                "xdg_wm_base" => state.wm_base = Some(registry.bind(name, 2, qh, ())),
                "wl_seat" => state.seat = Some(registry.bind(name, 1, qh, ())),
                "zwp_idle_inhibit_manager_v1" => {
                    state.inhibit_manager = Some(registry.bind(name, 1, qh, ()));
                }
                "ext_idle_notifier_v1" => {
                    state.idle_notifier = Some(registry.bind(name, 1, qh, ()));
                }
                _ => {}
            }
        }
    }
}

macro_rules! ignore_events {
    ($($ty:ty),* $(,)?) => {$(
        impl Dispatch<$ty, ()> for Client {
            fn event(_: &mut Self, _: &$ty, _: <$ty as wayland_client::Proxy>::Event, (): &(),
                     _: &Connection, _: &QueueHandle<Self>) {}
        }
    )*};
}
ignore_events!(
    wl_compositor::WlCompositor,
    wl_subcompositor::WlSubcompositor,
    wl_subsurface::WlSubsurface,
    wl_surface::WlSurface,
    wl_seat::WlSeat,
    xdg_toplevel::XdgToplevel,
    zwp_idle_inhibit_manager_v1::ZwpIdleInhibitManagerV1,
    zwp_idle_inhibitor_v1::ZwpIdleInhibitorV1,
    ext_idle_notifier_v1::ExtIdleNotifierV1,
);

impl Dispatch<xdg_wm_base::XdgWmBase, ()> for Client {
    fn event(
        _: &mut Self,
        base: &xdg_wm_base::XdgWmBase,
        event: xdg_wm_base::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            base.pong(serial);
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

impl Dispatch<ext_idle_notification_v1::ExtIdleNotificationV1, ()> for Client {
    fn event(
        state: &mut Self,
        _: &ext_idle_notification_v1::ExtIdleNotificationV1,
        event: ext_idle_notification_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if matches!(event, ext_idle_notification_v1::Event::Idled) {
            state.idled += 1;
        }
    }
}

fn runtime_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    std::env::temp_dir().join(format!(
        "trellis-wl-awake-{tag}-{}-{nanos}",
        std::process::id()
    ))
}

/// A server with a 1 s idle lock, frozen spawns (no real locker), and a pump thread.
struct Harness {
    dir: PathBuf,
    srv: Shared,
    stop: Arc<AtomicBool>,
    pump: Option<std::thread::JoinHandle<()>>,
    conn: Option<Connection>,
}

impl Harness {
    fn start(tag: &str) -> Result<Self, Box<dyn std::error::Error>> {
        let dir = runtime_dir(tag);
        let mut cfg = TrellisConfig::default();
        cfg.privacy.idle_lock_timeout_secs = 1;
        let mut server =
            HeadlessWaylandServer::bind_in_dir(&dir, "wayland-trellis-awake-0", cfg, 1280, 800)?;
        server.freeze_spawns();
        let socket = server.socket_path().to_path_buf();
        let srv = Arc::new(Mutex::new(server));
        let stop = Arc::new(AtomicBool::new(false));
        let (srv_bg, stop_bg) = (Arc::clone(&srv), Arc::clone(&stop));
        let pump = std::thread::spawn(move || {
            while !stop_bg.load(Ordering::Relaxed) {
                if let Ok(mut s) = srv_bg.lock() {
                    let _ = s.pump_once();
                }
                std::thread::sleep(Duration::from_millis(3));
            }
        });
        let conn = Connection::from_socket(UnixStream::connect(&socket)?)?;
        Ok(Self {
            dir,
            srv,
            stop,
            pump: Some(pump),
            conn: Some(conn),
        })
    }

    fn with<T>(
        &self,
        f: impl FnOnce(&mut HeadlessWaylandServer) -> T,
    ) -> Result<T, Box<dyn std::error::Error>> {
        let mut s = self.srv.lock().map_err(|_| "server mutex poisoned")?;
        Ok(f(&mut s))
    }

    fn status(&self) -> Result<AwakeStatus, Box<dyn std::error::Error>> {
        self.with(|s| s.state().stay_awake_status())
    }

    fn lock_requests(&self) -> Result<u64, Box<dyn std::error::Error>> {
        self.with(|s| s.state().idle_lock_requests())
    }

    /// The user does something: the countdown to the idle lock, which runs since the server
    /// started, begins anew. On a busy machine a test may take longer than that to get here.
    fn user_input(&self) -> TestResult {
        self.with(|s| s.state_mut().notify_input_activity())
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(pump) = self.pump.take() {
            let _ = pump.join();
        }
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// Lets the pump thread run (and the client dispatch) for `dur`.
fn settle(queue: &mut EventQueue<Client>, client: &mut Client, dur: Duration) -> TestResult {
    let end = Instant::now() + dur;
    while Instant::now() < end {
        std::thread::sleep(Duration::from_millis(20));
        queue.roundtrip(client)?;
    }
    Ok(())
}

/// Connects, binds globals and maps one toplevel with `app_id`.
fn map_window(
    h: &Harness,
    app_id: &str,
) -> Result<(EventQueue<Client>, Client, wl_surface::WlSurface), Box<dyn std::error::Error>> {
    let conn = h.conn.as_ref().ok_or("disconnected")?;
    let mut queue = conn.new_event_queue();
    let qh = queue.handle();
    let mut client = Client::default();
    let _registry = conn.display().get_registry(&qh, ());
    queue.roundtrip(&mut client)?;
    let compositor = client.compositor.clone().ok_or("no wl_compositor")?;
    let wm_base = client.wm_base.clone().ok_or("no xdg_wm_base")?;
    assert!(
        client.inhibit_manager.is_some(),
        "zwp_idle_inhibit_manager_v1 must be advertised"
    );
    let surface = compositor.create_surface(&qh, ());
    let xdg = wm_base.get_xdg_surface(&surface, &qh, ());
    let toplevel = xdg.get_toplevel(&qh, ());
    toplevel.set_app_id(app_id.to_owned());
    surface.commit();
    queue.roundtrip(&mut client)?;
    settle(&mut queue, &mut client, Duration::from_millis(60))?;
    assert_eq!(h.with(|s| s.wm_state().windows.len())?, 1, "window mapped");
    Ok((queue, client, surface))
}

#[test]
fn an_inhibitor_on_a_shown_window_holds_off_the_idle_lock_until_destroyed() -> TestResult {
    let h = Harness::start("lock")?;
    let (mut queue, mut client, surface) = map_window(&h, "mpv")?;
    let qh = queue.handle();
    let manager = client.inhibit_manager.clone().ok_or("no inhibit manager")?;
    let notifier = client.idle_notifier.clone().ok_or("no idle notifier")?;
    let seat = client.seat.clone().ok_or("no seat")?;
    h.user_input()?;
    let inhibitor = manager.create_inhibitor(&surface, &qh, ());
    let _notification = notifier.get_idle_notification(100, &seat, &qh, ());
    queue.roundtrip(&mut client)?;

    let status = h.status()?;
    assert!(status.client_inhibitor_active, "{status:?}");
    assert_eq!(status.client_app_ids, vec!["mpv".to_owned()]);
    assert_eq!(status.level, StayAwakeLevel::Off);
    // From here on nothing may ask for the lock, however long it took to get here.
    let before = h.lock_requests()?;

    settle(&mut queue, &mut client, Duration::from_millis(1600))?;
    assert_eq!(h.lock_requests()?, before, "no idle lock while inhibited");
    assert_eq!(client.idled, 0, "idle-notify clients are not told idle");
    assert_eq!(h.with(|s| s.state().automatic_idle_for())?, Duration::ZERO);
    assert_eq!(
        h.with(|s| s.state().idle_for_screen_power())?,
        Duration::ZERO,
        "no idle screen-off while inhibited"
    );
    assert!(
        h.with(|s| s.state().input_idle_for())? >= Duration::from_millis(1500),
        "plain input idle keeps counting"
    );

    inhibitor.destroy();
    queue.roundtrip(&mut client)?;
    let released = Instant::now();
    assert!(!h.status()?.client_inhibitor_active);
    let deadline = released + Duration::from_secs(4);
    while h.lock_requests()? == before && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
        queue.roundtrip(&mut client)?;
    }
    let waited = released.elapsed();
    assert_eq!(h.lock_requests()?, before + 1, "the idle lock arms again");
    assert!(
        waited >= Duration::from_millis(900),
        "the countdown restarts when inhibition ends (fired after {waited:?})"
    );
    assert_eq!(
        client.idled, 1,
        "idle-notify resumes after the inhibitor goes"
    );
    Ok(())
}

/// A video player's usual order: inhibit, then fullscreen (here by the shortcut).
#[test]
fn a_fullscreen_window_holds_off_the_idle_lock() -> TestResult {
    let h = Harness::start("fullscreen")?;
    let (mut queue, mut client, surface) = map_window(&h, "mpv")?;
    let manager = client.inhibit_manager.clone().ok_or("no inhibit manager")?;
    h.user_input()?;
    let _inhibitor = manager.create_inhibitor(&surface, &queue.handle(), ());
    queue.roundtrip(&mut client)?;
    h.with(|s| s.simulate_key(KeyModifiers::SUPER_SHIFT, KeySymbol::Letter('f')))??;
    let covers = h.with(|s| s.wm_state().fullscreen_window_on("HEADLESS-0"))?;
    assert!(covers.is_some(), "not fullscreen");
    assert!(h.status()?.client_inhibitor_active);
    let before = h.lock_requests()?;
    settle(&mut queue, &mut client, Duration::from_millis(1600))?;
    assert!(h.status()?.client_inhibitor_active);
    assert_eq!(h.lock_requests()?, before, "locked during the video");
    Ok(())
}

/// Waits until an app keeps the screen on, or none does.
fn wait_active(h: &Harness, active: bool) -> TestResult {
    let deadline = Instant::now() + Duration::from_secs(5);
    while h.status()?.client_inhibitor_active != active {
        if Instant::now() > deadline {
            return Err(format!("never became {active}: {:?}", h.status()?).into());
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    Ok(())
}

/// Two videos in one browser. It drops its only Wayland inhibitor when the first one ends, but
/// over D-Bus each video has a request of its own.
#[test]
fn over_the_bus_a_second_video_holds_off_the_idle_lock_after_the_first_ended() -> TestResult {
    let bus = trellis_test_support::PrivateBus::start("screensaver")?;
    let h = Harness::start("bus")?;
    let (mut queue, mut client, surface) = map_window(&h, "browser-stable")?;
    let manager = client.inhibit_manager.clone().ok_or("no inhibit manager")?;
    h.with(|s| s.serve_screensaver(Some(bus.address().to_owned())))?;

    let runtime = tokio::runtime::Runtime::new()?;
    let connect = || async {
        zbus::connection::Builder::address(bus.address())?
            .build()
            .await
    };
    let browser = runtime.block_on(connect())?;
    let name = "org.freedesktop.ScreenSaver";
    let ask = |path: &'static str| {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let asked = runtime.block_on(browser.call_method(
                Some(name),
                path,
                Some(name),
                "Inhibit",
                &("/opt/a/browser", "Playing video"),
            ));
            match asked {
                // The service is still starting.
                Err(_) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(20));
                }
                asked => return asked.and_then(|m| m.body().deserialize::<u32>()),
            }
        }
    };
    let end = |cookie: u32| {
        runtime.block_on(browser.call_method(
            Some(name),
            "/org/freedesktop/ScreenSaver",
            Some(name),
            "UnInhibit",
            &cookie,
        ))
    };

    let first = ask("/org/freedesktop/ScreenSaver")?;
    let second = ask("/ScreenSaver")?;
    assert_ne!(first, second);
    let inhibitor = manager.create_inhibitor(&surface, &queue.handle(), ());
    queue.roundtrip(&mut client)?;
    let status = h.status()?;
    assert_eq!(
        status.client_app_ids,
        vec!["browser-stable".to_owned()],
        "one program, named once"
    );

    // The first video ends, and the browser's only inhibitor with it.
    h.user_input()?;
    let before = h.lock_requests()?;
    inhibitor.destroy();
    end(first)?;
    settle(&mut queue, &mut client, Duration::from_millis(1300))?;
    let status = h.status()?;
    assert!(status.client_inhibitor_active, "{status:?}");
    assert_eq!(status.client_app_ids, vec!["browser".to_owned()]);
    assert_eq!(h.lock_requests()?, before, "locked during the second video");

    end(second)?;
    wait_active(&h, false)?;
    assert!(end(second).is_err(), "taken back twice");

    // A browser that crashes holds nothing.
    ask("/ScreenSaver")?;
    wait_active(&h, true)?;
    runtime.block_on(browser.close())?;
    wait_active(&h, false)
}

/// A video goes on playing behind a shown desktop (`Super+Ctrl+D`), at either step: the
/// program that asks to stay awake is still heard, and the screen does not lock.
#[test]
fn an_inhibitor_counts_behind_a_shown_desktop() -> TestResult {
    let h = Harness::start("desktop")?;
    let (mut queue, mut client, surface) = map_window(&h, "firefox")?;
    let qh = queue.handle();
    let manager = client.inhibit_manager.clone().ok_or("no inhibit manager")?;
    let _inhibitor = manager.create_inhibitor(&surface, &qh, ());
    queue.roundtrip(&mut client)?;
    assert_eq!(h.status()?.client_app_ids, vec!["firefox".to_owned()]);

    // A further tap of the same hold each time: the keys are never seen going up here.
    let d = KeySymbol::Letter('d');
    for step in ["widgets", "wallpaper"] {
        h.with(|s| s.simulate_key(KeyModifiers::SUPER_CTRL, d))??;
        h.with(|s| s.forward_key_event(32 + 8, KeyState::Released))??;
        settle(&mut queue, &mut client, Duration::from_millis(40))?;
        let hidden = h.with(|s| s.state().shown_desktop().hides_windows())?;
        assert!(hidden, "{step}: the windows are in view");
        let status = h.status()?;
        assert!(status.client_inhibitor_active, "{step}");
        assert_eq!(status.client_app_ids, vec!["firefox".to_owned()], "{step}");
        let before = h.lock_requests()?;
        settle(&mut queue, &mut client, Duration::from_millis(1300))?;
        assert_eq!(
            h.lock_requests()?,
            before,
            "{step}: locked during the video"
        );
    }
    let widgets_too = h.with(|s| s.state().shown_desktop().hides_widgets())?;
    assert!(widgets_too, "the second tap did not walk on");
    Ok(())
}

#[test]
fn an_inhibitor_counts_on_every_tag_and_ends_with_its_client() -> TestResult {
    let mut h = Harness::start("visible")?;
    let (mut queue, mut client, surface) = map_window(&h, "firefox")?;
    let qh = queue.handle();
    let manager = client.inhibit_manager.clone().ok_or("no inhibit manager")?;
    let compositor = client.compositor.clone().ok_or("no compositor")?;
    let subcompositor = client.subcompositor.clone().ok_or("no subcompositor")?;

    // The video plane is a subsurface; its inhibitor counts for the window.
    let video = compositor.create_surface(&qh, ());
    let sub = subcompositor.get_subsurface(&video, &surface, &qh, ());
    video.commit();
    let inhibitor = manager.create_inhibitor(&video, &qh, ());
    queue.roundtrip(&mut client)?;
    assert_eq!(h.status()?.client_app_ids, vec!["firefox".to_owned()]);

    // A browser asks for one window and means all: from another tag it still counts.
    h.with(|s| s.simulate_key(KeyModifiers::SUPER_SHIFT, KeySymbol::Digit(2)))??;
    settle(&mut queue, &mut client, Duration::from_millis(40))?;
    let status = h.status()?;
    assert!(status.client_inhibitor_active, "on another tag");
    assert_eq!(status.client_app_ids, vec!["firefox".to_owned()]);
    let before = h.lock_requests()?;
    settle(&mut queue, &mut client, Duration::from_millis(1300))?;
    assert_eq!(h.lock_requests()?, before, "locked during the video");

    // Viewing tag 2 shows it again.
    h.with(|s| s.simulate_key(KeyModifiers::SUPER, KeySymbol::Digit(2)))??;
    settle(&mut queue, &mut client, Duration::from_millis(40))?;
    assert!(h.status()?.client_inhibitor_active, "shown again");

    // Disconnecting without `destroy` must not leave idle inhibited forever.
    drop((
        queue,
        client,
        surface,
        video,
        sub,
        inhibitor,
        manager,
        compositor,
        subcompositor,
    ));
    h.conn = None;
    let deadline = Instant::now() + Duration::from_secs(3);
    while h.status()?.client_inhibitor_active && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        !h.status()?.client_inhibitor_active,
        "a dead client's inhibitor stops counting"
    );
    assert_eq!(
        h.with(|s| s.state().tracked_idle_inhibitors())?,
        0,
        "and is forgotten"
    );
    Ok(())
}

/// A fake logind: each grant bumps `live`, dropping the guard lowers it again.
fn counting_blocker(live: &Arc<AtomicUsize>) -> ThreadedSleepBlocker {
    struct Guard(Arc<AtomicUsize>);
    impl HeldInhibitor for Guard {}
    impl Drop for Guard {
        fn drop(&mut self) {
            self.0.fetch_sub(1, Ordering::SeqCst);
        }
    }
    let live = Arc::clone(live);
    ThreadedSleepBlocker::with_call(Arc::new(move || {
        live.fetch_add(1, Ordering::SeqCst);
        Ok(Box::new(Guard(Arc::clone(&live))) as InhibitGuard)
    }))
}

fn wait_for(
    h: &Harness,
    what: &str,
    done: impl Fn(&AwakeStatus) -> bool,
) -> Result<AwakeStatus, Box<dyn std::error::Error>> {
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let status = h.status()?;
        if done(&status) {
            return Ok(status);
        }
        if Instant::now() >= deadline {
            return Err(format!("timed out waiting for {what}: {status:?}").into());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn manual_stay_awake_survives_blackout_and_sleep_level_holds_then_releases_its_inhibitor()
-> TestResult {
    let mut h = Harness::start("manual")?;
    let live = Arc::new(AtomicUsize::new(0));
    let dir = h.dir.clone();
    h.with(|s| s.enable_stay_awake(&dir, Box::new(counting_blocker(&live))))?;
    let (mut queue, mut client, surface) = map_window(&h, "foot")?;

    // Super+Shift+A: idle level, no client inhibitor; the idle lock stays off.
    h.with(|s| s.simulate_key(KeyModifiers::SUPER_SHIFT, KeySymbol::Letter('a')))??;
    let status = h.status()?;
    assert_eq!(status.level, StayAwakeLevel::Idle);
    assert!(!status.client_inhibitor_active);
    h.user_input()?;
    let before = h.lock_requests()?;
    settle(&mut queue, &mut client, Duration::from_millis(1300))?;
    assert_eq!(
        h.lock_requests()?,
        before,
        "stay-awake holds off the idle lock"
    );
    assert_eq!(
        live.load(Ordering::SeqCst),
        0,
        "idle level never asks logind"
    );

    // Privacy Blackout does not end stay-awake.
    h.with(|s| s.simulate_key(KeyModifiers::SUPER_SHIFT, KeySymbol::Letter('p')))??;
    assert_eq!(h.status()?.level, StayAwakeLevel::Idle);
    h.with(|s| s.simulate_key(KeyModifiers::SUPER_SHIFT, KeySymbol::Letter('p')))??;

    // `trellis-awake sleep` through the trigger file: the sleep inhibitor is taken and the
    // status file says so.
    write_trigger(&dir, AwakeCommand::Set(StayAwakeLevel::Sleep))?;
    let status = wait_for(&h, "sleep level held", |s| s.sleep_inhibitor_held)?;
    assert_eq!(status.level, StayAwakeLevel::Sleep);
    assert_eq!(live.load(Ordering::SeqCst), 1);
    let on_disk = AwakeStatus::from_json(&std::fs::read_to_string(status_path(&dir))?)?;
    assert!(on_disk.sleep_inhibitor_held && on_disk.level == StayAwakeLevel::Sleep);

    // Super+Ctrl+A toggles the sleep level off: released at once.
    h.with(|s| s.simulate_key(KeyModifiers::SUPER_CTRL, KeySymbol::Letter('a')))??;
    assert_eq!(h.status()?.level, StayAwakeLevel::Off);
    assert_eq!(live.load(Ordering::SeqCst), 0, "off releases the inhibitor");
    settle(&mut queue, &mut client, Duration::from_millis(1300))?;
    assert_eq!(
        h.lock_requests()?,
        before + 1,
        "off: the idle lock fires again"
    );

    // On again, then the compositor exits: released.
    h.with(|s| s.simulate_key(KeyModifiers::SUPER_CTRL, KeySymbol::Letter('a')))??;
    wait_for(&h, "sleep level held again", |s| s.sleep_inhibitor_held)?;
    assert_eq!(live.load(Ordering::SeqCst), 1);
    drop((queue, client, surface));
    h.conn = None;
    h.stop.store(true, Ordering::Relaxed);
    if let Some(pump) = h.pump.take() {
        pump.join().map_err(|_| "pump thread panicked")?;
    }
    let srv = std::mem::replace(
        &mut h.srv,
        Arc::new(Mutex::new(HeadlessWaylandServer::bind_in_dir(
            &dir,
            "wayland-trellis-awake-1",
            TrellisConfig::default(),
            64,
            64,
        )?)),
    );
    drop(srv);
    assert_eq!(
        live.load(Ordering::SeqCst),
        0,
        "the inhibitor ends with the compositor"
    );
    Ok(())
}

#[test]
fn stay_awake_default_applies_at_login_and_a_reload_keeps_the_live_level() -> TestResult {
    let dir = runtime_dir("default");
    let live = Arc::new(AtomicUsize::new(0));
    let mut cfg = TrellisConfig::default();
    cfg.privacy.stay_awake_default = StayAwakeLevel::Idle;
    let mut server =
        HeadlessWaylandServer::bind_in_dir(&dir, "wayland-trellis-awake-d", cfg.clone(), 64, 64)?;
    server.enable_stay_awake(&dir, Box::new(counting_blocker(&live)));
    assert_eq!(
        server.state().stay_awake_status().level,
        StayAwakeLevel::Idle
    );
    server
        .state_mut()
        .apply_stay_awake(AwakeCommand::Set(StayAwakeLevel::Off));
    let _ = server.hand_over_stay_awake();
    drop(server);

    // The next compositor of this session (a reload) keeps "off" over the default.
    let mut server =
        HeadlessWaylandServer::bind_in_dir(&dir, "wayland-trellis-awake-d", cfg.clone(), 64, 64)?;
    server.enable_stay_awake(&dir, Box::new(counting_blocker(&live)));
    assert_eq!(
        server.state().stay_awake_status().level,
        StayAwakeLevel::Off
    );

    // Logout removes the status, so the next login starts from the default again.
    server.end_stay_awake();
    drop(server);
    assert!(!status_path(&dir).exists());
    let mut server =
        HeadlessWaylandServer::bind_in_dir(&dir, "wayland-trellis-awake-d", cfg, 64, 64)?;
    server.enable_stay_awake(&dir, Box::new(counting_blocker(&live)));
    assert_eq!(
        server.state().stay_awake_status().level,
        StayAwakeLevel::Idle
    );
    drop(server);
    let _ = std::fs::remove_dir_all(&dir);
    Ok(())
}
