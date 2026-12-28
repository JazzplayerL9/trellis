//! End-to-end tray tests on a **private** `dbus-daemon` (never the host session bus).
//!
//! Each test starts its own `dbus-daemon` with a minimal config listening on a socket in a
//! temporary directory, runs the real tray thread ([`super::spawn_tray_on`]) against it, and
//! plays tray apps with `zbus` objects on separate connections.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use trellis_test_support::PrivateBus;
use zbus::object_server::SignalEmitter;
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};
use zbus::{Connection, interface};

use super::icon::IconSearch;
use super::testing::sample_layout;
use super::{ItemStatus, TrayCommand, TrayHandle, TrayModel, spawn_tray_on};

pub type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Polls the tray model until `pred` holds (5 s timeout).
pub fn wait_model(
    handle: &TrayHandle,
    what: &str,
    pred: impl Fn(&TrayModel) -> bool,
) -> Result<TrayModel, Box<dyn std::error::Error>> {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Ok(m) = handle.model.lock()
            && pred(&m)
        {
            return Ok(m.clone());
        }
        if Instant::now() > deadline {
            return Err(format!("timed out waiting for: {what}").into());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Polls `calls` until it contains `want` (5 s timeout).
pub fn wait_call(calls: &Mutex<Vec<String>>, want: &str) -> TestResult {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if calls.lock().is_ok_and(|c| c.iter().any(|x| x == want)) {
            return Ok(());
        }
        if Instant::now() > deadline {
            let seen = calls.lock().map(|c| c.clone()).unwrap_or_default();
            return Err(format!("timed out waiting for call {want:?}; saw {seen:?}").into());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// A scripted tray app.
#[derive(Clone)]
pub struct FakeItem {
    pub title: String,
    /// Icon colour `[A, R, G, B]` (pixmap byte order).
    pub argb: [u8; 4],
    pub is_menu: bool,
    pub status: Arc<Mutex<String>>,
    pub menu: Option<&'static str>,
    pub calls: Arc<Mutex<Vec<String>>>,
}

impl FakeItem {
    fn record(&self, call: String) {
        if let Ok(mut c) = self.calls.lock() {
            c.push(call);
        }
    }
}

#[interface(name = "org.kde.StatusNotifierItem")]
impl FakeItem {
    #[zbus(property)]
    fn id(&self) -> String {
        format!("{}-id", self.title)
    }

    #[zbus(property)]
    fn title(&self) -> String {
        self.record("read".to_owned());
        self.title.clone()
    }

    #[zbus(property)]
    fn status(&self) -> String {
        self.status.lock().map(|s| s.clone()).unwrap_or_default()
    }

    /// A 2×2 opaque red pixmap plus a 1×1 one (the 2×2 is closer to any real size).
    #[zbus(property)]
    fn icon_pixmap(&self) -> Vec<(i32, i32, Vec<u8>)> {
        vec![(1, 1, vec![255, 0, 255, 0]), (2, 2, self.argb.repeat(4))]
    }

    #[zbus(property)]
    fn menu(&self) -> OwnedObjectPath {
        OwnedObjectPath::try_from(self.menu.unwrap_or("/"))
            .unwrap_or_else(|_| OwnedObjectPath::default())
    }

    #[zbus(property)]
    fn item_is_menu(&self) -> bool {
        self.is_menu
    }

    /// Fails for a negative `x`, standing in for an app that only has a menu, after thinking
    /// about it for `y` milliseconds.
    async fn activate(&self, x: i32, y: i32) -> zbus::fdo::Result<()> {
        self.record(format!("Activate {x} {y}"));
        if x < 0 {
            tokio::time::sleep(Duration::from_millis(u64::from(y.unsigned_abs()))).await;
        }
        if x < 0 {
            return Err(zbus::fdo::Error::NotSupported("menu only".to_owned()));
        }
        Ok(())
    }

    fn secondary_activate(&self, x: i32, y: i32) {
        self.record(format!("SecondaryActivate {x} {y}"));
    }

    fn context_menu(&self, x: i32, y: i32) {
        self.record(format!("ContextMenu {x} {y}"));
    }

    #[zbus(signal)]
    pub async fn new_status(emitter: &SignalEmitter<'_>, status: &str) -> zbus::Result<()>;
}

/// The dbusmenu node `(ia{sv}av)` as static Rust types, so `#[interface]` can describe it.
type LayoutNode = (i32, HashMap<String, OwnedValue>, Vec<OwnedValue>);

/// Converts a test layout `Value` into [`LayoutNode`].
fn to_layout_node(value: &Value<'_>) -> Result<LayoutNode, Box<dyn std::error::Error>> {
    let Value::Structure(s) = value else {
        return Err("not a structure".into());
    };
    let (Some(Value::I32(id)), Some(Value::Dict(dict)), Some(Value::Array(children))) =
        (s.fields().first(), s.fields().get(1), s.fields().get(2))
    else {
        return Err("bad node".into());
    };
    let mut props = HashMap::new();
    for (k, v) in dict.iter() {
        let (Value::Str(key), Value::Value(inner)) = (k, v) else {
            return Err("bad prop".into());
        };
        props.insert(key.as_str().to_owned(), inner.try_to_owned()?);
    }
    let kids = children
        .inner()
        .iter()
        .map(|c| match c {
            Value::Value(inner) => Ok(inner.try_to_owned()?),
            _ => Err::<OwnedValue, Box<dyn std::error::Error>>("bad child".into()),
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok((*id, props, kids))
}

struct FakeMenu {
    layout: LayoutNode,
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
        if let Ok(mut c) = self.calls.lock() {
            c.push(format!("GetLayout {parent} {depth} {}", props.join(",")));
            c.extend(props);
        }
        let (id, props, kids) = &self.layout;
        let props = props
            .iter()
            .map(|(k, v)| Ok((k.clone(), v.try_clone()?)))
            .collect::<Result<HashMap<_, _>, zbus::zvariant::Error>>()
            .map_err(|e| zbus::fdo::Error::Failed(e.to_string()))?;
        let kids = kids
            .iter()
            .map(OwnedValue::try_clone)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| zbus::fdo::Error::Failed(e.to_string()))?;
        Ok((7, (*id, props, kids)))
    }

    fn about_to_show(&self, id: i32) -> bool {
        if let Ok(mut c) = self.calls.lock() {
            c.push(format!("AboutToShow {id}"));
        }
        false
    }

    fn event(&self, id: i32, event_id: &str, data: OwnedValue, timestamp: u32) {
        let data = i32::try_from(data).unwrap_or(-1);
        if let Ok(mut c) = self.calls.lock() {
            c.push(format!("Event {id} {event_id} {data}"));
            c.push(format!("Event timestamp {}", timestamp > 0));
        }
    }
}

/// Connects to `address` and waits until the watcher name has an owner.
pub async fn connect_and_wait_for_watcher(address: &str) -> zbus::Result<Connection> {
    let conn = zbus::connection::Builder::address(address)?.build().await?;
    let dbus = zbus::fdo::DBusProxy::new(&conn).await?;
    let name = zbus::names::BusName::try_from(super::watcher::WATCHER_NAME)?;
    for _ in 0..500 {
        if dbus.name_has_owner(name.clone()).await? {
            return Ok(conn);
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    Err(zbus::Error::Failure("no watcher appeared".to_owned()))
}

pub async fn register(conn: &Connection, service: &str) -> zbus::Result<()> {
    conn.call_method(
        Some(super::watcher::WATCHER_NAME),
        super::watcher::WATCHER_PATH,
        Some(super::watcher::WATCHER_NAME),
        "RegisterStatusNotifierItem",
        &(service,),
    )
    .await
    .map(drop)
}

pub fn runtime() -> std::io::Result<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
}

pub fn empty_search() -> IconSearch {
    IconSearch::new(Vec::new(), Vec::new(), None)
}

/// Serves `item` at `/StatusNotifierItem` and the sample menu at `/MenuBar` under the
/// well-known name, and registers it with the watcher.
pub async fn serve_with_menu(
    address: &str,
    item: FakeItem,
    well_known: &str,
) -> zbus::Result<Connection> {
    let calls = Arc::clone(&item.calls);
    let conn = connect_and_wait_for_watcher(address).await?;
    conn.object_server().at("/StatusNotifierItem", item).await?;
    let layout =
        to_layout_node(&sample_layout()).map_err(|e| zbus::Error::Failure(e.to_string()))?;
    conn.object_server()
        .at("/MenuBar", FakeMenu { layout, calls })
        .await?;
    conn.request_name(well_known).await?;
    register(&conn, well_known).await?;
    Ok(conn)
}

/// Clicks reach the app; the menu opens after `AboutToShow`, parses, and delivers a click.
fn check_clicks_and_menu(tray: &TrayHandle, calls: &Mutex<Vec<String>>, key: &str) -> TestResult {
    let key = key.to_owned();
    tray.send(TrayCommand::Activate {
        key: key.clone(),
        x: 5,
        y: 6,
    });
    wait_call(calls, "Activate 5 6")?;
    tray.send(TrayCommand::SecondaryActivate {
        key: key.clone(),
        x: 1,
        y: 2,
    });
    wait_call(calls, "SecondaryActivate 1 2")?;

    tray.send(TrayCommand::OpenMenu {
        key: key.clone(),
        anchor_x: 900,
    });
    let m = wait_model(tray, "menu open", |m| m.menu.is_some())?;
    wait_call(calls, "AboutToShow 0")?;
    wait_call(calls, "GetLayout 0 -1 ")?;
    let menu = m.menu.ok_or("menu")?;
    assert_eq!((menu.anchor_x, menu.revision), (900, 7));
    let labels: Vec<&str> = menu
        .root
        .children
        .iter()
        .map(|c| c.label.as_str())
        .collect();
    assert_eq!(
        labels,
        vec!["Open Vault", "", "Locked", "Show _hidden", "Mode", "More"]
    );
    tray.send(TrayCommand::MenuClicked {
        key: key.clone(),
        id: 1,
    });
    wait_call(calls, "Event 1 clicked 0")?;
    wait_model(tray, "menu closed", |m| m.menu.is_none())?;

    // An app that refuses `Activate` but has a menu gets its menu opened instead.
    tray.send(TrayCommand::Activate { key, x: -1, y: 0 });
    let m = wait_model(tray, "menu after a failed Activate", |m| m.menu.is_some())?;
    assert_eq!(m.menu.map(|menu| menu.anchor_x), Some(-1));
    tray.send(TrayCommand::CloseMenu);
    wait_model(tray, "fallback menu closed", |m| m.menu.is_none())?;
    Ok(())
}

#[test]
fn watcher_and_host_track_items_properties_clicks_menus_and_vanishing() -> TestResult {
    let bus = PrivateBus::start("main")?;
    let tray = spawn_tray_on(Some(bus.address().to_owned()), empty_search(), || {});
    let rt = runtime()?;
    let calls = Arc::new(Mutex::new(Vec::new()));
    let status = Arc::new(Mutex::new("Active".to_owned()));
    let item = FakeItem {
        title: "Vault".to_owned(),
        argb: [255, 255, 0, 0],
        is_menu: false,
        status: Arc::clone(&status),
        menu: Some("/MenuBar"),
        calls: Arc::clone(&calls),
    };
    let well_known = format!("org.kde.StatusNotifierItem-{}-1", std::process::id());
    let conn = rt.block_on(serve_with_menu(bus.address(), item, &well_known))?;

    // Registered: listed with its properties and a decoded icon.
    let m = wait_model(&tray, "item listed", |m| m.items.len() == 1)?;
    let v = m.items.first().ok_or("item")?;
    let key = format!("{well_known}/StatusNotifierItem");
    assert_eq!(v.key, key);
    assert_eq!((v.title.as_str(), v.id.as_str()), ("Vault", "Vault-id"));
    assert!(v.has_menu && !v.item_is_menu);
    let icon = v.icon.as_ref().ok_or("icon")?;
    assert_eq!(
        (icon.width(), icon.height()),
        (20, 20),
        "scaled to the icon size"
    );
    assert_eq!(icon.pixel(10, 10), [0, 0, 255, 255], "the red 2×2 pixmap");

    // A property change + NewStatus signal propagates; Passive hides the item.
    if let Ok(mut s) = status.lock() {
        "Passive".clone_into(&mut s);
    }
    rt.block_on(async {
        let emitter = SignalEmitter::new(&conn, "/StatusNotifierItem")?;
        FakeItem::new_status(&emitter, "Passive").await
    })?;
    let m = wait_model(&tray, "passive", |m| {
        m.items
            .first()
            .is_some_and(|i| i.status == ItemStatus::Passive)
    })?;
    assert!(!m.items.first().ok_or("item")?.is_shown());

    // The icon size follows the bar.
    tray.send(TrayCommand::SetIconSize(40));
    wait_model(&tray, "40 px icon", |m| {
        m.items
            .first()
            .and_then(|i| i.icon.as_ref())
            .is_some_and(|i| i.width() == 40)
    })?;

    check_clicks_and_menu(&tray, &calls, &key)?;

    // The app quitting removes its item.
    drop(conn);
    wait_model(&tray, "item gone", |m| m.items.is_empty())?;
    drop(tray);
    Ok(())
}

#[test]
fn object_path_registrations_context_menu_fallback_and_an_external_watcher() -> TestResult {
    let bus = PrivateBus::start("path")?;
    // The first tray owns the watcher; the second finds it taken and acts only as a host.
    let owner = spawn_tray_on(Some(bus.address().to_owned()), empty_search(), || {});
    let rt = runtime()?;
    let calls = Arc::new(Mutex::new(Vec::new()));
    let conn = rt.block_on(async {
        let conn = connect_and_wait_for_watcher(bus.address()).await?;
        let item = FakeItem {
            title: "Indicator".to_owned(),
            argb: [255, 0, 0, 255],
            is_menu: false,
            status: Arc::new(Mutex::new("NeedsAttention".to_owned())),
            menu: None,
            calls: Arc::clone(&calls),
        };
        conn.object_server()
            .at("/org/ayatana/NotificationItem/net", item)
            .await?;
        // Ayatana style: the object path, not a bus name.
        register(&conn, "/org/ayatana/NotificationItem/net").await?;
        Ok::<_, zbus::Error>(conn)
    })?;
    let unique = conn
        .unique_name()
        .map(ToString::to_string)
        .ok_or("unique name")?;
    let key = format!("{unique}/org/ayatana/NotificationItem/net");
    let m = wait_model(&owner, "path item listed", |m| m.items.len() == 1)?;
    let v = m.items.first().ok_or("item")?;
    assert_eq!(v.key, key);
    assert_eq!(v.status, ItemStatus::NeedsAttention);
    assert!(v.is_shown() && !v.has_menu);

    let second = spawn_tray_on(Some(bus.address().to_owned()), empty_search(), || {});
    wait_model(&second, "second host sees the item", |m| {
        m.items.first().is_some_and(|i| i.key == key)
    })?;

    // No dbusmenu: opening the menu falls back to the app's own ContextMenu.
    second.send(TrayCommand::OpenMenu { key, anchor_x: 33 });
    wait_call(&calls, "ContextMenu 33 0")?;

    drop(conn);
    wait_model(&owner, "gone from the owner", |m| m.items.is_empty())?;
    wait_model(&second, "gone from the second host", |m| m.items.is_empty())?;
    Ok(())
}

#[test]
fn watcher_is_served_only_when_the_name_is_free() -> TestResult {
    use super::watcher::{WATCHER_NAME, WATCHER_PATH, WatcherRole, serve_watcher};

    let bus = PrivateBus::start("role")?;
    runtime()?.block_on(async {
        let connect = || async {
            zbus::connection::Builder::address(bus.address())?
                .build()
                .await
        };
        let (first, second) = (connect().await?, connect().await?);
        assert_eq!(serve_watcher(&first).await?, WatcherRole::Owner);
        assert_eq!(serve_watcher(&second).await?, WatcherRole::External);
        // The running watcher keeps the name, and the loser serves no object.
        let dbus = zbus::fdo::DBusProxy::new(&first).await?;
        let owner = dbus.get_name_owner(WATCHER_NAME.try_into()?).await?;
        assert_eq!(Some(&owner), first.unique_name());
        let peer = second.unique_name().ok_or("unique name")?.to_string();
        let reply = first
            .call_method(
                Some(peer.as_str()),
                WATCHER_PATH,
                Some(WATCHER_NAME),
                "RegisterStatusNotifierItem",
                &("/x",),
            )
            .await;
        assert!(reply.is_err(), "no watcher object on the second connection");
        Ok(())
    })
}

/// KDE's `kded6` takes over the watcher's name when the bar restarts, and programs that did not
/// notice are missing from it.
#[test]
fn an_item_an_external_watcher_does_not_know_is_registered() -> TestResult {
    use super::watcher::serve_watcher;

    let bus = PrivateBus::start("forgotten")?;
    let rt = runtime()?;
    let app = plain_item;
    let (_watcher, known, _forgotten) = rt.block_on(async {
        let connect = || async {
            zbus::connection::Builder::address(bus.address())?
                .build()
                .await
        };
        let watcher = connect().await?;
        serve_watcher(&watcher).await?;
        let (known, forgotten) = (connect().await?, connect().await?);
        let server = known.object_server();
        server.at("/StatusNotifierItem", app("Known")).await?;
        known.request_name("org.example.Known").await?;
        register(&known, "org.example.Known").await?;
        let server = forgotten.object_server();
        server.at("/StatusNotifierItem", app("Forgotten")).await?;
        Ok::<_, zbus::Error>((watcher, known, forgotten))
    })?;

    let tray = spawn_tray_on(Some(bus.address().to_owned()), empty_search(), || {});
    let titles = |m: &TrayModel| m.items.iter().map(|i| i.title.clone()).collect::<Vec<_>>();
    wait_model(&tray, "both items", |m| m.items.len() >= 2)?;
    // Nothing is there twice, not even if registered under its bus name and its connection.
    let connection = known.unique_name().ok_or("no name")?.to_string();
    rt.block_on(register(&known, &connection))?;
    std::thread::sleep(Duration::from_millis(200));
    let model = wait_model(&tray, "the model", |_| true)?;
    assert_eq!(titles(&model), ["Known", "Forgotten"]);
    Ok(())
}

/// An active item without a menu.
fn plain_item(title: &str) -> FakeItem {
    FakeItem {
        title: title.to_owned(),
        argb: [255, 255, 0, 0],
        is_menu: false,
        status: Arc::new(Mutex::new("Active".to_owned())),
        menu: None,
        calls: Arc::default(),
    }
}

/// Proton VPN registers once and never again, so it was gone after the bar restarted.
#[test]
fn an_item_that_does_not_register_again_is_shown() -> TestResult {
    let bus = PrivateBus::start("silent")?;
    let rt = runtime()?;
    let _silent = rt.block_on(async {
        let conn = zbus::connection::Builder::address(bus.address())?
            .serve_at("/StatusNotifierItem", plain_item("Silent"))?
            .build()
            .await?;
        Ok::<_, zbus::Error>(conn)
    })?;
    let tray = spawn_tray_on(Some(bus.address().to_owned()), empty_search(), || {});
    wait_model(&tray, "the item", |m| {
        m.items.first().is_some_and(|i| i.title == "Silent")
    })?;
    Ok(())
}
