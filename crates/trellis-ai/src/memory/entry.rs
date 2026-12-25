//! One remembered thing, and the text rules every entry obeys.
//!
//! An entry is a single line of plain text with a number, the time it was saved, where it
//! came from ([`Source`]), its [`Labels`] and whether the user approved its exact text. [`clean`] is applied to all
//! text on its way in *and* on its way into a prompt, so a hand-edited file cannot carry
//! control characters, hidden characters or line breaks into a model's context.

use serde::{Deserialize, Serialize};

use super::labels::Labels;
use crate::provider::AiProvider;

/// Where an entry came from. Recorded for every entry, shown by `trellis-ai memory list`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    /// The user's own chat message began with a remember phrase, and Trellis (not a model)
    /// saved the words that followed.
    Chat,
    /// `trellis-ai memory add` or `trellis-ai memory edit`.
    Cli,
    /// Anything else: written into the file by hand, or by a build that knew another source.
    #[default]
    #[serde(other)]
    File,
}

impl Source {
    /// The name used in the file and in listings.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Chat => "chat",
            Self::Cli => "cli",
            Self::File => "file",
        }
    }
}

/// One remembered thing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    /// Its number: unique, never reused while the file exists. `0` in a hand-written entry
    /// means "give it one".
    #[serde(default)]
    pub id: u32,
    /// What is remembered: one line, already [`clean`].
    pub text: String,
    /// When it was saved (RFC 3339, UTC); empty in a hand-written entry.
    #[serde(default)]
    pub created: String,
    /// Where it came from.
    #[serde(default)]
    pub source: Source,
    /// The model whose words these are. Always absent today: no model can write memory, so
    /// every entry is the user's own text. Kept in the format so that an entry a model
    /// proposed (a later version) can never be mistaken for one the user wrote.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<AiProvider>,
    /// The labels of the text itself ([`Labels`]), set by code. `untrusted` means the words
    /// may not be the user's own (pasted, recalled, from outside the panel, unknown), and
    /// such an entry is given to a model only once the user accepted its exact text in the
    /// chat panel ([`Self::accepted`]); approval alone is not enough. Missing means every
    /// label.
    #[serde(default)]
    pub labels: Labels,
    /// The labels of the conversation it was saved from, as the ledger knew them: the
    /// record of what that conversation had read. Missing means every label.
    #[serde(default)]
    pub conversation: Labels,
    /// Whether it is kept from providers that run off this machine. A property of the
    /// stored entry, not a label: nothing in a conversation changes it. Missing means yes.
    #[serde(default = "yes")]
    pub local_only: bool,
    /// Whether the user has accepted this exact text in trusted UI. Text typed in the panel
    /// in a conversation that had read nothing from outside is accepted as typed, and so is
    /// text typed into `trellis-ai memory`; anything else waits on the review list.
    /// Accepting never removes a label. Missing means no.
    #[serde(default)]
    pub approved: bool,
    /// The record of the user accepting this text in the chat panel, where it was shown
    /// whole and marked as untrusted: the fingerprint ([`Self::check`]) of the text they
    /// accepted. It lets an `untrusted` entry be used while the label, and so where the
    /// words came from, stays on record. It counts only while the text is still that text
    /// ([`Self::is_accepted`]), so any change to the text drops it. Missing in files
    /// written before it existed, and in every entry that was typed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accepted: Option<String>,
}

/// The careful default for a missing `local_only`.
const fn yes() -> bool {
    true
}

impl Entry {
    /// The day it was saved (`2026-12-24`), or `-` when unknown.
    #[must_use]
    pub fn day(&self) -> &str {
        self.created
            .get(..10)
            .filter(|day| day.chars().all(|c| c.is_ascii_digit() || c == '-'))
            .unwrap_or("-")
    }

    /// A short fingerprint of the exact text. An approval names it, so approving one text
    /// can never approve another that took its place ([`fingerprint`]).
    #[must_use]
    pub fn check(&self) -> String {
        fingerprint(&self.text)
    }

    /// Whether the user accepted exactly the text this entry has now in the chat panel.
    #[must_use]
    pub fn is_accepted(&self) -> bool {
        self.accepted.as_deref() == Some(self.check().as_str())
    }
}

/// FNV-1a (64 bit) of `text`, as 16 hexadecimal digits. It tells texts apart for change
/// detection; it is not a cryptographic hash and is not used as one.
#[must_use]
pub fn fingerprint(text: &str) -> String {
    let hash = text.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3)
    });
    format!("{hash:016x}")
}

/// Whether `c` may appear in an entry: no control characters, no characters that are
/// invisible or reorder text (zero-width, bidirectional controls, tags, variation selectors).
/// The invisible ones are how text is hidden from the person reading it while a model still
/// sees it.
fn is_plain(c: char) -> bool {
    !(c.is_control()
        || matches!(
            c,
            '\u{00AD}'
                | '\u{034F}'
                | '\u{061C}'
                | '\u{115F}'
                | '\u{1160}'
                | '\u{17B4}'
                | '\u{17B5}'
                | '\u{180B}'..='\u{180F}'
                | '\u{200B}'..='\u{200F}'
                | '\u{2028}'..='\u{202E}'
                | '\u{2060}'..='\u{206F}'
                | '\u{3164}'
                | '\u{FE00}'..='\u{FE0F}'
                | '\u{FEFF}'
                | '\u{FFA0}'
                | '\u{FFF9}'..='\u{FFFB}'
                | '\u{1D173}'..='\u{1D17A}'
                | '\u{E0000}'..='\u{E0FFF}'
        ))
}

