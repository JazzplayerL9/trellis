//! Audio, power, and zero-flash `systemd-logind` sleep-lock State Graph contracts.
//!
//! This module defines:
//! - [`AudioState`]: `PipeWire` default sink/source volume, mute flags, and active microphone
//!   capture stream count (allowing Privacy Blackout verification).
//! - [`PowerState`]: `UPower` battery/AC/lid telemetry and `power-profiles-daemon` mode.
//! - [`SleepLockMachine`]: Pure, deterministic state machine implementing the zero-flash
//!   suspend-and-lock handshake between `systemd-logind` (`Inhibit("sleep", ..., "delay")` +
//!   `PrepareForSleep(bool)`), `ext-session-lock-v1`, and `PrivacyGate`.
//!
//! Because [`SleepLockMachine`] performs no D-Bus or Wayland I/O directly and instead returns
//! explicit [`SleepLockDirective`]s, every edge case (resume while locked, timeout before lock
//! commit, missed suspend signal, spurious unlock mid-suspend) can be tested adversarially and
//! mutation-tested to 100%.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Maximum permitted software audio volume percentage (150% over-amplification cap).
pub const MAX_AUDIO_VOLUME_PCT: u16 = 150;

/// Maximum battery percentage (`100%`).
pub const MAX_BATTERY_PCT: u8 = 100;

/// Reactive `PipeWire` audio summary exposed in the State Graph (`audio.*`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AudioState {
    /// Human-readable default output sink name, if available.
    pub default_sink_name: Option<String>,
    /// Default output sink volume percentage (`0..=150`).
    pub sink_volume_pct: u16,
    /// Whether the default output sink is muted.
    pub sink_muted: bool,
    /// Human-readable default input source (microphone) name, if available.
    pub default_source_name: Option<String>,
    /// Default input source volume percentage (`0..=150`).
    pub source_volume_pct: u16,
    /// Whether the default input source (microphone) is muted.
    pub source_muted: bool,
    /// Number of active `PipeWire` audio capture streams currently reading a microphone.
    pub active_capture_streams: u32,
}

impl AudioState {
    /// Returns a normalized copy with sink and source volumes clamped to `0..=150`.
    #[must_use]
    pub fn clamped(mut self) -> Self {
        self.sink_volume_pct = self.sink_volume_pct.min(MAX_AUDIO_VOLUME_PCT);
        self.source_volume_pct = self.source_volume_pct.min(MAX_AUDIO_VOLUME_PCT);
        self
    }

    /// Returns `true` if a microphone is currently unmuted with at least one active capture stream.
    #[must_use]
    pub const fn is_mic_hot(&self) -> bool {
        !self.source_muted && self.active_capture_streams > 0
    }
}

/// Active `power-profiles-daemon` tuning mode.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PowerProfile {
    /// Reduced frequency/power envelope for maximum battery endurance.
    PowerSaver,
    /// Default balanced desktop tuning.
    #[default]
    Balanced,
    /// High-performance thermal/clock envelope.
    Performance,
}

/// Battery charging state reported by `UPower`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum BatteryStatus {
    /// Desktop without a battery, or `UPower` telemetry unavailable.
    #[default]
    Unknown,
    /// Battery is actively charging.
    Charging,
    /// Running on battery power.
    Discharging,
    /// Battery is completely charged.
    Full,
    /// Connected to AC with charging paused (e.g., charge threshold reached).
    NotCharging,
}

/// Reactive power and thermal-profile summary exposed in the State Graph (`power.*`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PowerState {
    /// Battery charge percentage (`0..=100`), or `None` on battery-less desktops.
    pub battery_pct: Option<u8>,
    /// Current battery charging status.
    pub battery_status: BatteryStatus,
    /// Whether external AC power is connected.
    pub on_ac_power: bool,
    /// Whether a laptop lid switch currently reports closed.
    pub lid_closed: bool,
    /// Currently active `power-profiles-daemon` profile.
    pub profile: PowerProfile,
}

impl PowerState {
    /// Returns a normalized copy with `battery_pct` clamped to `0..=100`.
    #[must_use]
    pub fn clamped(mut self) -> Self {
        if let Some(pct) = self.battery_pct {
            self.battery_pct = Some(pct.min(MAX_BATTERY_PCT));
        }
        self
    }
}

