//! Cutting a sentence into pieces that can be spoken without a gap.
//!
//! The model makes a piece of audio whole, so nothing is heard until the first piece is done,
//! and playing runs dry if the next piece takes longer to make than what is queued lasts. On the
//! other hand every cut can be heard: the model speaks each piece as a phrase of its own. So a
//! sentence is cut as rarely as the speed of the machine allows ([`Pace`]), and where a speaker
//! might breathe: after a comma, else before a joining word. Only when a long stretch has
//! neither is it cut between any two words.
//!
//! Lengths are in *spoken* characters: of a pronunciation mark (`[foot client](/…/)`) only the
//! words count, because the rest takes no time to say.

use std::ops::Range;
use std::time::Duration;

use crate::player::LEAD;

/// Spoken characters of the shortest piece a sentence is cut into; less sounds chopped.
pub const MIN_PIECE_CHARS: usize = 24;

/// The least that may be left for the last piece.
const MIN_LAST_CHARS: usize = 18;

/// The most the first piece is made longer than needed right now, so that fewer follow. It bounds
/// the wait for the first sound.
const MAX_AHEAD_CHARS: usize = 60;

/// The longest that speech is put off, whatever the pace says.
const LONGEST_WAIT: Duration = Duration::from_secs(8);

/// How much of the time there is may be planned with: the speed varies with the load and
/// temperature of the machine.
const USABLE: f32 = 0.8;

/// Making any piece takes as long as this many characters more would.
const OVERHEAD_CHARS: usize = 8;

/// Words a phrase naturally starts with.
const JOINING: [&str; 26] = [
    "and", "or", "but", "so", "that", "which", "who", "because", "if", "when", "while", "with",
    "without", "for", "from", "to", "in", "on", "at", "by", "of", "as", "than", "is", "are",
    "into",
];

/// How fast speech is made and played, in seconds per spoken character (see also
/// `OVERHEAD_CHARS`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pace {
    /// What the model needs.
    pub made: f32,
    /// What saying it takes.
    pub played: f32,
}

impl Default for Pace {
    /// A guess, until something has been measured.
    fn default() -> Self {
        Self {
            made: 0.02,
            played: 0.042,
        }
    }
}

impl Pace {
    /// Learns from a piece of `chars` spoken characters that took `made` to make and lasts
    /// `length`.
    pub fn learn(&mut self, chars: usize, made: Duration, length: Duration) {
        let now = made.as_secs_f32() / as_f32(chars + OVERHEAD_CHARS);
        let chars = as_f32(chars.max(1));
        // Follow the machine's speed, slower at once and faster with care.
        self.made = now.max(f32::midpoint(self.made, now));
        self.played = f32::midpoint(self.played, length.as_secs_f32() / chars);
    }

    /// How much later than now `ahead` of sound has to begin, so that pieces of `chars` spoken
    /// characters, made one after the other from now on, are each ready in time.
    pub fn shortfall(self, ahead: Duration, chars: impl Iterator<Item = usize>) -> Duration {
        let mut ahead = ahead.as_secs_f32();
        let mut late = 0.0_f32;
        for chars in chars {
            let made = as_f32(chars + OVERHEAD_CHARS) * self.made;
            late = late.max(made / USABLE - ahead);
            ahead += as_f32(chars).mul_add(self.played, -made);
        }
        Duration::try_from_secs_f32(late).map_or(LONGEST_WAIT, |late| late.min(LONGEST_WAIT))
    }

    /// The length the next piece should have when `left` characters of the sentence are left and
    /// `ahead` of sound is queued.
    fn wanted(self, left: usize, ahead: Duration) -> usize {
        let made = self.made.max(0.001);
        let ready = ahead.as_secs_f32() * USABLE / made - as_f32(OVERHEAD_CHARS);
        // The player takes this much of the first piece at once.
        let taken = if ahead.is_zero() {
            LEAD
        } else {
            Duration::ZERO
        };
        // So long that the rest can be made while it plays: one cut is enough.
        let enough = as_f32(left + OVERHEAD_CHARS).mul_add(made, taken.as_secs_f32())
            / self.played.mul_add(USABLE, made);
        // In range by the clamp; NaN becomes 0.
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let wanted = ready
            .max(enough.min(as_f32(MAX_AHEAD_CHARS)))
            .clamp(0.0, 10_000.0) as usize;
        wanted.max(MIN_PIECE_CHARS)
    }
}

