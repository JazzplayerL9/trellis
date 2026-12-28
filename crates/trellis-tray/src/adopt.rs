//! Items the watcher does not know about.
//!
//! A program tells the watcher about its item once, and again when a new watcher appears. Qt
//! programs notice a new one only if the name was free in between. KDE's helper `kded6`, which
//! starts together with Dolphin and other KDE programs, waits in the queue for the name
//! instead: when the bar restarts, the name goes straight from Trellis to `kded6`, and
//! running Qt programs such as `KeePassXC` stay out of the tray until they are restarted. Others,
//! such as Proton VPN, never register again at all.
//!
//! So whenever it starts, the host looks for such items and registers them itself. Only the place the specification gives them ([`DEFAULT_ITEM_PATH`]) is looked
//! at. `libappindicator`, which uses others, does notice a direct change of the owner.
//!
//! # Research (Rule #5; see `ATTRIBUTION.md`), read 2026-12-27
//! Seen on a live session, with `kded6` of KDE Plasma as the watcher: it accepts a registration
//! for another connection by its bus name. **`StatusNotifierItem`** (freedesktop draft): items
//! have to register again when a watcher appears.

use std::collections::HashSet;
use std::time::Duration;

use tokio::task::JoinSet;
use zbus::{Connection, fdo};

use super::host::{ITEM_INTERFACE, bounded, registered_items};
use super::watcher::{DEFAULT_ITEM_PATH, WATCHER_NAME, WATCHER_PATH, owner_of, split_item_id};

/// How long items get to register by themselves first.
const PATIENCE: Duration = Duration::from_secs(2);

/// Registers every item that is on the bus but unknown to the watcher.
///
/// # Errors
/// Returns the D-Bus error if the bus cannot say who is connected.
pub async fn register_forgotten_items(conn: &Connection) -> zbus::Result<()> {
    tokio::time::sleep(PATIENCE).await;
    let names = fdo::DBusProxy::new(conn).await?.list_names().await?;
    let mut asked = JoinSet::new();
    for name in names.iter().map(|name| name.as_str()) {
        if name.starts_with(':') {
            let (conn, name) = (conn.clone(), name.to_owned());
            asked.spawn(async move { has_item(&conn, &name).await.then_some(name) });
        }
    }
    let found: Vec<String> = asked.join_all().await.into_iter().flatten().collect();
    if found.is_empty() {
        return Ok(());
    }
    // Asked for last, so that an item registering itself meanwhile is not registered twice.
    let mut known = HashSet::new();
    for id in registered_items(conn).await.unwrap_or_default() {
        if let Some((bus, _)) = split_item_id(&id) {
            known.extend(owner_of(conn, &bus).await);
        }
    }
    for name in found.iter().filter(|name| !known.contains(*name)) {
        tracing::info!(%name, "registering a tray item its watcher does not know");
        let service = (name.as_str(),);
        let call = conn.call_method(
            Some(WATCHER_NAME),
            WATCHER_PATH,
            Some(WATCHER_NAME),
            "RegisterStatusNotifierItem",
            &service,
        );
        if let Err(err) = bounded(call).await {
            tracing::debug!(%name, error = %err, "the watcher refused it");
        }
    }
    Ok(())
}

/// Whether the connection `name` has an item at the usual place.
async fn has_item(conn: &Connection, name: &str) -> bool {
    let call = conn.call_method(
        Some(name),
        DEFAULT_ITEM_PATH,
        Some("org.freedesktop.DBus.Properties"),
        "Get",
        &(ITEM_INTERFACE, "Id"),
    );
    bounded(call).await.is_ok()
}
