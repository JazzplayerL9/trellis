//! The `StatusNotifierHost` side: tracks registered items, keeps their properties and icons
//! current, and carries out the bar's clicks and menu requests.
//!
//! The host always talks to *a* watcher over D-Bus, whether that is the one
//! [`super::watcher::serve_watcher`] just started on the same connection or an external one
//! (Plasma's `kded`, waybar's), so both cases run the same code:
//! 1. own `org.kde.StatusNotifierHost-<pid>` and call `RegisterStatusNotifierHost`;
//! 2. read `RegisteredStatusNotifierItems`, then follow `StatusNotifierItemRegistered` /
//!    `StatusNotifierItemUnregistered`;
//! 3. for each item read all properties (`GetAll`) and re-read them on any of its `New*`
//!    signals, matched by the signal's sender (the item's unique name) and object path;
//! 4. if the watcher's name loses its owner, forget every item and start over (claiming the
//!    watcher name this time if it is free; items re-register when a watcher appears, as the
//!    spec requires them to);
//! 5. with an external watcher, register the items it does not know (`adopt.rs`).
//!
//! # The event loop never waits for a peer
//! zbus reads the socket only while every signal stream has room (64 messages each), and a
//! reply comes through the same socket. A loop that awaited an app's reply while that app sent
//! more than 64 `New*` signals would therefore never see the reply. So the loop only drains
//! signals and starts tasks; the calls run in a [`JoinSet`] and their results (`Done`) come
//! back into the loop. Each item (and the open menu) has at most one read in flight: signals
//! arriving meanwhile mark it dirty, which causes one more read afterwards, at least
//! [`REFRESH_GAP`] later. Every call is bounded by [`CALL_TIMEOUT`], and replies larger than
//! [`MAX_PROPS_BYTES`] / [`MAX_MENU_BYTES`] are refused before they are decoded.
//!
//! An `Activate` that an app *refuses* (a D-Bus error reply) on an item that has a menu opens
//! the menu instead (KDE Plasma's fallback for menu-only items that forget `ItemIsMenu`). A
//! timeout does not: the app may well be acting on the click, only slowly. Neither does a
//! refusal that arrives after [`FALLBACK_WINDOW`] or after another click, since a menu popping
//! up (and taking the keyboard) by then would be a surprise.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use futures_util::StreamExt as _;
use tokio::sync::mpsc::UnboundedReceiver;
use tokio::task::JoinSet;
use zbus::message::Type as MessageType;
use zbus::zvariant::{OwnedStructure, OwnedValue, Value};
use zbus::{Connection, MatchRule, Message, MessageStream};

use super::adopt::register_forgotten_items;
use super::icon::{
    IconImage, IconLookup, IconSearch, argb_pixmap_to_image, choose_size, load_png, scale_to_fit,
};
use super::item::{ItemProps, ItemStatus, RawPixmap};
use super::menu::{MenuNode, parse_get_layout_reply};
use super::watcher::{WATCHER_NAME, WATCHER_PATH, WatcherRole, serve_watcher, split_item_id};
use super::{MenuSnapshot, TrayCommand, TrayItemView, TrayModel};

/// Upper bound on any single call to an item or its menu.
pub const CALL_TIMEOUT: Duration = Duration::from_secs(2);

/// Largest `GetAll` reply decoded. Room for a 1024x1024 icon plus the usual smaller sizes.
pub const MAX_PROPS_BYTES: usize = 8 * 1024 * 1024;

/// Largest `GetLayout` reply decoded.
pub const MAX_MENU_BYTES: usize = 1024 * 1024;

/// Pause before re-reading something that changed again while it was being read.
pub const REFRESH_GAP: Duration = Duration::from_millis(50);

/// A refused `Activate` opens the item's menu only if the refusal came this quickly.
pub const FALLBACK_WINDOW: Duration = Duration::from_secs(1);

/// Interface name of tray items.
pub const ITEM_INTERFACE: &str = "org.kde.StatusNotifierItem";

/// Interface name of item menus.
pub const MENU_INTERFACE: &str = "com.canonical.dbusmenu";

/// Most items tracked at once (registrations beyond this are ignored).
pub const MAX_ITEMS: usize = 64;

