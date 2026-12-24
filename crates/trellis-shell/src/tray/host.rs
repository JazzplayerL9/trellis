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
//!    spec requires them to).
//!
//! Every item call is bounded by [`CALL_TIMEOUT`] so a hung app cannot stall the tray.
//! Clicks (`Activate`, `SecondaryActivate`, `ContextMenu`, `Scroll`) are sent from spawned
//! tasks, so a slow app does not delay the others; a failed `Activate` on an item that has a
//! menu opens the menu instead (KDE Plasma's fallback for menu-only items that forget
//! `ItemIsMenu`).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::StreamExt as _;
use tokio::sync::mpsc::{UnboundedReceiver, WeakUnboundedSender};
use zbus::message::Type as MessageType;
use zbus::zvariant::{OwnedStructure, OwnedValue, Value};
use zbus::{Connection, MatchRule, Message, MessageStream};

use super::icon::{
    IconImage, IconLookup, IconSearch, argb_pixmap_to_image, choose_size, load_png, scale_to_fit,
};
use super::item::{ItemProps, ItemStatus, RawPixmap, parse_item_props};
use super::menu::parse_get_layout_reply;
use super::watcher::{WATCHER_NAME, WATCHER_PATH, WatcherRole, serve_watcher, split_item_id};
use super::{MenuSnapshot, TrayCommand, TrayItemView, TrayModel};

/// Upper bound on any single call to an item or its menu.
pub const CALL_TIMEOUT: Duration = Duration::from_secs(2);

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
    /// The watcher's id for it (`<bus><path>`).
    key: String,
    /// Bus name to call.
    bus: String,
    /// Unique name its signals come from.
    owner: String,
    /// Object path of the item.
    path: String,
    /// Latest properties.
    props: ItemProps,
}

/// The menu currently open in the bar.
struct OpenMenu {
    key: String,
    anchor_x: i32,
    serial: u64,
}

/// Host state for one watcher session.
pub struct Host {
    conn: Connection,
    model: Arc<Mutex<TrayModel>>,
    wake: Arc<dyn Fn() + Send + Sync>,
    commands: WeakUnboundedSender<TrayCommand>,
    resolver: IconResolver,
    icon_px: u32,
    items: Vec<Tracked>,
    menu: Option<OpenMenu>,
    menu_serial: u64,
}

/// Why a host session ended.
enum SessionEnd {
    /// The watcher went away: start over.
    WatcherLost,
    /// The bar dropped its command sender: stop for good.
    Shutdown,
}

