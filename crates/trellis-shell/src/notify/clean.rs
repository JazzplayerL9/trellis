//! Turning untrusted notification text into plain, bounded text.
//!
//! Any program on the session bus, and through a browser any web page allowed to notify, can
//! put anything in a notification. The shell draws plain text only:
//! - The small HTML subset the notification spec allows (`<b>`, `<i>`, `<u>`, `<a>`, `<img>`)
//!   and a few tags apps send anyway are removed; `<br>` and `<p>` become line breaks. The
//!   server does not advertise `body-markup`, so other `<` characters are kept as text.
//! - Entities are decoded once, after which nothing is parsed again: `&lt;b&gt;` shows `<b>`.
//! - Control characters and Unicode's invisible direction overrides (which can make text read
//!   as something else) are dropped, as are long runs of combining marks.
//! - Only the first [`MAX_RAW_CHARS`] characters are looked at, and results are cut to the
//!   caller's limit with an ellipsis.

/// Characters of raw input examined; anything after that is ignored.
pub const MAX_RAW_CHARS: usize = 8192;

/// Most line breaks kept in a body.
const MAX_BREAKS: usize = 16;

/// Most consecutive combining marks kept on one letter.
const MAX_COMBINING: usize = 3;

/// Tags removed from bodies.
const TAGS: &[&str] = &[
    "a", "b", "big", "br", "code", "div", "em", "font", "i", "img", "li", "p", "s", "small",
    "span", "strong", "sub", "sup", "tt", "u", "ul",
];

/// Characters that are invisible and only serve to disguise text here.
const fn is_deceptive(c: char) -> bool {
    matches!(
        c,
        '\u{00ad}' | '\u{061c}' | '\u{200b}' | '\u{200e}' | '\u{200f}' | '\u{2060}' | '\u{feff}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2066}'..='\u{2069}'
            | '\u{fff9}'..='\u{fffb}'
            | '\u{e0000}'..='\u{e007f}'
    )
}

/// Collapses whitespace, drops control, deceptive and piled-up combining characters, and cuts
/// to `max` characters. Line breaks survive only with `breaks`.
fn tidy(text: impl Iterator<Item = char>, max: usize, breaks: bool) -> String {
    let mut out = String::new();
    let (mut len, mut combining, mut broken) = (0_usize, 0_usize, 0_usize);
    // Whitespace waiting to be written before the next visible character.
    let mut gap: Option<char> = None;
    for c in text {
        if c.is_whitespace() || matches!(c, '\u{2028}' | '\u{2029}') {
            let newline = breaks && matches!(c, '\n' | '\u{2028}' | '\u{2029}');
            if newline && broken < MAX_BREAKS {
                gap = Some('\n');
            } else if gap.is_none() {
                gap = Some(' ');
            }
            continue;
        }
        if c.is_control() || is_deceptive(c) {
            continue;
        }
        if matches!(c, '\u{0300}'..='\u{036f}' | '\u{1ab0}'..='\u{1aff}' | '\u{20d0}'..='\u{20ff}')
        {
            combining = combining.saturating_add(1);
            if combining > MAX_COMBINING {
                continue;
            }
        } else {
            combining = 0;
        }
        let pending = gap.take().filter(|_| !out.is_empty());
        let needed = 1 + usize::from(pending.is_some());
        if len.saturating_add(needed) > max {
            // Room for the ellipsis: replace the last character if the text is full.
            if len >= max {
                let _ = out.pop();
            }
            if max > 0 {
                out.push('\u{2026}');
            }
            return out;
        }
        if let Some(space) = pending {
            broken = broken.saturating_add(usize::from(space == '\n'));
            out.push(space);
        }
        out.push(c);
        len = len.saturating_add(needed);
    }
    out
}

/// One line of plain text (application name, summary, button label), at most `max` characters.
#[must_use]
pub fn clean_line(raw: &str, max: usize) -> String {
    tidy(raw.chars().take(MAX_RAW_CHARS), max, false)
}

/// Body text without markup, line breaks kept, at most `max` characters.
#[must_use]
pub fn clean_body(raw: &str, max: usize) -> String {
    let bounded: String = raw.chars().take(MAX_RAW_CHARS).collect();
    tidy(strip_markup(&bounded).chars(), max, true)
}

/// Removes known tags and decodes entities, in one pass over `text`.
fn strip_markup(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find(['<', '&']) {
        let (before, special) = rest.split_at(at);
        out.push_str(before);
        let parsed = if special.starts_with('<') {
            tag(special)
        } else {
            entity(special)
        };
        if let Some((replacement, len)) = parsed {
            out.extend(replacement);
            rest = special.get(len..).unwrap_or_default();
        } else {
            // Not markup: the character itself (one byte, both are ASCII).
            out.extend(special.chars().next());
            rest = special.get(1..).unwrap_or_default();
        }
    }
    out.push_str(rest);
    out
}

