//! `org.freedesktop.ScreenSaver` on the session bus: the second way a program asks to keep the
//! screen on, beside `zwp_idle_inhibit_manager_v1` ([`crate::stay_awake`] combines both).
//!
//! `Inhibit(application, reason)` gives the caller a number, a "cookie", and
//! `UnInhibit(cookie)` takes the request back. A program can hold several at once, and what a
//! program holds ends when it leaves the bus.
//!
//! # Why both ways
//! Chromium keeps one Wayland inhibitor for the whole browser and gives it up when *any* video
//! ends, so with two videos the screen could lock during the other one. Over D-Bus it makes one
//! request for each video. It asks both ways at once, and other programs know only one of them.
//!
//! # Rules
//! - A request says nothing about a window, so it counts on every workspace. It does not count
//!   while the session is locked, as for Wayland inhibitors.
//! - Only the connection that made a request can take it back.
//! - Requests are bounded ([`MAX_PER_CALLER`], [`MAX_TOTAL`]), and names are shortened.
//! - If another program owns the name, Trellis waits in line for it.
//! - Only `--drm` turns this on ([`crate::HeadlessWaylandServer::serve_screensaver`]).
//!   `--nested` and tests must not speak for the session they run in.
//!
//! # Research (Rule #5), read 2026-12-30
//! - **Chromium** (`services/device/wake_lock/power_save_blocker/power_save_blocker_linux.cc`,
//!   `ui/ozone/platform/wayland/host/zwp_idle_inhibit_manager.cc`, BSD-3-Clause): looks for the
//!   service anew for each request, so a running browser finds it after a reload. It sends the
//!   path of its program as the name.
//! - **niri** (`src/dbus/freedesktop_screensaver.rs`, GPL-3.0-or-later, behaviour only): both
//!   object paths, since programs disagree on which; never the cookie 0, which some take for a
//!   failure; requests end with their caller's connection. Trellis follows all three.
//! - **KDE Plasma** serves the same interface; its many other methods (`Lock`,
//!   `SimulateUserActivity`, ...) are left out until something needs them.
//!
//! No code was copied.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use futures_util::StreamExt as _;
use tokio::sync::oneshot;
use tracing::{debug, warn};
use zbus::fdo::{self, RequestNameReply};
use zbus::names::{BusName, UniqueName};
use zbus::zvariant::NoneValue as _;
use zbus::{Connection, interface, message::Header};

/// The well-known name and interface.
pub const BUS_NAME: &str = "org.freedesktop.ScreenSaver";
/// Where programs look for the object.
pub const OBJECT_PATHS: [&str; 2] = ["/org/freedesktop/ScreenSaver", "/ScreenSaver"];
/// Most requests one connection can hold.
pub const MAX_PER_CALLER: usize = 64;
/// Most requests held at once.
pub const MAX_TOTAL: usize = 512;

/// The wait before a lost or missing bus is tried again.
const RETRY: Duration = Duration::from_secs(10);
/// Longest name kept, in characters.
const MAX_NAME_CHARS: usize = 60;

/// One request to keep the screen on.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Request {
    /// The caller's unique bus name.
    caller: String,
    /// The program, by its own account.
    app: String,
}

/// Every request held, by cookie.
#[derive(Debug, Default)]
struct Requests {
    held: BTreeMap<u32, Request>,
    last: u32,
}

impl Requests {
    /// Adds a request; `None` if there are too many.
    fn add(&mut self, caller: &str, app: &str) -> Option<u32> {
        let own = self.held.values().filter(|r| r.caller == caller).count();
        if own >= MAX_PER_CALLER || self.held.len() >= MAX_TOTAL {
            return None;
        }
        // Ends: fewer cookies are held than there are numbers.
        loop {
            self.last = self.last.wrapping_add(1);
            if self.last != 0 && !self.held.contains_key(&self.last) {
                break;
            }
        }
        let request = Request {
            caller: caller.to_owned(),
            app: program_name(app),
        };
        self.held.insert(self.last, request);
        Some(self.last)
    }

