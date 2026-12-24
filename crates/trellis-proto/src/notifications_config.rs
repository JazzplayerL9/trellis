//! `[notifications]`: the shell's desktop notification popups.
//!
//! `trellis-shell` implements `org.freedesktop.Notifications` itself. This section turns that
//! off (to run `mako` or `dunst` instead) and sets how long popups stay, where they stack, and
//! how many are shown at once. The timeout applies to notifications that do not ask for one;
//! critical ones always stay until dismissed.
//!
//! ```toml
//! [notifications]
//! enabled = true
//! timeout_secs = 6
//! position = "top_right"   # top_left, bottom_right, bottom_left
//! max_visible = 5
//! ```

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::error::ProtoError;

/// Default [`NotificationsConfig::timeout_secs`].
pub const DEFAULT_NOTIFICATION_TIMEOUT_SECS: u16 = 6;
/// Largest accepted [`NotificationsConfig::timeout_secs`] (ten minutes).
pub const MAX_NOTIFICATION_TIMEOUT_SECS: u16 = 600;
/// Default [`NotificationsConfig::max_visible`].
pub const DEFAULT_NOTIFICATIONS_VISIBLE: u8 = 5;
/// Largest accepted [`NotificationsConfig::max_visible`].
pub const MAX_NOTIFICATIONS_VISIBLE: u8 = 10;

/// Screen corner the notification popups stack in (clear of the bar).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum NotificationPosition {
    /// Top right, the default.
    #[default]
    TopRight,
    /// Top left.
    TopLeft,
    /// Bottom right.
    BottomRight,
    /// Bottom left.
    BottomLeft,
}

/// Desktop notification settings (`[notifications]`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct NotificationsConfig {
    /// Whether the shell provides the notification service. When `false` it releases the
    /// `org.freedesktop.Notifications` bus name, leaving it to another daemon.
    pub enabled: bool,
    /// Seconds a popup stays when the app leaves the choice to the desktop (`1..=600`,
    /// default 6).
    pub timeout_secs: u16,
    /// Corner the popups stack in.
    pub position: NotificationPosition,
    /// Most popups shown at once (`1..=10`, default 5); the rest are counted as "+N more".
    pub max_visible: u8,
}

impl Default for NotificationsConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            timeout_secs: DEFAULT_NOTIFICATION_TIMEOUT_SECS,
            position: NotificationPosition::TopRight,
            max_visible: DEFAULT_NOTIFICATIONS_VISIBLE,
        }
    }
}

impl NotificationsConfig {
    /// Validates `timeout_secs` and `max_visible`.
    ///
    /// # Errors
    /// Returns [`ProtoError::Validation`] naming the offending `notifications.*` field.
    pub fn validate(&self) -> Result<(), ProtoError> {
        if !(1..=MAX_NOTIFICATION_TIMEOUT_SECS).contains(&self.timeout_secs) {
            return Err(ProtoError::Validation {
                field: "notifications.timeout_secs".to_owned(),
                reason: format!(
                    "timeout_secs {} must be within 1..={MAX_NOTIFICATION_TIMEOUT_SECS}",
                    self.timeout_secs
                ),
            });
        }
        if !(1..=MAX_NOTIFICATIONS_VISIBLE).contains(&self.max_visible) {
            return Err(ProtoError::Validation {
                field: "notifications.max_visible".to_owned(),
                reason: format!(
                    "max_visible {} must be within 1..={MAX_NOTIFICATIONS_VISIBLE}",
                    self.max_visible
                ),
            });
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::TrellisConfig;

    fn rejected_field(toml: &str) -> Option<String> {
        match TrellisConfig::parse_and_validate(toml) {
            Err(ProtoError::Validation { field, .. }) => Some(field),
            _ => None,
        }
    }

    #[test]
    fn defaults_and_overrides_parse() -> Result<(), ProtoError> {
        let cfg = TrellisConfig::parse_and_validate("")?;
        assert_eq!(cfg.notifications, NotificationsConfig::default());
        assert!(cfg.notifications.enabled);
        let cfg = TrellisConfig::parse_and_validate(
            "[notifications]\nenabled = false\ntimeout_secs = 600\n\
             position = \"bottom_left\"\nmax_visible = 10\n",
        )?;
        assert_eq!(
            cfg.notifications,
            NotificationsConfig {
                enabled: false,
                timeout_secs: 600,
                position: NotificationPosition::BottomLeft,
                max_visible: 10,
            }
        );
        Ok(())
    }

    #[test]
    fn out_of_range_and_unknown_values_are_rejected() {
        for (value, field) in [
            ("timeout_secs = 0", "notifications.timeout_secs"),
            ("timeout_secs = 601", "notifications.timeout_secs"),
            ("max_visible = 0", "notifications.max_visible"),
            ("max_visible = 11", "notifications.max_visible"),
        ] {
            assert_eq!(
                rejected_field(&format!("[notifications]\n{value}\n")).as_deref(),
                Some(field),
                "{value}"
            );
        }
        for value in ["position = \"middle\"", "timeout = 5", "max_visible = 300"] {
            assert!(
                TrellisConfig::parse_and_validate(&format!("[notifications]\n{value}\n")).is_err(),
                "{value}"
            );
        }
    }
}