/// A known tag at the start of `text`: its replacement and its length in bytes.
fn tag(text: &str) -> Option<(Option<char>, usize)> {
    let end = text.find('>')?;
    let inner = text.get(1..end)?;
    let name_part = inner.strip_prefix('/').unwrap_or(inner);
    let name_len = name_part
        .find(|c: char| !c.is_ascii_alphanumeric())
        .unwrap_or(name_part.len());
    let (name, attributes) = name_part.split_at(name_len);
    let name = name.to_ascii_lowercase();
    let well_formed =
        attributes.is_empty() || attributes.starts_with('/') || attributes.starts_with(' ');
    if !well_formed || !TAGS.contains(&name.as_str()) {
        return None;
    }
    let replacement = matches!(name.as_str(), "br" | "p" | "div" | "li").then_some('\n');
    Some((replacement, end.saturating_add(1)))
}

/// An entity at the start of `text`: its character and its length in bytes.
fn entity(text: &str) -> Option<(Option<char>, usize)> {
    // The longest accepted one is `&#x10ffff;`.
    let end = text.char_indices().take(10).find(|(_, c)| *c == ';')?.0;
    let name = text.get(1..end)?;
    let decoded = match name {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        "nbsp" => ' ',
        _ => {
            let number = name.strip_prefix('#')?;
            let code = match number.strip_prefix(['x', 'X']) {
                Some(hex) => u32::from_str_radix(hex, 16).ok()?,
                None => number.parse().ok()?,
            };
            char::from_u32(code)?
        }
    };
    Some((Some(decoded), end.saturating_add(1)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markup_is_removed_and_other_angle_brackets_stay() {
        for (raw, want) in [
            ("<b>Hi</b> <I>there</I>", "Hi there"),
            (
                "see <a href=\"https://x.example/?a=1&amp;b=2\">this</a>",
                "see this",
            ),
            ("<img src=\"file:///etc/passwd\" alt=\"x\"/>pic", "pic"),
            ("one<br/>two<br>three<p>four</p>", "one\ntwo\nthree\nfour"),
            ("1 < 2 and 3 > 2", "1 < 2 and 3 > 2"),
            (
                "Vec<String> & <script>x</script>",
                "Vec<String> & <script>x</script>",
            ),
            ("<b", "<b"),
            (
                "a &amp; b &#65;&#x42; &quot;q&quot; &bogus; &",
                "a & b AB \"q\" &bogus; &",
            ),
            // Decoded once, never parsed again.
            ("&lt;b&gt;bold&lt;/b&gt;", "<b>bold</b>"),
            ("&amp;lt;", "&lt;"),
        ] {
            assert_eq!(clean_body(raw, 500), want, "{raw:?}");
        }
    }

    #[test]
    fn invisible_and_control_characters_are_dropped_even_from_entities() {
        assert_eq!(clean_line("pay\u{202e}lap\u{2066}yap", 50), "paylapyap");
        assert_eq!(clean_line("a\u{0}b\u{1b}[31mc\u{7f}", 50), "ab[31mc");
        assert_eq!(clean_body("a&#x202e;b&#0;c&#27;d", 50), "abcd");
        assert_eq!(clean_line("zero\u{200b}width\u{feff}", 50), "zerowidth");
        let zalgo = format!("o{}k", "\u{0301}".repeat(400));
        assert_eq!(clean_line(&zalgo, 50), "o\u{301}\u{301}\u{301}k");
    }

    #[test]
    fn whitespace_collapses_and_only_bodies_keep_line_breaks() {
        assert_eq!(clean_line("  a \t b\n\n c  ", 50), "a b c");
        assert_eq!(clean_body("\n\na  b\r\n\n\n c \n", 50), "a b\nc");
        let many = clean_body(&"x\n".repeat(100), 500);
        assert_eq!(many.matches('\n').count(), MAX_BREAKS);
        assert_eq!(many.matches('x').count(), 100, "later lines are joined");
    }

    #[test]
    fn length_is_bounded_in_characters_with_an_ellipsis() {
        assert_eq!(clean_line("héllo", 5), "héllo");
        assert_eq!(clean_line("héllo!", 5), "héll\u{2026}");
        assert_eq!(clean_line("abcd ef", 5), "abcd\u{2026}");
        assert_eq!(clean_line("abc", 0), "");
        let huge = "é".repeat(MAX_RAW_CHARS * 4);
        assert_eq!(clean_line(&huge, 100).chars().count(), 100);
        assert_eq!(clean_body(&huge, usize::MAX).chars().count(), MAX_RAW_CHARS);
        // Many unclosed tags stay linear and bounded.
        assert_eq!(clean_body(&"<b".repeat(100_000), 10).chars().count(), 10);
    }
}