/// Most decoded theme icons kept in the cache before it is cleared.
const MAX_ICON_CACHE: usize = 256;

/// Decodes and caches icons at the bar's current icon size.
pub struct IconResolver {
    search: IconSearch,
    cache: HashMap<(String, String, u32), Option<Arc<IconImage>>>,
}

impl IconResolver {
    /// A resolver over `search`.
    #[must_use]
    pub fn new(search: IconSearch) -> Self {
        Self {
            search,
            cache: HashMap::new(),
        }
    }

    /// The pixmap entry best suited to `target` pixels, converted and scaled.
    #[must_use]
    pub fn from_pixmaps(pixmaps: &[RawPixmap], target: u32) -> Option<Arc<IconImage>> {
        let valid: Vec<&RawPixmap> = pixmaps
            .iter()
            .filter(|(w, h, _)| *w > 0 && *h > 0)
            .collect();
        let sizes: Vec<(u32, u32)> = valid
            .iter()
            .map(|(w, h, _)| (w.unsigned_abs(), h.unsigned_abs()))
            .collect();
        let (w, h, data) = valid.get(choose_size(&sizes, target)?)?;
        let img = argb_pixmap_to_image(*w, *h, data)?;
        Some(Arc::new(scale_to_fit(&img, target)))
    }

    /// The theme icon `name` (searching `theme_path` first) at `target` pixels.
    pub fn named(&mut self, name: &str, theme_path: &str, target: u32) -> Option<Arc<IconImage>> {
        if name.is_empty() {
            return None;
        }
        let key = (name.to_owned(), theme_path.to_owned(), target);
        if let Some(hit) = self.cache.get(&key) {
            return hit.clone();
        }
        let extra = (!theme_path.is_empty()).then(|| std::path::Path::new(theme_path));
        let found = match self.search.lookup(name, extra, target) {
            IconLookup::Png(path) => {
                load_png(&path).map(|img| Arc::new(scale_to_fit(&img, target)))
            }
            IconLookup::SvgOnly => {
                tracing::debug!(name, "tray icon exists only as SVG; drawing the fallback");
                None
            }
            IconLookup::Missing => None,
        };
        if self.cache.len() >= MAX_ICON_CACHE {
            self.cache.clear();
        }
        self.cache.insert(key, found.clone());
        found
    }

    /// `(normal icon, attention icon)` for `props`: `IconPixmap` first, else `IconName`.
    pub fn resolve(
        &mut self,
        props: &ItemProps,
        target: u32,
    ) -> (Option<Arc<IconImage>>, Option<Arc<IconImage>>) {
        let normal = Self::from_pixmaps(&props.icon_pixmaps, target)
            .or_else(|| self.named(&props.icon_name, &props.icon_theme_path, target));
        let attention = Self::from_pixmaps(&props.attention_pixmaps, target)
            .or_else(|| self.named(&props.attention_icon_name, &props.icon_theme_path, target));
        (normal, attention)
    }
}

/// One tracked item.
struct Tracked {
    /// Tells this registration from a later one with the same key.
    seq: u64,
    /// The watcher's id for it (`<bus><path>`).
    key: String,
    /// Bus name to call.
    bus: String,
    /// Unique name its signals come from (`None` until the first read resolved it).
    owner: Option<String>,
    /// Object path of the item.
    path: String,
    /// Latest properties (`None` until the first read; the bar does not see it before that).
    props: Option<ItemProps>,
    /// Whether and how its properties are being read.
    read: ReadState,
}

impl Tracked {
    fn menu_path(&self) -> Option<&str> {
        self.props.as_ref()?.menu.as_deref()
    }
}

/// Coalesces reads of one thing: at most one in flight, at most one more queued.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum ReadState {
    /// Up to date.
    #[default]
    Idle,
    /// A read is in flight.
    Reading,
    /// A read is in flight and the thing changed since it started.
    ReadingStale,
}

impl ReadState {
    /// Something changed: `true` if a read must be started now.
    fn changed(&mut self) -> bool {
        let start = *self == Self::Idle;
        *self = if start {
            Self::Reading
        } else {
            Self::ReadingStale
        };
        start
    }

