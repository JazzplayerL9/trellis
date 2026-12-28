//! The `org.kde.StatusNotifierWatcher` service Trellis provides when no other process owns
//! that name on the session bus.
//!
//! The watcher is the registry tray apps talk to: an item calls
//! `RegisterStatusNotifierItem(service)`, a host (the bar) calls
//! `RegisterStatusNotifierHost(service)` and reads `RegisteredStatusNotifierItems`, and the
//! watcher announces changes with the `StatusNotifierItemRegistered` /
//! `StatusNotifierItemUnregistered` signals. It drops an item or host as soon as its bus
//! name loses its owner (`NameOwnerChanged` with an empty new owner), so a crashed app's icon
//! disappears.
//!
//! ## The `service` argument
//! The spec says `service` is a bus name, but `libappindicator`/Ayatana and Electron pass an
//! **object path** instead; then the item lives at that path on the *caller's* connection.
//! Electron 43.4.1 and later passes both joined, `<bus name>/<object path>` (noted in waybar's
//! `sni/watcher.cpp`, MIT). All three are accepted, and the registered id is always `<bus name><object path>`
//! (`org.kde.StatusNotifierItem-1234-1/StatusNotifierItem`, `:1.42/org/ayatana/...`), the same
//! form KDE's `kded` watcher and swaybar (`swaybar/tray/watcher.c`, MIT) publish. For a
//! well-known name the watcher records its current unique owner, so vanishing is noticed
//! either way. Duplicate registrations are ignored.
//!
//! Hosts are tracked the same way; `IsStatusNotifierHostRegistered` is true while any is.
//! `ProtocolVersion` is 0, like KDE's.

use std::sync::{Arc, Mutex};

use futures_util::StreamExt as _;
use zbus::message::Header;
use zbus::names::BusName;
use zbus::object_server::SignalEmitter;
use zbus::zvariant::ObjectPath;
use zbus::{Connection, fdo, interface};

/// Well-known bus name of the watcher.
pub const WATCHER_NAME: &str = "org.kde.StatusNotifierWatcher";

/// Object path the watcher is served at.
pub const WATCHER_PATH: &str = "/StatusNotifierWatcher";

/// Default item object path when `service` is a bus name.
pub const DEFAULT_ITEM_PATH: &str = "/StatusNotifierItem";

/// One registration: the published id and the unique name whose disappearance removes it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Registration {
    id: String,
    owner: String,
}

/// Registered items and hosts.
#[derive(Debug, Default)]
struct Registry {
    items: Vec<Registration>,
    hosts: Vec<Registration>,
}

/// Splits a `RegisterStatusNotifierItem` argument into `(bus name, object path)`.
///
/// A leading `/` means "an object path on the caller's connection" (`sender`); a `/` further
/// in separates a bus name from its object path (Electron); otherwise `service` must be a
/// valid bus name and the item sits at [`DEFAULT_ITEM_PATH`]. Returns `None` for an invalid
/// name or path.
#[must_use]
pub fn resolve_item_service(service: &str, sender: &str) -> Option<(String, String)> {
    if service.starts_with('/') {
        ObjectPath::try_from(service).ok()?;
        BusName::try_from(sender).ok()?;
        return Some((sender.to_owned(), service.to_owned()));
    }
    if service.contains('/') {
        return split_item_id(service);
    }
    BusName::try_from(service).ok()?;
    Some((service.to_owned(), DEFAULT_ITEM_PATH.to_owned()))
}

/// Splits a published item id (`<bus><path>`) back into `(bus name, object path)`.
#[must_use]
pub fn split_item_id(id: &str) -> Option<(String, String)> {
    let slash = id.find('/')?;
    let (bus, path) = id.split_at(slash);
    BusName::try_from(bus).ok()?;
    ObjectPath::try_from(path).ok()?;
    Some((bus.to_owned(), path.to_owned()))
}

