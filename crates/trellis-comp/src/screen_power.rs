//! When the displays go dark, what wakes them, and whether they wake locked.
//!
//! [`ScreenPowerPolicy`] is the pure rule; [`ScreenPower`] is the state every backend shares
//! (the DRM backend turns [`ScreenPower::is_dark`] into DPMS). Backends that cannot power a
//! display off never enable it.
//!
//! | Session | Goes dark after | Wakes |
//! | :--- | :--- | :--- |
//! | Locked (by hand or automatically) | `screen_off_locked_secs` without input | locked |
//! | An app's idle inhibitor is active (video) | never by itself | – |
//! | Stay-awake on (`idle` or `sleep`) | `screen_off_awake_secs` without input | **unlocked** |
//! | Stay-awake off | `screen_off_idle_secs` without input | **locked** |
//!
//! `trellis-awake blank` (`Super+Shift+B`) goes dark at once in any row; how it wakes follows
//! the same table.
//!
//! # Invariants
//! - Going dark is sticky: only input, an unlock, an app inhibitor (unless darkness was asked
//!   for), a VT switch back or a resume from sleep ends it. A new compositor (reload) starts lit.
//! - Dark, unlocked and stay-awake off is never left alone: the lock is requested right away,
//!   and again every [`LOCK_RETRY`] until the session is locked. This also covers stay-awake
//!   being turned off (by hand or by the battery valve) while the screen is already dark.
//! - Only presses, motion, scrolling and touch wake. Releases do not, so letting go of the
//!   `blank` chord (or of Enter after `trellis-awake blank`) keeps the screen dark.
//! - The key or button that wakes is swallowed together with its release, on the desktop and on
//!   the lock screen alike, so it is never typed into an app or a password. While a swallowed
//!   modifier is held, keys typed with it are swallowed too (Ctrl wakes, so `Ctrl+W` must not
//!   arrive as a plain `w`). Volume and brightness keys wake and still act.
//! - Locking restarts the countdown: the lock screen stays lit for the whole
//!   `screen_off_locked_secs` even when a long idle time caused the lock.
//!
//! # Research (Rule #5)
//! - **swayidle** (MIT): `timeout 30 'swaymsg "output * power off"' resume '… power on'` paired
//!   with swaylock; built in here, because the compositor knows both the lock and the input.
//! - **`KWin`** (`DpmsInputEventFilter`, GPL-2.0-or-later, behaviour only): a press, click or
//!   motion that wakes the displays is consumed; key releases pass through and do not wake.
//! - **smithay 0.7** (`backend::drm::surface`, MIT): `DrmSurface::clear` disables the planes and
//!   sets DPMS off; the next queued frame turns the output back on.
//!
//! No code was copied from any of these projects.

use std::time::{Duration, Instant};

use trellis_proto::config::PrivacyConfig;
use trellis_proto::stay_awake::StayAwakeLevel;

/// How long pointer motion is ignored after `trellis-awake blank`, so the hand leaving the
/// touchpad does not wake the screen again.
pub const BLANK_MOTION_GRACE: Duration = Duration::from_millis(500);

/// How often the lock is requested again while a dark session should be locked but is not.
pub const LOCK_RETRY: Duration = Duration::from_secs(10);

/// Growth of the boot clock over the monotonic clock that counts as a sleep.
const SUSPEND_JUMP: Duration = Duration::from_secs(1);

/// What the policy judges.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScreenFacts {
    /// Whether the session is locked.
    pub locked: bool,
    /// Whether an app's idle inhibitor on a visible window is active.
    pub app_inhibitor: bool,
    /// The manual stay-awake level.
    pub level: StayAwakeLevel,
    /// How long nothing has happened.
    pub idle: Duration,
}

/// The configured timeouts; `None` disables one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScreenPowerPolicy {
    /// Idle time on the lock screen before powering off.
    pub off_when_locked: Option<Duration>,
    /// Idle time on the unlocked desktop before powering off, with stay-awake off.
    pub off_when_idle: Option<Duration>,
    /// Idle time on the unlocked desktop before powering off, with stay-awake on.
    pub off_when_awake: Option<Duration>,
}

impl ScreenPowerPolicy {
    /// The policy from the `[privacy]` settings.
    #[must_use]
    pub const fn from_config(privacy: &PrivacyConfig) -> Self {
        const fn secs(value: u64) -> Option<Duration> {
            if value == 0 {
                None
            } else {
                Some(Duration::from_secs(value))
            }
        }
        Self {
            off_when_locked: secs(privacy.screen_off_locked_secs),
            off_when_idle: secs(privacy.screen_off_idle_secs),
            off_when_awake: secs(privacy.screen_off_awake_secs),
        }
    }