    /// The read finished: `true` if another must be started now.
    fn finished(&mut self) -> bool {
        let again = *self == Self::ReadingStale;
        *self = if again { Self::Reading } else { Self::Idle };
        again
    }
}

/// The menu the user asked for: being fetched, or open in the bar.
struct OpenMenu {
    key: String,
    anchor_x: i32,
    serial: u64,
    /// Whether it has been published to the bar.
    shown: bool,
    read: ReadState,
}

/// What a finished task reports back to the event loop.
enum Done {
    /// Registering with the watcher and listing its items.
    Listed(zbus::Result<Vec<String>>),
    /// Reading an item: its unique bus name and properties.
    Props {
        seq: u64,
        result: zbus::Result<(String, ItemProps)>,
    },
    /// Reading the layout of menu `serial` (`None`: failed or malformed).
    Menu {
        serial: u64,
        layout: Option<(u32, MenuNode)>,
    },
    /// The app refused an `Activate` sent as user action number `action`.
    Refused {
        key: String,
        anchor_x: i32,
        action: u64,
    },
    /// Nothing to act on.
    Nothing,
}

/// Host state for one watcher session.
pub struct Host {
    conn: Connection,
    model: Arc<Mutex<TrayModel>>,
    wake: Arc<dyn Fn() + Send + Sync>,
    resolver: IconResolver,
    icon_px: u32,
    items: Vec<Tracked>,
    next_seq: u64,
    menu: Option<OpenMenu>,
    menu_serial: u64,
    /// Counts the user's clicks and scrolls, to recognize an outdated `Activate` refusal.
    action: u64,
    tasks: JoinSet<Done>,
}

/// Why a host session ended.
enum SessionEnd {
    /// The watcher went away: start over.
    WatcherLost,
    /// The bar dropped its command sender: stop for good.
    Shutdown,
}

/// Runs `f` with [`CALL_TIMEOUT`], folding a timeout into a D-Bus error.
pub(crate) async fn bounded<T>(f: impl Future<Output = zbus::Result<T>>) -> zbus::Result<T> {
    tokio::time::timeout(CALL_TIMEOUT, f)
        .await
        .unwrap_or_else(|_| Err(zbus::Error::Failure("timed out".to_owned())))
}

/// A signal match rule for `interface` (optionally one `member`).
fn signal_rule(interface: &str, member: Option<&str>) -> zbus::Result<MatchRule<'static>> {
    let mut b = MatchRule::builder()
        .msg_type(MessageType::Signal)
        .interface(interface.to_owned())?;
    if let Some(m) = member {
        b = b.member(m.to_owned())?;
    }
    Ok(b.build())
}

/// Refuses `reply` if its body is larger than `limit` bytes.
fn check_size(reply: &Message, limit: usize) -> zbus::Result<()> {
    let len = reply.body().len();
    if len > limit {
        return Err(zbus::Error::Failure(format!(
            "reply of {len} bytes is over the {limit} byte limit"
        )));
    }
    Ok(())
}

/// Registers `host_name` with the watcher and returns the items it already has.
async fn register_and_list(conn: &Connection, host_name: &str) -> zbus::Result<Vec<String>> {
    bounded(conn.call_method(
        Some(WATCHER_NAME),
        WATCHER_PATH,
        Some(WATCHER_NAME),
        "RegisterStatusNotifierHost",
        &(host_name,),
    ))
    .await?;
    // A watcher without a readable list still announces new items.
    Ok(registered_items(conn).await.unwrap_or_default())
}

/// The ids of the watcher's items, or `None` if it does not say.
pub(crate) async fn registered_items(conn: &Connection) -> Option<Vec<String>> {
    let reply = bounded(conn.call_method(
        Some(WATCHER_NAME),
        WATCHER_PATH,
        Some("org.freedesktop.DBus.Properties"),
        "Get",
        &(WATCHER_NAME, "RegisteredStatusNotifierItems"),
    ))
    .await
    .ok()?;
    let value = reply.body().deserialize::<OwnedValue>().ok()?;
    Vec::<String>::try_from(value).ok()
}

