//! `[power]`: what happens when the battery runs low.
//!
//! ```toml
//! [power]
//! battery_low_pct = 15                    # one warning at or below this; 0: none
//! battery_critical_pct = 5                # a minute to plug in, then the action; 0: never
//! battery_critical_action = "hibernate"   # "sleep", "shut_down" or "nothing" (only a warning)
//! ```

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::error::ProtoError;

/// What Trellis does before the battery is empty.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CriticalAction {
    /// Everything open is written to disk and the machine turns off. Where that is not set up,
    /// it sleeps.
    #[default]
    Hibernate,
    /// Sleeps, which goes on using a little of the battery.
    Sleep,
    /// Shuts down. What is not saved is lost.
    ShutDown,
    /// Only warns.
    Nothing,
}

/// The battery settings (`[power]`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct PowerConfig {
    /// Battery charge in percent (`0..=100`, default `15`; `0` disables) at or below which
    /// Trellis warns while the battery is discharging.
    pub battery_low_pct: u8,
    /// Battery charge in percent (`0..=100`, default `5`; `0` disables) at or below which
    /// `battery_critical_action` is carried out after a minute. Must not exceed
    /// `battery_low_pct` when both are set.
    pub battery_critical_pct: u8,
    /// What is done then.
    pub battery_critical_action: CriticalAction,
}

impl Default for PowerConfig {
    fn default() -> Self {
        Self {
            battery_low_pct: 15,
            battery_critical_pct: 5,
            battery_critical_action: CriticalAction::Hibernate,
        }
    }
}

impl PowerConfig {
    /// Checks the two charges.
    ///
    /// # Errors
    /// Returns [`ProtoError::Validation`] for more than 100 percent, or a critical charge above
    /// the low one.
    pub fn validate(&self) -> Result<(), ProtoError> {
        let (low, critical) = (self.battery_low_pct, self.battery_critical_pct);
        for (field, pct) in [
            ("power.battery_low_pct", low),
            ("power.battery_critical_pct", critical),
        ] {
            if pct > 100 {
                return Err(ProtoError::Validation {
                    field: field.to_owned(),
                    reason: format!("{pct} must not exceed 100 percent"),
                });
            }
        }
        if low > 0 && critical > low {
            return Err(ProtoError::Validation {
                field: "power.battery_critical_pct".to_owned(),
                reason: format!("{critical} must not exceed battery_low_pct ({low})"),
            });
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::TrellisConfig;

    #[test]
    fn the_charges_are_checked() {
        for good in [
            "",
            "battery_low_pct = 0\nbattery_critical_pct = 50",
            "battery_critical_pct = 0\nbattery_critical_action = \"shut_down\"",
            "battery_low_pct = 100\nbattery_critical_pct = 100",
        ] {
            let text = format!("[power]\n{good}\n");
            assert!(TrellisConfig::parse_and_validate(&text).is_ok(), "{good}");
        }
        for (bad, names) in [
            ("battery_low_pct = 101", "power.battery_low_pct"),
            ("battery_low_pct = 4", "power.battery_critical_pct"),
            ("battery_critical_action = \"explode\"", "explode"),
        ] {
            let text = format!("[power]\n{bad}\n");
            let error = TrellisConfig::parse_and_validate(&text)
                .err()
                .map(|err| err.to_string())
                .unwrap_or_default();
            assert!(error.contains(names), "{bad}: {error}");
        }
    }
}