    /// Whether lit displays should go dark now.
    #[must_use]
    pub fn screens_off(&self, facts: ScreenFacts) -> bool {
        let limit = if facts.locked {
            self.off_when_locked
        } else if facts.app_inhibitor {
            None
        } else if facts.level.blocks_automatic_idle() {
            self.off_when_awake
        } else {
            self.off_when_idle
        };
        limit.is_some_and(|limit| facts.idle >= limit)
    }
}

/// Whether a dark screen must wake to the lock screen.
#[must_use]
pub const fn wakes_locked(locked: bool, level: StayAwakeLevel) -> bool {
    locked || !level.blocks_automatic_idle()
}

/// Whether an XKB keycode (`evdev + 8`) is Ctrl, Shift, Alt or Super.
const fn is_modifier(xkb_keycode: u32) -> bool {
    matches!(xkb_keycode, 37 | 50 | 62 | 64 | 105 | 108 | 133 | 134)
}

/// One period of darkness.
#[derive(Debug, Clone, Copy)]
struct Dark {
    since: Instant,
    /// Asked for with `blank`, rather than reached by a timeout.
    asked: bool,
    /// When the session lock was last requested because of this darkness.
    lock_requested: Option<Instant>,
}

/// What [`ScreenPower::tick`] needs to know about the session.
#[derive(Debug, Clone, Copy)]
pub struct SessionFacts {
    /// Whether the session is locked.
    pub locked: bool,
    /// Whether an automatic lock has already been requested and not answered yet.
    pub lock_pending: bool,
    /// The manual stay-awake level.
    pub level: StayAwakeLevel,
    /// The last user input.
    pub last_input: Instant,
}

/// Whether the displays are dark, and the input swallowed while waking them.
#[derive(Debug)]
pub struct ScreenPower {
    enabled: bool,
    dark: Option<Dark>,
    /// Idle time counts from here at the earliest (last wake, level change, end of a video).
    idle_from: Instant,
    app_inhibitor: bool,
    swallowed_keys: Vec<u32>,
    swallowed_buttons: Vec<u32>,
}

impl ScreenPower {
    /// Lit, and disabled until [`Self::enable`].
    #[must_use]
    pub const fn new(now: Instant) -> Self {
        Self {
            enabled: false,
            dark: None,
            idle_from: now,
            app_inhibitor: false,
            swallowed_keys: Vec::new(),
            swallowed_buttons: Vec::new(),
        }
    }

    /// Lets the displays go dark. Only for backends that can really power them off and on.
    pub const fn enable(&mut self) {
        self.enabled = true;
    }

    /// Whether the displays should be off right now.
    #[must_use]
    pub const fn is_dark(&self) -> bool {
        self.dark.is_some()
    }

    /// Goes dark now. Returns `false` if this backend cannot.
    pub fn blank(&mut self, now: Instant) -> bool {
        if self.enabled {
            let lock_requested = self.dark.and_then(|d| d.lock_requested);
            self.dark = Some(Dark {
                since: now,
                asked: true,
                lock_requested,
            });
        }
        self.enabled
    }

    /// Lights the displays and restarts the idle countdown. Returns whether they were dark.
    pub const fn wake(&mut self, now: Instant) -> bool {
        self.idle_from = now;
        self.dark.take().is_some()
    }

    /// Restarts the idle countdown without waking (the stay-awake level changed).
    pub const fn restart_idle(&mut self, now: Instant) {
        self.idle_from = now;
    }

    /// Forgets swallowed input whose releases will never arrive (another VT took the keyboard).
    pub fn forget_swallowed(&mut self) {
        self.swallowed_keys.clear();
        self.swallowed_buttons.clear();
    }

    /// Records whether an app inhibitor is active; the countdown restarts when one ends.
    pub const fn set_app_inhibitor(&mut self, active: bool, now: Instant) {
        if self.app_inhibitor && !active {
            self.idle_from = now;
        }
        self.app_inhibitor = active;
    }

    /// How long the displays have been unused, given the last input.
    #[must_use]
    pub fn idle_for(&self, last_input: Instant, now: Instant) -> Duration {
        now.saturating_duration_since(last_input.max(self.idle_from))
    }