/// The unique name owning `bus` and all item properties at `path`.
async fn read_item(
    conn: &Connection,
    bus: &str,
    path: &str,
    owner: Option<String>,
) -> zbus::Result<(String, ItemProps)> {
    let owner = match owner {
        Some(owner) => owner,
        None => bounded(conn.call_method(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            Some("org.freedesktop.DBus"),
            "GetNameOwner",
            &(bus,),
        ))
        .await?
        .body()
        .deserialize::<String>()?,
    };
    let reply = bounded(conn.call_method(
        Some(bus),
        path,
        Some("org.freedesktop.DBus.Properties"),
        "GetAll",
        &(ITEM_INTERFACE,),
    ))
    .await?;
    check_size(&reply, MAX_PROPS_BYTES)?;
    Ok((owner, reply.body().deserialize()?))
}

/// The layout of the menu at `path`; `about_to_show` lets the app refresh it first (needed by
/// libdbusmenu-qt apps).
async fn read_menu(
    conn: &Connection,
    bus: &str,
    path: &str,
    about_to_show: bool,
) -> zbus::Result<(u32, MenuNode)> {
    if about_to_show {
        let _ = bounded(conn.call_method(
            Some(bus),
            path,
            Some(MENU_INTERFACE),
            "AboutToShow",
            &(0_i32,),
        ))
        .await;
    }
    let reply = bounded(conn.call_method(
        Some(bus),
        path,
        Some(MENU_INTERFACE),
        "GetLayout",
        &(0_i32, -1_i32, Vec::<String>::new()),
    ))
    .await?;
    check_size(&reply, MAX_MENU_BYTES)?;
    let body: OwnedStructure = reply.body().deserialize()?;
    parse_get_layout_reply(&Value::Structure(body.0))
        .ok_or_else(|| zbus::Error::Failure("malformed menu layout".to_owned()))
}

/// Calls `method` with `body` and waits for the reply.
async fn send_call(
    conn: &Connection,
    bus: &str,
    path: &str,
    interface: &str,
    method: &str,
    body: CallBody,
) -> zbus::Result<Message> {
    let (bus, interface) = (Some(bus), Some(interface));
    match body {
        CallBody::Xy(x, y) => {
            bounded(conn.call_method(bus, path, interface, method, &(x, y))).await
        }
        CallBody::Scroll(delta, orientation) => {
            bounded(conn.call_method(bus, path, interface, method, &(delta, orientation))).await
        }
        CallBody::Id(id) => bounded(conn.call_method(bus, path, interface, method, &(id,))).await,
        CallBody::Event(id) => {
            let ts = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |since| u32::try_from(since.as_secs()).unwrap_or(0));
            let args = (id, "clicked", Value::I32(0), ts);
            bounded(conn.call_method(bus, path, interface, method, &args)).await
        }
    }
}

impl Host {
    /// A host on `conn` publishing into `model`, calling `wake` after every change.
    pub fn new(
        conn: Connection,
        model: Arc<Mutex<TrayModel>>,
        wake: Arc<dyn Fn() + Send + Sync>,
        search: IconSearch,
    ) -> Self {
        let icon_px = model.lock().map_or(super::DEFAULT_ICON_PX, |m| m.icon_px);
        Self {
            conn,
            model,
            wake,
            resolver: IconResolver::new(search),
            icon_px,
            items: Vec::new(),
            next_seq: 0,
            menu: None,
            menu_serial: 0,
            action: 0,
            tasks: JoinSet::new(),
        }
    }

    /// Serves the watcher if needed, registers as a host, and processes events until the
    /// command channel closes.
    ///
    /// # Errors
    /// Returns the D-Bus error that broke the connection (the caller reconnects).
    pub async fn run(mut self, cmds: &mut UnboundedReceiver<TrayCommand>) -> zbus::Result<()> {
        let host_name = format!("org.kde.StatusNotifierHost-{}", std::process::id());
        self.conn.request_name(host_name.as_str()).await?;
        loop {
            let role = serve_watcher(&self.conn).await?;
            tracing::info!(?role, "system tray host started");
            if role == WatcherRole::External {
                let conn = self.conn.clone();
                self.tasks.spawn(async move {
                    if let Err(err) = register_forgotten_items(&conn).await {
                        tracing::debug!(error = %err, "could not look for forgotten tray items");
                    }
                    Done::Nothing
                });
            }
            match self.session(&host_name, cmds).await? {
                SessionEnd::Shutdown => return Ok(()),
                SessionEnd::WatcherLost => {
                    tracing::info!("StatusNotifierWatcher went away; restarting the tray");
                    self.items.clear();
                    self.menu = None;
                    self.tasks = JoinSet::new();
                    self.publish();
                    if role == WatcherRole::Owner {
                        return Err(zbus::Error::Failure("lost our own watcher".to_owned()));
                    }
                }
            }
        }
    }

