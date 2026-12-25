//! `org.freedesktop.Notifications` on the session bus: the D-Bus side of
//! [`super::center::Center`].
//!
//! Nothing here blocks on a client, and nothing from a client is executed: content is cleaned
//! ([`super::clean`]) and bounded, icon files are only decoded as PNG, and actions are strings
//! handed back to the bus when the user clicks.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::StreamExt as _;
use tokio::sync::mpsc::UnboundedReceiver;
use zbus::fdo::{RequestNameFlags, RequestNameReply};
use zbus::object_server::SignalEmitter;
use zbus::{Connection, fdo, interface};

use super::center::{Action, Center, Content, Event, Expiry, Urgency};
use super::clean::{clean_body, clean_line};
use super::hints::Hints;
use super::rate::RateLimiter;
use super::{Clock, ServerInfo, Shared};
use trellis_draw::icon::{IconImage, IconLookup, IconSearch, load_png, scale_to_fit};

/// The well-known name and interface.
pub const BUS_NAME: &str = "org.freedesktop.Notifications";
/// The object path.
pub const OBJECT_PATH: &str = "/org/freedesktop/Notifications";

/// Longest application name, in characters.
pub const MAX_APP_NAME: usize = 60;
/// Longest summary, in characters.
pub const MAX_SUMMARY: usize = 200;
/// Longest body, in characters.
pub const MAX_BODY: usize = 1000;
/// Most actions kept (the default action included).
pub const MAX_ACTIONS: usize = 5;
/// Longest action label, in characters.
pub const MAX_ACTION_LABEL: usize = 40;
/// Longest action key, in bytes. Longer ones are dropped, not cut: a cut key is a wrong key.
pub const MAX_ACTION_KEY: usize = 256;
/// Icons are stored at this size (sharp on a scale-2 screen).
pub const STORED_ICON_PX: u32 = 96;

/// How often a taken bus name is tried again.
const NAME_RETRY: Duration = Duration::from_secs(5);

/// What the server can do. No `body-markup` or `body-hyperlinks` (text is shown plain), no
/// `sound`, and no `persistence` (popups expire; the history cannot run actions).
pub const CAPABILITIES: &[&str] = &["actions", "body", "icon-static"];

/// The served object.
struct Server {
    info: ServerInfo,
    center: Shared,
    clock: Clock,
    limiter: Mutex<RateLimiter>,
    icons: Mutex<IconSearch>,
    /// Wakes the session loop to re-arm its timer. Weak, so the loop ends with the last
    /// [`super::NotifyHandle`].
    kick: tokio::sync::mpsc::WeakUnboundedSender<()>,
}

/// The `actions` argument (`key, label, key, label, …`) as bounded buttons. The default action
/// always survives the limit; duplicate, empty and oversized keys are dropped.
fn parse_actions(raw: &[&str]) -> Vec<Action> {
    let mut out: Vec<Action> = Vec::new();
    // The pairs examined are bounded too.
    for pair in raw.as_chunks::<2>().0.iter().take(64) {
        let [key, label] = *pair;
        if key.is_empty() || key.len() > MAX_ACTION_KEY || out.iter().any(|a| a.key == key) {
            continue;
        }
        let action = Action {
            key: key.to_owned(),
            label: clean_line(label, MAX_ACTION_LABEL),
        };
        if key == super::center::DEFAULT_ACTION {
            out.insert(0, action);
        } else {
            out.push(action);
        }
    }
    out.truncate(MAX_ACTIONS);
    out
}

/// The path in a `file://` URI for this machine, percent-decoded.
fn file_uri_path(uri: &str) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStringExt as _;
    let rest = uri.strip_prefix("file://")?;
    let path = rest.strip_prefix("localhost").unwrap_or(rest);
    if !path.starts_with('/') {
        return None;
    }
    let mut out = Vec::with_capacity(path.len());
    let mut bytes = path.bytes();
    while let Some(b) = bytes.next() {
        if b != b'%' {
            out.push(b);
            continue;
        }
        let hex = [bytes.next()?, bytes.next()?];
        let hex = std::str::from_utf8(&hex).ok()?;
        out.push(u8::from_str_radix(hex, 16).ok()?);
    }
    Some(PathBuf::from(std::ffi::OsString::from_vec(out)))
}

