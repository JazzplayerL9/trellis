//! The event stream of `trellis-ai ask --events`: one JSON object per line on stdout.
//!
//! This is the contract between the AI process and anything that shows or speaks its replies
//! (the shell's chat panel today). Both sides use the types here, so neither scrapes text.
//!
//! # Wire format (version 1)
//! Every line is a JSON object with `"v": 1` and an `"event"` name:
//!
//! | `event` | fields | meaning |
//! | :-- | :-- | :-- |
//! | `conversation` | `id` | which conversation the question went to, before anything is asked ([`crate::ai_conversation::id`]); none in a workshop chat |
//! | `started` | `provider`, `session_id` | this provider began (or resumed) a conversation |
//! | `delta` | `text` | a piece of reply text, as it is generated |
//! | `text` | `text` | a complete block of reply text; it **replaces** the `delta`s since the last `text`, `tool` or `started` |
//! | `tool` | `name`, `label` | it used a tool; `label` is a short human phrase |
//! | `new_conversation` | `provider` | it no longer has the last conversation; what follows is a new one |
//! | `skipped` | `provider`, `reason` | this provider was unavailable, the next one is tried |
//! | `memory` | `op`, `id`?, `text`, `local_only`, `undo` | Trellis changed (or refused to change) what it remembers; see [`MemoryOp`] |
//! | `done` | `provider`?, `result`, `cost_usd`? | answered; `result` is the final reply. No `provider` means Trellis answered itself (a memory command), and no model was asked |
//! | `error` | `kind`, `provider`?, `message` | no answer; `kind` is `blackout`, `unavailable` or `failed` |
//!
//! `done` or `error` comes exactly once, last. The exit status still says the same thing (0,
//! 1, 3 blackout, 4 unavailable). A tool's arguments are left out on purpose: they can hold
//! text the user typed or a window's contents.
//!
//! # Compatibility
//! New event names and new fields may appear without a version change, so readers ignore what
//! they do not know ([`ParsedLine::Unknown`]). `v` changes only when an existing meaning does;
//! readers refuse a version they do not know ([`ParsedLine::Version`]).
//!
//! # Research
//! Newline-delimited JSON with a type tag is what Claude Code (`--output-format stream-json`)
//! and `agy` emit. As in Claude Code's `--include-partial-messages`, partial text comes *as
//! well as* the complete block, so a reader that ignores `delta` still gets every word.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::config::AiProvider;

/// The version written in every line's `v` field.
pub const AI_EVENTS_VERSION: u64 = 1;

/// Longest event line a reader accepts, in bytes, without its newline.
pub const MAX_AI_EVENT_BYTES: usize = 1024 * 1024;

/// Longest text in one event, in bytes; [`encode_line`] cuts longer text. JSON escaping can
/// make a byte six times longer, so this keeps every line under [`MAX_AI_EVENT_BYTES`].
pub const MAX_AI_EVENT_TEXT_BYTES: usize = 160 * 1024;

/// Why there was no answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AiErrorKind {
    /// The AI is paused: Privacy Blackout is on, the screen is locked, or that cannot be read.
    Blackout,
    /// No configured provider could start.
    Unavailable,
    /// A provider (or `trellis-ai` itself) failed.
    #[serde(other)]
    Failed,
}

/// What happened to the memory (`memory` events).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryOp {
    /// An entry was saved; `text` is the entry.
    Saved,
    /// An entry that said nearly the same was replaced; `text` is the new wording.
    Merged,
    /// An entry was removed; `text` is what it said.
    Removed,
    /// An entry was kept on the review list and is not used: its `text` may not be the
    /// user's own words (it was pasted, or did not come from the chat panel's keyboard).
    Pending,
    /// Nothing was saved; `text` is the reason.
    Refused,
    /// Something to tell the user about memory; `text` is the sentence.
    #[serde(other)]
    Note,
}