/// Lifecycle phase of the zero-flash suspend-and-lock state machine.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SleepLockPhase {
    /// Normal interactive desktop session.
    #[default]
    Unlocked,
    /// `PrepareForSleep(true)` arrived; waiting for `ext-session-lock-v1` frame commit
    /// before releasing the `systemd-logind` sleep `delay` inhibitor.
    LockingForSleep,
    /// Delay inhibitor released; kernel is suspending or suspended while locked.
    Suspended,
    /// Session is locked (via manual hotkey, idle timeout, or wake from suspend).
    Locked,
}

/// Input event delivered into [`SleepLockMachine::handle_event`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum SleepLockEvent {
    /// `trellis-supervisor` successfully acquired a `systemd-logind` sleep `delay` inhibitor FD.
    InhibitorAcquired,
    /// User pressed the lock hotkey or `ext-idle-notify-v1` crossed the lock threshold.
    ManualLockRequested,
    /// `org.freedesktop.login1.Manager::PrepareForSleep(bool)` signal arrived.
    PrepareForSleep {
        /// `true` immediately before suspend; `false` immediately after resume.
        going_to_sleep: bool,
    },
    /// Compositor confirmed that `ext-session-lock-v1` committed a lock surface frame.
    LockSurfaceCommitted,
    /// Safety timer elapsed (approaching `InhibitDelayMaxSec`) before the locker painted.
    DelayTimeoutExpired,
    /// User successfully authenticated via PAM or `fprintd`.
    UnlockSucceeded,
    /// The `logind` delay inhibitor FD was dropped (signal stream ended) or could not be
    /// (re)acquired. The machine must stop believing it holds one, so the next interactive
    /// transition requests a fresh inhibitor instead of suspending without the delay.
    InhibitorLost,
}

/// Side-effect directive emitted by [`SleepLockMachine::handle_event`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SleepLockDirective {
    /// Immediately engage `PrivacyGate`'s screen-lock trigger (hard blackout).
    EngageScreenLockPrivacy,
    /// Clear `PrivacyGate`'s screen-lock trigger (preserving any user-hotkey blackout).
    ReleaseScreenLockPrivacy,
    /// Activate `ext-session-lock-v1` output blanking and spawn/present the locker surface.
    ActivateSessionLock,
    /// Tear down `ext-session-lock-v1` after successful authentication.
    DeactivateSessionLock,
    /// Acquire a fresh `systemd-logind` `Inhibit("sleep", ..., "delay")` file descriptor.
    AcquireSleepInhibitor,
    /// Close the held sleep `delay` inhibitor FD so the kernel may suspend.
    ReleaseSleepInhibitor,
}

/// Pure, deterministic state machine coordinating `systemd-logind`, `ext-session-lock-v1`,
/// and `PrivacyGate` to prevent unlocked desktop frames from ever flashing on wake.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SleepLockMachine {
    phase: SleepLockPhase,
    inhibitor_held: bool,
    lock_surface_ready: bool,
}