    /// Applies the policy. Returns `true` when the session lock must be requested now.
    pub fn tick(&mut self, policy: ScreenPowerPolicy, session: SessionFacts, now: Instant) -> bool {
        if !self.enabled {
            return false;
        }
        let facts = ScreenFacts {
            locked: session.locked,
            app_inhibitor: self.app_inhibitor,
            level: session.level,
            idle: self.idle_for(session.last_input, now),
        };
        match self.dark {
            None if policy.screens_off(facts) => {
                self.dark = Some(Dark {
                    since: now,
                    asked: false,
                    lock_requested: None,
                });
            }
            // A video that starts by itself lights the screen again.
            Some(dark) if !dark.asked && !session.locked && self.app_inhibitor => {
                self.wake(now);
            }
            _ => {}
        }
        let Some(dark) = &mut self.dark else {
            return false;
        };
        if session.locked || !wakes_locked(session.locked, session.level) {
            dark.lock_requested = None;
            return false;
        }
        match dark.lock_requested {
            Some(at) if now.saturating_duration_since(at) < LOCK_RETRY => false,
            previous => {
                dark.lock_requested = Some(now);
                // The idle lock may have fired in this very tick: one locker is enough.
                previous.is_some() || !session.lock_pending
            }
        }
    }

    /// Whether pointer motion at `now` is the tail of the movement that asked for `blank`.
    #[must_use]
    pub fn ignores_motion(&self, now: Instant) -> bool {
        self.dark
            .is_some_and(|d| d.asked && now.saturating_duration_since(d.since) < BLANK_MOTION_GRACE)
    }

    /// Decides whether a key event stays away from chords and clients. Call it before
    /// [`Self::wake`]: a press on a dark screen is swallowed.
    pub fn swallow_key(&mut self, xkb_keycode: u32, pressed: bool) -> bool {
        swallow(
            &mut self.swallowed_keys,
            xkb_keycode,
            pressed,
            self.dark.is_some(),
        )
    }

    /// As [`Self::swallow_key`], for keys no chord claimed: also swallows a key typed while a
    /// swallowed modifier is still held.
    pub fn swallow_client_key(&mut self, xkb_keycode: u32, pressed: bool) -> bool {
        let modified = self.swallowed_keys.iter().any(|k| is_modifier(*k));
        swallow(
            &mut self.swallowed_keys,
            xkb_keycode,
            pressed,
            self.dark.is_some() || modified,
        )
    }

    /// As [`Self::swallow_key`], for a pointer button.
    pub fn swallow_button(&mut self, button: u32, pressed: bool) -> bool {
        swallow(
            &mut self.swallowed_buttons,
            button,
            pressed,
            self.dark.is_some(),
        )
    }
}

/// Tracks `code` in `held`: a press is swallowed if `swallow_press`, a release if its press was.
fn swallow(held: &mut Vec<u32>, code: u32, pressed: bool, swallow_press: bool) -> bool {
    let known = held.iter().position(|c| *c == code);
    if let Some(i) = known {
        held.swap_remove(i);
    }
    if pressed {
        if swallow_press {
            held.push(code);
        }
        swallow_press
    } else {
        known.is_some()
    }
}

/// Notices that the machine slept: the boot clock advances during suspend and hibernation, the
/// monotonic clock does not.
#[derive(Debug, Default)]
pub struct SuspendWatch {
    slept: Option<Duration>,
}

impl SuspendWatch {
    /// Compares both clocks; `true` once after each sleep longer than a second.
    pub fn resumed(&mut self, boot: Duration, monotonic: Duration) -> bool {
        let slept = boot.saturating_sub(monotonic);
        let before = self.slept.replace(slept);
        before.is_some_and(|b| slept.saturating_sub(b) > SUSPEND_JUMP)
    }
}

#[cfg(test)]
mod tests {
    use trellis_proto::stay_awake::StayAwakeLevel::{Idle, Off, Sleep};

    use super::*;
    use crate::awake_battery::{BatteryEvent, BatteryReading, BatteryRule, BatteryValve};

    const fn s(secs: u64) -> Duration {
        Duration::from_secs(secs)
    }

    const POLICY: ScreenPowerPolicy = ScreenPowerPolicy {
        off_when_locked: Some(s(30)),
        off_when_idle: Some(s(120)),
        off_when_awake: Some(s(600)),
    };

    fn enabled(now: Instant) -> ScreenPower {
        let mut screen = ScreenPower::new(now);
        screen.enable();
        screen
    }

    const fn session(locked: bool, level: StayAwakeLevel, last_input: Instant) -> SessionFacts {
        SessionFacts {
            locked,
            lock_pending: false,
            level,
            last_input,
        }
    }