/// One event (see the module docs for the meaning of each).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum AiEvent {
    /// The question went to this conversation.
    Conversation {
        /// Its number. More digits than a JavaScript number holds; only ever compare it.
        id: u64,
    },
    /// A provider began.
    Started {
        /// Which one.
        provider: AiProvider,
        /// Its conversation id.
        session_id: String,
    },
    /// A piece of reply text as it is generated.
    Delta {
        /// The piece.
        text: String,
    },
    /// A complete block of reply text, replacing the deltas before it.
    Text {
        /// The block.
        text: String,
    },
    /// A tool was used.
    Tool {
        /// The tool's name.
        name: String,
        /// A short human phrase for it.
        label: String,
    },
    /// The provider no longer has the last conversation and starts a new one.
    NewConversation {
        /// Which one.
        provider: AiProvider,
    },
    /// A provider was unavailable.
    Skipped {
        /// Which one.
        provider: AiProvider,
        /// Why.
        reason: String,
    },
    /// Trellis changed, or refused to change, what it remembers. It comes before the reply.
    Memory {
        /// What happened.
        op: MemoryOp,
        /// The entry's number, when one entry is meant.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        id: Option<u32>,
        /// The entry's text, or the sentence to show (see [`MemoryOp`]).
        text: String,
        /// Whether the entry is kept from providers that run off this machine.
        #[serde(default)]
        local_only: bool,
        /// Whether `trellis-ai memory undo` would put this change back.
        #[serde(default)]
        undo: bool,
    },
    /// The question was answered.
    Done {
        /// Who answered; `None` when Trellis answered itself without asking a model.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        provider: Option<AiProvider>,
        /// The final reply.
        result: String,
        /// What it cost, when reported.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cost_usd: Option<f64>,
    },
    /// The question was not answered.
    Error {
        /// What sort of failure.
        kind: AiErrorKind,
        /// Who failed, if one provider did.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        provider: Option<AiProvider>,
        /// A sentence for the user.
        message: String,
    },
}

/// The event names of version 1.
const KNOWN_EVENTS: [&str; 10] = [
    "conversation",
    "started",
    "delta",
    "text",
    "tool",
    "new_conversation",
    "skipped",
    "memory",
    "done",
    "error",
];

/// `text` cut to at most `max` bytes at a character boundary, with `…` when cut.
fn cut(text: &mut String, max: usize) {
    if text.len() > max {
        let end = text.floor_char_boundary(max);
        text.truncate(end);
        text.push('\u{2026}');
    }
}

/// `event` as one line, newline included. Text over [`MAX_AI_EVENT_TEXT_BYTES`] is cut.
#[must_use]
pub fn encode_line(event: &AiEvent) -> String {
    #[derive(Serialize)]
    struct Line<'a> {
        v: u64,
        #[serde(flatten)]
        event: &'a AiEvent,
    }
    let mut event = event.clone();
    match &mut event {
        AiEvent::Started {
            session_id: text, ..
        }
        | AiEvent::Delta { text }
        | AiEvent::Text { text }
        | AiEvent::Skipped { reason: text, .. }
        | AiEvent::Memory { text, .. }
        | AiEvent::Done { result: text, .. }
        | AiEvent::Error { message: text, .. } => cut(text, MAX_AI_EVENT_TEXT_BYTES),
        AiEvent::Conversation { .. } | AiEvent::NewConversation { .. } => {}
        AiEvent::Tool { name, label } => {
            cut(name, 1024);
            cut(label, 1024);
        }
    }
    // These types always serialize; an empty line is ignored by readers.
    let mut line = serde_json::to_string(&Line {
        v: AI_EVENTS_VERSION,
        event: &event,
    })
    .unwrap_or_default();
    line.push('\n');
    line
}

/// What one line turned out to be.
#[derive(Debug, Clone, PartialEq)]
pub enum ParsedLine {
    /// An event.
    Event(AiEvent),
    /// An event name this build does not know; ignore it.
    Unknown(String),
    /// Another version of the format; stop reading.
    Version(u64),
    /// Not an event line (a stray print, or a known event with a missing field).
    Malformed,
    /// Longer than [`MAX_AI_EVENT_BYTES`]; its bytes were skipped.
    Oversize,
}

/// Reads one line. `None` for a blank one.
#[must_use]
pub fn parse_line(line: &str) -> Option<ParsedLine> {
    let line = line.trim();
    if line.is_empty() {
        return None;
    }
    let Ok(value) = serde_json::from_str::<Value>(line) else {
        return Some(ParsedLine::Malformed);
    };
    let Some(version) = value.get("v").and_then(Value::as_u64) else {
        return Some(ParsedLine::Malformed);
    };
    if version != AI_EVENTS_VERSION {
        return Some(ParsedLine::Version(version));
    }
    let Some(name) = value.get("event").and_then(Value::as_str) else {
        return Some(ParsedLine::Malformed);
    };
    if !KNOWN_EVENTS.contains(&name) {
        return Some(ParsedLine::Unknown(name.to_owned()));
    }
    Some(serde_json::from_value(value).map_or(ParsedLine::Malformed, ParsedLine::Event))
}

