//! # Desktop notifications (`org.freedesktop.Notifications`)
//!
//! The bar process is also the desktop's notification daemon: `notify-send`, Discord, Proton
//! VPN and everything else that notifies through the freedesktop D-Bus interface shows up as
//! cards under the bar, with a history and a do-not-disturb switch on the bar's bell.
//!
//! ## Pieces
//! - [`center`]: the state machine (what is open, timers, lock, do-not-disturb, history).
//! - [`service`]: the D-Bus object; [`hints`] and [`clean`] turn its untrusted arguments into
//!   bounded plain content, [`rate`] limits how often they may come.
//! - [`card_ui`]: layout, drawing and hit-testing of the popup stack. The Wayland surfaces live
//!   in [`crate::layer_shell`].
//!
//! ## Threads and data flow
//! [`spawn_on`] starts one thread with a single-threaded Tokio runtime and a `zbus`
//! connection, the pattern of [`crate::tray`]. The [`Center`] sits behind a mutex. The bus
//! thread adds notifications, runs the timers and emits signals, and wakes the Wayland thread
//! after a change; that one looks at [`Center::generation`] on every pass of its loop, redraws
//! when it moved, and reports clicks and hovering through [`NotifyHandle::with`], which wakes
//! the bus thread. Dropping the last handle releases the bus name.
//!
//! ## Privacy
//! - **Locked session**: the compositor reports `PrivacyState::session_locked`; the center then
//!   shows nothing and holds what arrives until the unlock. The compositor itself draws no
//!   layer surface while locked, so the moment until the shell reacts shows nothing either.
//! - **Privacy Blackout**: the compositor refuses every screen capture and stops running ones
//!   (`trellis-comp`'s `capture` module), so cards stay visible to the user and to nobody else.
//! - The history is in memory only and is not published to the supervisor or the AI.
//! - Links are never opened by the shell. A click hands an action key back to the app.
//!
//! ## Research notes (Rule #5)
//! - **Specification**: freedesktop Desktop Notifications (1.2 and later). Followed for ids,
//!   `replaces_id`, close reasons, image precedence and "critical notifications should not
//!   automatically expire". `ActivationToken` is not emitted: the compositor has no
//!   `xdg-activation`.
//! - **mako** (`wayland.c`, `dbus/xdg.c`, `mako(5)`, MIT; behaviour only): a layer surface
//!   with an input region per card and a placeholder counting hidden notifications. An unknown
//!   `replaces_id` gets a new id there; Trellis keeps the caller's, as the spec says, unless
//!   it belongs to another client that is still on the bus (see "Ownership" in [`center`]).
//! - **dunst** (`dunst(5)`, BSD-3-Clause; behaviour only): `pause_on_mouse_over`, pause levels
//!   that let critical notifications through, and an in-memory history.
//! - **GNOME Shell** (`js/ui/messageTray.js`, GPL-2.0-or-later; behaviour only): with banners
//!   off only critical notifications pop up, details on the lock screen are a separate
//!   opt-in, and notifications per source are capped, the oldest going first. Trellis caps
//!   per bus client instead: app names and desktop ids are whatever the sender claims.
//! - **KDE Plasma** (GPL/LGPL; behaviour only) also runs its daemon inside the shell, and like
//!   GNOME shows volume and brightness on a separate on-screen display ([`crate::osd`]).
//! - **COSMIC, Niri, Hyprland, `dwl`**: COSMIC ships its own daemon; the others leave it to
//!   mako or dunst, which `[notifications] enabled = false` allows here.
//!
//! ## Not done
//! Sounds, SVG icons, inline replies, and keeping do-not-disturb across a shell restart.

pub mod card_ui;
pub mod center;
pub mod clean;
pub mod hints;
pub mod rate;
pub mod service;

#[cfg(test)]
mod bus_tests;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

pub use center::{Badge, Center};

use crate::tray::icon::IconSearch;

