//! Calls to `systemd-logind` (`org.freedesktop.login1`): inhibitor locks, sleep, restart and
//! power-off, and the session's locked hint.
//!
//! Every call blocks its caller for up to `CALL_TIMEOUT`, so the compositor makes them on
//! worker threads only. The bus is a value ([`LogindBus`]): the real session passes the system
//! bus, tests a private one with a stand-in logind, and backends that must not touch the host
//! have none.
//!
//! # Asking, not forcing
//! [`LogindBus::power`] never asks polkit for a password and never overrides an inhibitor. If
//! another program holds a `block` lock, logind refuses; [`refusal`] finds out who, first, so
//! that the user reads a name and not an error code.
//!
//! # Research (Rule #5)
//! - **`org.freedesktop.login1(5)`**: `Reboot`/`PowerOff` have `...WithFlags(t)` forms whose
//!   flags of 0 mean "not interactive"; `ListInhibitors` returns `a(ssssuu)` (what, who, why,
//!   mode, uid, pid); `Sleep(t)` (since systemd 256) picks the first supported of
//!   suspend-then-hibernate, hybrid sleep, suspend and hibernate, by `SleepOperation=`.
//! - **systemd** `logind-dbus.c`, `logind-inhibit.c` (LGPL-2.1-or-later, behaviour only): a
//!   `block` lock also stops the user who took it, while a `block-weak` one does not; `delay`
//!   locks only postpone, so they are no reason to refuse.
//!
//! No code was copied.

use std::os::fd::OwnedFd;
use std::os::unix::fs::MetadataExt as _;
use std::time::Duration;

use trellis_proto::config::CriticalAction;
use trellis_proto::power_menu::PowerAction;

use crate::stay_awake::{InhibitGuard, LOGIND_INHIBIT_WHO, LOGIND_INHIBIT_WHY};

/// How long one request may take before it counts as failed.
const CALL_TIMEOUT: Duration = Duration::from_secs(10);

const SERVICE: &str = "org.freedesktop.login1";
const PATH: &str = "/org/freedesktop/login1";
const MANAGER: &str = "org.freedesktop.login1.Manager";
/// The session the caller belongs to.
const OWN_SESSION: &str = "/org/freedesktop/login1/session/auto";
const SESSION: &str = "org.freedesktop.login1.Session";

/// How often, and how long apart, [`LogindBus::wait_for_own_block`] looks.
const OWN_BLOCK_CHECKS: u32 = 20;
const OWN_BLOCK_WAIT: Duration = Duration::from_millis(100);

/// Longest text of another program shown in a message.
const MAX_REASON_CHARS: usize = 120;

/// Which D-Bus has the logind to talk to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogindBus {
    /// `None`: the system bus.
    address: Option<String>,
}

/// One entry of logind's `ListInhibitors`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Inhibitor {
    /// What it stops, separated by colons (`sleep:idle`).
    pub what: String,
    /// The program's name for itself.
    pub who: String,
    /// Its reason.
    pub why: String,
    /// `block`, `block-weak` or `delay`.
    pub mode: String,
    /// The user who took it.
    pub uid: u32,
}

/// A failed call.
#[derive(Debug, Clone, PartialEq, Eq)]
struct CallError {
    /// The D-Bus error name, if the service answered with one.
    name: Option<String>,
    text: String,
}

impl CallError {
    fn other(text: impl Into<String>) -> Self {
        Self {
            name: None,
            text: text.into(),
        }
    }

    /// logind is too old to know the method.
    fn is_unknown_method(&self) -> bool {
        self.name.as_deref() == Some("org.freedesktop.DBus.Error.UnknownMethod")
    }

    /// The error in words for the user.
    fn readable(&self) -> String {
        let name = self.name.as_deref().unwrap_or_default();
        match name.rsplit('.').next().unwrap_or_default() {
            "OperationInProgress" => "Another sleep, restart or shutdown is under way".to_owned(),
            "SleepVerbNotSupported" => "This machine cannot sleep".to_owned(),
            "BlockedByInhibitorLock" => "Another program is blocking this".to_owned(),
            "InteractiveAuthorizationRequired" | "AccessDenied" => {
                "The system does not allow this without a password".to_owned()
            }
            _ => printable(&self.text),
        }
    }
}

impl From<zbus::Error> for CallError {
    fn from(err: zbus::Error) -> Self {
        match err {
            zbus::Error::MethodError(name, text, _) => Self {
                text: text.unwrap_or_else(|| name.to_string()),
                name: Some(name.to_string()),
            },
            other => Self::other(other.to_string()),
        }
    }
}

/// `text` without control characters, and short.
fn printable(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_control())
        .take(MAX_REASON_CHARS)
        .collect()
}

impl LogindBus {
    /// The real logind.
    #[must_use]
    pub const fn system() -> Self {
        Self { address: None }
    }

    /// The logind on the bus at `address` (tests).
    #[must_use]
    pub fn at(address: impl Into<String>) -> Self {
        Self {
            address: Some(address.into()),
        }
    }