/// Turns the bytes of the stream, in pieces of any size, into lines.
///
/// Holds at most [`MAX_AI_EVENT_BYTES`] of an unfinished line.
#[derive(Debug, Default)]
pub struct EventReader {
    partial: Vec<u8>,
    /// Inside a line that is too long: drop bytes until its newline.
    skipping: bool,
}

impl EventReader {
    /// Takes the next `bytes` and returns the lines they complete.
    pub fn push(&mut self, bytes: &[u8]) -> Vec<ParsedLine> {
        let mut out = Vec::new();
        for piece in bytes.split_inclusive(|b| *b == b'\n') {
            let (body, ended) = piece
                .strip_suffix(b"\n")
                .map_or((piece, false), |body| (body, true));
            if !self.skipping {
                if self.partial.len().saturating_add(body.len()) > MAX_AI_EVENT_BYTES {
                    self.partial = Vec::new();
                    self.skipping = true;
                    out.push(ParsedLine::Oversize);
                } else {
                    self.partial.extend_from_slice(body);
                }
            }
            if ended {
                if !self.skipping {
                    out.extend(self.take_line());
                }
                self.skipping = false;
            }
        }
        out
    }

    /// The last line, if the stream ended without a newline.
    pub fn finish(&mut self) -> Option<ParsedLine> {
        self.skipping = false;
        self.take_line()
    }