/// Monotonic time since some fixed start; tests pass one they control.
pub type Clock = Arc<dyn Fn() -> Duration + Send + Sync>;

type Shared = Arc<Mutex<Center>>;

/// How long the bus thread waits before connecting again.
const RECONNECT_DELAY: Duration = Duration::from_secs(5);

/// The real clock.
#[must_use]
pub fn monotonic_clock() -> Clock {
    let start = Instant::now();
    Arc::new(move || start.elapsed())
}

/// The Wayland thread's handle on the notification service.
#[derive(Clone)]
pub struct NotifyHandle {
    center: Shared,
    kick: UnboundedSender<()>,
    clock: Clock,
    serving: Arc<AtomicBool>,
}

impl NotifyHandle {
    /// Runs `f` on the center with the current time, then lets the bus thread emit resulting
    /// signals and re-arm its timer. `None` if the state is poisoned.
    pub fn with<T>(&self, f: impl FnOnce(&mut Center, Duration) -> T) -> Option<T> {
        let result = {
            let mut center: MutexGuard<'_, Center> = self.center.lock().ok()?;
            f(&mut center, (self.clock)())
        };
        let _ = self.kick.send(());
        Some(result)
    }

    /// Reads the center without waking the bus thread.
    pub fn read<T>(&self, f: impl FnOnce(&Center) -> T) -> Option<T> {
        self.center.lock().ok().map(|center| f(&center))
    }

    /// Whether this shell owns the notification name right now.
    #[must_use]
    pub fn is_serving(&self) -> bool {
        self.serving.load(Ordering::Acquire)
    }
}

/// Starts the notification service on the bus at `address` (`None`: the session bus).
///
/// `on_change` is called, on the service's thread, after the center changed or the service began
/// or stopped serving. Tests pass a private `dbus-daemon`'s address, an empty icon search and
/// their own clock.
#[must_use]
pub fn spawn_on(
    address: Option<String>,
    icons: IconSearch,
    clock: Clock,
    on_change: impl Fn() + Send + Sync + 'static,
) -> NotifyHandle {
    let center: Shared = Arc::default();
    let (kick, mut kicks) = unbounded_channel();
    let serving = Arc::new(AtomicBool::new(false));
    let handle = NotifyHandle {
        center: Arc::clone(&center),
        // The thread only keeps a weak sender, so dropping the handles ends it.
        kick: kick.clone(),
        clock: Arc::clone(&clock),
        serving: Arc::clone(&serving),
    };
    let weak = kick.downgrade();
    drop(kick);
    let serve = async move {
        loop {
            let conn = match &address {
                Some(a) => match zbus::connection::Builder::address(a.as_str()) {
                    Ok(b) => b.build().await,
                    Err(e) => Err(e),
                },
                None => zbus::Connection::session().await,
            };
            let ended = match conn {
                Ok(conn) => {
                    let (center, clock) = (Arc::clone(&center), Arc::clone(&clock));
                    let icons = icons.clone();
                    let served = service::Served {
                        center,
                        clock,
                        icons,
                        serving: &serving,
                        on_change: &on_change,
                    };
                    service::run(conn, served, weak.clone(), &mut kicks).await
                }
                Err(e) => Err(e),
            };
            serving.store(false, Ordering::Release);
            on_change();
            match ended {
                Ok(()) => return,
                Err(e) => tracing::debug!(error = %e, "notifications: no session bus; retrying"),
            }
            tokio::time::sleep(RECONNECT_DELAY).await;
            if kicks.is_closed() {
                return;
            }
        }
    };
    let spawned = std::thread::Builder::new()
        .name("trellis-notify".to_owned())
        .spawn(move || {
            match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(runtime) => runtime.block_on(serve),
                Err(e) => tracing::warn!(error = %e, "notifications: failed to start the runtime"),
            }
        });
    if let Err(e) = spawned {
        tracing::warn!(error = %e, "failed to spawn the notification thread");
    }
    handle
}
