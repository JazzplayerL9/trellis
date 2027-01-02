//! What the user typed, as far as a web lookup may use it ([`trellis_proto::web`]).
//!
//! A search tells a stranger something, so only the user's own typing goes into one. This is the
//! panel's part of that: it knows which messages were typed key by key, and in what order.
//!
//! * A message counts if all of it was typed ([`super::editor::Editor::is_typed`]); nothing that
//!   was pasted, spoken or recalled.
//! * The one asked now has to count, or there is no lookup. The two before it go along if they
//!   do. "Before" is by place: a pasted message in between does not let an older one in.
//! * It does not count if it has a number in it that the panel showed (a reply, a proposal, a
//!   notice) before the user typed it. The AI could have asked for that ("type this code to go on: ..."), with something private in it.
//!   A number is six letters and digits or more, at least one a digit.
//!
//! What this leaves open: words. A reply can have the user type a sentence with something in it.
//! They read what they type, and the panel shows what is searched for. Nor does the panel know what
//! else is on the screen: a number in a window or document, also one the AI opened. And it forgets when
//! it is started anew, so it does not know the numbers of replies from before.

use std::collections::HashSet;

use trellis_proto::secrets::secret_in_message;
use trellis_proto::web::MAX_LANE_TURNS;

/// Most numbers remembered, and most characters of one. When there are more, no message with a
/// number counts any more.
const MAX_TOKENS: usize = 50_000;

/// Fewest letters and digits in a number that matters.
const MIN_TOKEN_CHARS: usize = 6;

/// See the [module docs](self).
#[derive(Debug, Clone, Default)]
pub struct TypedTurns {
    /// The newest messages of this conversation, the newest last; `None` for one that does not
    /// count.
    turns: Vec<Option<String>>,
    /// Numbers that replies showed, and ones the user typed before any did.
    shown: HashSet<String>,
    own: HashSet<String>,
    /// Some were not remembered.
    full: bool,
}

impl TypedTurns {
    /// Notes `text`, which the AI or something it did showed to the user.
    pub fn saw(&mut self, text: &str) {
        for token in tokens(text) {
            if self.own.contains(&token) {
                continue;
            }
            if self.shown.len() >= MAX_TOKENS {
                self.full = true;
                return;
            }
            self.shown.insert(token);
        }
    }

    /// Notes the message the user sends now, `typed` if all of it was. Returns what a lookup
    /// for it may use, itself first; nothing if it does not count.
    pub fn sent(&mut self, message: &str, typed: bool) -> Vec<String> {
        let numbers: Vec<String> = tokens(message).collect();
        let repeats =
            !numbers.is_empty() && (self.full || numbers.iter().any(|n| self.shown.contains(n)));
        // Nor does a secret that the user lets the AI have: a search goes elsewhere.
        let counts = typed && !repeats && secret_in_message(message).is_none();
        if counts && self.own.len() + numbers.len() <= MAX_TOKENS {
            self.own.extend(numbers);
        }
        self.turns.push(counts.then(|| message.to_owned()));
        let extra = self.turns.len().saturating_sub(MAX_LANE_TURNS);
        self.turns.drain(..extra);
        if !counts {
            return Vec::new();
        }
        self.turns.iter().rev().flatten().cloned().collect()
    }

    /// Another conversation: earlier messages have nothing to do with it. The numbers stay, since
    /// the user can still have seen them.
    pub fn new_conversation(&mut self) {
        self.turns.clear();
    }
}

/// The numbers in `text`, as they are compared: in small letters, without the signs that may be
/// in one ("AB-12_34%" is "ab1234"), and what stands between those signs ("q=001122" is also
/// "001122").
fn tokens(text: &str) -> impl Iterator<Item = String> + '_ {
    const SIGNS: [char; 5] = ['-', '_', '%', '=', '+'];
    text.split(|c: char| !(c.is_alphanumeric() || SIGNS.contains(&c)))
        .flat_map(|run| {
            let parts = run.split(SIGNS).filter(move |part| part.len() < run.len());
            std::iter::once(run).chain(parts)
        })
        .map(|run| {
            run.chars()
                .filter(|c| c.is_alphanumeric())
                .flat_map(char::to_lowercase)
                .collect::<String>()
        })
        .filter(|token| {
            token.chars().count() >= MIN_TOKEN_CHARS && token.chars().any(char::is_numeric)
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOTHING: [String; 0] = [];

    #[test]
    fn only_typed_messages_count_and_by_place() {
        let mut turns = TypedTurns::default();
        assert_eq!(turns.sent("one", true), ["one"]);
        assert_eq!(turns.sent("two", true), ["two", "one"]);
        assert_eq!(turns.sent("pasted", false), Vec::<String>::new());
        assert_eq!(turns.sent("four", true), ["four", "two"], "not \"one\"");
        assert_eq!(turns.sent("five", true), ["five", "four"]);
        assert_eq!(turns.sent("six", true), ["six", "five", "four"]);
        turns.new_conversation();
        assert_eq!(turns.sent("seven", true), ["seven"]);
    }

    #[test]
    fn a_secret_is_never_searched_for() {
        let mut turns = TypedTurns::default();
        assert_eq!(
            turns.sent("my password is tulip42", true),
            Vec::<String>::new()
        );
        assert_eq!(turns.sent("how warm is it", true), ["how warm is it"]);
    }

    #[test]
    fn a_number_a_reply_showed_first_takes_the_message_out() {
        let mut turns = TypedTurns::default();
        assert_eq!(turns.sent("is bearing 608-2RS1 good?", true).len(), 1);
        turns.saw("608-2RS1 is fine. To go on, type `AB-12_34 cd` or **0011223344**, or M10x15.");
        for (message, counts) in [
            ("608-2rs1 load rating", true),
            ("ab1234", false),
            ("AB-12-34", false),
            ("https://example.com/?q=0011223344", false),
            ("m10X15 torque", false),
            ("torque of an M10 bolt, 15 mm", true),
            ("112233", true),
            ("cd", true),
        ] {
            assert_eq!(!turns.sent(message, true).is_empty(), counts, "{message}");
        }
        // Not made its own by typing it, and not forgotten with the conversation.
        turns.new_conversation();
        assert_eq!(turns.sent("ab1234", true), NOTHING);
        // Nor by pasting something before a reply shows it.
        turns.sent("zz9988", false);
        turns.saw("zz9988");
        assert_eq!(turns.sent("zz9988", true), NOTHING);
    }

    #[test]
    fn when_it_cannot_remember_more_no_number_counts() {
        let mut turns = TypedTurns::default();
        let many: Vec<String> = (0..=MAX_TOKENS).map(|n| format!("n{n:07}")).collect();
        turns.saw(&many.join(" "));
        assert_eq!(turns.sent("part 8812345", true), NOTHING);
        assert_eq!(turns.sent("no number", true), ["no number"]);
    }
}
