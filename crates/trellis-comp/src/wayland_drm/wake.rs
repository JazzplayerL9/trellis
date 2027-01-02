//! When the `--drm` loop wakes up, and when a wake-up runs a full tick.
//!
//! The loop used to run its whole tick every 16 ms whether or not anything had happened, and
//! read its clients only then. Now it sleeps in `epoll_wait` until something needs it:
//!
//! - a client message, a new connection or an `XWayland` event (the wake sources registered
//!   by [`register_wake_sources`]),
//! - input, a page flip, a session or hotplug event, the one-second timer (the sources the
//!   backend always had),
//! - the supervisor handing over an AI action (a [`Ping`] from the bridge thread),
//! - or the next tick falling due.
//!
//! A tick is due [`FAST_TICK`] after the last one while something with a short deadline is
//! going on ([`TickActivity`]), and [`IDLE_TICK`] after it otherwise.
//!
//! # Rules
//! - **A wake-up ticks at once** if the last tick ended at least [`FAST_TICK`] ago, or if a
//!   client is waiting and it ended at least [`CLIENT_GAP`] ago. Otherwise the tick is owed
//!   and runs when that time has passed. Drawing happens only in ticks, as before, so two
//!   frames are never closer than they were under the 16 ms timer.
//! - **A page flip by itself owes no tick.** It says only that the last frame is on screen;
//!   its handler draws the next one if one is wanted. A tick for it would find nothing to do,
//!   after every single frame.
//! - **No busy loop, whatever a client does.** The wake sources are level-triggered, so
//!   nothing is ever missed, but a tick that follows another too closely is put off and the
//!   sources are switched off until it has run. A client that floods the socket therefore
//!   costs at most one tick per [`CLIENT_GAP`], and a source that could not be drained (a bug)
//!   costs the same instead of a spinning core.
//! - **Nothing with a deadline under [`IDLE_TICK`] waits for the idle tick:** layout
//!   transactions (200 ms), animations, pending captures, a redraw that could not be drawn
//!   yet, deferred relaunches, the chat panel's close limit (500 ms) and start-up
//!   announcement, the power menu, a running AI level change, a night light fade, and state not yet handed to the supervisor all
//!   keep the fast tick. Everything else the tick drives has seconds of slack: idle
//!   notifications and the idle lock, the dark-screen policy and its lock retries, the
//!   battery valve (20 s), the stay-awake trigger file (the CLI waits 3 s), child reaping,
//!   sleep detection, and a wallpaper that finished decoding. Display recovery (a lost page
//!   flip, a failed frame) hangs on the one-second timer, which is unchanged.
//!
//! # Research (Rule #5)
//! - **Anvil** (Smithay's example compositor, `anvil/src/udev.rs` and `src/state.rs`, MIT):
//!   no repaint timer; the Wayland display is a `Generic` source on `Display::backend().poll_fd()`
//!   whose callback dispatches clients, and rendering is driven by the vblank handler.
//! - **niri** (`src/niri.rs`, GPL-3.0, behaviour only): the same display source; redraws are
//!   queued per output and run once per loop iteration; timers exist only for deadlines.
//! - **wlroots / sway** (`wl_event_loop`, MIT): `wl_display`'s own loop is the event loop;
//!   nothing polls.
//! - **calloop 0.14** (`sources::generic`, `LoopHandle::{disable, enable}`, `ping`, MIT):
//!   level-triggered `Generic` sources report readiness for as long as it lasts; a disabled
//!   source stays registered and can be enabled again.
//!
//! No code was copied from these projects. Trellis keeps a (slow) tick because much of its
//! policy is written as "call me regularly" state machines; replacing those with deadlines
//! is step 6 of the performance plan.

use std::os::fd::OwnedFd;
use std::time::{Duration, Instant};

