//! The compositor's part in going on after a crash ([`crate::crash_recovery`]): it reports what
//! guards the user, starts locked if it must, and keeps a lock program running while locked.

use std::os::fd::OwnedFd;
use std::path::Path;
use std::time::{Duration, Instant};

use tracing::{info, warn};
use trellis_proto::PrivacyTrigger;

use super::{HeadlessWaylandServer, HeadlessWaylandState};
use crate::crash_recovery::{AfterCrash, GuardReport, Guards};

/// How long a lock program has to lock before another one is started.
const LOCKER_PATIENCE: Duration = Duration::from_secs(10);

/// After this many in vain, the simple lock program gets its turn.
const LOCKER_TRIES: u32 = 2;

/// When the user is told about the crash: once the bar, which shows it, had time to start.
const NOTICE_AFTER: Duration = Duration::from_secs(5);

/// What the state knows about it.
#[derive(Debug, Default)]
pub(super) struct GuardState {
    report: Option<GuardReport>,
    /// Whether the screen was asked to lock and was not unlocked since.
    lock_wanted: bool,
}

/// What the server knows about it.
#[derive(Debug, Default)]
pub(super) struct CrashGuard {
    /// Whether to replace a lock program that is gone.
    keeps_locker: bool,
    /// When the last one was started, and how many were in a row.
    last_locker: Option<Instant>,
    tries: u32,
    notice: Option<(Instant, AfterCrash)>,
}

impl HeadlessWaylandState {
    /// Tells the session's process what guards the user, if that changed. Call it before any
    /// program hears of the change.
    pub(super) fn report_guards(&mut self) {
        let privacy = self.core.privacy_gate().state();
        let now = Guards {
            locked: self.session_locked || self.guard.lock_wanted || self.screen.awaits_lock(),
            blackout: privacy.trigger == Some(PrivacyTrigger::UserHotkey),
            clipboard_masked: privacy.clipboard_masked,
        };
        if let Some(report) = &mut self.guard.report {
            report.tell(now);
        }
    }

    /// From now on a crash leaves the screen locked, even if no lock program ever appears.
    pub(super) fn want_lock(&mut self) {
        self.guard.lock_wanted = true;
        self.report_guards();
    }

    /// The user unlocked the screen.
    pub(super) fn lock_is_over(&mut self) {
        self.guard.lock_wanted = false;
        self.report_guards();
    }

    /// Locks the screen without a lock program: nothing is shown and nothing gets input until
    /// one has locked and unlocked it.
    fn start_locked(&mut self) {
        let _ = self.core.privacy_gate_mut().set_screen_locked(true);
        self.session_locked = true;
        self.surface_dirty = true;
        self.sync_keyboard_focus();
        self.sync_pointer_focus();
    }
}

impl HeadlessWaylandServer {
    /// Reports through `channel` from now on what guards the user, and puts back what did before
    /// a crash. Call it before the first client can connect. Only `--drm` does.
    pub fn enable_crash_recovery(
        &mut self,
        channel: Option<OwnedFd>,
        after_crash: Option<AfterCrash>,
    ) {
        self.crash_guard.keeps_locker = true;
        if let Some(after) = after_crash {
            info!(%after, "starting after a crash");
            // Blackout first: a locked screen may count as one, and would hide that it is off.
            self.restore_privacy(after.guards.blackout, after.guards.clipboard_masked);
            if after.guards.locked {
                self.state.start_locked();
            }
            self.crash_guard.notice = Some((Instant::now(), after));
        }
        self.state.guard.report = channel.map(GuardReport::new);
        self.state.report_guards();
    }

    /// Starts a lock program if the screen is locked and none is there to unlock it, and tells
    /// the user about a crash once the screen is not locked.
    pub(super) fn tend_crash_guard(&mut self, now: Instant) {
        if self.crash_guard.keeps_locker && !self.spawns_frozen {
            self.tend_locker(now);
        }
        if !self.state.session_locked
            && let Some((since, after)) = self.crash_guard.notice
            && now.duration_since(since) >= NOTICE_AFTER
        {
            self.crash_guard.notice = None;
            let (summary, body) = after.notice();
            self.notify_user(summary, body);
        }
    }

    fn tend_locker(&mut self, now: Instant) {
        if !self.state.session_locked || self.state.active_session_lock_is_live() {
            self.crash_guard.last_locker = None;
            self.crash_guard.tries = 0;
            return;
        }
        let started = self.crash_guard.last_locker;
        if started.is_some_and(|at| now.duration_since(at) < LOCKER_PATIENCE) {
            return;
        }
        warn!("the screen is locked and no program is there to unlock it; starting one");
        let program = self.locker_program.clone();
        if self.crash_guard.tries >= LOCKER_TRIES || !self.spawn_locker_binary(&program) {
            let _ = self.spawn_locker_binary(Path::new("trellis-safe-shell"));
        }
        self.crash_guard.last_locker = Some(now);
        self.crash_guard.tries = self.crash_guard.tries.saturating_add(1);
    }
}