/// Loads the icon `name`: a `file://` URI, an absolute path, or a theme icon name.
fn named_icon(name: &str, icons: &mut IconSearch) -> Option<IconImage> {
    if name.is_empty() {
        return None;
    }
    if name.contains("://") {
        return load_png(&file_uri_path(name)?);
    }
    match icons.lookup(name, None, STORED_ICON_PX) {
        IconLookup::Png(path) => load_png(&path),
        IconLookup::SvgOnly | IconLookup::Missing => None,
    }
}

/// The picture to show, in the specification's order: `image-data`, `image-path`, `app_icon`,
/// `icon_data`; then the sender's desktop id as an icon name.
fn pick_icon(hints: &Hints<'_>, app_icon: &str, icons: &mut IconSearch) -> Option<Arc<IconImage>> {
    hints
        .image_data
        .and_then(|raw| raw.to_icon())
        .or_else(|| {
            [hints.image_path, Some(app_icon)]
                .into_iter()
                .flatten()
                .find_map(|name| named_icon(name, icons))
        })
        .or_else(|| hints.icon_data.and_then(|raw| raw.to_icon()))
        .or_else(|| named_icon(hints.desktop_entry?, icons))
        .map(|icon| Arc::new(scale_to_fit(&icon, STORED_ICON_PX)))
}

impl Server {
    fn lock(&self) -> fdo::Result<std::sync::MutexGuard<'_, Center>> {
        self.center
            .lock()
            .map_err(|_| fdo::Error::Failed("notification state is unavailable".to_owned()))
    }

    /// Gives up `id` for its owner if that is another client which has left the bus, so a new
    /// `notify-send --replace-id` can take over from the last one. A client that is still
    /// there keeps its notification.
    async fn release_if_orphaned(&self, conn: &Connection, id: u32, sender: &str) {
        let owner = self.lock().ok().and_then(|c| c.foreign_owner(id, sender));
        let Some(owner) = owner else {
            return;
        };
        let Ok(name) = zbus::names::BusName::try_from(&*owner) else {
            return;
        };
        let Ok(bus) = fdo::DBusProxy::new(conn).await else {
            return;
        };
        // Unique names are never used twice, so "gone" is final.
        if matches!(bus.name_has_owner(name).await, Ok(false))
            && let Ok(mut center) = self.lock()
        {
            center.disown(&owner);
        }
    }

    fn wake(&self) {
        if let Some(kick) = self.kick.upgrade() {
            let _ = kick.send(());
        }
    }
}

/// The D-Bus interface, in its own module because `#[interface]` generates undocumented
/// helpers.
#[allow(missing_docs)]
mod object {
    use super::{
        CAPABILITIES, Content, Expiry, Hints, MAX_APP_NAME, MAX_BODY, MAX_SUMMARY, Server,
        SignalEmitter, Urgency, clean_body, clean_line, fdo, interface, parse_actions, pick_icon,
    };
    use crate::center::CloseReason;

    #[interface(name = "org.freedesktop.Notifications")]
    impl Server {
        /// Shows a notification and returns its id.
        // Arguments are fixed by the D-Bus specification, and `#[interface]` passes them owned.
        #[allow(clippy::too_many_arguments, clippy::needless_pass_by_value)]
        async fn notify(
            &self,
            app_name: &str,
            replaces_id: u32,
            app_icon: &str,
            summary: &str,
            body: &str,
            actions: Vec<&str>,
            hints: Hints<'_>,
            expire_timeout: i32,
            #[zbus(header)] header: zbus::message::Header<'_>,
            #[zbus(connection)] conn: &zbus::Connection,
        ) -> fdo::Result<u32> {
            let now = (self.clock)();
            let sender = header
                .sender()
                .map(zbus::names::UniqueName::as_str)
                .unwrap_or_default();
            let allowed = self.limiter.lock().is_ok_and(|mut l| l.allow(sender, now));
            if !allowed {
                return Err(fdo::Error::LimitsExceeded(
                    "too many notifications; slow down".to_owned(),
                ));
            }
            self.release_if_orphaned(conn, replaces_id, sender).await;
            let icon = self
                .icons
                .lock()
                .ok()
                .and_then(|mut icons| pick_icon(&hints, app_icon, &mut icons));
            let content = Content {
                app_name: clean_line(app_name, MAX_APP_NAME),
                summary: clean_line(summary, MAX_SUMMARY),
                body: clean_body(body, MAX_BODY),
                icon,
                urgency: Urgency::from_hint(hints.urgency),
                actions: parse_actions(&actions),
                transient: hints.transient,
                resident: hints.resident,
            };
            let expiry = Expiry::from_millis(expire_timeout);
            let id = self
                .lock()?
                .notify(now, sender, content, expiry, replaces_id);
            self.wake();
            Ok(id)
        }

