//! Wayland side of stay-awake: the `zwp_idle_inhibit_manager_v1` handler and the per-pump
//! refresh that combines app inhibitors with the manual level (decisions and research live in
//! [`crate::stay_awake`]).
//!
//! An app inhibitor counts while its surface (or the root of its subsurface tree) is a mapped
//! toplevel, on whichever tag, or a layer-shell surface, and the session is not locked. Why
//! the tag does not matter is in [`crate::stay_awake`]. Requests over D-Bus
//! ([`crate::screensaver_bus`]) count the same. Smithay only reports an explicit `destroy`, so
//! dead surfaces are dropped on every refresh, as niri does.

use std::collections::BTreeSet;
use std::os::fd::OwnedFd;
use std::path::Path;
use std::time::Instant;

use smithay::delegate_idle_inhibit;
use smithay::reexports::wayland_server::Resource as _;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::wayland::compositor::get_parent;
use smithay::wayland::idle_inhibit::IdleInhibitHandler;
use tracing::warn;
use trellis_proto::stay_awake::{
    AwakeCommand, AwakeScreen, AwakeStatus, MAX_REPORTED_APP_IDS, StayAwakeLevel, sanitize_app_id,
};

use super::{HeadlessWaylandServer, HeadlessWaylandState};
use crate::awake_battery::BatteryEvent;
use crate::battery::BatteryRead;
use crate::screen_power::wakes_locked;
use crate::screensaver_bus::ScreenSaverBus;
use crate::stay_awake::SleepBlocker;

/// Deepest subsurface nesting followed when looking for an inhibitor's root surface.
const MAX_SURFACE_DEPTH: usize = 64;

impl IdleInhibitHandler for HeadlessWaylandState {
    fn inhibit(&mut self, surface: WlSurface) {
        self.idle_inhibitors.push(surface);
        self.refresh_idle_inhibit();
    }

    fn uninhibit(&mut self, surface: WlSurface) {
        // One `uninhibit` per destroyed inhibitor: remove one entry, keep any others on the
        // same surface.
        if let Some(i) = self.idle_inhibitors.iter().position(|s| *s == surface) {
            self.idle_inhibitors.swap_remove(i);
        }
        self.refresh_idle_inhibit();
    }
}

delegate_idle_inhibit!(HeadlessWaylandState);

/// The top of `surface`'s subsurface tree.
fn root_surface(surface: &WlSurface) -> WlSurface {
    let mut root = surface.clone();
    for _ in 0..MAX_SURFACE_DEPTH {
        match get_parent(&root) {
            Some(parent) => root = parent,
            None => break,
        }
    }
    root
}

impl HeadlessWaylandState {
    /// `app_id`s of the windows whose idle inhibitors count right now, or `None` when none
    /// does. Layer-shell surfaces report as `layer-shell`.
    fn active_idle_inhibitor_app_ids(&self) -> Option<Vec<String>> {
        if self.session_locked {
            return None;
        }
        let mut any = false;
        let mut ids = BTreeSet::new();
        for surface in &self.idle_inhibitors {
            let root = root_surface(surface);
            if let Some(tracked) = self.toplevels.get(&root.id()) {
                any = true;
                ids.insert(sanitize_app_id(
                    self.core.window_app_id(tracked.window_id).unwrap_or(""),
                ));
            } else if self.layer_surfaces.iter().any(|l| *l.wl_surface() == root) {
                any = true;
                ids.insert("layer-shell".to_owned());
            }
        }
        for app in self.screensaver.iter().flat_map(ScreenSaverBus::apps) {
            any = true;
            // A browser asks both ways: `browser` here, `browser-stable` for its window.
            if app.is_empty() || !ids.iter().any(|id| id.starts_with(&app)) {
                ids.insert(sanitize_app_id(&app));
            }
        }
        any.then(|| ids.into_iter().take(MAX_REPORTED_APP_IDS).collect())
    }

    /// Recomputes idle inhibition from app inhibitors and the manual level, drives the sleep
    /// blocker, and publishes the status file when it changed. Called on every pump and
    /// whenever an inhibitor or the level changes.
    pub fn refresh_idle_inhibit(&mut self) {
        self.idle_inhibitors.retain(WlSurface::is_alive);
        let now = Instant::now();
        if self.stay_awake.tick(now) {
            // Its time is up: everything idle starts counting from here.
            self.screen.restart_idle(now);
            self.surface_dirty = true;
        }
        if let Some(event) = self
            .stay_awake
            .tick_battery(&self.core.config().privacy, now)
        {
            self.on_awake_battery_event(event);
        }
        let status = self.stay_awake_status();
        self.set_idle_inhibited(status.automatic_idle_blocked());
        self.screen
            .set_app_inhibitor(status.client_inhibitor_active, now);
        self.stay_awake.publish(status);
    }

    /// The one place that hears about the battery valve: it logs. A desktop notification
    /// belongs here too, once Trellis can show one.
    fn on_awake_battery_event(&mut self, event: BatteryEvent) {
        match event {
            BatteryEvent::Low { pct } => {
                warn!(
                    pct,
                    release_pct = self.core.config().privacy.awake_battery_release_pct,
                    "battery is low while stay-awake blocks sleep"
                );
            }
            BatteryEvent::Released { pct } => {
                warn!(
                    pct,
                    "battery is nearly empty: stay-awake turned off so the machine can sleep"
                );
                self.screen.restart_idle(Instant::now());
            }
        }
        // The bar's stay-awake label may have changed.
        self.surface_dirty = true;
    }

