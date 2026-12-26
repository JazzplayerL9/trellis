//! Finding the sentences to speak in a reply that is still being written.
//!
//! [`Narrator`] takes a reply's events and returns each sentence once, in order, as soon as it is
//! complete: when more text follows it, or its paragraph or list item has ended. Text in code
//! blocks and tables is passed over, and so are link targets (see [`super::voice`]). At most
//! [`MAX_SPOKEN_CHARS`] of a reply are spoken.
//!
//! A finished block ([`AiEvent::Text`]) replaces the pieces it was streamed in, so speaking goes
//! on where the pieces left off. If the block turns out to say something else than was streamed,
//! the rest of it is not spoken: a gap is better than hearing things twice.
//!
//! # Research
//! `cadenzia`'s `TextStreamBuffer` (MIT) also waits for a character after the sentence end, so
//! "3.5" and "e.g. this" are not cut. It does not know Markdown, which replies are full of.

use trellis_proto::ai_events::AiEvent;

use super::clean::clean_text;
use super::markdown::{heading, is_fence, list_marker};
use super::voice::{MAX_SPOKEN_CHARS, cut_at_sentence, speakable_text};

/// Words that end in a full stop without ending a sentence (lower case, without the stop).
const ABBREVIATIONS: [&str; 15] = [
    "e.g", "i.e", "dr", "mr", "mrs", "ms", "prof", "st", "vs", "approx", "fig", "cf", "sr", "jr",
    "ca",
];

/// Follows one reply and says what to speak next.
#[derive(Debug, Clone)]
pub struct Narrator {
    /// The block being streamed, as it came.
    raw: String,
    /// How much of the cleaned block has been dealt with, in bytes.
    used: usize,
    /// Characters that may still be spoken.
    left: usize,
    /// The reply had text of its own, so its final result says nothing new.
    had_text: bool,
}

impl Default for Narrator {
    fn default() -> Self {
        Self {
            raw: String::new(),
            used: 0,
            left: MAX_SPOKEN_CHARS,
            had_text: false,
        }
    }
}

impl Narrator {
    /// The sentences `event` completed, as plain text.
    pub fn hear(&mut self, event: &AiEvent) -> Vec<String> {
        match event {
            AiEvent::Delta { text } => {
                self.had_text |= !text.trim().is_empty();
                if self.left == 0 {
                    return Vec::new();
                }
                self.raw.push_str(text);
                self.sentences(false)
            }
            AiEvent::Text { text } => {
                self.had_text |= !text.trim().is_empty();
                self.replace_block(text);
                self.end_block()
            }
            // Whatever was streamed before a tool call is a finished remark ("Let me look.").
            AiEvent::Tool { .. } => self.end_block(),
            AiEvent::Done { result, .. } => {
                if !self.had_text {
                    self.raw.clone_from(result);
                }
                self.end_block()
            }
            AiEvent::Started { .. } | AiEvent::Error { .. } => {
                (self.raw, self.used) = (String::new(), 0);
                Vec::new()
            }
            // A memory line is shown, never spoken: it can hold what the user keeps private.
            AiEvent::Conversation { .. }
            | AiEvent::Skipped { .. }
            | AiEvent::NewConversation { .. }
            | AiEvent::Memory { .. } => Vec::new(),
        }
    }

    fn end_block(&mut self) -> Vec<String> {
        let out = self.sentences(true);
        (self.raw, self.used) = (String::new(), 0);
        out
    }

    /// Takes the finished block, keeping the place reached in the streamed one.
    fn replace_block(&mut self, block: &str) {
        let streamed = clean_text(&self.raw);
        let done = streamed.get(..self.used).unwrap_or(&streamed);
        let finished = clean_text(block);
        // Compared without white space, which is trimmed from finished blocks.
        let mut rest = finished.chars();
        let same = done
            .chars()
            .filter(|c| !c.is_whitespace())
            .all(|c| rest.by_ref().find(|f| !f.is_whitespace()) == Some(c));
        self.used = if same {
            finished.len() - rest.as_str().len()
        } else {
            finished.len()
        };
        self.raw = finished;
    }