    async fn connect(&self) -> Result<zbus::Connection, CallError> {
        let connected = match &self.address {
            None => zbus::Connection::system().await,
            Some(address) => match zbus::connection::Builder::address(address.as_str()) {
                Ok(builder) => builder.build().await,
                Err(err) => Err(err),
            },
        };
        connected.map_err(|err| CallError::other(format!("system bus: {err}")))
    }

    /// Calls `method` of the manager and reads its reply.
    fn call<B, R>(&self, method: &str, body: &B) -> Result<R, CallError>
    where
        B: serde::Serialize + zbus::zvariant::DynamicType + Sync,
        R: serde::de::DeserializeOwned + zbus::zvariant::Type,
    {
        self.call_on(PATH, MANAGER, method, body)
    }

    /// Calls `method` of an object and reads its reply, on a runtime of its own.
    fn call_on<B, R>(
        &self,
        path: &str,
        interface: &str,
        method: &str,
        body: &B,
    ) -> Result<R, CallError>
    where
        B: serde::Serialize + zbus::zvariant::DynamicType + Sync,
        R: serde::de::DeserializeOwned + zbus::zvariant::Type,
    {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|err| CallError::other(format!("tokio runtime: {err}")))?;
        runtime.block_on(async {
            let request = async {
                let bus = self.connect().await?;
                let reply = bus
                    .call_method(Some(SERVICE), path, Some(interface), method, body)
                    .await?;
                reply
                    .body()
                    .deserialize::<R>()
                    .map_err(|err| CallError::other(format!("unexpected {method} reply: {err}")))
            };
            tokio::time::timeout(CALL_TIMEOUT, request)
                .await
                .map_err(|_| CallError::other("logind did not answer within 10 s"))?
        })
    }

    /// Takes a `block` lock on `what` and returns its descriptor as the guard.
    ///
    /// # Errors
    /// Returns logind's (or D-Bus's) error text, for example when polkit refuses the lock.
    pub fn inhibit(&self, what: &str, why: &str) -> Result<InhibitGuard, String> {
        let fd: zbus::zvariant::OwnedFd = self
            .call("Inhibit", &(what, LOGIND_INHIBIT_WHO, why, "block"))
            .map_err(|err| err.text)?;
        Ok(Box::new(OwnedFd::from(fd)))
    }

    /// Says whether the caller's session is locked ([`crate::locked_hint`]).
    ///
    /// # Errors
    /// Returns logind's (or D-Bus's) error text, for example when the caller has no session.
    pub fn set_locked_hint(&self, locked: bool) -> Result<(), String> {
        self.call_on(OWN_SESSION, SESSION, "SetLockedHint", &locked)
            .map_err(|err| err.text)
    }

    /// The locks held right now.
    ///
    /// # Errors
    /// Returns the error in words.
    pub fn inhibitors(&self) -> Result<Vec<Inhibitor>, String> {
        let list: Vec<(String, String, String, String, u32, u32)> = self
            .call("ListInhibitors", &())
            .map_err(|err| err.readable())?;
        Ok(list
            .into_iter()
            .map(|(what, who, why, mode, uid, _)| Inhibitor {
                what,
                who,
                why,
                mode,
                uid,
            })
            .collect())
    }

    /// Why logind would refuse `action` now, if a program holds it off. A failure to ask is no
    /// answer: logind itself decides when the action is requested.
    #[must_use]
    pub fn refusal(&self, action: PowerAction) -> Option<String> {
        let own_uid = std::fs::metadata("/proc/self").map_or(u32::MAX, |meta| meta.uid());
        refusal(action, &self.inhibitors().ok()?, own_uid)
    }

    /// Asks logind to sleep, restart or power off.
    ///
    /// # Errors
    /// Returns why it did not, in words for the user. Lock and log out are not logind's.
    pub fn power(&self, action: PowerAction) -> Result<(), String> {
        let done = match action {
            PowerAction::Restart => self.call("RebootWithFlags", &0_u64),
            PowerAction::ShutDown => self.call("PowerOffWithFlags", &0_u64),
            PowerAction::Sleep => self.sleep(),
            PowerAction::Lock | PowerAction::LogOut => {
                Err(CallError::other("logind has no part in this"))
            }
        };
        done.map_err(|err| err.readable())
    }

    /// Whether this machine can hibernate, and the user may ask for it without a password. A
    /// block held right now ("inhibited") does not change what the machine can do.
    #[must_use]
    pub fn can_hibernate(&self) -> bool {
        self.call::<_, String>("CanHibernate", &())
            .is_ok_and(|answer| matches!(answer.as_str(), "yes" | "inhibited"))
    }

    /// Asks for what a nearly empty battery calls for ([`crate::low_battery`]).
    ///
    /// # Errors
    /// Returns why it was refused, in words for the user.
    pub fn rest(&self, action: CriticalAction) -> Result<(), String> {
        match action {
            CriticalAction::Hibernate => {
                let held = self.refusal(PowerAction::Sleep);
                held.map_or_else(
                    || {
                        self.call("HibernateWithFlags", &0_u64)
                            .map_err(|err| err.readable())
                    },
                    Err,
                )
            }
            CriticalAction::Sleep => self
                .refusal(PowerAction::Sleep)
                .map_or_else(|| self.power(PowerAction::Sleep), Err),
            CriticalAction::ShutDown => self.power(PowerAction::ShutDown),
            CriticalAction::Nothing => Ok(()),
        }
    }

    /// Waits a moment until logind has noticed that stay-awake let go of its lock.
    pub fn wait_for_own_block(&self) {
        for _ in 0..OWN_BLOCK_CHECKS {
            let held = self.inhibitors().is_ok_and(|held| {
                held.iter()
                    .any(|lock| lock.who == LOGIND_INHIBIT_WHO && lock.why == LOGIND_INHIBIT_WHY)
            });
            if !held {
                return;
            }
            std::thread::sleep(OWN_BLOCK_WAIT);
        }
    }

    /// `Sleep` as logind is configured; on an older logind what it would normally pick.
    fn sleep(&self) -> Result<(), CallError> {
        let chosen = self.call("Sleep", &0_u64);
        if !chosen.as_ref().is_err_and(CallError::is_unknown_method) {
            return chosen;
        }
        self.call("SuspendThenHibernate", &false)
            .or_else(|_| self.call("Suspend", &false))
    }
}