    /// One watcher session: registration, the initial item list, then the event loop.
    async fn session(
        &mut self,
        host_name: &str,
        cmds: &mut UnboundedReceiver<TrayCommand>,
    ) -> zbus::Result<SessionEnd> {
        let mut watcher_signals =
            MessageStream::for_match_rule(signal_rule(WATCHER_NAME, None)?, &self.conn, None)
                .await?;
        let mut item_signals =
            MessageStream::for_match_rule(signal_rule(ITEM_INTERFACE, None)?, &self.conn, None)
                .await?;
        let mut menu_signals = MessageStream::for_match_rule(
            signal_rule(MENU_INTERFACE, Some("LayoutUpdated"))?,
            &self.conn,
            None,
        )
        .await?;
        let owner_rule = MatchRule::builder()
            .msg_type(MessageType::Signal)
            .sender("org.freedesktop.DBus")?
            .interface("org.freedesktop.DBus")?
            .member("NameOwnerChanged")?
            .arg(0, WATCHER_NAME)?
            .build();
        let mut owner_changes = MessageStream::for_match_rule(owner_rule, &self.conn, None).await?;

        let (conn, name) = (self.conn.clone(), host_name.to_owned());
        self.tasks
            .spawn(async move { Done::Listed(register_and_list(&conn, &name).await) });

        loop {
            tokio::select! {
                Some(Ok(msg)) = watcher_signals.next() => self.on_watcher_signal(&msg),
                Some(Ok(msg)) = item_signals.next() => self.on_item_signal(&msg),
                Some(Ok(msg)) = menu_signals.next() => self.on_menu_signal(&msg),
                Some(Ok(done)) = self.tasks.join_next() => self.on_done(done)?,
                Some(Ok(msg)) = owner_changes.next() => {
                    if let Ok((_, _, new)) = msg.body().deserialize::<(String, String, String)>()
                        && new.is_empty()
                    {
                        return Ok(SessionEnd::WatcherLost);
                    }
                }
                cmd = cmds.recv() => match cmd {
                    Some(cmd) => self.on_command(cmd),
                    None => return Ok(SessionEnd::Shutdown),
                },
            }
        }
    }

    /// A task finished.
    ///
    /// # Errors
    /// Returns the error of a failed host registration, which ends the session.
    fn on_done(&mut self, done: Done) -> zbus::Result<()> {
        match done {
            Done::Listed(ids) => {
                for id in ids? {
                    self.add_item(&id);
                }
                self.publish();
            }
            Done::Props { seq, result } => self.on_props(seq, result),
            Done::Menu { serial, layout } => self.on_menu_layout(serial, layout),
            Done::Refused {
                key,
                anchor_x,
                action,
            } => {
                if action == self.action {
                    self.open_menu(key, anchor_x);
                }
            }
            Done::Nothing => {}
        }
        Ok(())
    }

    /// Starts tracking the item with watcher id `id` (no-op if known or malformed). It is
    /// shown once its properties have been read.
    fn add_item(&mut self, id: &str) {
        if self.items.iter().any(|t| t.key == id) || self.items.len() >= MAX_ITEMS {
            return;
        }
        let Some((bus, path)) = split_item_id(id) else {
            tracing::debug!(id, "ignoring malformed tray item id");
            return;
        };
        self.next_seq = self.next_seq.wrapping_add(1);
        self.items.push(Tracked {
            seq: self.next_seq,
            key: id.to_owned(),
            owner: bus.starts_with(':').then(|| bus.clone()),
            bus,
            path,
            props: None,
            read: ReadState::Idle,
        });
        self.item_changed(self.items.len().saturating_sub(1));
    }