        /// Closes a notification of the caller's. Someone else's looks like a missing one.
        #[allow(clippy::needless_pass_by_value)]
        async fn close_notification(
            &self,
            id: u32,
            #[zbus(header)] header: zbus::message::Header<'_>,
            #[zbus(connection)] conn: &zbus::Connection,
        ) -> fdo::Result<()> {
            let sender = header
                .sender()
                .map(zbus::names::UniqueName::as_str)
                .unwrap_or_default();
            self.release_if_orphaned(conn, id, sender).await;
            let closed = {
                let mut center = self.lock()?;
                center.foreign_owner(id, sender).is_none() && center.close(id, CloseReason::Closed)
            };
            if closed {
                self.wake();
                Ok(())
            } else {
                Err(fdo::Error::Failed(format!("no open notification {id}")))
            }
        }

        /// What this server supports.
        #[allow(clippy::unused_self)] // `#[interface]` methods take `&self`.
        fn get_capabilities(&self) -> Vec<&'static str> {
            CAPABILITIES.to_vec()
        }

        /// Name, vendor, version and specification version.
        const fn get_server_information(
            &self,
        ) -> (&'static str, &'static str, &'static str, &'static str) {
            (self.info.name, self.info.vendor, self.info.version, "1.2")
        }

        /// A notification closed; `reason` is a [`CloseReason`] code.
        #[zbus(signal)]
        pub(super) async fn notification_closed(
            emitter: &SignalEmitter<'_>,
            id: u32,
            reason: u32,
        ) -> zbus::Result<()>;

        /// The user ran an action.
        #[zbus(signal)]
        pub(super) async fn action_invoked(
            emitter: &SignalEmitter<'_>,
            id: u32,
            action_key: &str,
        ) -> zbus::Result<()>;
    }
}

/// What [`run`] serves, and whom it tells.
pub(super) struct Served<'a> {
    pub(super) info: ServerInfo,
    pub(super) center: Shared,
    pub(super) clock: Clock,
    pub(super) icons: IconSearch,
    /// Whether we have the bus name.
    pub(super) serving: &'a std::sync::atomic::AtomicBool,
    /// Called after the center or `serving` changed.
    pub(super) on_change: &'a (dyn Fn() + Send + Sync),
}