/// The unique name currently owning `name` (itself, when it already is unique).
pub(crate) async fn owner_of(conn: &Connection, name: &str) -> fdo::Result<String> {
    if name.starts_with(':') {
        return Ok(name.to_owned());
    }
    let bus = BusName::try_from(name).map_err(|e| fdo::Error::InvalidArgs(e.to_string()))?;
    let proxy = fdo::DBusProxy::new(conn).await?;
    Ok(proxy.get_name_owner(bus).await?.to_string())
}

/// The watcher object served at [`WATCHER_PATH`] (crate-private: its `zbus`-generated
/// property-change helpers are implementation details).
#[derive(Debug, Clone, Default)]
pub(crate) struct Watcher {
    registry: Arc<Mutex<Registry>>,
}

impl Watcher {
    /// Removes every item and host owned by `name`; returns the removed item ids and whether a
    /// host was removed.
    fn prune(&self, name: &str) -> (Vec<String>, bool) {
        let Ok(mut reg) = self.registry.lock() else {
            return (Vec::new(), false);
        };
        let mut gone = Vec::new();
        reg.items.retain(|r| {
            let keep = r.owner != name;
            if !keep {
                gone.push(r.id.clone());
            }
            keep
        });
        let hosts_before = reg.hosts.len();
        reg.hosts.retain(|r| r.owner != name);
        (gone, reg.hosts.len() != hosts_before)
    }

    /// Adds a registration to `items` or `hosts`; `false` if that id was already there.
    fn insert(&self, host: bool, reg: Registration) -> bool {
        let Ok(mut r) = self.registry.lock() else {
            return false;
        };
        let list = if host { &mut r.hosts } else { &mut r.items };
        if list.iter().any(|x| x.id == reg.id) {
            return false;
        }
        list.push(reg);
        true
    }
}

/// The D-Bus interface, in its own module because `#[interface]` generates undocumented
/// `*_changed` / `*_invalidate` property helpers.
#[allow(missing_docs)]
mod object {
    use super::{BusName, Registration, owner_of, resolve_item_service};
    use super::{Connection, Header, SignalEmitter, Watcher, fdo, interface};

    #[interface(name = "org.kde.StatusNotifierWatcher")]
    impl Watcher {
        /// Registers a tray item (`service`: a bus name, or an object path on the caller).
        pub(super) async fn register_status_notifier_item(
            &self,
            service: String,
            #[zbus(header)] hdr: Header<'_>,
            #[zbus(connection)] conn: &Connection,
            #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
        ) -> fdo::Result<()> {
            let sender = hdr.sender().map(ToString::to_string).unwrap_or_default();
            let (bus, path) = resolve_item_service(&service, &sender)
                .ok_or_else(|| fdo::Error::InvalidArgs(format!("invalid service {service:?}")))?;
            let owner = owner_of(conn, &bus).await?;
            let id = format!("{bus}{path}");
            if self.insert(
                false,
                Registration {
                    id: id.clone(),
                    owner,
                },
            ) {
                tracing::debug!(%id, "tray item registered");
                Self::status_notifier_item_registered(&emitter, &id).await?;
                self.registered_status_notifier_items_changed(&emitter)
                    .await?;
            }
            Ok(())
        }

        /// Registers a tray host (`service`: its bus name).
        pub(super) async fn register_status_notifier_host(
            &self,
            service: String,
            #[zbus(header)] hdr: Header<'_>,
            #[zbus(connection)] conn: &Connection,
            #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
        ) -> fdo::Result<()> {
            let name = if BusName::try_from(service.as_str()).is_ok() {
                service
            } else {
                hdr.sender().map(ToString::to_string).unwrap_or_default()
            };
            let owner = owner_of(conn, &name).await?;
            let was_registered = self.is_status_notifier_host_registered();
            if self.insert(true, Registration { id: name, owner }) && !was_registered {
                Self::status_notifier_host_registered(&emitter).await?;
                self.is_status_notifier_host_registered_changed(&emitter)
                    .await?;
            }
            Ok(())
        }