    /// The item at `idx` changed: read it, now or after the read in flight.
    fn item_changed(&mut self, idx: usize) {
        if let Some(t) = self.items.get_mut(idx)
            && t.read.changed()
        {
            Self::spawn_read(&mut self.tasks, &self.conn, t, Duration::ZERO);
        }
    }

    fn spawn_read(tasks: &mut JoinSet<Done>, conn: &Connection, t: &Tracked, delay: Duration) {
        let (conn, seq) = (conn.clone(), t.seq);
        let (bus, path, owner) = (t.bus.clone(), t.path.clone(), t.owner.clone());
        tasks.spawn(async move {
            tokio::time::sleep(delay).await;
            let result = read_item(&conn, &bus, &path, owner).await;
            Done::Props { seq, result }
        });
    }

    /// Whether item `seq`, owned by `owner`, is shown already: a program can be registered
    /// under its bus name and under its connection.
    fn is_duplicate(&self, seq: u64, owner: &str) -> bool {
        let path = self.items.iter().find(|t| t.seq == seq).map(|t| &t.path);
        self.items.iter().any(|t| {
            t.seq != seq
                && t.props.is_some()
                && t.owner.as_deref() == Some(owner)
                && Some(&t.path) == path
        })
    }

    /// An item's properties were read (or could not be: a new item is then dropped, a known
    /// one keeps what it had).
    fn on_props(&mut self, seq: u64, result: zbus::Result<(String, ItemProps)>) {
        let Some(idx) = self.items.iter().position(|t| t.seq == seq) else {
            return;
        };
        if let Ok((owner, _)) = &result
            && self.is_duplicate(seq, owner)
        {
            self.items.remove(idx);
            return;
        }
        let Some(t) = self.items.get_mut(idx) else {
            return;
        };
        let again = t.read.finished();
        if again {
            Self::spawn_read(&mut self.tasks, &self.conn, t, REFRESH_GAP);
        }
        match result {
            Ok((owner, props)) => {
                t.owner = Some(owner);
                t.props = Some(props);
                self.publish();
            }
            Err(e) => {
                tracing::debug!(id = %t.key, error = %e, "failed reading tray item properties");
                if t.props.is_none() && !again {
                    self.items.remove(idx);
                }
            }
        }
    }

    fn on_watcher_signal(&mut self, msg: &Message) {
        let header = msg.header();
        if header.path().map(zbus::zvariant::ObjectPath::as_str) != Some(WATCHER_PATH) {
            return;
        }
        let Ok(id) = msg.body().deserialize::<String>() else {
            return;
        };
        match header.member().map(zbus::names::MemberName::as_str) {
            Some("StatusNotifierItemRegistered") => {
                self.add_item(&id);
            }
            Some("StatusNotifierItemUnregistered") => {
                self.items.retain(|t| t.key != id);
                if self.menu.as_ref().is_some_and(|m| m.key == id) {
                    self.menu = None;
                }
                self.publish();
            }
            _ => {}
        }
    }

    fn on_item_signal(&mut self, msg: &Message) {
        let header = msg.header();
        let (Some(sender), Some(path)) = (header.sender(), header.path()) else {
            return;
        };
        if !header.member().is_some_and(|m| m.starts_with("New")) {
            return;
        }
        // An item whose owner is not known yet is matched by path alone; at worst that costs
        // one extra read.
        let changed = self.items.iter().position(|t| {
            t.path == path.as_str() && t.owner.as_ref().is_none_or(|o| o == sender.as_str())
        });
        if let Some(idx) = changed {
            self.item_changed(idx);
        }
    }

    fn on_menu_signal(&mut self, msg: &Message) {
        let header = msg.header();
        let Some(open) = &mut self.menu else {
            return;
        };
        let matches = self.items.iter().any(|t| {
            t.key == open.key
                && header.sender().map(zbus::names::UniqueName::as_str) == t.owner.as_deref()
                && t.menu_path() == header.path().map(zbus::zvariant::ObjectPath::as_str)
        });
        if matches && open.read.changed() {
            self.spawn_menu_read(false, Duration::ZERO);
        }
    }

    fn find(&self, key: &str) -> Option<&Tracked> {
        self.items.iter().find(|t| t.key == key)
    }