/// Runs `f` with [`CALL_TIMEOUT`], folding a timeout into a D-Bus error.
async fn bounded<T>(f: impl Future<Output = zbus::Result<T>>) -> zbus::Result<T> {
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

impl Host {
    /// A host on `conn` publishing into `model`, calling `wake` after every change.
    pub fn new(
        conn: Connection,
        model: Arc<Mutex<TrayModel>>,
        wake: Arc<dyn Fn() + Send + Sync>,
        commands: WeakUnboundedSender<TrayCommand>,
        search: IconSearch,
    ) -> Self {
        let icon_px = model.lock().map_or(super::DEFAULT_ICON_PX, |m| m.icon_px);
        Self {
            conn,
            model,
            wake,
            commands,
            resolver: IconResolver::new(search),
            icon_px,
            items: Vec::new(),
            menu: None,
            menu_serial: 0,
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
            match self.session(&host_name, cmds).await? {
                SessionEnd::Shutdown => return Ok(()),
                SessionEnd::WatcherLost => {
                    tracing::info!("StatusNotifierWatcher went away; restarting the tray");
                    self.items.clear();
                    self.menu = None;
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

        bounded(self.conn.call_method(
            Some(WATCHER_NAME),
            WATCHER_PATH,
            Some(WATCHER_NAME),
            "RegisterStatusNotifierHost",
            &(host_name,),
        ))
        .await?;
        for id in self.registered_ids().await {
            self.add_item(&id).await;
        }
        self.publish();

        loop {
            tokio::select! {
                Some(Ok(msg)) = watcher_signals.next() => self.on_watcher_signal(&msg).await,
                Some(Ok(msg)) = item_signals.next() => self.on_item_signal(&msg).await,
                Some(Ok(msg)) = menu_signals.next() => self.on_menu_signal(&msg).await,
                Some(Ok(msg)) = owner_changes.next() => {
                    if let Ok((_, _, new)) = msg.body().deserialize::<(String, String, String)>()
                        && new.is_empty()
                    {
                        return Ok(SessionEnd::WatcherLost);
                    }
                }
                cmd = cmds.recv() => match cmd {
                    Some(cmd) => self.on_command(cmd).await,
                    None => return Ok(SessionEnd::Shutdown),
                },
            }
        }
    }

    /// `RegisteredStatusNotifierItems` from the watcher (empty on error).
    async fn registered_ids(&self) -> Vec<String> {
        let reply = bounded(self.conn.call_method(
            Some(WATCHER_NAME),
            WATCHER_PATH,
            Some("org.freedesktop.DBus.Properties"),
            "Get",
            &(WATCHER_NAME, "RegisteredStatusNotifierItems"),
        ))
        .await;
        reply
            .ok()
            .and_then(|m| m.body().deserialize::<OwnedValue>().ok())
            .and_then(|v| Vec::<String>::try_from(v).ok())
            .unwrap_or_default()
    }

    /// All `org.kde.StatusNotifierItem` properties of `bus` at `path`.
    async fn fetch_props(&self, bus: &str, path: &str) -> zbus::Result<ItemProps> {
        let reply = bounded(self.conn.call_method(
            Some(bus),
            path,
            Some("org.freedesktop.DBus.Properties"),
            "GetAll",
            &(ITEM_INTERFACE,),
        ))
        .await?;
        let map: HashMap<String, OwnedValue> = reply.body().deserialize()?;
        Ok(parse_item_props(&map))
    }

    /// Starts tracking the item with watcher id `id` (no-op if known, malformed or
    /// unreachable).
    async fn add_item(&mut self, id: &str) {
        if self.items.iter().any(|t| t.key == id) || self.items.len() >= MAX_ITEMS {
            return;
        }
        let Some((bus, path)) = split_item_id(id) else {
            tracing::debug!(id, "ignoring malformed tray item id");
            return;
        };
        let owner = if bus.starts_with(':') {
            bus.clone()
        } else {
            let reply = bounded(self.conn.call_method(
                Some("org.freedesktop.DBus"),
                "/org/freedesktop/DBus",
                Some("org.freedesktop.DBus"),
                "GetNameOwner",
                &(bus.as_str(),),
            ))
            .await;
            match reply.and_then(|m| m.body().deserialize::<String>()) {
                Ok(owner) => owner,
                Err(e) => {
                    tracing::debug!(id, error = %e, "tray item has no owner");
                    return;
                }
            }
        };
        match self.fetch_props(&bus, &path).await {
            Ok(props) => self.items.push(Tracked {
                key: id.to_owned(),
                bus,
                owner,
                path,
                props,
            }),
            Err(e) => tracing::debug!(id, error = %e, "failed reading tray item properties"),
        }
    }

    async fn on_watcher_signal(&mut self, msg: &Message) {
        let header = msg.header();
        if header.path().map(zbus::zvariant::ObjectPath::as_str) != Some(WATCHER_PATH) {
            return;
        }
        let Ok(id) = msg.body().deserialize::<String>() else {
            return;
        };
        match header.member().map(zbus::names::MemberName::as_str) {
            Some("StatusNotifierItemRegistered") => {
                self.add_item(&id).await;
                self.publish();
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

    async fn on_item_signal(&mut self, msg: &Message) {
        let header = msg.header();
        let (Some(sender), Some(path)) = (header.sender(), header.path()) else {
            return;
        };
        let member = header
            .member()
            .map(|m| m.as_str().to_owned())
            .unwrap_or_default();
        if !member.starts_with("New") {
            return;
        }
        let Some(idx) = self
            .items
            .iter()
            .position(|t| t.owner == sender.as_str() && t.path == path.as_str())
        else {
            return;
        };
        let (bus, item_path) = match self.items.get(idx) {
            Some(t) => (t.bus.clone(), t.path.clone()),
            None => return,
        };
        if let Ok(props) = self.fetch_props(&bus, &item_path).await
            && let Some(t) = self.items.get_mut(idx)
        {
            t.props = props;
            self.publish();
        }
    }

    async fn on_menu_signal(&mut self, msg: &Message) {
        let header = msg.header();
        let Some(open) = &self.menu else {
            return;
        };
        let matches = self.items.iter().any(|t| {
            t.key == open.key
                && header.sender().is_some_and(|s| s.as_str() == t.owner)
                && t.props.menu.as_deref() == header.path().map(zbus::zvariant::ObjectPath::as_str)
        });
        if matches {
            let (key, anchor_x, serial) = (open.key.clone(), open.anchor_x, open.serial);
            self.load_menu(&key, anchor_x, serial).await;
        }
    }

    fn find(&self, key: &str) -> Option<&Tracked> {
        self.items.iter().find(|t| t.key == key)
    }

    /// Fetches `key`'s menu layout and publishes it as menu `serial`.
    async fn load_menu(&mut self, key: &str, anchor_x: i32, serial: u64) {
        let Some((bus, menu_path)) = self
            .find(key)
            .and_then(|t| Some((t.bus.clone(), t.props.menu.clone()?)))
        else {
            return;
        };
        let reply = bounded(self.conn.call_method(
            Some(bus.as_str()),
            menu_path.as_str(),
            Some(MENU_INTERFACE),
            "GetLayout",
            &(0_i32, -1_i32, Vec::<String>::new()),
        ))
        .await;
        let parsed = reply.ok().and_then(|m| {
            let body: OwnedStructure = m.body().deserialize().ok()?;
            parse_get_layout_reply(&Value::Structure(body.0))
        });
        let Some((revision, root)) = parsed else {
            tracing::debug!(key, "tray menu GetLayout failed or was malformed");
            return;
        };
        self.menu = Some(OpenMenu {
            key: key.to_owned(),
            anchor_x,
            serial,
        });
        if let Ok(mut m) = self.model.lock() {
            m.menu = Some(MenuSnapshot {
                item_key: key.to_owned(),
                anchor_x,
                root,
                serial,
                revision,
            });
            m.generation = m.generation.wrapping_add(1);
        }
        (self.wake)();
    }

    /// Calls `method` on the item (or its menu) without waiting in the event loop; when
    /// `open_menu_on_error` is set, a failure opens the item's menu at `anchor_x` instead.
    fn fire(
        &self,
        target: &Tracked,
        interface: &'static str,
        method: &'static str,
        body: CallBody,
        open_menu_on_error: Option<i32>,
    ) {
        let conn = self.conn.clone();
        let (bus, path) = (target.bus.clone(), target.path.clone());
        let menu_path = target.props.menu.clone();
        let key = target.key.clone();
        let commands = self.commands.clone();
        tokio::spawn(async move {
            let path = if interface == MENU_INTERFACE {
                menu_path.unwrap_or_default()
            } else {
                path
            };
            let result = match body {
                CallBody::Xy(x, y) => {
                    bounded(conn.call_method(
                        Some(bus.as_str()),
                        path.as_str(),
                        Some(interface),
                        method,
                        &(x, y),
                    ))
                    .await
                }
                CallBody::Scroll(delta, orientation) => {
                    bounded(conn.call_method(
                        Some(bus.as_str()),
                        path.as_str(),
                        Some(interface),
                        method,
                        &(delta, orientation),
                    ))
                    .await
                }
                CallBody::Id(id) => {
                    bounded(conn.call_method(
                        Some(bus.as_str()),
                        path.as_str(),
                        Some(interface),
                        method,
                        &(id,),
                    ))
                    .await
                }
                CallBody::Event(id) => {
                    let ts = u32::try_from(chrono::Utc::now().timestamp()).unwrap_or(0);
                    bounded(conn.call_method(
                        Some(bus.as_str()),
                        path.as_str(),
                        Some(interface),
                        method,
                        &(id, "clicked", Value::I32(0), ts),
                    ))
                    .await
                }
            };
            if let Err(e) = result {
                tracing::debug!(method, error = %e, "tray call failed");
                if let Some(anchor_x) = open_menu_on_error
                    && let Some(commands) = commands.upgrade()
                {
                    let _ = commands.send(TrayCommand::OpenMenu { key, anchor_x });
                }
            }
        });
    }

    async fn on_command(&mut self, cmd: TrayCommand) {
        match cmd {
            TrayCommand::SetIconSize(px) => {
                let px = px.clamp(8, super::icon::MAX_ICON_DIM);
                if px != self.icon_px {
                    self.icon_px = px;
                    self.publish();
                }
            }
            TrayCommand::OpenMenu { key, anchor_x } => {
                let Some(t) = self.find(&key) else { return };
                if t.props.menu.is_none() {
                    self.fire(
                        t,
                        ITEM_INTERFACE,
                        "ContextMenu",
                        CallBody::Xy(anchor_x, 0),
                        None,
                    );
                    return;
                }
                let (bus, menu_path) = (t.bus.clone(), t.props.menu.clone().unwrap_or_default());
                // Let the app refresh its menu first (needed by libdbusmenu-qt apps).
                let _ = bounded(self.conn.call_method(
                    Some(bus.as_str()),
                    menu_path.as_str(),
                    Some(MENU_INTERFACE),
                    "AboutToShow",
                    &(0_i32,),
                ))
                .await;
                self.menu_serial = self.menu_serial.wrapping_add(1);
                self.load_menu(&key, anchor_x, self.menu_serial).await;
            }
            TrayCommand::CloseMenu => self.close_menu(),
            TrayCommand::MenuClicked { key, id } => {
                if let Some(t) = self.find(&key) {
                    self.fire(t, MENU_INTERFACE, "Event", CallBody::Event(id), None);
                }
                self.close_menu();
            }
            TrayCommand::MenuAboutToShow { key, id } => {
                if let Some(t) = self.find(&key) {
                    self.fire(t, MENU_INTERFACE, "AboutToShow", CallBody::Id(id), None);
                }
            }
            TrayCommand::Activate { key, x, y } => {
                if let Some(t) = self.find(&key) {
                    let fallback = t.props.menu.is_some().then_some(x);
                    self.fire(t, ITEM_INTERFACE, "Activate", CallBody::Xy(x, y), fallback);
                }
            }
            TrayCommand::SecondaryActivate { key, x, y } => {
                if let Some(t) = self.find(&key) {
                    self.fire(
                        t,
                        ITEM_INTERFACE,
                        "SecondaryActivate",
                        CallBody::Xy(x, y),
                        None,
                    );
                }
            }
            TrayCommand::ContextMenu { key, x, y } => {
                if let Some(t) = self.find(&key) {
                    self.fire(t, ITEM_INTERFACE, "ContextMenu", CallBody::Xy(x, y), None);
                }
            }
            TrayCommand::Scroll {
                key,
                delta,
                vertical,
            } => {
                if let Some(t) = self.find(&key) {
                    let orientation = if vertical { "vertical" } else { "horizontal" };
                    self.fire(
                        t,
                        ITEM_INTERFACE,
                        "Scroll",
                        CallBody::Scroll(delta, orientation),
                        None,
                    );
                }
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

    /// Rebuilds the bar's view of every item (resolving icons) and wakes the bar.
    fn publish(&mut self) {
        let icon_px = self.icon_px;
        let mut views = Vec::with_capacity(self.items.len());
        for t in &self.items {
            let (icon, attention_icon) = self.resolver.resolve(&t.props, icon_px);
            views.push(TrayItemView {
                key: t.key.clone(),
                id: t.props.id.clone(),
                title: t.props.title.clone(),
                tooltip: t.props.tooltip.clone(),
                status: t.props.status,
                icon,
                attention_icon,
                has_menu: t.props.menu.is_some(),
                item_is_menu: t.props.item_is_menu,
            });
        }
        if let Ok(mut m) = self.model.lock() {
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
