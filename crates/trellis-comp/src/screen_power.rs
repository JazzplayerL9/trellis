//! When the displays power off: after a while on the lock screen, or (opt-in) after a while
//! idle on the desktop. Any input powers them back on.
//!
//! This is swayidle's `timeout 30 'swaymsg "output * power off"' resume '… power on'` paired
//! with swaylock, built in: the compositor already knows both the lock state and the last
//! input, so no idle daemon is needed. Powering off is DPMS through DRM (`DrmSurface::clear`,
//! which disables the CRTC's planes and sets DPMS off); the next queued frame turns the output
//! back on (smithay 0.7 `backend::drm::surface`).

use std::time::Duration;

use trellis_proto::config::PrivacyConfig;

/// The configured timeouts; `None` disables one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScreenPowerPolicy {
    /// Idle time on the lock screen before powering off.
    pub off_when_locked: Option<Duration>,
    /// Idle time on the unlocked desktop before powering off.
    pub off_when_idle: Option<Duration>,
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
        }
    }

    /// Whether the displays should be off after `idle` without input.
    #[must_use]
    pub fn screens_off(&self, locked: bool, idle: Duration) -> bool {
        let limit = if locked {
            self.off_when_locked
        } else {
            self.off_when_idle
        };
        limit.is_some_and(|limit| idle >= limit)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_lock_screen_goes_dark_after_its_timeout_and_the_desktop_only_if_asked() {
        let policy = ScreenPowerPolicy::from_config(&PrivacyConfig::default());
        let s = Duration::from_secs;
        assert!(!policy.screens_off(true, s(29)));
        assert!(policy.screens_off(true, s(30)));
        assert!(
            !policy.screens_off(false, s(100_000)),
            "unlocked: off by default"
        );

        let privacy = PrivacyConfig {
            screen_off_locked_secs: 0,
            screen_off_idle_secs: 600,
            ..PrivacyConfig::default()
        };
        let policy = ScreenPowerPolicy::from_config(&privacy);
        assert!(
            !policy.screens_off(true, s(100_000)),
            "locked timeout disabled"
        );
        assert!(!policy.screens_off(false, s(599)));
        assert!(policy.screens_off(false, s(600)));
    }
}
