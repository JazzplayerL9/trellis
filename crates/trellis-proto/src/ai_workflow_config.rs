//! `[ai.workflow]`: how the AI answers, for each way of asking it.
//!
//! ```toml
//! [ai.workflow]
//! profile = "quiet"     # or "standard" or "silent"
//!
//! [ai.workflow.chord]   # Super+Ctrl+Space held; each line overrides the profile
//! window = false        # open the chat panel
//! speak = true          # read the answer aloud
//! approval = "say"      # something needs a yes: "say" it, only "mark" the bar, or "open" the panel
//!
//! [ai.workflow.panel]   # typed or spoken in the open panel
//! speak = true
//! ```
//!
//! | profile | chord: window | speak | approval | panel: speak |
//! | :-- | :-- | :-- | :-- | :-- |
//! | `quiet` | no | yes | `say` | yes |
//! | `standard` | yes | yes | `open` | yes |
//! | `silent` | no | no | `mark` | no |
//!
//! `[ai.voice] enabled = false` silences all of them. What cannot be spoken is marked in the bar,
//! and an answer that nobody has seen always is, so there is no setting for that.
//!
//! # What is not a setting
//! That an open microphone is visible, that whatever needs an approval is seen and clicked, and
//! that the lock and Privacy Blackout end all of it. No profile changes these.
//!
//! # Research
//! - **Android** "Do Not Disturb" and **iOS** "Focus" (behaviour only): one name stands for a set
//!   of answers to "may this interrupt me, and how", and a single answer can be changed. Both
//!   keep what protects the user, such as the microphone indicator, out of it.
//! - **`GNOME`**, **`KDE`**: "Do not disturb" is one switch for notifications; there is no
//!   desktop standard for how an assistant answers.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// A name for a whole set of answers (see the [module docs](self)).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AiProfile {
    /// The chord opens no window; answers are spoken, and the bar marks the rest.
    #[default]
    Quiet,
    /// The chord opens the panel, and answers are spoken.
    Standard,
    /// No window and nothing spoken; the bar marks everything.
    Silent,
}

/// How the user learns that something needs their approval while the panel is closed. They give
/// it in the panel whichever it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalNotice {
    /// One short sentence, and the mark in the bar.
    Say,
    /// The mark in the bar alone.
    Mark,
    /// The panel opens.
    Open,
}

/// What differs from the profile for the held chord.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct ChordWorkflow {
    /// Open the chat panel.
    pub window: Option<bool>,
    /// Read the answer aloud.
    pub speak: Option<bool>,
    /// How to tell that something needs an approval.
    pub approval: Option<ApprovalNotice>,
}

/// What differs from the profile in the open panel.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct PanelWorkflow {
    /// Read the answer aloud.
    pub speak: Option<bool>,
}

/// `[ai.workflow]` (see the [module docs](self)).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct AiWorkflowConfig {
    /// The set of answers that holds where nothing else is said.
    pub profile: AiProfile,
    /// Asked by holding `Super+Ctrl+Space`.
    pub chord: ChordWorkflow,
    /// Asked in the open panel.
    pub panel: PanelWorkflow,
}

/// The answers for one way of asking.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Manner {
    /// Whether the panel opens.
    pub window: bool,
    /// Whether the answer is read aloud, if `[ai.voice]` allows it.
    pub speak: bool,
    /// How to tell that something needs an approval; never [`ApprovalNotice::Say`] without
    /// [`Self::speak`].
    pub approval: ApprovalNotice,
}

impl AiProfile {
    const fn chord(self) -> Manner {
        let (window, speak, approval) = match self {
            Self::Quiet => (false, true, ApprovalNotice::Say),
            Self::Standard => (true, true, ApprovalNotice::Open),
            Self::Silent => (false, false, ApprovalNotice::Mark),
        };
        Manner {
            window,
            speak,
            approval,
        }
    }
}

impl AiWorkflowConfig {
    /// For a question asked by holding the chord while the panel is closed.
    #[must_use]
    pub fn chord(&self) -> Manner {
        let profile = self.profile.chord();
        let speak = self.chord.speak.unwrap_or(profile.speak);
        let approval = match self.chord.approval.unwrap_or(profile.approval) {
            ApprovalNotice::Say if !speak => ApprovalNotice::Mark,
            approval => approval,
        };
        Manner {
            window: self.chord.window.unwrap_or(profile.window),
            speak,
            approval,
        }
    }

    /// Whether answers in the open panel are read aloud, if `[ai.voice]` allows it.
    #[must_use]
    pub fn panel_speaks(&self) -> bool {
        self.panel
            .speak
            .unwrap_or(self.profile != AiProfile::Silent)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::TrellisConfig;

    fn parse(text: &str) -> Result<AiWorkflowConfig, crate::ProtoError> {
        TrellisConfig::parse_and_validate(text).map(|c| c.ai.workflow)
    }

    const fn manner(window: bool, speak: bool, approval: ApprovalNotice) -> Manner {
        Manner {
            window,
            speak,
            approval,
        }
    }

    #[test]
    fn a_profile_answers_everything() -> Result<(), crate::ProtoError> {
        use ApprovalNotice::{Mark, Open, Say};
        for (text, chord, panel) in [
            ("", manner(false, true, Say), true),
            ("profile = \"quiet\"", manner(false, true, Say), true),
            ("profile = \"standard\"", manner(true, true, Open), true),
            ("profile = \"silent\"", manner(false, false, Mark), false),
        ] {
            let config = parse(&format!("[ai.workflow]\n{text}\n"))?;
            assert_eq!(config.chord(), chord, "{text}");
            assert_eq!(config.panel_speaks(), panel, "{text}");
        }
        Ok(())
    }

    #[test]
    fn one_answer_can_differ() -> Result<(), crate::ProtoError> {
        use ApprovalNotice::{Mark, Open};
        let config = parse(
            "[ai.workflow]\nprofile = \"silent\"\n[ai.workflow.chord]\nwindow = true\n\
             [ai.workflow.panel]\nspeak = true\n",
        )?;
        assert_eq!(config.chord(), manner(true, false, Mark));
        assert!(config.panel_speaks());
        // A sentence cannot be spoken by one who is silent.
        let config = parse("[ai.workflow.chord]\nspeak = false\n")?;
        assert_eq!(config.chord(), manner(false, false, Mark));
        let config = parse("[ai.workflow.chord]\napproval = \"open\"\n")?;
        assert_eq!(config.chord(), manner(false, true, Open));
        Ok(())
    }

    #[test]
    fn what_protects_the_user_is_no_setting() {
        for bad in [
            "[ai.workflow]\nprofile = \"loud\"",
            "[ai.workflow]\nmicrophone_mark = false",
            "[ai.workflow.chord]\napproval = \"voice\"",
            "[ai.workflow.chord]\napproval = \"none\"",
            "[ai.workflow.panel]\nwindow = false",
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }
}