/// Serves notifications on `conn` until every [`super::NotifyHandle`] is gone (`Ok`).
///
/// The name is only ever taken while free, and never given up to a replacement; while another
/// daemon has it this keeps waiting for it. `serving` tells the bar whether we have it.
///
/// # Errors
/// Returns the D-Bus error that broke the connection (the caller reconnects).
pub(super) async fn run(
    conn: Connection,
    job: Served<'_>,
    kick: tokio::sync::mpsc::WeakUnboundedSender<()>,
    kicks: &mut UnboundedReceiver<()>,
) -> zbus::Result<()> {
    use std::sync::atomic::Ordering;
    let Served {
        info,
        center,
        clock,
        icons,
        serving,
        on_change,
    } = job;
    let server = Server {
        info,
        center: Arc::clone(&center),
        clock: Arc::clone(&clock),
        limiter: Mutex::default(),
        icons: Mutex::new(icons),
        kick,
    };
    conn.object_server().at(OBJECT_PATH, server).await?;
    if !claim_name(&conn, kicks).await? {
        return Ok(());
    }
    // Ends when the connection does.
    let mut messages = zbus::MessageStream::from(&conn);
    let emitter = SignalEmitter::new(&conn, OBJECT_PATH)?;
    serving.store(true, Ordering::Release);
    tracing::info!("serving {BUS_NAME}");
    on_change();
    let mut told = None;
    loop {
        let (events, deadline, generation) = center.lock().map_or_else(
            |_| (Vec::new(), None, None),
            |mut c| {
                c.tick(clock());
                (c.take_events(), c.next_deadline(), Some(c.generation()))
            },
        );
        if told != generation {
            told = generation;
            on_change();
        }
        for event in events {
            match event {
                Event::Closed { id, reason } => {
                    Server::notification_closed(&emitter, id, reason as u32).await?;
                }
                Event::Action { id, key } => Server::action_invoked(&emitter, id, &key).await?,
            }
        }
        let sleep = tokio::time::sleep(deadline.unwrap_or(Duration::from_secs(3600)));
        tokio::pin!(sleep);
        loop {
            tokio::select! {
                kicked = kicks.recv() => match kicked {
                    Some(()) => break,
                    None => return Ok(()),
                },
                () = &mut sleep => break,
                message = messages.next() => if !matches!(message, Some(Ok(_))) {
                    return Err(zbus::Error::Failure("the bus connection closed".to_owned()));
                },
            }
        }
    }
}

/// Waits until [`BUS_NAME`] is ours; `false` if the shell stopped wanting it.
async fn claim_name(conn: &Connection, kicks: &mut UnboundedReceiver<()>) -> zbus::Result<bool> {
    let mut reported = false;
    loop {
        match conn
            .request_name_with_flags(BUS_NAME, RequestNameFlags::DoNotQueue.into())
            .await
        {
            Ok(RequestNameReply::PrimaryOwner | RequestNameReply::AlreadyOwner) => return Ok(true),
            Ok(_) | Err(zbus::Error::NameTaken) => {}
            Err(e) => return Err(e),
        }
        if !reported {
            tracing::info!("another daemon provides {BUS_NAME}; waiting for it to go away");
            reported = true;
        }
        let retry = tokio::time::sleep(NAME_RETRY);
        tokio::pin!(retry);
        loop {
            tokio::select! {
                () = &mut retry => break,
                kicked = kicks.recv() => if kicked.is_none() {
                    return Ok(false);
                },
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn actions_are_paired_deduplicated_and_bounded() {
        let long = "k".repeat(MAX_ACTION_KEY + 1);
        let label = "L".repeat(500);
        let raw = [
            "a",
            "One",
            "",
            "empty",
            "a",
            "again",
            &long,
            "long key",
            "b",
            &label,
            "c",
            "3",
            "d",
            "4",
            "e",
            "5",
            "default",
            "<b>Open</b>",
            "dangling",
        ];
        let got = parse_actions(&raw);
        assert_eq!(
            got.iter().map(|a| a.key.as_str()).collect::<Vec<_>>(),
            vec!["default", "a", "b", "c", "d"]
        );
        assert_eq!(got.get(1).map(|a| a.label.as_str()), Some("One"));
        let cut = got.get(2).map(|a| a.label.chars().count());
        assert_eq!(cut, Some(MAX_ACTION_LABEL));
        assert_eq!(parse_actions(&["only-a-key"]), vec![]);
    }

    #[test]
    fn file_uris_are_decoded_and_others_refused() {
        let path = |p: &str| Some(PathBuf::from(p));
        assert_eq!(file_uri_path("file:///tmp/a%20b.png"), path("/tmp/a b.png"));
        assert_eq!(file_uri_path("file://localhost/x.png"), path("/x.png"));
        for bad in [
            "file://host/x.png",
            "http://example.org/x.png",
            "file:///x%2",
            "file:///x%zz",
            "file://relative",
        ] {
            assert_eq!(file_uri_path(bad), None, "{bad}");
        }
    }
}