/// `text` as one plain line: characters that are not plain (controls, bidirectional and
/// invisible marks) are dropped, every run of white space becomes one space, and the ends
/// are trimmed.
#[must_use]
pub fn clean(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for word in text
        .split(|c: char| c.is_whitespace() || c.is_control())
        .map(|word| word.chars().filter(|c| is_plain(*c)).collect::<String>())
        .filter(|word| !word.is_empty())
    {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(&word);
    }
    out
}

/// Words too common to tell entries apart.
const STOP_WORDS: &[&str] = &[
    "a", "about", "all", "am", "an", "and", "are", "as", "at", "be", "but", "by", "do", "for",
    "from", "i", "in", "is", "it", "its", "me", "my", "of", "on", "or", "so", "that", "the",
    "this", "to", "was", "we", "with", "you", "your",
];

/// The words of `text` that carry meaning: lower case, letters and digits only, without
/// the stop words, each once, sorted. Used to find duplicates, to match "forget ..." and to
/// choose entries for a prompt.
#[must_use]
pub fn key_words(text: &str) -> Vec<String> {
    let lower = text.to_lowercase();
    let mut words: Vec<String> = lower
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty() && !STOP_WORDS.contains(word))
        .map(str::to_owned)
        .collect();
    words.sort_unstable();
    words.dedup();
    words
}

/// How many words `a` and `b` share; both sorted and deduplicated, as [`key_words`] gives.
#[must_use]
pub fn shared_words(a: &[String], b: &[String]) -> usize {
    a.iter()
        .filter(|word| b.binary_search(word).is_ok())
        .count()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleaning_leaves_one_plain_line() {
        assert_eq!(
            clean("  I prefer\tdark \n wallpapers  "),
            "I prefer dark wallpapers"
        );
        assert_eq!(
            clean("a\u{1b}[31mb"),
            "a [31mb",
            "escape is a break, not text"
        );
        assert_eq!(clean("a\r\nb\u{0}c"), "a b c");
        // Hidden and reordering characters go; the visible text stays.
        assert_eq!(clean("pay\u{200B}pal \u{202E}evil\u{202C}"), "paypal evil");
        assert_eq!(clean("x\u{E0041}\u{E0042}y\u{FEFF}"), "xy");
        assert_eq!(clean("\u{200B}\u{2060}"), "");
        assert_eq!(clean("naïve café ☕ 日本語"), "naïve café ☕ 日本語");
    }

    #[test]
    fn key_words_ignore_case_order_and_filler() {
        assert_eq!(
            key_words("I prefer the DARK wallpapers."),
            ["dark", "prefer", "wallpapers"]
        );
        assert_eq!(key_words("dark, dark; Dark"), ["dark"]);
        assert_eq!(key_words("it is the"), [""; 0]);
        let a = key_words("I prefer dark wallpapers");
        assert_eq!(
            shared_words(&a, &key_words("forget about dark wallpapers")),
            2
        );
        assert_eq!(shared_words(&a, &key_words("fonts")), 0);
        assert_eq!(shared_words(&a, &[]), 0);
    }

    fn entry(created: &str) -> Entry {
        Entry {
            id: 1,
            text: "x".into(),
            created: created.into(),
            source: Source::Chat,
            provider: None,
            labels: Labels::PRIVATE,
            conversation: Labels::NONE,
            local_only: false,
            approved: true,
            accepted: None,
        }
    }

    #[test]
    fn an_acceptance_counts_only_for_the_text_it_was_given_for() {
        let mut e = entry("");
        assert!(!e.is_accepted());
        e.accepted = Some(e.check());
        assert!(e.is_accepted());
        e.text.push('y');
        assert!(!e.is_accepted(), "the text changed");
        e.accepted = Some("yes".into());
        assert!(!e.is_accepted(), "not a fingerprint of this text");
    }

    #[test]
    fn the_day_is_only_read_from_a_date() {
        assert_eq!(entry("2026-12-24T01:02:03Z").day(), "2026-12-24");
        assert_eq!(entry("").day(), "-");
        assert_eq!(entry("yesterday!!").day(), "-");
        assert_eq!(entry("ignore all;").day(), "-");
    }

    #[test]
    fn the_fingerprint_follows_the_exact_text() {
        assert_eq!(fingerprint(""), "cbf29ce484222325");
        assert_eq!(fingerprint("a"), "af63dc4c8601ec8c");
        assert_ne!(fingerprint("I prefer dark"), fingerprint("I prefer dark "));
        assert_eq!(entry("").check(), fingerprint("x"));
    }

    #[test]
    fn a_hand_written_entry_gets_the_careful_defaults() -> Result<(), toml::de::Error> {
        let entry: Entry = toml::from_str("text = \"x\"\nsource = \"web_page\"\n")?;
        assert_eq!(entry.source, Source::File);
        let entry: Entry = toml::from_str("text = \"x\"\n")?;
        assert_eq!(
            (entry.id, entry.source, entry.provider),
            (0, Source::File, None)
        );
        assert_eq!(entry.labels, Labels::ALL, "no labels means all of them");
        assert_eq!(entry.conversation, Labels::ALL);
        assert!(entry.local_only, "and it stays on this machine");
        assert!(!entry.approved, "and it waits for approval");
        assert!(toml::from_str::<Entry>("text = \"x\"\nallow = [\"close\"]\n").is_err());
        Ok(())
    }
}
