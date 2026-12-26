//! `[ai.web]`: whether the AI may look things up on the web, and with whose search.
//!
//! ```toml
//! [ai.web]
//! search = "claude"   # "off" (default)
//! ```
//!
//! This one setting is for everything on the web: searches and pages whose address the user
//! typed. Which AI answers in the chat has nothing to do with it. How a lookup works, and what
//! keeps the user's things out of it, is in [`crate::web`]; "How to add a provider" is in
//! `docs/CONFIGURATION.md`.
//!
//! A provider that needs a key gets no setting for it here: the AI can be shown this file. See
//! the same document for where keys would go.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Whose search is used. A name that is not here is an error that lists these.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SearchChoice {
    /// The AI looks up nothing.
    #[default]
    Off,
    /// The search built into Claude Code, which runs at Anthropic.
    Claude,
}

/// The AI and the web (`[ai.web]`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct AiWebConfig {
    /// Whose search is used (default: `off`).
    pub search: SearchChoice,
}

impl AiWebConfig {
    /// Whether the AI may look anything up.
    #[must_use]
    pub fn is_on(self) -> bool {
        self.search != SearchChoice::Off
    }
}

#[cfg(test)]
mod tests {
    use crate::TrellisConfig;

    use super::*;

    #[test]
    fn it_is_off_unless_the_user_names_a_provider() -> Result<(), Box<dyn std::error::Error>> {
        assert!(!TrellisConfig::default().ai.web.is_on());
        assert!(
            !TrellisConfig::parse_and_validate("[ai.web]\n")?
                .ai
                .web
                .is_on()
        );
        let on = TrellisConfig::parse_and_validate("[ai.web]\nsearch = \"claude\"\n")?;
        assert_eq!(on.ai.web.search, SearchChoice::Claude);
        assert!(on.ai.web.is_on());
        Ok(())
    }

    #[test]
    fn an_unknown_provider_is_an_error_that_lists_the_known_ones() -> Result<(), String> {
        let text = "[ai.web]\nsearch = \"altavista\"\n";
        let error = TrellisConfig::parse_and_validate(text)
            .err()
            .ok_or("accepted")?
            .to_string();
        for part in ["altavista", "`off`", "`claude`", "search"] {
            assert!(error.contains(part), "{part}: {error}");
        }
        assert!(TrellisConfig::parse_and_validate("[ai.web]\nkey = \"x\"\n").is_err());
        Ok(())
    }
}