    /// The sentences completed in the block; with `ended`, everything that is left of it.
    fn sentences(&mut self, ended: bool) -> Vec<String> {
        let text = clean_text(&self.raw);
        let mut out = Vec::new();
        while self.left > 0 {
            let Some(rest) = text.get(self.used..).filter(|rest| !rest.is_empty()) else {
                break;
            };
            let Some(len) = next_segment(rest, ended) else {
                break;
            };
            self.used += len;
            let sentence = speakable_text(rest.get(..len).unwrap_or(rest));
            if !sentence.is_empty() {
                out.extend(self.within_limit(sentence));
            }
        }
        out
    }

    /// `sentence` if it still fits; the first one is cut to fit. Nothing follows a sentence
    /// that did not fit.
    fn within_limit(&mut self, sentence: String) -> Option<String> {
        let chars = sentence.chars().count();
        if chars <= self.left {
            self.left = self.left.saturating_sub(chars + 1);
            return Some(sentence);
        }
        let first = self.left == MAX_SPOKEN_CHARS;
        self.left = 0;
        first.then(|| cut_at_sentence(&sentence, MAX_SPOKEN_CHARS).to_owned())
    }
}

/// What a line of Markdown starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Start {
    /// Cannot be told yet.
    Unknown,
    Blank,
    Fence,
    /// A table row or heading: one line, whole.
    Line,
    Item,
    Text,
}

fn start_of(line: &str, whole: bool) -> Start {
    let trimmed = line.trim_start();
    if trimmed.is_empty() {
        return if whole { Start::Blank } else { Start::Unknown };
    }
    if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
        return match (whole, is_fence(line)) {
            (false, _) => Start::Unknown,
            (true, true) => Start::Fence,
            (true, false) => Start::Text,
        };
    }
    // Could still become a fence, a marker or a heading.
    if !whole && trimmed.chars().all(|c| "`~#-*+.) 0123456789".contains(c)) {
        return Start::Unknown;
    }
    if trimmed.starts_with('|') || heading(trimmed).is_some() {
        Start::Line
    } else if list_marker(trimmed).is_some() {
        Start::Item
    } else {
        Start::Text
    }
}

/// The first line of `text`, its length with the line break, and whether it is complete.
fn first_line(text: &str, ended: bool) -> (&str, usize, bool) {
    text.find('\n').map_or((text, text.len(), ended), |at| {
        (text.get(..at).unwrap_or(text), at + 1, true)
    })
}

/// The length of the next thing at the start of `text`: a sentence, or something to pass over.
/// `None` if its end has not arrived; with `ended`, nothing more will.
fn next_segment(text: &str, ended: bool) -> Option<usize> {
    let (line, len, whole) = first_line(text, ended);
    match start_of(line, whole) {
        Start::Unknown => None,
        Start::Blank => Some(len),
        Start::Line => whole.then_some(len),
        Start::Fence => fence_end(text, ended),
        Start::Item | Start::Text => sentence_end(text, ended),
    }
}

/// The length of the code block at the start of `text`.
fn fence_end(text: &str, ended: bool) -> Option<usize> {
    let mark = text.trim_start().chars().next()?;
    let ticks = |line: &str| line.trim().chars().take_while(|c| *c == mark).count();
    let mut lines = text.split_inclusive('\n');
    let opening = lines.next()?;
    let (needed, mut len) = (ticks(opening), opening.len());
    for line in lines {
        let closes = ticks(line) >= needed && line.trim().chars().all(|c| c == mark);
        if closes && (line.ends_with('\n') || ended) {
            return Some(len + line.len());
        }
        len += line.len();
    }
    ended.then_some(len)
}