        /// Ids (`<bus><path>`) of every registered item, in registration order.
        #[zbus(property)]
        pub(super) fn registered_status_notifier_items(&self) -> Vec<String> {
            self.registry
                .lock()
                .map(|r| r.items.iter().map(|i| i.id.clone()).collect())
                .unwrap_or_default()
        }

        /// Whether at least one host is registered.
        #[zbus(property)]
        pub(super) fn is_status_notifier_host_registered(&self) -> bool {
            self.registry.lock().is_ok_and(|r| !r.hosts.is_empty())
        }

        /// Protocol version (0).
        #[zbus(property)]
        #[allow(clippy::unused_self)] // `#[interface]` properties are `&self` methods.
        pub(super) const fn protocol_version(&self) -> i32 {
            0
        }

        /// Emitted with the id of a newly registered item.
        #[zbus(signal)]
        pub(super) async fn status_notifier_item_registered(
            emitter: &SignalEmitter<'_>,
            service: &str,
        ) -> zbus::Result<()>;

        /// Emitted with the id of an item that went away.
        #[zbus(signal)]
        pub(super) async fn status_notifier_item_unregistered(
            emitter: &SignalEmitter<'_>,
            service: &str,
        ) -> zbus::Result<()>;

        /// Emitted when the first host registers.
        #[zbus(signal)]
        pub(super) async fn status_notifier_host_registered(
            emitter: &SignalEmitter<'_>,
        ) -> zbus::Result<()>;

        /// Emitted when the last host goes away.
        #[zbus(signal)]
        pub(super) async fn status_notifier_host_unregistered(
            emitter: &SignalEmitter<'_>,
        ) -> zbus::Result<()>;
    }
}

/// Outcome of [`serve_watcher`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WatcherRole {
    /// This connection now owns [`WATCHER_NAME`] and serves the watcher.
    Owner,
    /// Another process already provides the watcher; nothing was served.
    External,
}

/// Serves the watcher on `conn` if nobody owns [`WATCHER_NAME`] yet.
///
/// The object is exported first and the name requested with `DoNotQueue` (never replacing a
/// running watcher, e.g. Plasma's `kded` or waybar's); if the name is taken the object is
/// removed again and [`WatcherRole::External`] is returned. As owner, a background task
/// prunes items and hosts whose bus name loses its owner.
///
/// # Errors
/// Returns the D-Bus error if exporting the object or the `RequestName` call fails.
pub async fn serve_watcher(conn: &Connection) -> zbus::Result<WatcherRole> {
    let watcher = Watcher::default();
    let pruner = watcher.clone();
    conn.object_server().at(WATCHER_PATH, watcher).await?;
    // Subscribed before the name is ours, so no owner can vanish unnoticed in between.
    let proxy = fdo::DBusProxy::new(conn).await?;
    let mut changes = proxy.receive_name_owner_changed().await?;
    let reply = conn
        .request_name_with_flags(WATCHER_NAME, zbus::fdo::RequestNameFlags::DoNotQueue.into())
        .await;
    match reply {
        Ok(
            zbus::fdo::RequestNameReply::PrimaryOwner | zbus::fdo::RequestNameReply::AlreadyOwner,
        ) => {}
        Ok(_) | Err(zbus::Error::NameTaken) => {
            let _ = conn
                .object_server()
                .remove::<Watcher, _>(WATCHER_PATH)
                .await;
            return Ok(WatcherRole::External);
        }
        Err(e) => {
            let _ = conn
                .object_server()
                .remove::<Watcher, _>(WATCHER_PATH)
                .await;
            return Err(e);
        }
    }
    let conn = conn.clone();
    tokio::spawn(async move {
        while let Some(signal) = changes.next().await {
            let Ok(args) = signal.args() else {
                continue;
            };
            if args.new_owner().is_some() {
                continue;
            }
            let (gone, host_gone) = pruner.prune(args.name().as_str());
            if gone.is_empty() && !host_gone {
                continue;
            }
            if let Err(e) = announce_pruned(&conn, &pruner, &gone, host_gone).await {
                tracing::debug!(error = %e, "failed announcing removed tray items");
            }
        }
    });
    Ok(WatcherRole::Owner)
}