    /// Opens `key`'s menu once its layout has been read, replacing any other menu. An item
    /// without a dbusmenu is asked to show its own (`ContextMenu`).
    fn open_menu(&mut self, key: String, anchor_x: i32) {
        let Some(t) = self.find(&key) else { return };
        if t.menu_path().is_none() {
            self.fire(
                &key,
                ITEM_INTERFACE,
                "ContextMenu",
                CallBody::Xy(anchor_x, 0),
            );
            return;
        }
        self.menu_serial = self.menu_serial.wrapping_add(1);
        self.menu = Some(OpenMenu {
            key,
            anchor_x,
            serial: self.menu_serial,
            shown: false,
            read: ReadState::Reading,
        });
        self.spawn_menu_read(true, Duration::ZERO);
    }

    /// Reads the layout of `self.menu` in a task.
    fn spawn_menu_read(&mut self, about_to_show: bool, delay: Duration) {
        let Some((serial, bus, path)) = self.menu.as_ref().and_then(|open| {
            let t = self.find(&open.key)?;
            Some((open.serial, t.bus.clone(), t.menu_path()?.to_owned()))
        }) else {
            // The item stopped exporting a menu.
            self.close_menu();
            return;
        };
        let conn = self.conn.clone();
        self.tasks.spawn(async move {
            tokio::time::sleep(delay).await;
            let layout = read_menu(&conn, &bus, &path, about_to_show)
                .await
                .inspect_err(|e| tracing::debug!(%bus, error = %e, "reading a tray menu failed"))
                .ok();
            Done::Menu { serial, layout }
        });
    }

    /// Publishes the layout read for menu `serial`, unless that menu is no longer wanted.
    fn on_menu_layout(&mut self, serial: u64, layout: Option<(u32, MenuNode)>) {
        let Some(open) = self.menu.as_mut().filter(|m| m.serial == serial) else {
            return;
        };
        let again = open.read.finished();
        match layout {
            Some((revision, root)) => {
                open.shown = true;
                let snapshot = MenuSnapshot {
                    item_key: open.key.clone(),
                    anchor_x: open.anchor_x,
                    root,
                    serial,
                    revision,
                };
                if let Ok(mut m) = self.model.lock() {
                    m.menu = Some(snapshot);
                    m.generation = m.generation.wrapping_add(1);
                }
                (self.wake)();
            }
            None if !open.shown && !again => {
                self.close_menu();
                return;
            }
            None => {}
        }
        if again {
            self.spawn_menu_read(false, REFRESH_GAP);
        }
    }

    /// Calls `method` on item `key` (or its menu) in a task, ignoring the outcome.
    fn fire(&mut self, key: &str, interface: &'static str, method: &'static str, body: CallBody) {
        let Some(t) = self.find(key) else { return };
        let path = if interface == MENU_INTERFACE {
            t.menu_path().unwrap_or_default()
        } else {
            t.path.as_str()
        };
        let (bus, path, conn) = (t.bus.clone(), path.to_owned(), self.conn.clone());
        self.tasks.spawn(async move {
            if let Err(e) = send_call(&conn, &bus, &path, interface, method, body).await {
                tracing::debug!(method, error = %e, "tray call failed");
            }
            Done::Nothing
        });
    }

    /// Sends `Activate`; a prompt refusal opens the item's menu, if it has one.
    fn activate(&mut self, key: String, x: i32, y: i32) {
        let Some(t) = self.find(&key) else { return };
        let has_menu = t.menu_path().is_some();
        let (bus, path) = (t.bus.clone(), t.path.clone());
        let (conn, action) = (self.conn.clone(), self.action);
        self.tasks.spawn(async move {
            let sent = Instant::now();
            let body = CallBody::Xy(x, y);
            let result = send_call(&conn, &bus, &path, ITEM_INTERFACE, "Activate", body).await;
            match result {
                Err(zbus::Error::MethodError(name, ..))
                    if has_menu && sent.elapsed() <= FALLBACK_WINDOW =>
                {
                    tracing::debug!(%key, error = %name, "Activate refused; opening the menu");
                    Done::Refused {
                        key,
                        anchor_x: x,
                        action,
                    }
                }
                Err(e) => {
                    tracing::debug!(%key, error = %e, "Activate failed");
                    Done::Nothing
                }
                Ok(_) => Done::Nothing,
            }
        });
    }

