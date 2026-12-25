//! From what the recogniser printed to what the user said.
//!
//! Whisper was trained on subtitles. Given silence or noise it does not answer "nothing": it
//! writes a marker (`[BLANK_AUDIO]`, `(wind blowing)`) or a phrase that ends many videos
//! ("Thank you."). Neither may be sent to the AI as if the user had said it.
//!
//! # Research
//! Koenecke et al., "Careless Whisper: Speech-to-Text Hallucination Harms" (2024), and Barański
//! et al., "Investigation of Whisper ASR Hallucinations Induced by Non-Speech Audio" (2025),
//! which lists the phrases seen most; the list here is the head of theirs plus the subtitle
//! credits `whisper.cpp` users report.

use super::super::clean::clean_line;

/// Longest transcript kept, in characters: a minute of fast speech is about 1500.
const MAX_CHARS: usize = 6000;

/// Whole transcripts that are inventions, in lower case without punctuation.
const INVENTED: [&str; 20] = [
    "thank you",
    "thank you very much",
    "thank you so much",
    "thank you for watching",
    "thank you for watching this video",
    "thanks for watching",
    "thanks for watching and ill see you next time",
    "thank you bye",
    "thank you thank you",
    "you",
    // With a word list, from noise (whisper.cpp 1.9, base.en).
    "the",
    "bye",
    "bye bye",
    "the end",
    "silence",
    "music",
    "please subscribe",
    "please subscribe to my channel",
    "subtitles by the amaraorg community",
    "transcription by castingwords",
];

/// What a transcript turned out to be.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Said {
    /// The user's words.
    Words(String),
    /// Only noise markers, or nothing.
    Nothing,
    /// A phrase Whisper makes up. It is not sent, but shown, in case it was real.
    Invented(String),
}

/// Reads the recogniser's output.
#[must_use]
pub fn read(output: &str) -> Said {
    let text = without_markers(&clean_line(output, MAX_CHARS));
    let words = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if !words.chars().any(char::is_alphanumeric) {
        return Said::Nothing;
    }
    let plain: String = words
        .to_lowercase()
        .replace('-', " ")
        .chars()
        .filter(|c| c.is_alphanumeric() || *c == ' ')
        .collect();
    if INVENTED.contains(&plain.trim()) {
        return Said::Invented(words);
    }
    Said::Words(words)
}

/// `text` without `[…]`, `(…)` and `*…*`, which mark sounds; nobody can speak a bracket.
fn without_markers(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find(['[', '(', '*']) {
        let (before, from) = rest.split_at(start);
        out.push_str(before);
        let close = match from.chars().next() {
            Some('[') => ']',
            Some('(') => ')',
            _ => '*',
        };
        let inside = from.get(1..).unwrap_or("");
        // An unclosed bracket is dropped alone.
        rest = inside.find(close).map_or(inside, |end| {
            out.push(' ');
            inside.get(end + 1..).unwrap_or("")
        });
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_come_through_on_one_line() {
        for (output, want) in [
            (
                " What is on\n my second workspace?\n",
                "What is on my second workspace?",
            ),
            ("[MUSIC] Open Firefox. (coughs)", "Open Firefox."),
            ("Thank you, now close it.", "Thank you, now close it."),
            ("You can stop.", "You can stop."),
            ("Is it 3 * 4", "Is it 3 4"),
            ("\u{1b}[31mRed\u{1b}[0m", "Red"),
        ] {
            assert_eq!(read(output), Said::Words(want.to_owned()), "{output:?}");
        }
    }

    #[test]
    fn markers_and_inventions_are_not_words() {
        for output in [
            "",
            " \n",
            "[BLANK_AUDIO]",
            " (wind blowing)\n[ Silence ]",
            "*sighs*",
            "...",
            "\u{266a}",
        ] {
            assert_eq!(read(output), Said::Nothing, "{output:?}");
        }
        for output in [
            "Thank you.",
            " you",
            "The\n",
            "[Music] Thanks for watching!",
            "Bye-bye.",
            "Bye bye.",
        ] {
            assert!(matches!(read(output), Said::Invented(_)), "{output:?}");
        }
    }
}