use smithay::reexports::calloop::generic::Generic;
use smithay::reexports::calloop::ping::{Ping, make_ping};
use smithay::reexports::calloop::{Interest, LoopHandle, Mode, PostAction, RegistrationToken};
use tracing::warn;

use super::{DrmBackendError, DrmRuntime};

/// Shortest time between two ticks while something is going on (the old tick period).
pub(super) const FAST_TICK: Duration = Duration::from_millis(16);
/// Time between two ticks when nothing is going on.
pub(super) const IDLE_TICK: Duration = Duration::from_millis(250);
/// Shortest time between two ticks that a waiting client can force.
pub(super) const CLIENT_GAP: Duration = Duration::from_millis(4);

/// What is going on that must not wait for the idle tick.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent facts, each named where it is gathered"
)]
pub(super) struct TickActivity {
    /// A redraw is wanted and could be drawn (session active, displays on).
    pub(super) redraw_wanted: bool,
    /// A layout transaction is pending (it times out after 200 ms).
    pub(super) layout_transaction: bool,
    /// An animation is running.
    pub(super) animation: bool,
    /// A visible client waits for a frame callback that no redraw will bring.
    pub(super) frame_callback: bool,
    /// A screen capture is waiting to be rendered.
    pub(super) capture: bool,
    /// A relaunch waits for its old instance to exit.
    pub(super) deferred_launch: bool,
    /// The supervisor has not been handed the current state yet.
    pub(super) unsent_state: bool,
    /// An AI action waits for a system tool.
    pub(super) ai_action: bool,
    /// The chat panel is closing or being told the privacy state.
    pub(super) chat_panel: bool,
    /// The power menu or the list of shortcuts is open, or an action chosen in the menu is under
    /// way.
    pub(super) power_menu: bool,
    /// A window is dragged with the mouse, or its client has yet to answer the last step.
    pub(super) window_drag: bool,
    /// The night light is fading to another temperature.
    pub(super) night_light: bool,
    /// The wake sources could not be registered: clients are only heard on the tick, so it
    /// must stay as fast as it always was.
    pub(super) polling: bool,
}

impl TickActivity {
    /// Whether anything needs the fast tick.
    pub(super) const fn any(self) -> bool {
        self.redraw_wanted
            || self.layout_transaction
            || self.animation
            || self.frame_callback
            || self.capture
            || self.deferred_launch
            || self.unsent_state
            || self.ai_action
            || self.chat_panel
            || self.power_menu
            || self.window_drag
            || self.night_light
            || self.polling
    }
}

/// Why the loop woke up, the most urgent reason if there were several.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum WakeReason {
    /// A wake source fired in this iteration, or is switched off since an earlier one.
    Client,
    /// Input, a session or hotplug event or the one-second timer.
    Event,
    /// Only a page flip, or nothing but the time.
    Nothing,
}

/// What to do after the loop woke up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum AfterWake {
    /// Nothing asks for a tick and none is due.
    Sleep,
    /// Run a full tick now.
    Tick,
    /// Too soon after the last tick: it is owed. `mute_clients` says to switch the client
    /// wake sources off until it has run.
    Later {
        /// A client is waiting, so its (level-triggered) source would wake the loop again
        /// at once.
        mute_clients: bool,
    },
}

/// Decides between a tick now, a tick later and none. `since_tick` is the time since the last
/// tick ended, `due` whether the time for a tick has come anyway ([`next_wait`] is zero).
pub(super) const fn after_wake(reason: WakeReason, due: bool, since_tick: Duration) -> AfterWake {
    let (gap, mute_clients) = match reason {
        WakeReason::Client => (CLIENT_GAP, true),
        WakeReason::Event => (FAST_TICK, false),
        WakeReason::Nothing if due => return AfterWake::Tick,
        WakeReason::Nothing => return AfterWake::Sleep,
    };
    if since_tick.as_nanos() >= gap.as_nanos() {
        AfterWake::Tick
    } else {
        AfterWake::Later { mute_clients }
    }
}

