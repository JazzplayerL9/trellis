//! A scene the AI asks to start, between the supervisor, the compositor and the user.
//!
//! Like a document ([`crate::documents`]) in two steps ([`SceneStep`]). *Inspect* says what would
//! start, as a [`ScenePlan`]. *Start* starts exactly that: the compositor makes the plan again,
//! compares the two, and then uses the applications it compared, not what their files say a
//! moment later.
//!
//! # When the user is asked
//! Before a scene starts for the first time, and again once the scene or an application in it
//! has changed ([`ScenePlan::stamp`]). In between a yes holds. After a no, or none in time, each
//! card for that scene is for one start only, until the supervisor starts anew. A conversation that has read from
//! the web starts no scenes at all.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::ai_actions::{ActionError, ActionErrorCode};
use crate::confirm::CardText;
use crate::documents::READS;
use crate::scene::is_scene_id;
use crate::terminal_command::MAX_SPACE_RUN;

/// Most bytes of [`ScenePlan::places`] together: a card that is too high cannot be approved.
pub const MAX_PLAN_BYTES: usize = 450;

/// Length of a [`ScenePlan::stamp`]: SHA-256 in hexadecimal.
pub const STAMP_LEN: usize = 64;

/// What starting a scene would do, as the compositor found it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ScenePlan {
    /// The scene's id.
    pub scene: String,
    /// What belongs on each workspace, one line for each.
    pub places: Vec<String>,
    /// The scene has more, which only the user can open: files, pages, terminals elsewhere.
    pub leaves_out: bool,
    /// Files, folders or pages are opened.
    pub opens: bool,
    /// Changes with the scene and with what its applications run. Compared only, never shown.
    pub stamp: String,
}

/// Whether `text` can be a [`ScenePlan::stamp`].
#[must_use]
pub fn is_stamp(text: &str) -> bool {
    text.len() == STAMP_LEN && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

impl ScenePlan {
    /// Checks that a card can show it as exactly what it is.
    ///
    /// # Errors
    /// Why not, as a sentence for the model.
    pub fn validate(&self) -> Result<(), ActionError> {
        let gap = " ".repeat(MAX_SPACE_RUN + 1);
        let plain = |line: &String| {
            !line.is_empty()
                && line.bytes().all(|b| matches!(b, b' '..=b'~'))
                && !line.contains(&gap)
        };
        let bytes: usize = self.places.iter().map(String::len).sum();
        if is_scene_id(&self.scene)
            && is_stamp(&self.stamp)
            && (1..=MAX_PLAN_BYTES).contains(&bytes)
            && self.places.iter().all(plain)
        {
            return Ok(());
        }
        Err(ActionError::new(
            ActionErrorCode::Unsupported,
            "The user has to be asked before this scene is started, but what is in it cannot be \
             shown exactly: it is too much, or has accents or symbols. They can start it \
             themselves.",
        ))
    }
}

/// A scene to ask the user about.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SceneOffer {
    /// What would start.
    pub plan: ScenePlan,
    /// A yes is also good for later, while the plan stays the same. Not after a no to that.
    pub standing: bool,
}

impl SceneOffer {
    /// What its card says.
    #[must_use]
    pub fn card_text(&self) -> CardText {
        let what = |index| if index == 0 { "On each workspace" } else { "" };
        let places = self.plan.places.iter().enumerate();
        let mut warnings =
            vec!["Windows of these programs that are open already may be moved there"];
        if self.standing {
            warnings.push(
                "From now on the AI may start it without asking, until the scene or one of its \
                 programs changes",
            );
        }
        if self.plan.opens {
            warnings.push(READS);
        }
        if self.plan.leaves_out {
            warnings.push("The scene has more, such as other files, that only you can open");
        }
        CardText {
            title: if self.standing {
                "Let the AI start this scene, now and later?"
            } else {
                "Start this scene, this one time?"
            },
            details: self.plan.scene.clone(),
            facts: places
                .map(|(index, line)| (what(index), line.clone()))
                .collect(),
            warnings,
            excerpt: Vec::new(),
            approve: if self.standing { "Allow" } else { "Start" },
            chat: None,
        }
    }
}

/// What the compositor is asked to do.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SceneStep {
    /// Say what is in the scene with this id. Starts nothing.
    Inspect(String),
    /// Start this, if it is still exactly this.
    Start(ScenePlan),
}

/// A [`SceneStep`] on its way to the compositor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SceneRequest {
    /// Echoed in the answer, as for [`crate::ActionRequest`].
    pub id: u64,
    /// What to do.
    pub step: SceneStep,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plan() -> ScenePlan {
        ScenePlan {
            scene: "work".to_owned(),
            places: vec!["2: Editor (editor)".to_owned(), "3: its layout".to_owned()],
            leaves_out: false,
            opens: false,
            stamp: "0a".repeat(32),
        }
    }

    #[test]
    fn a_card_shows_all_of_it_or_there_is_none() {
        assert!(plan().validate().is_ok());
        for standing in [true, false] {
            let plan = plan();
            let card = SceneOffer { plan, standing }.card_text();
            assert!(card.is_plain());
            assert_eq!(card.chat, None);
            assert_eq!(card.warnings.len(), 1 + usize::from(standing));
            for line in self::plan().places {
                assert!(card.facts.iter().any(|(_, shown)| *shown == line));
            }
        }
        let wrong: [fn(&mut ScenePlan); 7] = [
            |p| p.scene = "../work".to_owned(),
            |p| p.places.clear(),
            |p| p.places.push(String::new()),
            |p| p.places.push("4: caf\u{e9}".to_owned()),
            |p| {
                p.places
                    .push(format!("4: a{}b", " ".repeat(MAX_SPACE_RUN + 1)));
            },
            |p| p.places.push("x".repeat(MAX_PLAN_BYTES)),
            |p| p.stamp = "0A".repeat(32),
        ];
        for change in wrong {
            let mut plan = plan();
            change(&mut plan);
            assert!(plan.validate().is_err(), "{plan:?}");
        }
    }
}