    /// The user did something new: a menu still being fetched for an earlier click is no
    /// longer wanted, nor is the fallback menu of an earlier `Activate`.
    fn user_acted(&mut self) {
        self.action = self.action.wrapping_add(1);
        if self.menu.as_ref().is_some_and(|m| !m.shown) {
            self.close_menu();
        }
    }

    fn on_command(&mut self, cmd: TrayCommand) {
        if !matches!(
            cmd,
            TrayCommand::SetIconSize(_) | TrayCommand::MenuAboutToShow { .. }
        ) {
            self.user_acted();
        }
        match cmd {
            TrayCommand::SetIconSize(px) => {
                let px = px.clamp(8, super::icon::MAX_ICON_DIM);
                if px != self.icon_px {
                    self.icon_px = px;
                    self.publish();
                }
            }
            TrayCommand::OpenMenu { key, anchor_x } => self.open_menu(key, anchor_x),
            TrayCommand::CloseMenu => self.close_menu(),
            TrayCommand::MenuClicked { key, id } => {
                self.fire(&key, MENU_INTERFACE, "Event", CallBody::Event(id));
                self.close_menu();
            }
            TrayCommand::MenuAboutToShow { key, id } => {
                self.fire(&key, MENU_INTERFACE, "AboutToShow", CallBody::Id(id));
            }
            TrayCommand::Activate { key, x, y } => self.activate(key, x, y),
            TrayCommand::SecondaryActivate { key, x, y } => {
                let body = CallBody::Xy(x, y);
                self.fire(&key, ITEM_INTERFACE, "SecondaryActivate", body);
            }
            TrayCommand::ContextMenu { key, x, y } => {
                self.fire(&key, ITEM_INTERFACE, "ContextMenu", CallBody::Xy(x, y));
            }
            TrayCommand::Scroll {
                key,
                delta,
                vertical,
            } => {
                let orientation = if vertical { "vertical" } else { "horizontal" };
                let body = CallBody::Scroll(delta, orientation);
                self.fire(&key, ITEM_INTERFACE, "Scroll", body);
            }
        }
    }

    fn close_menu(&mut self) {
        self.menu = None;
        if let Ok(mut m) = self.model.lock()
            && m.menu.take().is_some()
        {
            m.generation = m.generation.wrapping_add(1);
        }
        (self.wake)();
    }

    /// Rebuilds the bar's view of every item (resolving icons), and wakes the bar if it changed:
    /// some apps announce the same icon again and again.
    fn publish(&mut self) {
        let icon_px = self.icon_px;
        let mut views = Vec::with_capacity(self.items.len());
        for t in &self.items {
            let Some(props) = &t.props else { continue };
            let (icon, attention_icon) = self.resolver.resolve(props, icon_px);
            views.push(TrayItemView {
                key: t.key.clone(),
                id: props.id.clone(),
                title: props.title.clone(),
                tooltip: props.tooltip.clone(),
                status: props.status,
                icon,
                attention_icon,
                has_menu: props.menu.is_some(),
                item_is_menu: props.item_is_menu,
            });
        }
        if let Ok(mut m) = self.model.lock() {
            if m.items == views && m.icon_px == icon_px {
                return;
            }
            m.items = views;
            m.icon_px = icon_px;
            if m.menu
                .as_ref()
                .is_some_and(|menu| !m.items.iter().any(|i| i.key == menu.item_key))
            {
                m.menu = None;
            }
            m.generation = m.generation.wrapping_add(1);
        }
        (self.wake)();
    }
}

/// Arguments of a fire-and-forget item call.
enum CallBody {
    /// `(i x, i y)`: `Activate`, `SecondaryActivate`, `ContextMenu`.
    Xy(i32, i32),
    /// `(i delta, s orientation)`: `Scroll`.
    Scroll(i32, &'static str),
    /// `(i id)`: dbusmenu `AboutToShow`.
    Id(i32),
    /// dbusmenu `Event(id, "clicked", 0, timestamp)`.
    Event(i32),
}

/// Whether an item with this status is drawn.
#[must_use]
pub const fn is_shown(status: ItemStatus) -> bool {
    !matches!(status, ItemStatus::Passive)
}