/// How long the loop may sleep: until the next tick is due.
pub(super) const fn next_wait(
    activity: TickActivity,
    owed: bool,
    client_waiting: bool,
    since_tick: Duration,
) -> Duration {
    let period = if client_waiting {
        CLIENT_GAP
    } else if owed || activity.any() {
        FAST_TICK
    } else {
        IDLE_TICK
    };
    period.saturating_sub(since_tick)
}

/// Whether a wake-up came too soon after the last tick, so that one is owed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TickDebt {
    /// No tick is owed.
    None,
    /// A tick is owed.
    Owed,
    /// A tick is owed to a waiting client; the client wake sources are switched off until
    /// it has run.
    OwedAndMuted,
}

/// The loop's wake bookkeeping.
pub(super) struct WakeState {
    /// A wake source fired since the last tick.
    client_activity: bool,
    /// Input, a session or hotplug event or the one-second timer came since the last look.
    event: bool,
    /// Whether a tick is owed, and whether the wake sources are switched off until it ran.
    debt: TickDebt,
    /// When the last tick ended.
    last_tick: Instant,
    /// The sources that only report "a client wants something".
    sources: Vec<RegistrationToken>,
    /// Those sources could not be set up; see [`TickActivity::polling`].
    polling: bool,
    /// Wakes the loop from other threads.
    ping: Ping,
}

impl WakeState {
    /// A handle other threads can wake the loop with.
    pub(super) fn waker(&self) -> Ping {
        self.ping.clone()
    }

    /// Something happened that the next tick has to look at. Every source of the loop calls
    /// this, except the clients' (they are served sooner) and the page flip (it needs none).
    pub(super) const fn note_event(&mut self) {
        self.event = true;
    }
}

/// Registers a ping other threads can wake the loop with, and returns the bookkeeping the
/// runtime keeps. The client wake sources are added later, by [`register_wake_sources`],
/// when the runtime exists.
///
/// # Errors
/// Returns [`DrmBackendError::EventLoop`] if the ping cannot be created or registered.
pub(super) fn new_wake_state(
    handle: &LoopHandle<'_, DrmRuntime>,
) -> Result<WakeState, DrmBackendError> {
    let (ping, source) = make_ping().map_err(|err| DrmBackendError::EventLoop(err.to_string()))?;
    handle
        .insert_source(source, |(), (), state| state.wake.client_activity = true)
        .map_err(|err| DrmBackendError::EventLoop(err.to_string()))?;
    Ok(WakeState {
        client_activity: false,
        event: false,
        debt: TickDebt::None,
        last_tick: Instant::now(),
        sources: Vec::new(),
        polling: false,
        ping,
    })
}

/// Makes the loop wake when a client (Wayland or X11) has something for the compositor.
///
/// Each descriptor is a duplicate, owned by its source; the callback only notes that a tick
/// is wanted, and the tick itself reads everything (`pump_once`, `pump_xwayland`).
///
/// If a descriptor cannot be duplicated or registered, the session still works: the tick
/// reads all clients anyway, so it is kept at its old 16 ms pace for good
/// ([`TickActivity::polling`]) and a warning says so.
pub(super) fn register_wake_sources(handle: &LoopHandle<'_, DrmRuntime>, runtime: &mut DrmRuntime) {
    if let Err(err) = try_register_wake_sources(handle, runtime) {
        warn!(error = %err, "no client wake sources; polling clients every 16 ms instead");
        runtime.wake.polling = true;
    }
}

fn try_register_wake_sources(
    handle: &LoopHandle<'_, DrmRuntime>,
    runtime: &mut DrmRuntime,
) -> Result<(), String> {
    let mut fds: Vec<OwnedFd> = runtime.server.wake_fds().map_err(|err| err.to_string())?;
    if let Some(xwayland) = &runtime.xwayland {
        fds.push(xwayland.wake_fd().map_err(|err| err.to_string())?);
    }
    for fd in fds {
        let token = handle
            .insert_source(
                Generic::new(fd, Interest::READ, Mode::Level),
                |_, _, state: &mut DrmRuntime| {
                    state.wake.client_activity = true;
                    Ok(PostAction::Continue)
                },
            )
            .map_err(|err| err.to_string())?;
        runtime.wake.sources.push(token);
    }
    Ok(())
}

