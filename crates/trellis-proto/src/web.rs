//! Looking something up on the web for the AI, without letting the AI say what.
//!
//! # Why the AI does not choose the words
//! A search query, and an address, are ways to send something to a stranger. The model that
//! answers the user has seen their screen, files and memory, and may have read text that wants
//! those sent. So its tool (`web_lookup`) takes no arguments. What is looked up comes from the
//! user's own typing, over a path the model has no part in:
//!
//! ```text
//! chat panel --- typed messages (ShowOffers) ---> supervisor <--- WebLookup, a token ---- tool
//!     ^                                               |
//!     '--------- WebEvent: words, sources ------------+--> a search provider, or the page
//! ```
//!
//! # What goes in ([`Lane`])
//! The message the question was asked with and up to two before it, if they were typed in the
//! panel. Not what was pasted, spoken or recalled, and not a message with a number in it that a
//! reply showed first (`trellis-shell`'s `chat::typed`): then the AI could have the user type
//! it out. Words that a reply made the user type are not noticed.
//!
//! # What comes out
//! Text from strangers. The supervisor marks it as that before the model gets it, and from then
//! on asks the user more often (`trellis-supervisor`'s `web`).
//!
//! # Search providers
//! They can be swapped ([`crate::ai_web_config`]). Each says whose it is, where the words go and
//! whether Trellis knows them before they are sent ([`SearchAbout`]), and the panel tells the
//! user just that.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Most characters of the user's messages that go into one lookup, all together.
pub const MAX_LANE_CHARS: usize = 600;

/// Most messages in it: the one asked now and those before it.
pub const MAX_LANE_TURNS: usize = 3;

/// Most characters of words shown for one search.
pub const MAX_WORDS_CHARS: usize = 600;

/// The typed messages a lookup may use, the newest first. Never empty.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Lane(Vec<String>);

impl Lane {
    /// The lane for `typed`, whose first message is the one asked now. `None` if that one is
    /// missing or blank: then there is nothing the user typed to look up.
    ///
    /// The newest message is cut to [`MAX_LANE_CHARS`]; earlier ones are taken whole as long as
    /// they fit. Control and invisible characters are dropped.
    #[must_use]
    pub fn new(typed: &[String]) -> Option<Self> {
        let mut turns = Vec::new();
        let mut left = MAX_LANE_CHARS;
        for (at, turn) in typed.iter().take(MAX_LANE_TURNS).enumerate() {
            let clean = crate::clean_text::clean_text(turn);
            let clean = clean.trim();
            let length = clean.chars().count();
            if at == 0 {
                let cut: String = clean.chars().take(left).collect();
                if cut.is_empty() {
                    return None;
                }
                left -= cut.chars().count();
                turns.push(cut);
            } else if length > left {
                break;
            } else if length > 0 {
                left -= length;
                turns.push(clean.to_owned());
            }
        }
        (!turns.is_empty()).then_some(Self(turns))
    }

    /// The message asked now.
    #[must_use]
    pub fn current(&self) -> &str {
        self.0.first().map_or("", String::as_str)
    }

    /// All of them, the newest first.
    #[must_use]
    pub fn turns(&self) -> &[String] {
        &self.0
    }

    /// The message asked now as the words of a search, on one line. For a provider that is
    /// given the words, there is no model in between to choose better ones.
    #[must_use]
    pub fn words(&self) -> String {
        self.current()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    }
}

/// When Trellis knows the words of a search.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WordsKnown {
    /// Before they are sent: Trellis sends them itself.
    Before,
    /// Only once they are: the provider chooses them.
    Afterwards,
}

/// What a search provider is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SearchAbout {
    /// Whose search it is, as the user reads it ("Claude's web search").
    pub name: String,
    /// Where the words go ("Anthropic").
    pub goes_to: String,
    /// When the words are known.
    pub words: WordsKnown,
}