    fn take_line(&mut self) -> Option<ParsedLine> {
        let line = std::mem::take(&mut self.partial);
        parse_line(&String::from_utf8_lossy(&line))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(t: &str) -> AiEvent {
        AiEvent::Text { text: t.to_owned() }
    }

    fn every_event() -> Vec<AiEvent> {
        vec![
            AiEvent::Conversation {
                id: 1_798_000_000_123_456_789,
            },
            AiEvent::Started {
                provider: AiProvider::Claude,
                session_id: "c-1".into(),
            },
            AiEvent::Delta { text: "Hé".into() },
            text("line one\nline \"two\""),
            AiEvent::Tool {
                name: "screenshot".into(),
                label: "screenshot of the screen".into(),
            },
            AiEvent::NewConversation {
                provider: AiProvider::Claude,
            },
            AiEvent::Skipped {
                provider: AiProvider::Gemini,
                reason: "not installed".into(),
            },
            AiEvent::Memory {
                op: MemoryOp::Saved,
                id: Some(3),
                text: "I prefer dark wallpapers".into(),
                local_only: true,
                undo: true,
            },
            AiEvent::Done {
                provider: Some(AiProvider::Local),
                result: "ok".into(),
                cost_usd: Some(0.25),
            },
            AiEvent::Done {
                provider: None,
                result: "Saved.".into(),
                cost_usd: None,
            },
            AiEvent::Error {
                kind: AiErrorKind::Blackout,
                provider: None,
                message: "paused".into(),
            },
        ]
    }

    #[test]
    fn the_wire_format_is_pinned() {
        assert_eq!(
            encode_line(&text("a\nb")),
            "{\"v\":1,\"event\":\"text\",\"text\":\"a\\nb\"}\n"
        );
        assert_eq!(
            encode_line(&AiEvent::Error {
                kind: AiErrorKind::Unavailable,
                provider: Some(AiProvider::Claude),
                message: "no".into(),
            }),
            "{\"v\":1,\"event\":\"error\",\"kind\":\"unavailable\",\"provider\":\"claude\",\"message\":\"no\"}\n"
        );
    }

    #[test]
    fn memory_events_and_answers_without_a_provider_are_pinned() {
        assert_eq!(
            encode_line(&AiEvent::Memory {
                op: MemoryOp::Removed,
                id: Some(7),
                text: "x".into(),
                local_only: false,
                undo: true,
            }),
            "{\"v\":1,\"event\":\"memory\",\"op\":\"removed\",\"id\":7,\"text\":\"x\",\"local_only\":false,\"undo\":true}\n"
        );
        assert_eq!(
            encode_line(&AiEvent::Done {
                provider: None,
                result: "Saved.".into(),
                cost_usd: None,
            }),
            "{\"v\":1,\"event\":\"done\",\"result\":\"Saved.\"}\n"
        );
        // An operation this build does not know is shown as a plain note, and the flags
        // default to the careful side.
        assert_eq!(
            parse_line("{\"v\":1,\"event\":\"memory\",\"op\":\"pinned\",\"text\":\"t\"}"),
            Some(ParsedLine::Event(AiEvent::Memory {
                op: MemoryOp::Note,
                id: None,
                text: "t".into(),
                local_only: false,
                undo: false,
            }))
        );
    }

    #[test]
    fn every_event_survives_any_split() {
        let events = every_event();
        let wire: String = events.iter().map(encode_line).collect();
        let want: Vec<ParsedLine> = events.into_iter().map(ParsedLine::Event).collect();
        for size in [1, 2, 7, 64, wire.len()] {
            let mut reader = EventReader::default();
            let got: Vec<ParsedLine> = wire
                .as_bytes()
                .chunks(size)
                .flat_map(|chunk| reader.push(chunk))
                .collect();
            assert_eq!(got, want, "chunks of {size}");
            assert_eq!(reader.finish(), None);
        }
    }

    #[test]
    fn unknown_events_versions_and_junk_are_told_apart() {
        let parse = |s: &str| parse_line(s);
        assert_eq!(parse("  "), None);
        assert_eq!(parse("plain text"), Some(ParsedLine::Malformed));
        assert_eq!(parse("{\"event\":\"text\"}"), Some(ParsedLine::Malformed));
        assert_eq!(parse("{\"v\":1}"), Some(ParsedLine::Malformed));
        assert_eq!(
            parse("{\"v\":1,\"event\":\"text\"}"),
            Some(ParsedLine::Malformed),
            "a known event without its field"
        );
        assert_eq!(
            parse("{\"v\":1,\"event\":\"thinking\",\"x\":1}"),
            Some(ParsedLine::Unknown("thinking".into()))
        );
        assert_eq!(
            parse("{\"v\":2,\"event\":\"text\",\"text\":\"a\"}"),
            Some(ParsedLine::Version(2))
        );
        assert_eq!(
            parse("{\"v\":1,\"event\":\"text\",\"text\":\"a\",\"new\":true}"),
            Some(ParsedLine::Event(text("a"))),
            "extra fields are ignored"
        );
        assert_eq!(
            parse("{\"v\":1,\"event\":\"error\",\"kind\":\"new_kind\",\"message\":\"m\"}"),
            Some(ParsedLine::Event(AiEvent::Error {
                kind: AiErrorKind::Failed,
                provider: None,
                message: "m".into()
            }))
        );
    }

    #[test]
    fn an_oversize_line_is_skipped_and_the_next_one_read() {
        let mut reader = EventReader::default();
        let chunk = vec![b'x'; MAX_AI_EVENT_BYTES];
        assert_eq!(reader.push(&chunk), [], "exactly the limit is still held");
        assert_eq!(reader.push(b"y"), [ParsedLine::Oversize]);
        assert_eq!(reader.partial.capacity(), 0, "its memory is released");
        assert_eq!(reader.push(&chunk), [], "reported once");
        let next = format!("tail\n{}", encode_line(&text("after")));
        assert_eq!(
            reader.push(next.as_bytes()),
            [ParsedLine::Event(text("after"))]
        );
    }

    #[test]
    fn a_last_line_without_a_newline_is_read_by_finish() {
        let mut reader = EventReader::default();
        let line = encode_line(&text("end"));
        assert_eq!(reader.push(line.trim_end().as_bytes()), []);
        assert_eq!(reader.finish(), Some(ParsedLine::Event(text("end"))));
        assert_eq!(reader.finish(), None);
    }

    #[test]
    fn huge_text_is_cut_to_fit_a_line_even_when_escaped() {
        let line = encode_line(&text(&"\u{1}".repeat(MAX_AI_EVENT_TEXT_BYTES * 2)));
        assert!(line.len() <= MAX_AI_EVENT_BYTES, "{}", line.len());
        assert!(matches!(
            parse_line(&line),
            Some(ParsedLine::Event(AiEvent::Text { text })) if text.ends_with('\u{2026}')
        ));
        let multibyte = encode_line(&text(&"é".repeat(MAX_AI_EVENT_TEXT_BYTES)));
        assert!(matches!(parse_line(&multibyte), Some(ParsedLine::Event(_))));
    }
}