/// Who holds off `action`, in words for the user (see [`LogindBus::refusal`]).
#[must_use]
pub fn refusal(action: PowerAction, held: &[Inhibitor], own_uid: u32) -> Option<String> {
    let (stops, doing) = match action {
        PowerAction::Sleep => ("sleep", "sleep"),
        PowerAction::Restart => ("shutdown", "a restart"),
        PowerAction::ShutDown => ("shutdown", "shutting down"),
        PowerAction::Lock | PowerAction::LogOut => return None,
    };
    let blocker = held.iter().find(|lock| {
        let blocks = match lock.mode.as_str() {
            "block" => true,
            "block-weak" => lock.uid != own_uid,
            _ => false,
        };
        blocks && lock.what.split(':').any(|what| what == stops)
    })?;
    if blocker.who == LOGIND_INHIBIT_WHO && blocker.why == LOGIND_INHIBIT_WHY {
        return Some("Stay awake is on. Super+Ctrl+A turns it off.".to_owned());
    }
    let who = printable(&blocker.who);
    let who = if who.trim().is_empty() {
        "Another program".to_owned()
    } else {
        who
    };
    let why = printable(&blocker.why);
    Some(if why.trim().is_empty() {
        format!("{who} is blocking {doing}")
    } else {
        format!("{who} is blocking {doing}: {why}")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lock(what: &str, mode: &str, uid: u32) -> Inhibitor {
        Inhibitor {
            what: what.to_owned(),
            who: "Backup".to_owned(),
            why: "Copying\nfiles".to_owned(),
            mode: mode.to_owned(),
            uid,
        }
    }

    #[test]
    fn only_locks_that_logind_honours_are_a_reason() {
        let why = |action, held: Inhibitor| refusal(action, &[held], 1000);
        assert_eq!(
            why(PowerAction::ShutDown, lock("shutdown:sleep", "block", 1000)).as_deref(),
            Some("Backup is blocking shutting down: Copyingfiles")
        );
        assert_eq!(
            why(PowerAction::Sleep, lock("idle:sleep", "block", 0)).as_deref(),
            Some("Backup is blocking sleep: Copyingfiles")
        );
        for harmless in [
            lock("sleep", "block", 0),
            lock("shutdown", "delay", 0),
            lock("shutdown", "block-weak", 1000),
            lock("handle-power-key", "block", 1000),
        ] {
            assert_eq!(why(PowerAction::Restart, harmless.clone()), None);
            assert_eq!(why(PowerAction::Lock, harmless.clone()), None);
            assert_eq!(why(PowerAction::LogOut, harmless), None);
        }
        assert!(why(PowerAction::Restart, lock("shutdown", "block-weak", 0)).is_some());
    }

    #[test]
    fn our_own_stay_awake_lock_comes_with_the_way_out() {
        let own = Inhibitor {
            who: LOGIND_INHIBIT_WHO.to_owned(),
            why: LOGIND_INHIBIT_WHY.to_owned(),
            ..lock("sleep:idle:handle-lid-switch", "block", 1000)
        };
        let text = refusal(PowerAction::Sleep, &[own], 1000).unwrap_or_default();
        assert!(text.contains("Super+Ctrl+A"), "{text}");
    }

    #[test]
    fn errors_are_readable() {
        let named = |name: &str| CallError {
            name: Some(name.to_owned()),
            text: "raw".to_owned(),
        };
        assert_eq!(
            named("org.freedesktop.login1.SleepVerbNotSupported").readable(),
            "This machine cannot sleep"
        );
        assert_eq!(named("org.example.Odd").readable(), "raw");
        assert_eq!(CallError::other("gone").readable(), "gone");
    }
}