    #[test]
    fn the_defaults_darken_the_lock_screen_and_the_awake_desktop_but_not_the_idle_one() {
        let policy = ScreenPowerPolicy::from_config(&PrivacyConfig::default());
        assert_eq!(policy.off_when_locked, Some(s(30)));
        assert_eq!(policy.off_when_idle, None);
        assert_eq!(policy.off_when_awake, Some(s(600)));
        let privacy = PrivacyConfig {
            screen_off_locked_secs: 0,
            screen_off_idle_secs: 7,
            screen_off_awake_secs: 0,
            ..PrivacyConfig::default()
        };
        let policy = ScreenPowerPolicy::from_config(&privacy);
        assert_eq!(policy.off_when_locked, None);
        assert_eq!(policy.off_when_idle, Some(s(7)));
        assert_eq!(policy.off_when_awake, None);
        let never = ScreenFacts {
            locked: false,
            app_inhibitor: false,
            level: Sleep,
            idle: s(1_000_000),
        };
        assert!(!policy.screens_off(never), "0 means never");
    }

    /// Level × app inhibitor × locked × battery: the idle time at which the screen goes dark
    /// (`None`: never) and whether it wakes locked.
    #[test]
    fn policy_table() {
        const LOW: BatteryReading = BatteryReading {
            pct: 9,
            discharging: true,
        };
        const LOW_ON_AC: BatteryReading = BatteryReading {
            pct: 9,
            discharging: false,
        };
        let rule = BatteryRule {
            warn_pct: 15,
            release_pct: 10,
        };
        for battery in [None, Some(LOW_ON_AC), Some(LOW)] {
            for (level, app, locked, dark_at, locked_wake) in [
                (Off, false, false, Some(120), true),
                (Off, true, false, None, true),
                (Off, false, true, Some(30), true),
                (Off, true, true, Some(30), true),
                (Idle, false, false, Some(600), false),
                (Idle, true, false, None, false),
                (Idle, false, true, Some(30), true),
                (Idle, true, true, Some(30), true),
                (Sleep, false, false, Some(600), false),
                (Sleep, true, false, None, false),
                (Sleep, false, true, Some(30), true),
                (Sleep, true, true, Some(30), true),
            ] {
                let mut valve = BatteryValve::default();
                let released = level.blocks_sleep()
                    && (0..3).any(|_| {
                        matches!(
                            valve.observe(rule, battery),
                            Some(BatteryEvent::Released { .. })
                        )
                    });
                assert_eq!(released, level == Sleep && battery == Some(LOW));
                // A release drops to off, so the row for `Off` applies from then on.
                let (level, dark_at, locked_wake) = if released {
                    let at = match (locked, app) {
                        (true, _) => Some(30),
                        (false, true) => None,
                        (false, false) => Some(120),
                    };
                    (Off, at, true)
                } else {
                    (level, dark_at, locked_wake)
                };
                let off = |idle| {
                    POLICY.screens_off(ScreenFacts {
                        locked,
                        app_inhibitor: app,
                        level,
                        idle: s(idle),
                    })
                };
                let row = format!("{level:?} app={app} locked={locked} {battery:?}");
                match dark_at {
                    Some(at) => assert!(!off(at - 1) && off(at), "{row}"),
                    None => assert!(!off(1_000_000), "{row}"),
                }
                assert_eq!(wakes_locked(locked, level), locked_wake, "{row}");
            }
        }
    }

    #[test]
    fn a_disabled_backend_never_goes_dark_or_locks() {
        let t = Instant::now();
        let mut screen = ScreenPower::new(t);
        assert!(!screen.blank(t));
        assert!(!screen.tick(POLICY, session(true, Off, t), t + s(9999)));
        assert!(!screen.is_dark());
        assert!(!screen.swallow_key(38, true));
    }

    #[test]
    fn stay_awake_goes_dark_without_locking_until_it_is_turned_off() {
        let t = Instant::now();
        let mut screen = enabled(t);
        assert!(!screen.tick(POLICY, session(false, Sleep, t), t + s(599)));
        assert!(!screen.is_dark());
        assert!(!screen.tick(POLICY, session(false, Sleep, t), t + s(600)));
        assert!(screen.is_dark());
        // The battery valve (or `trellis-awake off`) ends stay-awake: still dark, now locked.
        screen.restart_idle(t + s(700));
        assert!(screen.tick(POLICY, session(false, Off, t), t + s(700)));
        assert!(screen.is_dark());
        assert!(!screen.tick(POLICY, session(false, Off, t), t + s(709)));
        assert!(
            screen.tick(POLICY, session(false, Off, t), t + s(710)),
            "asked again while the locker has not locked"
        );
        assert!(!screen.tick(POLICY, session(true, Off, t), t + s(800)));
        assert!(screen.wake(t + s(801)));
        assert!(!screen.is_dark() && !screen.wake(t + s(801)));
    }