    /// Takes a request back; `false` if `caller` holds no such cookie.
    fn remove(&mut self, caller: &str, cookie: u32) -> bool {
        let own = self.held.get(&cookie).is_some_and(|r| r.caller == caller);
        if own {
            self.held.remove(&cookie);
        }
        own
    }

    /// Ends everything `caller` holds.
    fn forget(&mut self, caller: &str) {
        self.held.retain(|_, r| r.caller != caller);
    }
}

/// What to call the program that names itself `app`: the last part of a path.
fn program_name(app: &str) -> String {
    let name = app.trim().trim_end_matches('/');
    let name = name.rsplit('/').next().unwrap_or_default();
    name.chars().take(MAX_NAME_CHARS).collect()
}

type Shared = Arc<Mutex<Requests>>;

/// The requests, also after a panic elsewhere: they are never half-changed.
fn lock(shared: &Shared) -> MutexGuard<'_, Requests> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The running service. Dropping it gives the bus name up.
#[derive(Debug)]
pub struct ScreenSaverBus {
    requests: Shared,
    /// Dropped with this, which ends the thread.
    _stop: oneshot::Sender<()>,
}

impl ScreenSaverBus {
    /// Serves on the bus at `address`, or on the session bus, from a thread of its own.
    ///
    /// # Errors
    /// If the thread cannot be started.
    pub fn start(address: Option<String>) -> std::io::Result<Self> {
        let requests = Shared::default();
        let (stop, stopped) = oneshot::channel();
        let served = Arc::clone(&requests);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        std::thread::Builder::new()
            .name("screensaver-bus".to_owned())
            .spawn(move || {
                runtime.block_on(async {
                    tokio::select! {
                        () = keep_serving(address.as_deref(), &served) => {}
                        _ = stopped => {}
                    }
                });
            })?;
        Ok(Self {
            requests,
            _stop: stop,
        })
    }

    /// The programs that ask to keep the screen on, once for each request.
    #[must_use]
    pub fn apps(&self) -> Vec<String> {
        lock(&self.requests)
            .held
            .values()
            .map(|r| r.app.clone())
            .collect()
    }
}

/// Serves for ever, over lost connections.
async fn keep_serving(address: Option<&str>, requests: &Shared) {
    let mut told = false;
    loop {
        let ended = serve(address, requests).await;
        // Nobody can take them back any more.
        lock(requests).held.clear();
        if !told {
            warn!(error = ?ended.err(), "org.freedesktop.ScreenSaver is not served; trying again");
            told = true;
        }
        tokio::time::sleep(RETRY).await;
    }
}

/// Serves until the connection ends.
async fn serve(address: Option<&str>, requests: &Shared) -> zbus::Result<()> {
    let builder = match address {
        Some(address) => zbus::connection::Builder::address(address)?,
        None => zbus::connection::Builder::session()?,
    };
    let conn = builder.build().await?;
    let bus = fdo::DBusProxy::new(&conn).await?;
    // Listening comes before serving, so that no caller can leave unnoticed.
    let mut gone = bus
        .receive_name_owner_changed_with_args(&[(2, UniqueName::null_value())])
        .await?;
    for path in OBJECT_PATHS {
        let object = ScreenSaver {
            requests: Arc::clone(requests),
        };
        conn.object_server().at(path, object).await?;
    }
    // No flags: wait in line if the name is taken.
    #[allow(
        clippy::default_trait_access,
        reason = "the type is of a crate zbus does not pass on"
    )]
    let reply = conn
        .request_name_with_flags(BUS_NAME, Default::default())
        .await?;
    if reply == RequestNameReply::InQueue {
        debug!("another program serves org.freedesktop.ScreenSaver; waiting for it to end");
    }
    while let Some(signal) = gone.next().await {
        if let Ok(args) = signal.args() {
            lock(requests).forget(args.name());
        }
    }
    Ok(())
}

/// The served object.
struct ScreenSaver {
    requests: Shared,
}

/// The D-Bus interface, in its own module because `#[interface]` generates undocumented
/// helpers.
#[allow(missing_docs)]
mod object {
    use super::{BusName, Connection, Header, ScreenSaver, debug, fdo, interface, lock};

