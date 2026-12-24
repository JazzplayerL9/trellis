//! Isolated end-to-end test of the system tray: a private `dbus-daemon`, an in-process
//! headless `trellis-comp`, the real layer-shell bar with the tray attached, and a scripted
//! tray app.
//!
//! Checks that the app's icon pixels show up in the bar buffer the compositor captured, that
//! a right click on the icon opens the dbusmenu in an overlay surface which takes the
//! keyboard (`Escape` closes it), and that clicking a row sends `Event(id, "clicked")` to the
//! app. Also: a click still in flight when the menu closes does not reach the bar, and
//! locking the session closes the menu. Nothing touches the host session bus or the live desktop.

use std::collections::HashMap;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use smithay::backend::input::ButtonState;
use trellis_comp::HeadlessWaylandServer;
use trellis_proto::TrellisConfig;
use trellis_shell::ipc_client::LiveShellState;
use trellis_shell::pam::Authenticator;
use trellis_shell::text::TextRenderer;
use trellis_shell::tray::icon::IconSearch;
use trellis_shell::tray::spawn_tray_on;
use trellis_shell::{LayerShellClient, ResolvedTheme, SessionLockOptions, run_session_locker};
use zbus::zvariant::{OwnedObjectPath, OwnedValue, StructureBuilder, Value};
use zbus::{Connection, interface};

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// A throwaway `dbus-daemon` (minimal config, socket in a temp dir), killed on drop.
struct PrivateBus {
    child: Child,
    dir: PathBuf,
    address: String,
}

impl PrivateBus {
    fn start(dir: PathBuf) -> Result<Self, Box<dyn std::error::Error>> {
        std::fs::create_dir_all(&dir)?;
        let socket = dir.join("bus");
        let config = dir.join("bus.conf");
        std::fs::write(
            &config,
            format!(
                "<busconfig><type>session</type><listen>unix:path={}</listen>\
                 <auth>EXTERNAL</auth><policy context=\"default\">\
                 <allow send_destination=\"*\" eavesdrop=\"true\"/><allow eavesdrop=\"true\"/>\
                 <allow own=\"*\"/></policy></busconfig>\n",
                socket.display()
            ),
        )?;
        let child = Command::new("dbus-daemon")
            .arg(format!("--config-file={}", config.display()))
            .arg("--nofork")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        let bus = Self {
            child,
            address: format!("unix:path={}", socket.display()),
            dir,
        };
        wait_until("dbus-daemon socket", || socket.exists())?;
        Ok(bus)
    }
}