/// Texts are at most a few thousand characters long.
#[allow(clippy::cast_precision_loss)]
const fn as_f32(chars: usize) -> f32 {
    chars as f32
}

/// How good a place is for a cut; the best first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Place {
    Comma,
    Joining,
    Space,
}

/// Splits off the first piece of the sentence `text`, for a queue with `ahead` of sound in it.
/// Pronunciation marks are never cut.
#[must_use]
pub fn first_piece(text: &str, ahead: Duration, pace: Pace) -> (&str, &str) {
    let text = text.trim();
    let all = spoken_chars(text);
    let wanted = pace.wanted(all, ahead);
    // A little over is better risked than a stub cut off: long pieces are made faster than
    // short ones for their length.
    if all <= wanted * 5 / 4 || all < MIN_PIECE_CHARS + MIN_LAST_CHARS {
        return (text, "");
    }
    let cuts = cuts(text, all);
    // The nearest to the wanted length, among those of a kind that are not far off.
    let nearest = |place: Place, most: usize| {
        cuts.iter()
            .filter(|cut| cut.2 == place && cut.1 >= wanted * 3 / 4 && cut.1 <= most)
            .min_by_key(|cut| cut.1.abs_diff(wanted))
    };
    let (near, far) = (wanted * 8 / 5, wanted * 11 / 5);
    let best = nearest(Place::Comma, near)
        .or_else(|| nearest(Place::Joining, near))
        .or_else(|| nearest(Place::Comma, far))
        .or_else(|| nearest(Place::Joining, far));
    let cut = match best {
        Some(cut) => cut.0,
        // Rather a little later than chopped.
        None if all <= far => return (text, ""),
        None => match nearest(Place::Space, usize::MAX) {
            Some(cut) => cut.0,
            None => return (text, ""),
        },
    };
    text.split_at_checked(cut)
        .map_or((text, ""), |(head, rest)| {
            (head.trim_end(), rest.trim_start())
        })
}

/// Whether `piece` ends where a speaker makes a short pause.
#[must_use]
pub fn ends_with_pause(piece: &str) -> bool {
    piece.ends_with([',', ';', ':', '\u{2014}'])
}

/// The places where `text`, of `all` spoken characters, may be cut: byte position, spoken
/// characters before it, and kind. None leaves a stub on either side.
fn cuts(text: &str, all: usize) -> Vec<(usize, usize, Place)> {
    let marks = marks(text);
    let mut before = 0;
    let mut out = Vec::new();
    for (at, c) in text.char_indices() {
        let in_mark = marks.iter().any(|mark| mark.whole.contains(&at));
        if c == ' '
            && !in_mark
            && before >= MIN_PIECE_CHARS
            && all.saturating_sub(before + 1) >= MIN_LAST_CHARS
        {
            let (head, rest) = text.split_at_checked(at).unwrap_or((text, ""));
            let next = rest.split_whitespace().next().unwrap_or("");
            let place = if ends_with_pause(head) {
                Place::Comma
            } else if JOINING.contains(&next) {
                Place::Joining
            } else {
                Place::Space
            };
            out.push((at, before, place));
        }
        before += usize::from(is_spoken(&marks, at));
    }
    out
}

/// How many characters of `text` are said.
#[must_use]
pub fn spoken_chars(text: &str) -> usize {
    let marks = marks(text);
    text.char_indices()
        .filter(|(at, _)| is_spoken(&marks, *at))
        .count()
}

fn is_spoken(marks: &[Mark], at: usize) -> bool {
    marks
        .iter()
        .find(|mark| mark.whole.contains(&at))
        .is_none_or(|mark| mark.words.contains(&at))
}