    #[test]
    fn a_plain_idle_screen_off_asks_for_one_lock() {
        let t = Instant::now();
        let mut screen = enabled(t);
        assert!(!screen.tick(POLICY, session(false, Off, t), t + s(119)));
        assert!(screen.tick(POLICY, session(false, Off, t), t + s(120)));
        // If the idle lock fired in the same tick, no second locker is started.
        let mut screen = enabled(t);
        let pending = SessionFacts {
            lock_pending: true,
            ..session(false, Off, t)
        };
        assert!(!screen.tick(POLICY, pending, t + s(120)));
        assert!(screen.is_dark());
        assert!(screen.tick(POLICY, pending, t + s(130)), "but it retries");
    }

    #[test]
    fn an_app_inhibitor_lights_an_idle_dark_screen_but_not_a_requested_one() {
        let t = Instant::now();
        let mut screen = enabled(t);
        screen.tick(POLICY, session(false, Idle, t), t + s(600));
        assert!(screen.is_dark());
        screen.set_app_inhibitor(true, t + s(601));
        screen.tick(POLICY, session(false, Idle, t), t + s(601));
        assert!(!screen.is_dark());
        // When the video ends the whole timeout runs again.
        screen.set_app_inhibitor(false, t + s(5000));
        screen.tick(POLICY, session(false, Idle, t), t + s(5599));
        assert!(!screen.is_dark());
        screen.tick(POLICY, session(false, Idle, t), t + s(5600));
        assert!(screen.is_dark());

        screen.set_app_inhibitor(true, t + s(6000));
        assert!(screen.blank(t + s(6000)));
        screen.tick(POLICY, session(false, Idle, t), t + s(6001));
        assert!(screen.is_dark(), "`blank` wins over a playing video");
    }

    #[test]
    fn only_the_motion_right_after_blank_is_ignored() {
        let t = Instant::now();
        let mut screen = enabled(t);
        assert!(!screen.ignores_motion(t));
        screen.blank(t);
        assert!(screen.ignores_motion(t + Duration::from_millis(499)));
        assert!(!screen.ignores_motion(t + BLANK_MOTION_GRACE));
        screen.wake(t);
        screen.tick(POLICY, session(false, Idle, t), t + s(600));
        assert!(screen.is_dark() && !screen.ignores_motion(t + s(600)));
    }

    #[test]
    fn the_waking_key_is_swallowed_with_its_release_and_with_what_it_modifies() {
        const A: u32 = 38;
        const LEFT_CTRL: u32 = 37;
        let t = Instant::now();
        let mut screen = enabled(t);
        // A key pressed before the screen went dark is released normally.
        assert!(!screen.swallow_key(A, true));
        screen.blank(t);
        assert!(!screen.swallow_key(A, false));

        assert!(screen.swallow_key(LEFT_CTRL, true));
        screen.wake(t);
        assert!(!screen.swallow_key(A, true), "a chord may use it");
        assert!(screen.swallow_client_key(A, true), "a client may not");
        assert!(screen.swallow_client_key(LEFT_CTRL, false));
        assert!(screen.swallow_client_key(A, false));
        assert!(!screen.swallow_client_key(A, true));
        assert!(!screen.swallow_client_key(A, false));

        screen.blank(t);
        assert!(screen.swallow_button(0x110, true));
        assert!(screen.swallow_key(LEFT_CTRL, true));
        screen.wake(t);
        screen.forget_swallowed();
        assert!(!screen.swallow_client_key(A, true));
        assert!(!screen.swallow_button(0x110, false));
    }

    #[test]
    fn a_resume_is_seen_once_and_clock_noise_is_not() {
        let mut watch = SuspendWatch::default();
        assert!(!watch.resumed(s(5000), s(1000)), "slept before we started");
        assert!(!watch.resumed(s(5001), s(1001)));
        assert!(!watch.resumed(s(5003), s(1002)), "one second is noise");
        assert!(watch.resumed(s(9003), s(1003)));
        assert!(!watch.resumed(s(9004), s(1004)));
    }
}