/// The length of the sentence at the start of `text`, a paragraph or list item.
fn sentence_end(text: &str, ended: bool) -> Option<usize> {
    let mut chars = text.char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        if c == '\n' {
            // The paragraph goes on unless something else starts here.
            let after = at + 1;
            let rest = text.get(after..).unwrap_or("");
            let (line, _, whole) = first_line(rest, ended);
            match start_of(line, whole) {
                Start::Unknown => return None,
                Start::Text => continue,
                Start::Blank | Start::Fence | Start::Line | Start::Item => return Some(after),
            }
        }
        if !matches!(c, '.' | '!' | '?' | '\u{2026}') {
            continue;
        }
        let mut end = at + c.len_utf8();
        while let Some((i, closer)) =
            chars.next_if(|(_, c)| ".!?\u{2026})]\"'*_`\u{201d}\u{2019}".contains(*c))
        {
            end = i + closer.len_utf8();
        }
        let rest = text.get(end..).unwrap_or("");
        let head = text.get(..end).unwrap_or(text);
        if !rest.starts_with(char::is_whitespace) || !is_closed(head) || is_no_end(head) {
            continue;
        }
        match rest.trim_start().chars().next() {
            // "etc. and so on"
            Some(next) if next.is_lowercase() => {}
            Some(_) => return Some(end),
            None => break,
        }
    }
    ended.then_some(text.len())
}

/// Whether no code, bold text, bracket or link is open at the end of `text`.
fn is_closed(text: &str) -> bool {
    let count = |c: char| text.matches(c).count();
    count('`').is_multiple_of(2)
        && text.matches("**").count().is_multiple_of(2)
        && count('[') <= count(']')
        && count('(') <= count(')')
}

/// Whether `text` ends in a list number or an abbreviation rather than a sentence end.
fn is_no_end(text: &str) -> bool {
    let Some(before) = text.strip_suffix('.') else {
        return false;
    };
    if before.trim_start().chars().all(|c| c.is_ascii_digit()) {
        return true;
    }
    let word = before
        .rsplit(|c: char| c.is_whitespace() || c == '(')
        .next()
        .unwrap_or("");
    let initial = word.chars().count() == 1 && word.chars().all(|c| c.is_uppercase() && c != 'I');
    initial || ABBREVIATIONS.contains(&word.to_lowercase().as_str())
}

#[cfg(test)]
mod tests {
    use super::super::voice::spoken_text;
    use super::*;
    use trellis_proto::config::AiProvider;

    fn delta(text: &str) -> AiEvent {
        AiEvent::Delta { text: text.into() }
    }

    fn block(text: &str) -> AiEvent {
        AiEvent::Text { text: text.into() }
    }

    fn tool() -> AiEvent {
        AiEvent::Tool {
            name: "x".into(),
            label: "looking".into(),
        }
    }

    fn done(result: &str) -> AiEvent {
        AiEvent::Done {
            provider: Some(AiProvider::Local),
            result: result.into(),
            cost_usd: None,
        }
    }

    const NOTHING: [&str; 0] = [];

    fn all(events: &[AiEvent]) -> Vec<String> {
        let mut narrator = Narrator::default();
        events.iter().flat_map(|e| narrator.hear(e)).collect()
    }

    #[test]
    fn a_sentence_is_ready_as_soon_as_the_next_one_begins() {
        let mut n = Narrator::default();
        for piece in ["The build is ", "done.", " "] {
            assert_eq!(n.hear(&delta(piece)), NOTHING);
        }
        assert_eq!(n.hear(&delta("All")), ["The build is done."]);
        assert_eq!(n.hear(&delta(" passed!\n\nN")), ["All passed!"]);
        let whole = "The build is done. All passed!\n\nNext?";
        assert_eq!(n.hear(&block(whole)), ["Next?"]);
        assert_eq!(n.hear(&done(whole)), NOTHING);
        assert_eq!(
            all(&[block("Forks, spoons etc. and a cup. Yes.")]),
            ["Forks, spoons etc. and a cup.", "Yes."]
        );
    }

    const MARKDOWN: &str = "# Result\n\nIt is **done. Really.** See [the log. Now](http://x/y.Z) \
        or https://z.example/a then. Version 1.25 works, e.g. This one.\nStill \"here.\" Yes.\n\n\
        1. Run `make. All`\n2. Wait\n   for it\n\n| a. B | c |\n|---|---|\n\n```sh\nrm. Rf x\n\n\
        ls\n```\n- last one\n\nReady, Zach?";