/// Where a pronunciation mark is, in bytes.
#[derive(Debug)]
struct Mark {
    whole: Range<usize>,
    /// What it is about, without the brackets.
    words: Range<usize>,
}

/// The pronunciation marks of `text`.
fn marks(text: &str) -> Vec<Mark> {
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(start) = text.get(from..).and_then(|t| t.find('[')).map(|i| from + i) {
        let mark = text.get(start..).unwrap_or("");
        let words = mark.find(']').filter(|at| {
            mark.get(at + 1..)
                .is_some_and(|after| after.starts_with("(/"))
        });
        let end = words.and_then(|at| Some((at, at + mark.get(at..)?.find("/)")? + 2)));
        from = start + end.map_or(1, |(_, end)| end);
        if let Some((words, _)) = end {
            out.push(Mark {
                whole: start..from,
                words: start + 1..start + words,
            });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const SLOW: Pace = Pace {
        made: 0.05,
        played: 0.05,
    };

    fn cut(text: &str) -> (&str, &str) {
        first_piece(text, Duration::ZERO, Pace::default())
    }

    #[test]
    fn short_sentences_stay_whole() {
        assert_eq!(cut(" Yes. "), ("Yes.", ""));
        assert_eq!(cut(""), ("", ""));
        let just = "Twenty characters on, and then some more.";
        assert_eq!(just.len(), MIN_PIECE_CHARS + MIN_LAST_CHARS - 1);
        assert_eq!(first_piece(just, Duration::ZERO, SLOW), (just, ""));
    }

    #[test]
    fn cuts_prefer_a_comma_then_a_joining_word() {
        assert_eq!(
            cut("The newest build is done, and all of the tests passed."),
            ("The newest build is done,", "and all of the tests passed.")
        );
        assert_eq!(
            cut("The newest build finished with no warnings at all today."),
            (
                "The newest build finished",
                "with no warnings at all today."
            )
        );
    }

    #[test]
    fn a_comma_wins_over_a_joining_word_that_is_nearer() {
        assert_eq!(
            cut("The newest build with all fixes is ready, everybody can have it soon now."),
            (
                "The newest build with all fixes is ready,",
                "everybody can have it soon now."
            )
        );
    }

    #[test]
    fn a_sentence_without_a_good_place_is_cut_only_if_it_is_very_long() {
        let words = "Seventeen quick brown foxes jumped over nine";
        assert_eq!(cut(words), (words, ""));
        let long = [words; 4].join(" ");
        let (piece, rest) = cut(&long);
        assert!((MIN_PIECE_CHARS..=70).contains(&piece.len()), "{piece}");
        assert_eq!(format!("{piece} {rest}"), long);
    }

    #[test]
    fn only_spoken_characters_count() {
        assert_eq!(spoken_chars("[Zach](/zˈæk/), hi [you] [b](c)"), 21);
        // The name alone used to be a piece, over long before the next was made.
        let (piece, rest) =
            cut("[Zach](/zˈæk/), the build is finished and all of the tests passed today.");
        assert_eq!(piece, "[Zach](/zˈæk/), the build is finished");
        assert_eq!(rest, "and all of the tests passed today.");
        let (piece, rest) =
            cut("I moved the window for [Zach](/zˈæk/) to the second workspace just now.");
        assert_eq!(piece, "I moved the window for [Zach](/zˈæk/)");
        assert_eq!(rest, "to the second workspace just now.");
    }

    #[test]
    fn nothing_is_lost_reordered_or_very_short() {
        let long = "w".repeat(80);
        for text in [
            "Größe, naïveté and a very long sentence that goes on and on, with one comma at the end.",
            "aaaa bbbb cccc dddd eeee ffff gggg hhhh iiii jjjj kkkk llll mmmm nnnn oooo pppp qqqq rrrr",
            &format!("{long} tail words follow here and more"),
            &long,
            "a, b, c, d, e, f, g, h, i, j, k, l, m, n, o, p, q, r, s, t, u, v, w, x, y, z.",
        ] {
            for ahead in [0, 500, 1500, 60_000].map(Duration::from_millis) {
                for pace in [Pace::default(), SLOW] {
                    let mut rest = text;
                    let mut words = Vec::new();
                    while !rest.is_empty() {
                        let (piece, after) = first_piece(rest, ahead, pace);
                        assert!(piece.chars().count() >= MIN_LAST_CHARS, "{piece}");
                        words.extend(piece.split_whitespace());
                        rest = after;
                    }
                    assert_eq!(words, text.split_whitespace().collect::<Vec<_>>());
                }
            }
        }
    }

    #[test]
    fn pronunciation_marks_stay_whole() {
        let mark = "[a very long phrase to say](/x y z/)";
        let text = format!("Ask [him] about {mark} and then go home at once.");
        let (piece, rest) = cut(&text);
        assert!(piece.contains(mark) || rest.contains(mark), "{piece}");
        assert_eq!(marks("[x] [y](z) [w](/v").len(), 0);
    }

    #[test]
    fn a_slow_machine_starts_with_a_longer_piece_instead_of_more_cuts() {
        let text = "The first part of it is here, the second part comes after it, \
                    and the third part is at the end.";
        let fast = Pace {
            made: 0.01,
            played: 0.05,
        };
        let fast = first_piece(text, Duration::ZERO, fast);
        assert_eq!(fast.0, "The first part of it is here,");
        let slow = first_piece(text, Duration::ZERO, SLOW);
        assert!(slow.0.ends_with("comes after it,"), "{slow:?}");
        // Queued sound buys the time to make all of it.
        assert_eq!(first_piece(text, Duration::from_secs(10), SLOW), (text, ""));
    }

    #[test]
    fn the_pace_follows_a_slower_machine_at_once_and_a_faster_one_with_care() {
        let second = Duration::from_secs(1);
        let mut pace = Pace::default();
        pace.learn(2, second, second);
        assert_eq!(pace.made, 0.1);
        pace.learn(12, second, second);
        assert_eq!(pace.made, 0.075);
        assert_eq!(
            pace.played,
            f32::midpoint(f32::midpoint(0.042, 0.5), 1.0 / 12.0)
        );
        let slower = Pace {
            made: 0.04,
            ..Pace::default()
        };
        assert!(slower.wanted(50, Duration::ZERO) > Pace::default().wanted(50, Duration::ZERO));
        pace.learn(0, Duration::ZERO, Duration::ZERO);
        assert!(pace.wanted(1000, second) <= 10_000);
        // The player takes the first 200 ms at once, so a first piece has to last longer.
        let pace = Pace::default();
        assert_eq!(pace.wanted(60, Duration::ZERO), 29);
        assert_eq!(pace.wanted(60, Duration::from_millis(1)), 25);
    }

    #[test]
    fn the_wait_covers_every_piece_to_come() {
        // 32 characters take 1 s to make (as long as 40 without the overhead) and last 1.6 s.
        let pace = Pace {
            made: 0.025,
            played: 0.05,
        };
        let secs = Duration::from_secs_f32;
        let wait = |ahead, chars: &[usize]| {
            let wait = pace.shortfall(secs(ahead), chars.iter().copied());
            (wait.as_secs_f32() * 100.0).round()
        };
        assert_eq!(wait(0.0, &[]), 0.0);
        assert_eq!(wait(2.0, &[32]), 0.0);
        // 1 s, and a quarter in reserve.
        assert_eq!(wait(1.0, &[32]), 25.0);
        // The second needs 2 s and its reserve, and after the first there are only 1.6 s.
        assert_eq!(wait(1.0, &[32, 72]), 90.0);
        assert_eq!(wait(0.0, &[100_000]), 800.0);
        let broken = Pace {
            made: f32::INFINITY,
            ..pace
        };
        assert_eq!(
            broken.shortfall(secs(1.0), std::iter::once(1)),
            LONGEST_WAIT
        );
    }
}