impl SleepLockMachine {
    /// Creates a new [`SleepLockMachine`] starting in [`SleepLockPhase::Unlocked`] without
    /// a held sleep inhibitor yet.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            phase: SleepLockPhase::Unlocked,
            inhibitor_held: false,
            lock_surface_ready: false,
        }
    }

    /// Creates a new [`SleepLockMachine`] starting in [`SleepLockPhase::Unlocked`] with
    /// an already-acquired `logind` sleep `delay` inhibitor.
    #[must_use]
    pub const fn with_active_inhibitor() -> Self {
        Self {
            phase: SleepLockPhase::Unlocked,
            inhibitor_held: true,
            lock_surface_ready: false,
        }
    }

    /// Returns the current [`SleepLockPhase`].
    #[must_use]
    pub const fn phase(&self) -> SleepLockPhase {
        self.phase
    }

    /// Returns `true` if a `systemd-logind` sleep `delay` inhibitor is currently held.
    #[must_use]
    pub const fn inhibitor_held(&self) -> bool {
        self.inhibitor_held
    }

    /// Returns `true` if the compositor has confirmed a painted `ext-session-lock-v1` frame.
    #[must_use]
    pub const fn lock_surface_ready(&self) -> bool {
        self.lock_surface_ready
    }

    /// Returns `true` whenever the session must be treated as locked (fail-closed across
    /// `LockingForSleep`, `Suspended`, and `Locked`).
    #[must_use]
    pub const fn is_screen_locked(&self) -> bool {
        !matches!(self.phase, SleepLockPhase::Unlocked)
    }

    /// Advances the state machine on `event` and returns the ordered [`SleepLockDirective`]s
    /// that the host daemon (`trellis-supervisor` / `trellis-comp`) must execute.
    pub fn handle_event(&mut self, event: SleepLockEvent) -> Vec<SleepLockDirective> {
        match event {
            SleepLockEvent::InhibitorAcquired => self.on_inhibitor_acquired(),
            SleepLockEvent::ManualLockRequested => self.on_manual_lock(),
            SleepLockEvent::PrepareForSleep {
                going_to_sleep: true,
            } => self.on_prepare_sleep_enter(),
            SleepLockEvent::PrepareForSleep {
                going_to_sleep: false,
            } => self.on_prepare_sleep_resume(),
            SleepLockEvent::LockSurfaceCommitted => self.on_lock_surface_committed(),
            SleepLockEvent::DelayTimeoutExpired => self.on_delay_timeout(),
            SleepLockEvent::UnlockSucceeded => self.on_unlock_succeeded(),
            SleepLockEvent::InhibitorLost => {
                self.inhibitor_held = false;
                Vec::new()
            }
        }
    }

    fn on_inhibitor_acquired(&mut self) -> Vec<SleepLockDirective> {
        if self.phase == SleepLockPhase::Suspended {
            // An async inhibitor acquisition completed after we already entered Suspended;
            // release it immediately so we do not stall suspend.
            self.inhibitor_held = false;
            return vec![SleepLockDirective::ReleaseSleepInhibitor];
        }
        self.inhibitor_held = true;
        Vec::new()
    }

    fn on_manual_lock(&mut self) -> Vec<SleepLockDirective> {
        if self.phase != SleepLockPhase::Unlocked {
            return Vec::new();
        }
        self.phase = SleepLockPhase::Locked;
        self.lock_surface_ready = false;
        vec![
            SleepLockDirective::EngageScreenLockPrivacy,
            SleepLockDirective::ActivateSessionLock,
        ]
    }

    fn on_prepare_sleep_enter(&mut self) -> Vec<SleepLockDirective> {
        match self.phase {
            SleepLockPhase::Unlocked => {
                self.phase = SleepLockPhase::LockingForSleep;
                self.lock_surface_ready = false;
                vec![
                    SleepLockDirective::EngageScreenLockPrivacy,
                    SleepLockDirective::ActivateSessionLock,
                ]
            }
            SleepLockPhase::Locked => {
                if self.lock_surface_ready {
                    self.phase = SleepLockPhase::Suspended;
                    self.release_inhibitor_if_held()
                } else {
                    self.phase = SleepLockPhase::LockingForSleep;
                    Vec::new()
                }
            }
            SleepLockPhase::LockingForSleep | SleepLockPhase::Suspended => Vec::new(),
        }
    }

    fn on_lock_surface_committed(&mut self) -> Vec<SleepLockDirective> {
        match self.phase {
            SleepLockPhase::LockingForSleep => {
                self.lock_surface_ready = true;
                self.phase = SleepLockPhase::Suspended;
                self.release_inhibitor_if_held()
            }
            SleepLockPhase::Locked => {
                self.lock_surface_ready = true;
                Vec::new()
            }
            SleepLockPhase::Unlocked | SleepLockPhase::Suspended => Vec::new(),
        }
    }

    fn on_delay_timeout(&mut self) -> Vec<SleepLockDirective> {
        if self.phase != SleepLockPhase::LockingForSleep {
            return Vec::new();
        }
        // Fail closed: remain locked with Privacy Blackout active even if locker paint timed out.
        self.phase = SleepLockPhase::Suspended;
        self.release_inhibitor_if_held()
    }

    fn on_prepare_sleep_resume(&mut self) -> Vec<SleepLockDirective> {
        match self.phase {
            SleepLockPhase::Suspended | SleepLockPhase::LockingForSleep => {
                self.phase = SleepLockPhase::Locked;
                self.request_inhibitor_if_missing().into_iter().collect()
            }
            SleepLockPhase::Locked => self.request_inhibitor_if_missing().into_iter().collect(),
            SleepLockPhase::Unlocked => {
                // Defensive fail-closed: if we resumed without seeing PrepareForSleep(true),
                // lock immediately so the desktop cannot sit unlocked after wake.
                self.phase = SleepLockPhase::Locked;
                self.lock_surface_ready = false;
                let mut directives = vec![
                    SleepLockDirective::EngageScreenLockPrivacy,
                    SleepLockDirective::ActivateSessionLock,
                ];
                directives.extend(self.request_inhibitor_if_missing());
                directives
            }
        }
    }

    fn on_unlock_succeeded(&mut self) -> Vec<SleepLockDirective> {
        if self.phase != SleepLockPhase::Locked {
            return Vec::new();
        }
        self.phase = SleepLockPhase::Unlocked;
        self.lock_surface_ready = false;
        let mut directives = vec![
            SleepLockDirective::DeactivateSessionLock,
            SleepLockDirective::ReleaseScreenLockPrivacy,
        ];
        directives.extend(self.request_inhibitor_if_missing());
        directives
    }

    fn release_inhibitor_if_held(&mut self) -> Vec<SleepLockDirective> {
        if self.inhibitor_held {
            self.inhibitor_held = false;
            vec![SleepLockDirective::ReleaseSleepInhibitor]
        } else {
            Vec::new()
        }
    }

    const fn request_inhibitor_if_missing(&self) -> Option<SleepLockDirective> {
        if self.inhibitor_held {
            None
        } else {
            Some(SleepLockDirective::AcquireSleepInhibitor)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NONE: &[SleepLockDirective] = &[];

    #[test]
    fn lost_inhibitor_is_forgotten_and_requested_again_on_unlock() {
        let mut sm = SleepLockMachine::default();
        let _ = sm.handle_event(SleepLockEvent::InhibitorAcquired);
        assert!(sm.inhibitor_held());
        assert_eq!(sm.handle_event(SleepLockEvent::InhibitorLost), Vec::new());
        assert!(
            !sm.inhibitor_held(),
            "a dropped FD must not still count as held"
        );
        let _ = sm.handle_event(SleepLockEvent::ManualLockRequested);
        let after_unlock = sm.handle_event(SleepLockEvent::UnlockSucceeded);
        assert!(
            after_unlock.contains(&SleepLockDirective::AcquireSleepInhibitor),
            "unlock must request a fresh inhibitor: {after_unlock:?}"
        );
    }

    #[test]
    fn audio_and_power_clamping_and_mic_hot_indicator() {
        let audio = AudioState {
            default_sink_name: Some("HDMI".to_owned()),
            sink_volume_pct: 999,
            sink_muted: false,
            default_source_name: Some("USB Mic".to_owned()),
            source_volume_pct: 200,
            source_muted: false,
            active_capture_streams: 1,
        }
        .clamped();
        assert_eq!(audio.sink_volume_pct, MAX_AUDIO_VOLUME_PCT);
        assert_eq!(audio.source_volume_pct, MAX_AUDIO_VOLUME_PCT);
        assert!(audio.is_mic_hot());

        let muted_audio = AudioState {
            source_muted: true,
            ..audio.clone()
        };
        assert!(!muted_audio.is_mic_hot());

        let idle_mic = AudioState {
            active_capture_streams: 0,
            ..audio
        };
        assert!(!idle_mic.is_mic_hot());

        let power = PowerState {
            battery_pct: Some(140),
            battery_status: BatteryStatus::Charging,
            on_ac_power: true,
            lid_closed: false,
            profile: PowerProfile::Performance,
        }
        .clamped();
        assert_eq!(power.battery_pct, Some(MAX_BATTERY_PCT));

        let desktop_power = PowerState::default().clamped();
        assert_eq!(desktop_power.battery_pct, None);
    }

    #[test]
    fn zero_flash_suspend_and_resume_lifecycle() {
        let mut sm = SleepLockMachine::new();
        assert_eq!(sm.phase(), SleepLockPhase::Unlocked);
        assert!(!sm.inhibitor_held());
        assert!(!sm.is_screen_locked());
        assert!(!sm.lock_surface_ready());

        // Acquire initial delay inhibitor.
        assert_eq!(sm.handle_event(SleepLockEvent::InhibitorAcquired), NONE);
        assert!(sm.inhibitor_held());

        // Step 1: logind signals PrepareForSleep(true).
        // Must engage privacy + session lock, and KEEP inhibitor held until lock surface paints!
        let d1 = sm.handle_event(SleepLockEvent::PrepareForSleep {
            going_to_sleep: true,
        });
        assert_eq!(
            d1,
            vec![
                SleepLockDirective::EngageScreenLockPrivacy,
                SleepLockDirective::ActivateSessionLock,
            ]
        );
        assert_eq!(sm.phase(), SleepLockPhase::LockingForSleep);
        assert!(sm.inhibitor_held());
        assert!(sm.is_screen_locked());
        assert!(!sm.lock_surface_ready());

        // Duplicate PrepareForSleep(true) and premature UnlockSucceeded are ignored.
        assert_eq!(
            sm.handle_event(SleepLockEvent::PrepareForSleep {
                going_to_sleep: true
            }),
            NONE
        );
        assert_eq!(sm.handle_event(SleepLockEvent::UnlockSucceeded), NONE);
        assert!(sm.is_screen_locked());

        // Step 2: Compositor commits lock surface frame -> release sleep inhibitor!
        let d2 = sm.handle_event(SleepLockEvent::LockSurfaceCommitted);
        assert_eq!(d2, vec![SleepLockDirective::ReleaseSleepInhibitor]);
        assert_eq!(sm.phase(), SleepLockPhase::Suspended);
        assert!(!sm.inhibitor_held());
        assert!(sm.is_screen_locked());
        assert!(sm.lock_surface_ready());

        // Cannot unlock while Suspended.
        assert_eq!(sm.handle_event(SleepLockEvent::UnlockSucceeded), NONE);
        assert_eq!(sm.phase(), SleepLockPhase::Suspended);

        // Late inhibitor acquisition while Suspended is immediately released.
        assert_eq!(
            sm.handle_event(SleepLockEvent::InhibitorAcquired),
            vec![SleepLockDirective::ReleaseSleepInhibitor]
        );
        assert!(!sm.inhibitor_held());

        // Step 3: Resume from suspend -> stay strictly Locked, re-acquire delay inhibitor!
        let d3 = sm.handle_event(SleepLockEvent::PrepareForSleep {
            going_to_sleep: false,
        });
        assert_eq!(d3, vec![SleepLockDirective::AcquireSleepInhibitor]);
        assert_eq!(sm.phase(), SleepLockPhase::Locked);
        assert!(sm.is_screen_locked());

        assert_eq!(sm.handle_event(SleepLockEvent::InhibitorAcquired), NONE);
        assert!(sm.inhibitor_held());

        // Step 4: PAM/fprintd authenticates -> unlock & clear screen-lock privacy trigger.
        let d4 = sm.handle_event(SleepLockEvent::UnlockSucceeded);
        assert_eq!(
            d4,
            vec![
                SleepLockDirective::DeactivateSessionLock,
                SleepLockDirective::ReleaseScreenLockPrivacy,
            ]
        );
        assert_eq!(sm.phase(), SleepLockPhase::Unlocked);
        assert!(!sm.is_screen_locked());
        assert!(!sm.lock_surface_ready());
        assert!(sm.inhibitor_held());
    }

    #[test]
    fn manual_lock_then_suspend_releases_immediately_only_if_surface_committed() {
        // Case A: Manual lock already committed before sleep -> immediate release.
        let mut sm = SleepLockMachine::with_active_inhibitor();
        assert_eq!(
            sm.handle_event(SleepLockEvent::ManualLockRequested),
            vec![
                SleepLockDirective::EngageScreenLockPrivacy,
                SleepLockDirective::ActivateSessionLock,
            ]
        );
        assert_eq!(sm.phase(), SleepLockPhase::Locked);
        assert_eq!(sm.handle_event(SleepLockEvent::ManualLockRequested), NONE);
        assert_eq!(sm.handle_event(SleepLockEvent::LockSurfaceCommitted), NONE);
        assert!(sm.lock_surface_ready());

        let on_sleep = sm.handle_event(SleepLockEvent::PrepareForSleep {
            going_to_sleep: true,
        });
        assert_eq!(on_sleep, vec![SleepLockDirective::ReleaseSleepInhibitor]);
        assert_eq!(sm.phase(), SleepLockPhase::Suspended);
        assert!(!sm.inhibitor_held());

        // Case B: Manual lock has NOT yet painted when PrepareForSleep(true) arrives -> wait!
        let mut sm2 = SleepLockMachine::with_active_inhibitor();
        let _ = sm2.handle_event(SleepLockEvent::ManualLockRequested);
        assert!(!sm2.lock_surface_ready());
        let on_sleep2 = sm2.handle_event(SleepLockEvent::PrepareForSleep {
            going_to_sleep: true,
        });
        assert_eq!(on_sleep2, NONE);
        assert_eq!(sm2.phase(), SleepLockPhase::LockingForSleep);
        assert!(sm2.inhibitor_held());

        // Timeout expires before paint -> fail closed (stay locked/suspended) & release inhibitor.
        let on_timeout = sm2.handle_event(SleepLockEvent::DelayTimeoutExpired);
        assert_eq!(on_timeout, vec![SleepLockDirective::ReleaseSleepInhibitor]);
        assert_eq!(sm2.phase(), SleepLockPhase::Suspended);
        assert!(sm2.is_screen_locked());
        assert!(!sm2.inhibitor_held());
    }

    #[test]
    fn fail_closed_on_unexpected_resume_while_unlocked_and_spurious_events() {
        let mut sm = SleepLockMachine::new();
        // Spurious events in Unlocked are ignored cleanly.
        assert_eq!(sm.handle_event(SleepLockEvent::LockSurfaceCommitted), NONE);
        assert_eq!(sm.handle_event(SleepLockEvent::DelayTimeoutExpired), NONE);
        assert_eq!(sm.handle_event(SleepLockEvent::UnlockSucceeded), NONE);

        // Missed PrepareForSleep(true), received PrepareForSleep(false) while Unlocked -> LOCK!
        let directives = sm.handle_event(SleepLockEvent::PrepareForSleep {
            going_to_sleep: false,
        });
        assert_eq!(
            directives,
            vec![
                SleepLockDirective::EngageScreenLockPrivacy,
                SleepLockDirective::ActivateSessionLock,
                SleepLockDirective::AcquireSleepInhibitor,
            ]
        );
        assert_eq!(sm.phase(), SleepLockPhase::Locked);
        assert!(sm.is_screen_locked());

        // Resume while already Locked and without inhibitor requests inhibitor again.
        assert_eq!(
            sm.handle_event(SleepLockEvent::PrepareForSleep {
                going_to_sleep: false,
            }),
            vec![SleepLockDirective::AcquireSleepInhibitor]
        );

        // Unlock without inhibitor held also requests a fresh inhibitor.
        assert_eq!(
            sm.handle_event(SleepLockEvent::UnlockSucceeded),
            vec![
                SleepLockDirective::DeactivateSessionLock,
                SleepLockDirective::ReleaseScreenLockPrivacy,
                SleepLockDirective::AcquireSleepInhibitor,
            ]
        );
        assert_eq!(sm.phase(), SleepLockPhase::Unlocked);
    }

    #[test]
    fn sleep_without_inhibitor_still_transitions_cleanly_without_spurious_release() {
        let mut sm = SleepLockMachine::new();
        let d1 = sm.handle_event(SleepLockEvent::PrepareForSleep {
            going_to_sleep: true,
        });
        assert_eq!(
            d1,
            vec![
                SleepLockDirective::EngageScreenLockPrivacy,
                SleepLockDirective::ActivateSessionLock,
            ]
        );
        // No inhibitor held -> LockSurfaceCommitted transitions to Suspended without emitting Release.
        assert_eq!(sm.handle_event(SleepLockEvent::LockSurfaceCommitted), NONE);
        assert_eq!(sm.phase(), SleepLockPhase::Suspended);
        // Spurious LockSurfaceCommitted in Suspended is ignored.
        assert_eq!(sm.handle_event(SleepLockEvent::LockSurfaceCommitted), NONE);

        // Resume while inhibitor was somehow already held does not emit duplicate Acquire.
        let mut sm2 = SleepLockMachine::with_active_inhibitor();
        let _ = sm2.handle_event(SleepLockEvent::ManualLockRequested);
        assert_eq!(
            sm2.handle_event(SleepLockEvent::PrepareForSleep {
                going_to_sleep: false
            }),
            NONE
        );
    }
}
