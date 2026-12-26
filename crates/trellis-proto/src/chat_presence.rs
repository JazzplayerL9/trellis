//! What the AI chat is doing while its window is closed: [`ChatPresence`], for the bar.
//!
//! The chat publishes it ([`crate::IpcRequest::PublishChatPresence`]) on a connection it holds,
//! so it goes away with the chat, and the supervisor clears it for the session lock and Privacy
//! Blackout. That the microphone is open is not part of it: that is
//! [`crate::VoiceState::Listening`], which has a mark of its own that nothing can take the
//! place of.
//!
//! [`ChatPresence::caption`] holds words the user said. Only the shell's own connections are
//! given it ([`ChatPresence::for_role`]); the AI's and everybody else's see that there is an
//! answer, never what about.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::ipc::ClientRole;
use crate::state::{StateDelta, StateSnapshot};

/// Longest caption, in characters.
pub const MAX_CAPTION_CHARS: usize = 60;

/// What the AI does.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ChatActivity {
    /// Nothing.
    #[default]
    Idle,
    /// It works out what was said, or an answer.
    Thinking,
    /// It reads an answer aloud.
    Speaking,
}

/// See the [module docs](self).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct ChatPresence {
    /// What the AI does.
    pub activity: ChatActivity,
    /// Something in the chat waits for the user: an approval, or words that were not sent.
    pub needs_you: bool,
    /// There is an answer the user has not looked at.
    pub unseen: bool,
    /// A few words for a few seconds: what was understood, or what went wrong.
    pub caption: Option<String>,
}

/// `text` on one line, without control and formatting characters, cut to
/// [`MAX_CAPTION_CHARS`]. `None` if nothing is left.
#[must_use]
pub fn caption(text: &str) -> Option<String> {
    let words: Vec<&str> = text.split_whitespace().collect();
    let line = words.join(" ");
    let mut plain = line.chars().filter(|c| !is_invisible(*c));
    let mut out: String = plain.by_ref().take(MAX_CAPTION_CHARS).collect();
    if plain.next().is_some() {
        out.pop();
        out.truncate(out.trim_end().len());
        out.push('\u{2026}');
    }
    (!out.is_empty()).then_some(out)
}

/// Characters that show nothing, or change how others are shown.
const fn is_invisible(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{ad}' | '\u{61c}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}' | '\u{feff}')
}

impl ChatPresence {
    /// The same with a caption that fits into a bar.
    #[must_use]
    pub fn normalized(mut self) -> Self {
        self.caption = self.caption.as_deref().and_then(caption);
        self
    }

    /// What `role` may know of it.
    #[must_use]
    pub fn for_role(mut self, role: ClientRole) -> Self {
        if role != ClientRole::Shell {
            self.caption = None;
        }
        self
    }

    /// The word for it in the bar; `None` if there is nothing to say. What waits for the user
    /// comes before everything that ends by itself.
    #[must_use]
    pub const fn word(&self) -> Option<&'static str> {
        match self.activity {
            _ if self.needs_you => Some("Needs you"),
            ChatActivity::Speaking => Some("Speaking"),
            ChatActivity::Thinking => Some("Thinking"),
            ChatActivity::Idle if self.unseen => Some("Answer"),
            ChatActivity::Idle => None,
        }
    }
}

impl StateSnapshot {
    /// What `role` may know of it.
    #[must_use]
    pub fn for_role(mut self, role: ClientRole) -> Self {
        self.ai.chat = self.ai.chat.for_role(role);
        self
    }
}

impl StateDelta {
    /// What `role` may know of it.
    #[must_use]
    pub fn for_role(self, role: ClientRole) -> Self {
        match self {
            Self::AiStatusUpdated(mut ai) => {
                ai.chat = ai.chat.for_role(role);
                Self::AiStatusUpdated(ai)
            }
            other => other,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_caption_is_one_short_plain_line() {
        assert_eq!(caption(" a\n b\t c ").as_deref(), Some("a b c"));
        assert_eq!(caption("a\u{202e}b\u{1b}c").as_deref(), Some("abc"));
        assert_eq!(caption(" \n"), None);
        let long = caption(&"word ".repeat(40)).unwrap_or_default();
        assert!(long.chars().count() <= MAX_CAPTION_CHARS && long.ends_with("word\u{2026}"));
        let exact = "x".repeat(MAX_CAPTION_CHARS);
        assert_eq!(caption(&exact), Some(exact));
    }

    #[test]
    fn only_the_shell_gets_the_words() {
        let said = ChatPresence {
            unseen: true,
            caption: Some("my secret".to_owned()),
            ..ChatPresence::default()
        };
        for role in [
            ClientRole::Compositor,
            ClientRole::AiAgent,
            ClientRole::AiActions,
            ClientRole::ExternalMcp,
            ClientRole::SystemDaemon,
            ClientRole::Cli,
        ] {
            let left = said.clone().for_role(role);
            assert!(left.unseen && left.caption.is_none(), "{role:?}");
        }
        assert_eq!(said.clone().for_role(ClientRole::Shell), said);
    }

    #[test]
    fn what_waits_for_the_user_is_said_first() {
        let mut chat = ChatPresence::default();
        assert_eq!(chat.word(), None);
        chat.unseen = true;
        assert_eq!(chat.word(), Some("Answer"));
        chat.activity = ChatActivity::Thinking;
        assert_eq!(chat.word(), Some("Thinking"));
        chat.needs_you = true;
        assert_eq!(chat.word(), Some("Needs you"));
    }
}