    /// Applies a stay-awake command (keybinding, tests) and refreshes. Starting the locker for
    /// [`AwakeCommand::Lock`] is the server's part ([`HeadlessWaylandServer`]).
    pub fn apply_stay_awake(&mut self, cmd: AwakeCommand) -> StayAwakeLevel {
        let level = self.stay_awake.apply(cmd);
        self.after_awake_command(cmd);
        self.refresh_idle_inhibit();
        level
    }

    /// The display half of a command [`crate::stay_awake::StayAwake`] just applied.
    fn after_awake_command(&mut self, cmd: AwakeCommand) {
        if cmd == AwakeCommand::Blank {
            self.blank_screens();
        } else if cmd.sets_level() {
            self.screen.restart_idle(Instant::now());
        }
    }

    /// The current stay-awake status (what the status file holds).
    #[must_use]
    pub fn stay_awake_status(&self) -> AwakeStatus {
        AwakeStatus {
            screen: AwakeScreen {
                dark: self.screen.is_dark(),
                wakes_locked: wakes_locked(self.session_locked, self.stay_awake.level()),
                off_awake_secs: self.core.config().privacy.screen_off_awake_secs,
            },
            ..self.stay_awake.status(
                self.active_idle_inhibitor_app_ids(),
                self.core.privacy_gate().is_active(),
            )
        }
    }

    /// How many `zwp_idle_inhibitor_v1`s are tracked (dead clients' are dropped at the next
    /// refresh, so this never grows without bound).
    #[must_use]
    pub const fn tracked_idle_inhibitors(&self) -> usize {
        self.idle_inhibitors.len()
    }

    /// How many times the idle timeout asked for an automatic lock (tests observe this; the
    /// server spawns the locker each time).
    #[must_use]
    pub const fn idle_lock_requests(&self) -> u64 {
        self.idle_lock_requests
    }
}

impl HeadlessWaylandServer {
    /// Serves `trellis-awake` from `runtime_dir/trellis/` and holds `sleep`-level inhibitors
    /// with `blocker`. Live backends only (`--drm` passes the logind blocker): tests and
    /// `--nested` either skip this or pass a fake, so they never take a host-wide lock.
    ///
    /// The starting level is the one handed over by this session's previous compositor (an
    /// in-session reload, [`Self::hand_over_stay_awake`]), else `privacy.stay_awake_default`.
    pub fn enable_stay_awake(&mut self, runtime_dir: &Path, blocker: Box<dyn SleepBlocker>) {
        let default_level = self.state.core.config().privacy.stay_awake_default;
        self.state.stay_awake.set_blocker(blocker);
        self.state
            .stay_awake
            .enable_files(runtime_dir, default_level);
        self.state.refresh_idle_inhibit();
    }

    /// Hears programs that ask over D-Bus to keep the screen on, on the bus at `address` or on
    /// the session bus. Live backends only. If it cannot start, programs can still ask over
    /// Wayland.
    pub fn serve_screensaver(&mut self, address: Option<String>) {
        match ScreenSaverBus::start(address) {
            Ok(bus) => self.state.screensaver = Some(bus),
            Err(err) => warn!(error = %err, "org.freedesktop.ScreenSaver cannot be served"),
        }
    }

    /// Watches the battery with `read` while the `sleep` level is on
    /// ([`crate::awake_battery`]). `--drm` passes the `/sys` reader, tests a fake.
    pub fn set_battery_reader(&mut self, read: BatteryRead) {
        self.state.stay_awake.set_battery_reader(read);
    }

    /// Leaves the stay-awake level, and the scene that changed it, to the next compositor, right
    /// before a reload exit. Returns
    /// a second descriptor for the held sleep inhibitor, to be kept open until the next
    /// compositor has its own ([`crate::awake_reload`]).
    pub fn hand_over_stay_awake(&mut self) -> Option<OwnedFd> {
        if let Some(runtime) = self.socket_path().parent() {
            crate::scenes::hand_over_settings(runtime);
        }
        self.state.stay_awake.hand_over()
    }

    /// Ends stay-awake at logout: releases the logind inhibitor and removes the status file, and
    /// that of a scene which changed it.
    pub fn end_stay_awake(&mut self) {
        if let Some(runtime) = self.socket_path().parent() {
            crate::scenes::forget_settings(runtime);
        }
        self.state.stay_awake.end_session();
        self.state.refresh_idle_inhibit();
    }

    /// Applies a pending `trellis-awake` trigger, if one is due; called by
    /// [`Self::pump_once`].
    pub(super) fn poll_stay_awake_trigger(&mut self) {
        if let Some(cmd) = self.state.stay_awake.poll_trigger() {
            self.state.after_awake_command(cmd);
            match cmd {
                AwakeCommand::Lock => self.spawn_screen_locker(),
                AwakeCommand::WillLock if !self.state.session_locked => self.state.want_lock(),
                _ => {}
            }
            self.state.surface_dirty = true;
        }
    }
}
