//! `[clipboard]`: what is kept of what was copied.
//!
//! The clipboard keeper (`trellis-clip`) holds the entries in memory; these are the few things
//! about it that are the user's to choose. A copy marked as a password is never kept, and that
//! has no setting.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::error::ProtoError;

/// Default [`ClipboardConfig::entries`].
pub const DEFAULT_CLIPBOARD_ENTRIES: u16 = 100;
/// Largest accepted [`ClipboardConfig::entries`].
pub const MAX_CLIPBOARD_ENTRIES: u16 = 500;

/// Clipboard settings (`[clipboard]`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct ClipboardConfig {
    /// Whether anything is kept: the list on `Super+V`, and a copy whose program has closed.
    /// Switching it off drops what was kept.
    pub enabled: bool,
    /// How many copies the list holds (`1..=500`, default 100); the oldest go first.
    pub entries: u16,
    /// Whether locking the screen empties the list. Off by default: nothing can be copied,
    /// pasted or listed while the screen is locked either way.
    pub clear_on_lock: bool,
}

impl Default for ClipboardConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            entries: DEFAULT_CLIPBOARD_ENTRIES,
            clear_on_lock: false,
        }
    }
}

impl ClipboardConfig {
    /// Validates `entries`.
    ///
    /// # Errors
    /// Returns [`ProtoError::Validation`] naming `clipboard.entries`.
    pub fn validate(&self) -> Result<(), ProtoError> {
        if (1..=MAX_CLIPBOARD_ENTRIES).contains(&self.entries) {
            return Ok(());
        }
        Err(ProtoError::Validation {
            field: "clipboard.entries".to_owned(),
            reason: format!(
                "entries {} must be within 1..={MAX_CLIPBOARD_ENTRIES}",
                self.entries
            ),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::TrellisConfig;

    #[test]
    fn defaults_and_overrides_parse() -> Result<(), ProtoError> {
        let cfg = TrellisConfig::parse_and_validate("")?.clipboard;
        assert_eq!(
            (cfg.enabled, cfg.entries, cfg.clear_on_lock),
            (true, 100, false)
        );
        let cfg = TrellisConfig::parse_and_validate(
            "[clipboard]\nenabled = false\nentries = 500\nclear_on_lock = true\n",
        )?
        .clipboard;
        assert_eq!(
            (cfg.enabled, cfg.entries, cfg.clear_on_lock),
            (false, 500, true)
        );
        Ok(())
    }

    #[test]
    fn a_list_of_none_or_of_too_many_and_unknown_keys_are_refused() {
        for entries in [0, 501] {
            let text = format!("[clipboard]\nentries = {entries}\n");
            assert!(
                matches!(
                    TrellisConfig::parse_and_validate(&text),
                    Err(ProtoError::Validation { field, .. }) if field == "clipboard.entries"
                ),
                "{entries}"
            );
        }
        assert!(TrellisConfig::parse_and_validate("[clipboard]\nclear = true\n").is_err());
        assert!(TrellisConfig::parse_and_validate("[clipboard]\nentries = 1\n").is_ok());
    }
}
