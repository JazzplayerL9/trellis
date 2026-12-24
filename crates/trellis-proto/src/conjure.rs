//! The desktop widgets of `trellis-conjure`: their `[conjure]` settings and the steps the AI
//! asks for.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::error::ProtoError;

/// Desktop widgets.
///
/// ```toml
/// [conjure]
/// enabled = true
/// temporary_hours = 24
/// ```
///
/// Whether the AI may conjure them is `conjure` in `[ai.actions] allow`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct ConjureConfig {
    /// Whether widgets are shown. Turning this off hides them; nothing is lost.
    pub enabled: bool,
    /// Hours a widget nobody kept stays after its last change (1 to 720).
    pub temporary_hours: u16,
}

impl Default for ConjureConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            temporary_hours: 24,
        }
    }
}

impl ConjureConfig {
    /// Checks the bounds.
    ///
    /// # Errors
    /// Returns [`ProtoError::Validation`] on `conjure.temporary_hours`.
    pub fn validate(&self) -> Result<(), ProtoError> {
        if (1..=720).contains(&self.temporary_hours) {
            return Ok(());
        }
        Err(ProtoError::Validation {
            field: "conjure.temporary_hours".to_owned(),
            reason: "must be 1 to 720 hours".to_owned(),
        })
    }
}

/// One change to the desktop's widgets, as the supervisor admits and logs it. Which widget and
/// its script stay out: they are text the model chose.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ConjureStep {
    /// Conjure a new widget.
    Create,
    /// Change a widget, or keep it.
    Update,
    /// Dismiss a widget.
    Remove,
    /// Bring a dismissed widget back.
    Restore,
}

impl ConjureStep {
    /// What the audit log says once it is admitted. The widget process does the rest.
    #[must_use]
    pub const fn admitted(self) -> &'static str {
        match self {
            Self::Create => "May conjure a widget.",
            Self::Update => "May change a widget.",
            Self::Remove => "May dismiss a widget.",
            Self::Restore => "May bring a widget back.",
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::TrellisConfig;

    #[test]
    fn the_section_is_optional_and_bounded() -> Result<(), crate::ProtoError> {
        let default = TrellisConfig::parse_and_validate("")?.conjure;
        assert!(default.enabled);
        let set = "[conjure]\nenabled = false\ntemporary_hours = 720";
        assert!(!TrellisConfig::parse_and_validate(set)?.conjure.enabled);
        for bad in ["temporary_hours = 0", "temporary_hours = 721", "max = 3"] {
            assert!(TrellisConfig::parse_and_validate(&format!("[conjure]\n{bad}")).is_err());
        }
        Ok(())
    }
}
