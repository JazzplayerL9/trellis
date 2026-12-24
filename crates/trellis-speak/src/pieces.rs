//! Cutting a sentence into pieces that can be spoken without a gap.
//!
//! The model makes a piece of audio whole, so nothing is heard until the first piece is done,
//! and playing runs dry if the next piece takes longer to make than what is queued lasts. The
//! first piece is therefore short, and later ones may be as long as the queue allows
//! ([`limit`]). Cuts are made where a speaker might breathe: after a comma, else before a
//! joining word, else between words.

/// Characters of the shortest piece worth cutting; less sounds chopped.
pub const MIN_PIECE_CHARS: usize = 24;

/// A piece this much longer than the limit is still taken whole rather than leave a stub.
const SLACK: usize = 10;

/// Words a phrase naturally starts with.
const JOINING: [&str; 26] = [
    "and", "or", "but", "so", "that", "which", "who", "because", "if", "when", "while", "with",
    "without", "for", "from", "to", "in", "on", "at", "by", "of", "as", "than", "is", "are",
    "into",
];

/// The longest piece, in characters, that is made before `ahead` seconds of queued audio run
/// out, when making one character takes `secs_per_char`.
#[must_use]
pub fn limit(ahead: f32, secs_per_char: f32) -> usize {
    // A fifth in reserve: the speed varies with the load and temperature of the machine.
    let chars = ahead * 0.8 / secs_per_char.max(0.001);
    // In range by the clamp.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let chars = chars.clamp(0.0, 10_000.0) as usize;
    chars.max(MIN_PIECE_CHARS)
}

/// Splits off the first piece of `text`, at most about `limit` characters. Pronunciation marks
/// (`[foot client](/…/)`) are never cut.
#[must_use]
pub fn first_piece(text: &str, limit: usize) -> (&str, &str) {
    let text = text.trim();
    let limit = limit.max(MIN_PIECE_CHARS);
    if text.chars().count() <= limit + SLACK {
        return (text, "");
    }
    // Byte positions of the spaces within the limit, never leaving a stub on either side.
    let marks = marks(text);
    let is_cut = |i: usize, c: char| c == ' ' && !marks.iter().any(|mark| mark.contains(&i));
    let spaces: Vec<usize> = text
        .char_indices()
        .take(limit + 1)
        .skip(MIN_PIECE_CHARS / 3)
        .filter(|(i, c)| is_cut(*i, *c))
        .map(|(i, _)| i)
        .collect();
    let comma = |at: &usize| {
        text.get(..*at)
            .is_some_and(|head| head.ends_with([',', ';', ':', '\u{2014}', '.', '!', '?']))
    };
    let joining = |at: &usize| {
        let next = text.get(*at..).unwrap_or("").split_whitespace().next();
        next.is_some_and(|word| JOINING.contains(&word))
    };
    let last = |wanted: &dyn Fn(&usize) -> bool| spaces.iter().rev().find(|at| wanted(at)).copied();
    let at = last(&comma)
        .or_else(|| last(&joining))
        .or_else(|| spaces.last().copied())
        // One very long word: up to its end.
        .or_else(|| {
            text.char_indices()
                .skip(limit)
                .find(|(i, c)| is_cut(*i, *c))
                .map(|(i, _)| i)
        });
    at.and_then(|at| text.split_at_checked(at))
        .map_or((text, ""), |(head, rest)| {
            (head.trim_end(), rest.trim_start())
        })
}

/// Where the pronunciation marks of `text` are, in bytes.
fn marks(text: &str) -> Vec<std::ops::Range<usize>> {
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(start) = text.get(from..).and_then(|t| t.find('[')).map(|i| from + i) {
        let mark = text.get(start..).unwrap_or("");
        let end = mark.find(']').filter(|at| {
            mark.get(at + 1..)
                .is_some_and(|after| after.starts_with("(/"))
        });
        let end = end.and_then(|at| Some(at + mark.get(at..)?.find("/)")? + 2));
        from = start + end.unwrap_or(1);
        if end.is_some() {
            out.push(start..from);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_sentences_stay_whole() {
        assert_eq!(first_piece(" Yes. ", 0), ("Yes.", ""));
        let whole = "x".repeat(MIN_PIECE_CHARS + SLACK);
        assert_eq!(first_piece(&whole, 0), (whole.as_str(), ""));
        assert_eq!(first_piece("", 5), ("", ""));
    }

    #[test]
    fn cuts_prefer_a_comma_then_a_joining_word_then_any_space() {
        assert_eq!(
            first_piece("The build is done, and all of the tests passed.", 24),
            ("The build is done,", "and all of the tests passed.")
        );
        assert_eq!(
            first_piece(
                "The newest build finished with no warnings at all today.",
                30
            ),
            (
                "The newest build finished",
                "with no warnings at all today."
            )
        );
        assert_eq!(
            first_piece(
                "Seventeen quick brown foxes jumped over nine lazy dogs.",
                24
            ),
            ("Seventeen quick brown", "foxes jumped over nine lazy dogs.")
        );
    }

    #[test]
    fn nothing_is_lost_or_reordered() {
        let long = "w".repeat(80);
        for text in [
            "Größe, naïveté and a very long sentence that goes on and on, with one comma at the end.",
            "aaaa bbbb cccc dddd eeee ffff gggg hhhh iiii jjjj kkkk llll mmmm",
            &format!("{long} tail words follow here and more"),
            &long,
        ] {
            for limit in [0, 24, 40, 60] {
                let mut rest = text;
                let mut words = Vec::new();
                while !rest.is_empty() {
                    let (piece, after) = first_piece(rest, limit);
                    assert_ne!(piece, "");
                    words.extend(piece.split_whitespace());
                    rest = after;
                }
                assert_eq!(words, text.split_whitespace().collect::<Vec<_>>());
            }
        }
    }

    #[test]
    fn pronunciation_marks_stay_whole() {
        let mark = "[a very long phrase to say](/x y z/)";
        let text = format!("Ask [him] about {mark} and then go home at once.");
        let mut rest = text.as_str();
        let mut found = false;
        while !rest.is_empty() {
            let (piece, after) = first_piece(rest, 24);
            found |= piece.contains(mark);
            rest = after;
        }
        assert!(found);
        assert_eq!(marks("[x] [y](z) [w](/v").len(), 0);
    }

    #[test]
    fn the_limit_grows_with_the_queue_and_shrinks_with_a_slow_machine() {
        assert_eq!(limit(0.0, 0.02), MIN_PIECE_CHARS);
        assert_eq!(limit(2.0, 0.02), 80);
        assert_eq!(limit(2.0, 0.04), 40);
        assert_eq!(limit(f32::INFINITY, 0.0), 10_000);
        assert_eq!(limit(f32::NAN, 0.02), MIN_PIECE_CHARS);
    }
}
