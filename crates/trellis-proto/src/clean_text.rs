//! Making text from the AI or the web safe to show, copy and speak.
//!
//! It is untrusted: a reply can quote a web page or a window's contents. [`clean_text`] removes
//! what could act on a terminal the text is pasted into, or make it look different from what
//! it says:
//! - terminal escape sequences (ECMA-48 CSI, OSC and other string sequences) and every other
//!   control character except newline (tabs become spaces);
//! - Unicode bidirectional overrides and isolates, which can reorder displayed text ("Trojan
//!   Source", CVE-2021-42574), and invisible characters (zero-width space, word joiner, BOM, tag
//!   characters). The zero-width joiner and non-joiner stay: scripts and emoji need them.

/// `text` with escape sequences, control characters and invisible or reordering characters
/// removed. Newlines stay; `\r\n` becomes `\n`.
#[must_use]
pub fn clean_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\n' => out.push('\n'),
            '\t' => out.push_str("    "),
            '\u{1b}' => skip_escape(&mut chars),
            '\u{9b}' => skip_csi(&mut chars),
            c if c.is_control() || is_deceptive(c) => {}
            c => out.push(c),
        }
    }
    out
}

/// [`clean_text`] on one line of at most `max` characters: newlines become spaces.
#[must_use]
pub fn clean_line(text: &str, max: usize) -> String {
    clean_text(text)
        .chars()
        .map(|c| if c == '\n' { ' ' } else { c })
        .take(max)
        .collect::<String>()
        .trim()
        .to_owned()
}

const fn is_deceptive(c: char) -> bool {
    matches!(
        c,
        '\u{200b}'
            | '\u{200e}'
            | '\u{200f}'
            | '\u{061c}'
            | '\u{2028}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}'
            | '\u{feff}'
            | '\u{fff9}'..='\u{fffb}'
            | '\u{e0000}'..='\u{e007f}'
    )
}

type Chars<'a> = std::iter::Peekable<std::str::Chars<'a>>;

/// Skips what follows an ESC.
fn skip_escape(chars: &mut Chars<'_>) {
    match chars.peek() {
        Some('[') => {
            chars.next();
            skip_csi(chars);
        }
        // OSC, DCS, SOS, PM, APC: a string ended by BEL or ESC \.
        Some(']' | 'P' | 'X' | '^' | '_') => {
            chars.next();
            // An unfinished string must not swallow the whole reply: stop at a newline.
            while let Some(c) = chars.next_if(|c| *c != '\n') {
                if c == '\u{7}' || c == '\u{9c}' {
                    break;
                }
                if c == '\u{1b}' {
                    chars.next_if_eq(&'\\');
                    break;
                }
            }
        }
        // Two-character sequences, with optional intermediate bytes.
        Some(' '..='~') => {
            while chars.next_if(|c| matches!(c, ' '..='/')).is_some() {}
            chars.next_if(|c| matches!(c, '0'..='~'));
        }
        _ => {}
    }
}

/// Skips a control sequence's parameters and final byte.
fn skip_csi(chars: &mut Chars<'_>) {
    while chars.next_if(|c| matches!(c, ' '..='?')).is_some() {}
    chars.next_if(|c| matches!(c, '@'..='~'));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_escapes_disappear_whole() {
        for (raw, want) in [
            ("a\u{1b}[31mred\u{1b}[0m b", "ared b"),
            ("\u{1b}]0;title\u{7}x", "x"),
            (
                "\u{1b}]8;;http://evil\u{1b}\\link\u{1b}]8;;\u{1b}\\",
                "link",
            ),
            ("\u{1b}Pq data\u{1b}\\y", "y"),
            ("\u{1b}(Bz", "z"),
            ("\u{1b}cz", "z"),
            ("\u{9b}2Jq", "q"),
            ("end\u{1b}", "end"),
            ("\u{1b}[", ""),
            ("\u{1b}]52;c;AAAA\nnext line", "\nnext line"),
            ("bell\u{7}\u{8}\u{0}\u{7f}s", "bells"),
        ] {
            assert_eq!(clean_text(raw), want, "{raw:?}");
        }
    }

    #[test]
    fn reordering_and_invisible_characters_disappear_but_joiners_stay() {
        assert_eq!(clean_text("a\u{202e}b\u{2066}c\u{200b}d\u{feff}"), "abcd");
        assert_eq!(clean_text("x\u{e0041}y"), "xy", "tag characters");
        let family = "👩\u{200d}👧";
        assert_eq!(clean_text(family), family);
        assert_eq!(clean_text("é ✓ 日本"), "é ✓ 日本");
    }

    #[test]
    fn whitespace_is_normalized_without_joining_lines() {
        assert_eq!(clean_text("a\tb\r\nc"), "a    b\nc");
        assert_eq!(clean_line(" two\nlines \u{1b}[1m", 100), "two lines");
        assert_eq!(clean_line("abcdef", 3), "abc");
    }
}