impl DrmRuntime {
    /// What is going on that needs the fast tick.
    fn tick_activity(&self) -> TickActivity {
        let state = self.server.state();
        TickActivity {
            redraw_wanted: self.dirty && self.active && !self.power.off,
            layout_transaction: state.layout_transaction_pending(),
            animation: state.motion_active(),
            frame_callback: state.frame_callbacks_owed(),
            capture: state.has_pending_captures(),
            deferred_launch: self.server.pending_relaunch_count() > 0,
            unsent_state: self.unsent_state,
            ai_action: self.ai_actions.is_busy(),
            chat_panel: self.server.chat_panel_needs_ticks(),
            power_menu: self.server.power_menu_needs_ticks()
                || self.server.key_sheet_open()
                || self.server.zone_editor_open()
                || self.server.clipboard_list_open(),
            window_drag: state.drag_needs_ticks(),
            night_light: state.night_light_fading() && self.active && !self.power.off,
            polling: self.wake.polling,
        }
    }

    /// How long the loop may sleep now.
    pub(super) fn next_wait(&self) -> Duration {
        next_wait(
            self.tick_activity(),
            self.wake.debt != TickDebt::None,
            self.wake.debt == TickDebt::OwedAndMuted,
            self.wake.last_tick.elapsed(),
        )
    }

    /// Switches the client wake sources on or off.
    fn set_sources_muted(&self, handle: &LoopHandle<'_, Self>, muted: bool) {
        for token in &self.wake.sources {
            let result = if muted {
                handle.disable(token)
            } else {
                handle.enable(token)
            };
            if let Err(err) = result {
                warn!(error = %err, muted, "switching a wake source failed");
            }
        }
    }