    /// The unique name of whoever sent `header`.
    fn caller<'a>(header: &'a Header<'_>) -> fdo::Result<&'a str> {
        header
            .sender()
            .map(zbus::names::UniqueName::as_str)
            .ok_or_else(|| fdo::Error::Failed("no sender".to_owned()))
    }

    #[interface(name = "org.freedesktop.ScreenSaver")]
    impl ScreenSaver {
        /// Keeps the screen on until `UnInhibit` with the returned cookie.
        async fn inhibit(
            &self,
            #[zbus(header)] header: Header<'_>,
            #[zbus(connection)] conn: &Connection,
            application_name: &str,
            reason_for_inhibit: &str,
        ) -> fdo::Result<u32> {
            let caller = caller(&header)?;
            let cookie = lock(&self.requests)
                .add(caller, application_name)
                .ok_or_else(|| fdo::Error::LimitsExceeded("too many requests".to_owned()))?;
            debug!(
                application_name,
                reason_for_inhibit, cookie, "asked to keep the screen on"
            );
            // The caller may have left between asking and being heard.
            let name = BusName::try_from(caller).map_err(zbus::Error::from)?;
            let bus = fdo::DBusProxy::new(conn).await?;
            if matches!(bus.name_has_owner(name).await, Ok(false)) {
                lock(&self.requests).forget(caller);
            }
            Ok(cookie)
        }

        /// Ends the request with this cookie.
        #[zbus(name = "UnInhibit")]
        #[allow(
            clippy::needless_pass_by_value,
            reason = "`#[interface]` passes it owned"
        )]
        fn un_inhibit(&self, #[zbus(header)] header: Header<'_>, cookie: u32) -> fdo::Result<()> {
            if lock(&self.requests).remove(caller(&header)?, cookie) {
                Ok(())
            } else {
                Err(fdo::Error::InvalidArgs("no such cookie".to_owned()))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_request_ends_alone_and_only_by_its_caller() {
        let mut requests = Requests::default();
        let one = requests.add(":1.5", "/opt/browser/browser");
        let two = requests.add(":1.5", "/opt/browser/browser");
        assert_eq!((one, two), (Some(1), Some(2)));
        assert!(!requests.remove(":1.6", 1), "somebody else's");
        assert!(requests.remove(":1.5", 1));
        assert!(!requests.remove(":1.5", 1), "taken back twice");
        assert_eq!(requests.held.len(), 1, "the other video still plays");
        assert!(requests.add(":1.6", "player").is_some());
        requests.forget(":1.5");
        let left: Vec<_> = requests.held.values().map(|r| r.app.as_str()).collect();
        assert_eq!(left, ["player"]);
    }

    #[test]
    fn cookies_are_never_zero_and_never_given_twice() {
        let mut requests = Requests {
            last: u32::MAX - 1,
            ..Requests::default()
        };
        assert_eq!(requests.add(":1.1", "a"), Some(u32::MAX));
        assert_eq!(requests.add(":1.1", "a"), Some(1));
        requests.last = u32::MAX - 1;
        assert_eq!(requests.add(":1.1", "a"), Some(2));
    }

    #[test]
    fn requests_are_bounded() {
        let mut requests = Requests::default();
        for _ in 0..MAX_PER_CALLER {
            assert!(requests.add(":1.1", "a").is_some());
        }
        assert_eq!(requests.add(":1.1", "a"), None);
        for i in 0..MAX_TOTAL {
            let _ = requests.add(&format!(":2.{i}"), "a");
        }
        assert_eq!(requests.held.len(), MAX_TOTAL);
        assert_eq!(requests.add(":3.1", "a"), None);
    }

    #[test]
    fn a_program_is_called_by_its_file_name() {
        assert_eq!(program_name("/opt/a browser/browser"), "browser");
        assert_eq!(program_name("My Player"), "My Player");
        assert_eq!(program_name("/"), "");
        assert_eq!(program_name(&"x".repeat(500)).len(), MAX_NAME_CHARS);
    }
}