/// A page something was found on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WebSource {
    /// Its title, in its own words.
    pub title: String,
    /// Its address.
    pub url: String,
}

/// What a lookup is doing, for the panel. The user sees every one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WebEvent {
    /// A search begins.
    Searching {
        /// With what.
        with: SearchAbout,
    },
    /// These words are searched for.
    Words {
        /// The words; `None` if they cannot be told.
        words: Option<String>,
        /// Whether they were sent already or are about to be.
        known: WordsKnown,
    },
    /// This page is fetched, because the user typed its address or it was sent on from there.
    Opening {
        /// The address, exactly as it is requested.
        url: String,
    },
    /// What was found, at the end.
    Found {
        /// The pages.
        sources: Vec<WebSource>,
        /// How many searches there were, if the provider says so.
        searches: Option<u32>,
        /// Whether there may have been searches worded differently from what was shown.
        reworded: bool,
    },
    /// It came to nothing.
    Failed {
        /// Why, as a sentence for the user.
        why: String,
    },
}

/// What the program that searches with Claude is given, as one JSON document on its input.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkerInput {
    /// What the user typed.
    pub lane: Lane,
    /// Today, as `YYYY-MM-DD`.
    pub date: String,
}

/// One line of its output.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "line", rename_all = "snake_case", deny_unknown_fields)]
pub enum WorkerLine {
    /// It searches for these words now; `None` if it cannot tell which.
    Words {
        /// The words.
        words: Option<String>,
    },
    /// It is done. The last line.
    Done(SearchFound),
    /// It failed. The last line.
    Failed {
        /// Why, as a sentence for the user.
        why: String,
    },
}

/// What a search came to. All of it is text from strangers.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchFound {
    /// The answer, or excerpts of what was found.
    pub text: String,
    /// The pages.
    pub sources: Vec<WebSource>,
    /// How many searches there were, if that is known.
    pub searches: Option<u32>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lane(typed: &[&str]) -> Option<Lane> {
        Lane::new(&typed.iter().map(|t| (*t).to_owned()).collect::<Vec<_>>())
    }

    #[test]
    fn without_a_typed_message_there_is_no_lane() {
        assert_eq!(lane(&[]), None);
        assert_eq!(lane(&["", "typed before"]), None);
        assert_eq!(lane(&[" \n\u{200b}", "typed before"]), None);
    }

    #[test]
    fn a_lane_is_short_and_keeps_the_newest() -> Result<(), String> {
        let long = "é".repeat(MAX_LANE_CHARS + 50);
        let cut = lane(&[&long, "before"]).ok_or("none")?;
        assert_eq!(cut.current().chars().count(), MAX_LANE_CHARS);
        assert_eq!(cut.turns().len(), 1);

        let half = "x".repeat(400);
        let kept = lane(&["new", &half, &half, "old"]).ok_or("none")?;
        assert_eq!(kept.turns(), ["new", half.as_str()], "no gap in the middle");
        let many = lane(&["1", "2", "3", "4"]).ok_or("none")?;
        assert_eq!(many.turns(), ["1", "2", "3"]);
        Ok(())
    }

    #[test]
    fn words_are_one_clean_line() -> Result<(), String> {
        let lane = lane(&["  M6 bolt\n\ttorque\u{202e}  \u{1b}[31mnow "]).ok_or("none")?;
        assert_eq!(lane.words(), "M6 bolt torque now");
        Ok(())
    }

    #[test]
    fn the_worker_speaks_json_lines() -> Result<(), serde_json::Error> {
        for line in [
            WorkerLine::Words { words: None },
            WorkerLine::Done(SearchFound::default()),
            WorkerLine::Failed { why: "no".into() },
        ] {
            let text = serde_json::to_string(&line)?;
            assert!(!text.contains('\n'));
            assert_eq!(serde_json::from_str::<WorkerLine>(&text)?, line);
        }
        Ok(())
    }
}