/// Emits the signals and property changes for items/hosts removed by a vanished owner.
async fn announce_pruned(
    conn: &Connection,
    watcher: &Watcher,
    gone: &[String],
    host_gone: bool,
) -> zbus::Result<()> {
    let emitter = SignalEmitter::new(conn, WATCHER_PATH)?;
    for id in gone {
        tracing::debug!(%id, "tray item vanished");
        Watcher::status_notifier_item_unregistered(&emitter, id).await?;
    }
    if !gone.is_empty() {
        watcher
            .registered_status_notifier_items_changed(&emitter)
            .await?;
    }
    if host_gone && !watcher.is_status_notifier_host_registered() {
        Watcher::status_notifier_host_unregistered(&emitter).await?;
        watcher
            .is_status_notifier_host_registered_changed(&emitter)
            .await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn service_forms_resolve_to_bus_and_path() {
        assert_eq!(
            resolve_item_service("org.kde.StatusNotifierItem-12-1", ":1.5"),
            Some((
                "org.kde.StatusNotifierItem-12-1".to_owned(),
                "/StatusNotifierItem".to_owned()
            ))
        );
        assert_eq!(
            resolve_item_service("/org/ayatana/NotificationItem/nm", ":1.7"),
            Some((
                ":1.7".to_owned(),
                "/org/ayatana/NotificationItem/nm".to_owned()
            ))
        );
        assert_eq!(
            resolve_item_service(":1.9/org/chromium/Item", ":1.7"),
            Some((":1.9".to_owned(), "/org/chromium/Item".to_owned())),
            "Electron's joined form"
        );
        assert_eq!(resolve_item_service("bad name/ok", ":1.7"), None);
        assert_eq!(resolve_item_service("", ":1.7"), None);
        assert_eq!(resolve_item_service("not a name!", ":1.7"), None);
        assert_eq!(resolve_item_service("/bad//path", ":1.7"), None);
        assert_eq!(resolve_item_service("/ok", "not a sender"), None);
    }

    #[test]
    fn item_ids_split_back() {
        assert_eq!(
            split_item_id(":1.7/org/ayatana/NotificationItem/nm"),
            Some((
                ":1.7".to_owned(),
                "/org/ayatana/NotificationItem/nm".to_owned()
            ))
        );
        assert_eq!(
            split_item_id("org.kde.StatusNotifierItem-1-1/StatusNotifierItem"),
            Some((
                "org.kde.StatusNotifierItem-1-1".to_owned(),
                "/StatusNotifierItem".to_owned()
            ))
        );
        assert_eq!(split_item_id("org.kde.NoPath"), None);
        assert_eq!(split_item_id("/only/path"), None);
        assert_eq!(split_item_id(""), None);
    }

    #[test]
    fn prune_removes_only_that_owner() {
        let w = Watcher::default();
        assert!(w.insert(
            false,
            Registration {
                id: "a/x".into(),
                owner: ":1.1".into()
            }
        ));
        assert!(
            !w.insert(
                false,
                Registration {
                    id: "a/x".into(),
                    owner: ":1.1".into()
                }
            ),
            "dup"
        );
        assert!(w.insert(
            false,
            Registration {
                id: "b/x".into(),
                owner: ":1.2".into()
            }
        ));
        assert!(w.insert(
            true,
            Registration {
                id: "h".into(),
                owner: ":1.2".into()
            }
        ));
        assert_eq!(w.prune(":1.9"), (vec![], false));
        assert_eq!(w.prune(":1.2"), (vec!["b/x".to_owned()], true));
        assert_eq!(w.registered_status_notifier_items(), vec!["a/x".to_owned()]);
        assert!(!w.is_status_notifier_host_registered());
    }
}
