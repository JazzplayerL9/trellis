//! `[ai.memory]`: what the AI remembers about the user between conversations.
//!
//! ```toml
//! [ai.memory]
//! enabled = true        # false: the AI neither reads nor saves memory
//! cloud = true          # false: memory only ever goes to the local model
//! max_entries = 200     # the store refuses more than this
//! max_entry_chars = 300 # longest single entry
//! prompt_chars = 2000   # most memory text added to one prompt
//! ```
//!
//! The memory itself, its file and its safety rules belong to `trellis-ai` (its `memory`
//! module); this is only the user's switch and limits. Nothing here can widen what the AI may
//! do: that is `[ai.actions]` alone.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::error::ProtoError;

/// Most entries `max_entries` may allow.
pub const MAX_MEMORY_ENTRIES: u16 = 1000;

/// The range `max_entry_chars` may take.
pub const MEMORY_ENTRY_CHARS: std::ops::RangeInclusive<u16> = 20..=1000;

/// The range `prompt_chars` may take.
pub const MEMORY_PROMPT_CHARS: std::ops::RangeInclusive<u16> = 200..=8000;

/// The AI's memory (`[ai.memory]`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct AiMemoryConfig {
    /// Whether the AI uses memory at all (default: on). Off means an `ask` neither reads
    /// nor writes the file and no prompt carries memory. `trellis-ai memory` still works,
    /// so that what was saved can be looked at and erased.
    pub enabled: bool,
    /// Whether memory may be given to providers that run off this machine (default: yes).
    /// `false` treats every entry as local only.
    pub cloud: bool,
    /// Most entries kept; saving another is refused until one is forgotten.
    pub max_entries: u16,
    /// Longest entry, in characters.
    pub max_entry_chars: u16,
    /// Most characters of memory added to one prompt; the most relevant entries are chosen.
    pub prompt_chars: u16,
}

impl Default for AiMemoryConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            cloud: true,
            max_entries: 200,
            max_entry_chars: 300,
            prompt_chars: 2000,
        }
    }
}

impl AiMemoryConfig {
    /// Memory switched off, with the default limits: what a config that cannot be read means,
    /// since the user may have asked for less than the defaults.
    #[must_use]
    pub fn off() -> Self {
        Self {
            enabled: false,
            ..Self::default()
        }
    }

    /// Checks the limits.
    ///
    /// # Errors
    /// [`ProtoError::Validation`] naming the field that is out of range.
    pub fn validate(&self) -> Result<(), ProtoError> {
        let invalid = |field: &str, reason: String| {
            Err(ProtoError::Validation {
                field: field.to_owned(),
                reason,
            })
        };
        if self.max_entries == 0 || self.max_entries > MAX_MEMORY_ENTRIES {
            return invalid(
                "ai.memory.max_entries",
                format!("must be between 1 and {MAX_MEMORY_ENTRIES}"),
            );
        }
        for (field, value, range) in [
            (
                "ai.memory.max_entry_chars",
                self.max_entry_chars,
                MEMORY_ENTRY_CHARS,
            ),
            (
                "ai.memory.prompt_chars",
                self.prompt_chars,
                MEMORY_PROMPT_CHARS,
            ),
        ] {
            if !range.contains(&value) {
                return invalid(
                    field,
                    format!("must be between {} and {}", range.start(), range.end()),
                );
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_defaults_are_on_and_valid() {
        let config = AiMemoryConfig::default();
        assert!(config.enabled && config.cloud);
        assert_eq!(
            (
                config.max_entries,
                config.max_entry_chars,
                config.prompt_chars
            ),
            (200, 300, 2000)
        );
        assert_eq!(config.validate(), Ok(()));
        assert!(!AiMemoryConfig::off().enabled);
    }

    #[test]
    fn limits_are_checked_at_both_ends() {
        let field = |config: AiMemoryConfig| match config.validate() {
            Err(ProtoError::Validation { field, .. }) => Some(field),
            _ => None,
        };
        let base = AiMemoryConfig::default;
        for (max_entries, ok) in [(0, false), (1, true), (1000, true), (1001, false)] {
            let got = field(AiMemoryConfig {
                max_entries,
                ..base()
            });
            assert_eq!(got.is_none(), ok, "max_entries {max_entries}");
            assert!(got.is_none_or(|f| f == "ai.memory.max_entries"));
        }
        for (max_entry_chars, ok) in [(19, false), (20, true), (1000, true), (1001, false)] {
            let got = field(AiMemoryConfig {
                max_entry_chars,
                ..base()
            });
            assert_eq!(got.is_none(), ok, "max_entry_chars {max_entry_chars}");
            assert!(got.is_none_or(|f| f == "ai.memory.max_entry_chars"));
        }
        for (prompt_chars, ok) in [(199, false), (200, true), (8000, true), (8001, false)] {
            let got = field(AiMemoryConfig {
                prompt_chars,
                ..base()
            });
            assert_eq!(got.is_none(), ok, "prompt_chars {prompt_chars}");
            assert!(got.is_none_or(|f| f == "ai.memory.prompt_chars"));
        }
    }
}