    #[test]
    fn however_it_is_streamed_the_same_is_spoken_once() {
        let whole = all(&[block(MARKDOWN), done(MARKDOWN)]);
        assert_eq!(whole.join(" "), spoken_text(MARKDOWN), "the whole reply");
        assert_eq!(whole.first().map(String::as_str), Some("Result."));
        assert!(whole.len() >= 8, "in sentences: {whole:?}");
        let chars: Vec<char> = MARKDOWN.chars().collect();
        for size in [1, 2, 3, 7, 40] {
            let mut events: Vec<AiEvent> = chars
                .chunks(size)
                .map(|c| delta(&c.iter().collect::<String>()))
                .collect();
            events.push(block(MARKDOWN));
            events.push(done(MARKDOWN));
            assert_eq!(all(&events), whole, "in pieces of {size}");
        }
    }

    #[test]
    fn remarks_before_a_tool_call_come_first_and_once() {
        let events = [
            delta("Let me look"),
            delta("."),
            block("Let me look."),
            tool(),
            delta("You have two"),
            delta(" windows."),
            block("You have two windows."),
            done("You have two windows."),
        ];
        assert_eq!(all(&events), ["Let me look.", "You have two windows."]);
        // Without the finished block, the call itself ends the remark.
        assert_eq!(
            all(&[delta("Let me look."), tool(), done("Fine.")]),
            ["Let me look."]
        );
        assert_eq!(all(&[tool(), done("Only a result.")]), ["Only a result."]);
        assert_eq!(all(&[done("")]), NOTHING);
    }

    #[test]
    fn a_block_that_differs_from_its_pieces_is_not_repeated() {
        assert_eq!(
            all(&[delta("One thing. Tw"), block("  One  thing. Two things.")]),
            ["One thing.", "Two things."]
        );
        assert_eq!(
            all(&[delta("One thing. Tw"), block("Another thing. Three.")]),
            ["One thing."]
        );
    }

    #[test]
    fn a_new_start_forgets_unfinished_text() {
        let started = AiEvent::Started {
            provider: AiProvider::Claude,
            session_id: String::new(),
        };
        assert_eq!(
            all(&[delta("Half a sen"), started, delta("Whole one. N"), tool()]),
            ["Whole one.", "N."]
        );
    }

    #[test]
    fn at_most_the_limit_is_spoken() {
        let sentence = "One short sentence here. ";
        let said = all(&[delta(&sentence.repeat(60)), done("")]);
        assert_eq!(said.len(), MAX_SPOKEN_CHARS / sentence.len());
        let long = all(&[block(&"wörd ".repeat(400)), block("More.")]);
        assert_eq!(long.len(), 1);
        assert!(long.concat().chars().count() <= MAX_SPOKEN_CHARS);
        // Nothing short slips in after a sentence that did not fit.
        let first = format!("{}.", "a".repeat(500));
        let second = format!("{}.", "b".repeat(200));
        assert_eq!(all(&[block(&first), block(&second), block("No.")]), [first]);
    }

    #[test]
    fn unfinished_code_is_waited_for_and_never_spoken() {
        let mut n = Narrator::default();
        assert_eq!(n.hear(&delta("Run this:\n``")), NOTHING);
        assert_eq!(n.hear(&delta("`\nls. Then.\n")), ["Run this:"]);
        assert_eq!(n.hear(&delta("cd. Up")), NOTHING);
        assert_eq!(n.hear(&delta("\n```\nDone. ")), NOTHING);
        assert_eq!(n.hear(&tool()), ["Done."]);
        assert_eq!(all(&[block("```\nnever closed. Yes.")]), NOTHING);
    }

    #[test]
    fn escape_sequences_never_reach_the_voice() {
        assert_eq!(
            all(&[
                delta("Red \u{1b}"),
                delta("[31mal"),
                delta("ert. N"),
                tool()
            ]),
            ["Red alert.", "N."]
        );
    }
}