impl Drop for PrivateBus {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn wait_until(what: &str, mut cond: impl FnMut() -> bool) -> TestResult {
    let deadline = Instant::now() + Duration::from_secs(8);
    while !cond() {
        if Instant::now() > deadline {
            return Err(format!("timed out waiting for {what}").into());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    Ok(())
}

/// A tray app with a 4×4 opaque red icon and a one-row menu.
struct FakeItem {
    id: String,
    status: String,
    /// One `IconPixmap` entry: ARGB32, network byte order.
    argb: [u8; 4],
    menu: String,
    calls: Arc<Mutex<Vec<String>>>,
}

#[interface(name = "org.kde.StatusNotifierItem")]
impl FakeItem {
    #[zbus(property)]
    fn id(&self) -> String {
        self.id.clone()
    }

    #[zbus(property)]
    fn status(&self) -> String {
        self.status.clone()
    }

    #[zbus(property)]
    fn icon_pixmap(&self) -> Vec<(i32, i32, Vec<u8>)> {
        vec![(4, 4, self.argb.repeat(16))]
    }

    #[zbus(property)]
    fn menu(&self) -> OwnedObjectPath {
        OwnedObjectPath::try_from(self.menu.as_str()).unwrap_or_default()
    }

    fn activate(&self, x: i32, y: i32) {
        if let Ok(mut c) = self.calls.lock() {
            c.push(format!("Activate {x} {y}"));
        }
    }
}

type LayoutNode = (i32, HashMap<String, OwnedValue>, Vec<OwnedValue>);

struct FakeMenu {
    calls: Arc<Mutex<Vec<String>>>,
}

#[interface(name = "com.canonical.dbusmenu")]
impl FakeMenu {
    fn get_layout(
        &self,
        parent: i32,
        depth: i32,
        props: Vec<String>,
    ) -> zbus::fdo::Result<(u32, LayoutNode)> {
        let fail = |e: zbus::zvariant::Error| zbus::fdo::Error::Failed(e.to_string());
        if let Ok(mut c) = self.calls.lock() {
            c.push(format!("GetLayout {parent} {depth} {}", props.len()));
            c.extend(props);
        }
        let mut row_props: HashMap<String, OwnedValue> = HashMap::new();
        row_props.insert(
            "label".to_owned(),
            Value::from("Quit").try_to_owned().map_err(fail)?,
        );
        let row = StructureBuilder::new()
            .add_field(1_i32)
            .add_field(row_props)
            .add_field(Vec::<OwnedValue>::new())
            .build()
            .map_err(fail)?;
        let row = Value::Structure(row).try_to_owned().map_err(fail)?;
        Ok((1, (0, HashMap::new(), vec![row])))
    }

    fn about_to_show(&self, id: i32) -> bool {
        if let Ok(mut c) = self.calls.lock() {
            c.push(format!("AboutToShow {id}"));
        }
        false
    }

    fn event(&self, id: i32, event_id: &str, data: OwnedValue, timestamp: u32) {
        let _ = (data, timestamp);
        if let Ok(mut c) = self.calls.lock() {
            c.push(format!("Event {id} {event_id}"));
        }
    }
}

/// Puts the scripted app on the bus and registers it with the watcher (once one exists).
fn start_app(
    rt: &tokio::runtime::Runtime,
    address: &str,
    calls: &Arc<Mutex<Vec<String>>>,
) -> Result<Connection, Box<dyn std::error::Error>> {
    let calls = Arc::clone(calls);
    Ok(rt.block_on(async move {
        let conn = zbus::connection::Builder::address(address)?.build().await?;
        let item = FakeItem {
            id: "e2e-app".to_owned(),
            status: "Active".to_owned(),
            argb: [255, 255, 0, 0],
            menu: "/Menu".to_owned(),
            calls: Arc::clone(&calls),
        };
        conn.object_server().at("/StatusNotifierItem", item).await?;
        conn.object_server().at("/Menu", FakeMenu { calls }).await?;
        let dbus = zbus::fdo::DBusProxy::new(&conn).await?;
        let watcher = zbus::names::BusName::try_from("org.kde.StatusNotifierWatcher")?;
        for _ in 0..800 {
            if dbus.name_has_owner(watcher.clone()).await? {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        conn.call_method(
            Some("org.kde.StatusNotifierWatcher"),
            "/StatusNotifierWatcher",
            Some("org.kde.StatusNotifierWatcher"),
            "RegisterStatusNotifierItem",
            &("/StatusNotifierItem",),
        )
        .await?;
        Ok::<_, zbus::Error>(conn)
    })?)
}

/// x of the first opaque red column in the bar buffer, if any.
fn red_column(comp: &Mutex<HeadlessWaylandServer>) -> Option<u32> {
    let buf = comp.lock().ok()?.state().latest_layer_shm_buffer()?.clone();
    (0..buf.width).find(|x| {
        buf.get_pixel(*x, buf.height / 2)
            .is_some_and(|p| p.r == 255 && p.g == 0 && p.b == 0)
    })
}

#[test]
fn tray_icon_is_drawn_and_its_menu_opens_closes_and_clicks() -> TestResult {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.subsec_nanos());
    let dir = std::env::temp_dir().join(format!("trellis-tray-e2e-{}-{nanos}", std::process::id()));
    std::fs::create_dir_all(&dir)?;
    let bus = PrivateBus::start(dir.join("dbus"))?;

    let cfg = TrellisConfig::default();
    let comp = HeadlessWaylandServer::bind_in_dir(
        &dir,
        "wayland-trellis-tray-e2e-0",
        cfg.clone(),
        1280,
        800,
    )?;
    let wl_sock = comp.socket_path().to_path_buf();
    let comp = Arc::new(Mutex::new(comp));
    let stop = Arc::new(AtomicBool::new(false));
    let (pump_comp, pump_stop) = (Arc::clone(&comp), Arc::clone(&stop));
    let pump = std::thread::spawn(move || {
        while !pump_stop.load(Ordering::Acquire) {
            if let Ok(mut guard) = pump_comp.lock() {
                let _ = guard.pump_once();
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    });

    let mut state = LiveShellState::default();
    state.snapshot.config = cfg;
    let shared = Arc::new(Mutex::new(state));
    let font = std::fs::read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fonts/NotoSans-TestSubset.ttf"
    ))?;
    let text = TextRenderer::from_font_data(vec![(Arc::from(font), 0, "test".to_owned())])?;
    let mut bar =
        LayerShellClient::connect_with_text(Some(&wl_sock), shared, Some(Arc::new(text)))?;
    bar.set_tray(spawn_tray_on(
        Some(bus.address.clone()),
        IconSearch::new(Vec::new(), Vec::new(), None),
        || {},
    ));

    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()?;
    let calls = Arc::new(Mutex::new(Vec::new()));
    let app = start_app(&rt, &bus.address, &calls)?;
    let result = drive(&mut bar, &comp, &calls);

    drop(app);
    stop.store(true, Ordering::Release);
    let _ = pump.join();
    let _ = std::fs::remove_dir_all(&dir);
    result
}

/// Never unlocks.
struct NoAuth;

impl Authenticator for NoAuth {
    fn authenticate(&self, _: &str, _: &str) -> Result<(), String> {
        Err("no".to_owned())
    }
}

/// Lets the bar handle its events and draw.
fn pump_bar(bar: &mut LayerShellClient) -> TestResult {
    bar.redraw_and_flush()?;
    bar.roundtrip()?;
    Ok(())
}

/// Presses and releases evdev `button` at `at`.
fn click(comp: &Mutex<HeadlessWaylandServer>, at: (f64, f64), button: u32) -> TestResult {
    let mut c = comp.lock().map_err(|_| "compositor mutex poisoned")?;
    c.handle_pointer_absolute(at.0, at.1)?;
    c.handle_pointer_button(button, ButtonState::Pressed)?;
    c.handle_pointer_button(button, ButtonState::Released)?;
    drop(c);
    Ok(())
}

/// The interactive part: icon pixels, right click → menu, Escape, click a row.
fn drive(
    bar: &mut LayerShellClient,
    comp: &Mutex<HeadlessWaylandServer>,
    calls: &Mutex<Vec<String>>,
) -> TestResult {
    let mut x = None;
    wait_until("the tray icon in the bar buffer", || {
        let _ = pump_bar(bar);
        x = red_column(comp);
        x.is_some()
    })?;
    let icon_x = f64::from(x.ok_or("icon")?) + 10.0;
    click(comp, (icon_x, 14.0), 0x111)?;
    wait_until("the menu surface", || {
        let _ = pump_bar(bar);
        bar.tray_menu_open()
    })?;
    assert!(
        calls
            .lock()
            .is_ok_and(|c| c.iter().any(|x| x == "GetLayout 0 -1 0"))
    );

    // Escape (evdev 1) goes to the menu, which took the keyboard, and closes it.
    for _ in 0..20 {
        let _ = pump_bar(bar);
    }
    {
        let mut c = comp.lock().map_err(|_| "compositor mutex poisoned")?;
        c.inject_evdev_key(1, true)?;
        c.inject_evdev_key(1, false)?;
    }
    wait_until("Escape to close the menu", || {
        let _ = bar.roundtrip();
        !bar.tray_menu_open()
    })?;
    wait_until("the menu surface to go away", || {
        comp.lock()
            .is_ok_and(|c| c.state().layer_surface_count() == 1)
    })?;

    // Open again and click the "Quit" row (first row: bar 28 + gap 4 + padding 6 + half row 13).
    click(comp, (icon_x, 14.0), 0x111)?;
    wait_until("the menu again", || {
        let _ = pump_bar(bar);
        bar.tray_menu_open()
    })?;
    for _ in 0..20 {
        let _ = pump_bar(bar);
    }
    // A second click queued before the bar has closed the menu is not a click on the bar (it
    // would land on the tray icon at the same x).
    click(comp, (icon_x, 51.0), 0x110)?;
    click(comp, (icon_x, 51.0), 0x110)?;
    wait_until("the click to reach the app", || {
        let _ = pump_bar(bar);
        calls
            .lock()
            .is_ok_and(|c| c.iter().any(|x| x == "Event 1 clicked"))
    })?;
    wait_until("the menu to close after the click", || {
        let _ = pump_bar(bar);
        !bar.tray_menu_open()
    })?;
    for _ in 0..20 {
        let _ = pump_bar(bar);
        std::thread::sleep(Duration::from_millis(5));
    }
    let activated = |calls: &Mutex<Vec<String>>| {
        calls
            .lock()
            .is_ok_and(|c| c.iter().any(|x| x.starts_with("Activate")))
    };
    assert!(!activated(calls), "the late click reached the bar");
    // The bar's own clicks still work.
    click(comp, (icon_x, 14.0), 0x110)?;
    wait_until("a click on the icon", || {
        let _ = pump_bar(bar);
        activated(calls)
    })?;
    lock_closes_the_menu(bar, comp, icon_x)
}

/// Locking the session closes an open menu.
fn lock_closes_the_menu(
    bar: &mut LayerShellClient,
    comp: &Mutex<HeadlessWaylandServer>,
    icon_x: f64,
) -> TestResult {
    click(comp, (icon_x, 14.0), 0x111)?;
    wait_until("the menu before locking", || {
        let _ = pump_bar(bar);
        bar.tray_menu_open()
    })?;
    for _ in 0..20 {
        let _ = pump_bar(bar);
    }
    assert!(bar.tray_menu_open());
    let socket = comp
        .lock()
        .map_err(|_| "compositor mutex poisoned")?
        .socket_path()
        .to_string_lossy()
        .into_owned();
    std::thread::spawn(move || {
        run_session_locker(SessionLockOptions {
            wayland_socket: Some(socket),
            username: "testuser".to_owned(),
            theme: ResolvedTheme::from_config(&TrellisConfig::default().theme),
            text: Arc::new(TextRenderer::pixel_fallback()),
            font_loader: None,
            authenticator: Arc::new(NoAuth),
            enable_fprintd: false,
            fingerprint_finger: None,
            ready_tx: None,
            status_tx: None,
        })
    });
    wait_until("the lock to close the menu", || {
        let _ = pump_bar(bar);
        !bar.tray_menu_open()
    })?;
    assert!(!bar.is_closed());
    Ok(())
}
