//! A scene the AI asks to start, between the supervisor, the compositor and the user.
//!
//! Like a document ([`crate::documents`]) in two steps ([`SceneStep`]). *Inspect* says what would
//! start, as a [`ScenePlan`]. *Start* starts exactly that: the compositor makes the plan again,
//! compares the two, and then uses the applications it compared, not what their files say a
//! moment later.
//!
//! Saving what is open goes the same way, with a [`SavePlan`]. The compositor keeps what it showed and
//! writes that, or nothing. The user is asked each time.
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

/// The longest name of a scene that the AI saves.
const MAX_NAME_BYTES: usize = 60;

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
    /// Among them are files that the approval is for only as they are now.
    pub pinned: bool,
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
        let mut warnings = vec!["Open windows of these programs may be moved there"];
        if self.standing {
            warnings.push(
                "The AI may then start it without asking, until it or a program in it changes",
            );
        }
        if self.plan.opens {
            warnings.push(READS);
        }
        if self.plan.pinned {
            warnings.push(
                "The AI may have changed a file in it. You are asked again after each change",
            );
        }
        if self.plan.leaves_out {
            warnings.push("The scene has more that only you can open");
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

/// Whether a card can show `name` exactly, as the name of a new scene.
#[must_use]
pub fn is_shown_name(name: &str) -> bool {
    name.len() <= MAX_NAME_BYTES
        && name.trim() == name
        && name.bytes().any(|b| b.is_ascii_alphanumeric())
        && name.bytes().all(|b| matches!(b, b' '..=b'~'))
        && !name.contains(&" ".repeat(MAX_SPACE_RUN + 1))
}

/// What saving the open windows as a scene would write.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SavePlan {
    /// What the scene is called.
    pub name: String,
    /// What starting it will do. Its stamp is that of the text to be written.
    pub plan: ScenePlan,
    /// There is one with this id, which will be set aside.
    pub replaces: bool,
}

impl SavePlan {
    /// Checks that a card can show it as exactly what it is.
    ///
    /// # Errors
    /// Why not, as a sentence for the model.
    pub fn validate(&self) -> Result<(), ActionError> {
        if is_shown_name(&self.name) && self.plan.validate().is_ok() {
            return Ok(());
        }
        Err(ActionError::new(
            ActionErrorCode::Unsupported,
            "The user has to see what is saved, but it cannot be shown exactly: it is too much, or \
             has accents or symbols. They can save it themselves, with trellis-scene save NAME in a \
             terminal.",
        ))
    }

    /// What its card says.
    #[must_use]
    pub fn card_text(&self) -> CardText {
        let what = |index| if index == 0 { "On each workspace" } else { "" };
        let places = self.plan.places.iter().enumerate();
        let mut facts = vec![("Its file", format!("{}.toml", self.plan.scene))];
        facts.extend(places.map(|(index, line)| (what(index), line.clone())));
        let mut warnings = Vec::new();
        if self.replaces {
            warnings.push(
                "You have a scene with this file already. It is replaced, and the old one is kept \
                 beside it",
            );
        }
        if self.plan.leaves_out {
            warnings.push("Some of what is open cannot be in a scene and is left out");
        }
        CardText {
            title: "Save what is open as this scene?",
            details: self.name.clone(),
            facts,
            warnings,
            excerpt: Vec::new(),
            approve: "Save",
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
    /// Say what a scene of what is open, with this name, would be. Writes nothing.
    InspectOpen(String),
    /// Write this, if it is what was shown last.
    Save(SavePlan),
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
            pinned: false,
            stamp: "0a".repeat(32),
        }
    }

    #[test]
    fn a_scene_to_be_saved_is_shown_with_its_file_and_everything_in_it() {
        let save = |name: &str, replaces| SavePlan {
            name: name.to_owned(),
            plan: plan(),
            replaces,
        };
        for replaces in [true, false] {
            let card = save("My work", replaces).card_text();
            assert!(card.is_plain());
            assert_eq!(card.details, "My work");
            assert_eq!(card.facts.len(), 1 + plan().places.len());
            assert_eq!(card.warnings.len(), usize::from(replaces));
        }
        assert!(save("My work", true).validate().is_ok());
        for name in ["", " a", "-", "caf\u{e9}", "a\nb", &"x".repeat(61)] {
            assert!(save(name, false).validate().is_err(), "{name}");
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