    /// Called every time the loop returns from waiting: runs the tick if it is due, otherwise
    /// notes that one is owed. Drawing happens only in ticks, as it always did.
    pub(super) fn after_dispatch(&mut self, handle: &LoopHandle<'_, Self>) {
        self.server.state_mut().perf_stats_mut().note_wake();
        let was_muted = self.wake.debt == TickDebt::OwedAndMuted;
        let event = std::mem::take(&mut self.wake.event);
        let reason = if std::mem::take(&mut self.wake.client_activity) || was_muted {
            WakeReason::Client
        } else if event {
            WakeReason::Event
        } else {
            WakeReason::Nothing
        };
        let due = self.next_wait().is_zero();
        match after_wake(reason, due, self.wake.last_tick.elapsed()) {
            AfterWake::Sleep => {}
            AfterWake::Tick => {
                self.on_frame_tick();
                self.wake.last_tick = Instant::now();
                self.wake.debt = TickDebt::None;
                if was_muted {
                    self.set_sources_muted(handle, false);
                }
            }
            AfterWake::Later { mute_clients } => {
                if mute_clients && !was_muted {
                    self.set_sources_muted(handle, true);
                }
                self.wake.debt = if mute_clients {
                    TickDebt::OwedAndMuted
                } else {
                    TickDebt::Owed
                };
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn a_wake_ticks_at_once_only_when_the_last_tick_is_old_enough() {
        // Input or a timer: the old 16 ms floor.
        let event = |since| after_wake(WakeReason::Event, false, since);
        let later = |mute_clients| AfterWake::Later { mute_clients };
        assert_eq!(event(ms(16)), AfterWake::Tick);
        assert_eq!(event(ms(250)), AfterWake::Tick);
        assert_eq!(event(ms(15)), later(false));
        assert_eq!(event(Duration::ZERO), later(false));
        // A client is served sooner, but never back to back.
        let client = |since| after_wake(WakeReason::Client, false, since);
        assert_eq!(client(ms(4)), AfterWake::Tick);
        assert_eq!(client(ms(15)), AfterWake::Tick);
        assert_eq!(client(ms(3)), later(true));
        assert_eq!(client(Duration::ZERO), later(true));
    }

    /// A frame that reached the screen is no reason to look at everything again, but a tick
    /// that is due runs whatever woke the loop.
    #[test]
    fn a_page_flip_alone_owes_no_tick() {
        for since in [0, 3, 15, 16, 200] {
            assert_eq!(
                after_wake(WakeReason::Nothing, false, ms(since)),
                AfterWake::Sleep
            );
        }
        assert_eq!(
            after_wake(WakeReason::Nothing, true, ms(16)),
            AfterWake::Tick
        );
        // An owed tick is due at its time, so a flip in between does not lose it.
        let idle = TickActivity::default();
        assert!(next_wait(idle, true, false, FAST_TICK).is_zero());
        assert!(next_wait(idle, false, false, IDLE_TICK).is_zero());
    }

    #[test]
    fn the_loop_sleeps_until_the_next_tick_is_due() {
        let idle = TickActivity::default();
        assert_eq!(next_wait(idle, false, false, Duration::ZERO), IDLE_TICK);
        assert_eq!(next_wait(idle, false, false, ms(100)), ms(150));
        assert_eq!(next_wait(idle, false, false, ms(250)), Duration::ZERO);
        assert_eq!(next_wait(idle, false, false, ms(9999)), Duration::ZERO);
        // An owed tick runs at the 16 ms mark, a client's at the 4 ms mark.
        assert_eq!(next_wait(idle, true, false, ms(6)), ms(10));
        assert_eq!(next_wait(idle, true, true, ms(1)), ms(3));
        assert_eq!(next_wait(idle, false, true, ms(1)), ms(3));
        assert_eq!(next_wait(idle, true, true, ms(40)), Duration::ZERO);
    }

    /// Every kind of activity keeps the fast tick on its own; none of them is forgotten in
    /// [`TickActivity::any`].
    #[test]
    fn each_activity_alone_keeps_the_fast_tick() {
        let each = [
            TickActivity {
                window_drag: true,
                ..TickActivity::default()
            },
            TickActivity {
                night_light: true,
                ..TickActivity::default()
            },
            TickActivity {
                redraw_wanted: true,
                ..TickActivity::default()
            },
            TickActivity {
                layout_transaction: true,
                ..TickActivity::default()
            },
            TickActivity {
                animation: true,
                ..TickActivity::default()
            },
            TickActivity {
                frame_callback: true,
                ..TickActivity::default()
            },
            TickActivity {
                capture: true,
                ..TickActivity::default()
            },
            TickActivity {
                deferred_launch: true,
                ..TickActivity::default()
            },
            TickActivity {
                unsent_state: true,
                ..TickActivity::default()
            },
            TickActivity {
                ai_action: true,
                ..TickActivity::default()
            },
            TickActivity {
                chat_panel: true,
                ..TickActivity::default()
            },
            TickActivity {
                power_menu: true,
                ..TickActivity::default()
            },
            TickActivity {
                polling: true,
                ..TickActivity::default()
            },
        ];
        for activity in each {
            assert!(activity.any(), "{activity:?}");
            assert_eq!(
                next_wait(activity, false, false, ms(1)),
                ms(15),
                "{activity:?}"
            );
        }
        assert!(!TickActivity::default().any());
        // A layout transaction's 200 ms timeout is never left to the idle tick.
        assert!(FAST_TICK < crate::transaction::LAYOUT_TRANSACTION_TIMEOUT);
        assert!(IDLE_TICK > crate::transaction::LAYOUT_TRANSACTION_TIMEOUT);
    }
}
