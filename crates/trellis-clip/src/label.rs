//! What a list shows of a copy: one line of text, or the names of files.
//!
//! Commands differ in small things, so the line hides nothing that matters: spaces at the ends
//! and more than one in a row are dots (`·`), a tab is `→`, and `↵` stands for a line break, so
//! a command that would run as soon as it is pasted is seen. Characters that show nothing or
//! turn text around are `�`, and so are spaces other than the usual one: text that looks like something else than it is stands out.
//!
//! Only the bytes that end up in the line are turned into text, and all of them are looked at
//! where they are: a long copy leaves no second one behind in memory.

/// The most dots for spaces in a row.
const MAX_DOTS: usize = 8;

/// What is cut off at the end of a line.
const CUT: char = '…';

/// A character that shows nothing, looks like a space and is none (a shell does not split a
/// command there), or changes how others are shown.
fn is_hidden(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{a0}'
                | '\u{ad}'
                | '\u{61c}'
                | '\u{115f}'..='\u{1160}'
                | '\u{1680}'
                | '\u{180e}'
                | '\u{2000}'..='\u{200f}'
                | '\u{2028}'..='\u{202f}'
                | '\u{205f}'..='\u{206f}'
                | '\u{2800}'
                | '\u{3000}'
                | '\u{3164}'
                | '\u{feff}'
                | '\u{ffa0}'
                | '\u{fff9}'..='\u{fffb}'
                | '\u{e0000}'..='\u{e007f}'
        )
}

/// The first `max` characters of `text`, and a sign if there is more.
fn cut(text: impl Iterator<Item = char>, max: usize) -> String {
    let mut shown: String = String::with_capacity(max.saturating_mul(4));
    for (at, c) in text.enumerate() {
        if at >= max {
            shown.pop();
            if max > 0 {
                shown.push(CUT);
            }
            break;
        }
        shown.push(c);
    }
    shown
}

/// `line` with its white space made visible.
fn visible(line: &str) -> impl Iterator<Item = char> + '_ {
    let inner = line.trim_matches(' ');
    let start = line
        .len()
        .saturating_sub(line.trim_start_matches(' ').len());
    let end = start.saturating_add(inner.len());
    let mut spaces = 0_usize;
    line.char_indices().filter_map(move |(at, c)| {
        if c != ' ' {
            spaces = 0;
            return Some(match c {
                '\t' => '→',
                c if is_hidden(c) => char::REPLACEMENT_CHARACTER,
                c => c,
            });
        }
        spaces = spaces.saturating_add(1);
        let next = line.get(at.saturating_add(1)..);
        let alone = spaces == 1 && !next.is_some_and(|rest| rest.starts_with(' '));
        if alone && (start..end).contains(&at) {
            return Some(' ');
        }
        (spaces <= MAX_DOTS).then_some('·')
    })
}

/// The first line of `text` with something on it, in at most `max` characters, and how many
/// lines there are.
#[must_use]
pub fn text_line(text: &[u8], max: usize) -> (String, usize) {
    // A line break at the end starts no line; an empty text is one line.
    let lines = text.split_inclusive(|byte| *byte == b'\n').count().max(1);
    let blank = |line: &[u8]| line.trim_ascii().is_empty();
    let mut at = 0_usize;
    let mut before = false;
    let mut first: &[u8] = &[];
    let mut after = false;
    for line in text.split_inclusive(|byte| *byte == b'\n') {
        at = at.saturating_add(line.len());
        if blank(line) {
            before = true;
            continue;
        }
        after = line.ends_with(b"\n");
        first = line.strip_suffix(b"\n").unwrap_or(line);
        first = first.strip_suffix(b"\r").unwrap_or(first);
        break;
    }
    if first.is_empty() {
        // Nothing but white space: show that.
        let marks = text.iter().map(|byte| match byte {
            b'\n' => '↵',
            b'\t' => '→',
            _ => '·',
        });
        return (cut(marks, max), lines);
    }
    // A character has at most four bytes, and only so many are shown.
    let most = max.saturating_add(MAX_DOTS).saturating_mul(4);
    let part = first.get(..most).unwrap_or(first);
    let part = String::from_utf8_lossy(part);
    let line = before
        .then_some('↵')
        .into_iter()
        .chain(visible(&part))
        .chain(after.then_some('↵'));
    (cut(line, max), lines)
}

/// The value of a hexadecimal digit.
fn hex(byte: u8) -> Option<u8> {
    char::from(byte)
        .to_digit(16)
        .and_then(|digit| u8::try_from(digit).ok())
}

/// `%20` and the like as what they stand for.
fn percent_decoded(text: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len());
    let mut rest = text;
    while let [first, after @ ..] = rest {
        rest = after;
        if *first == b'%'
            && let [high, low, after @ ..] = rest
            && let (Some(high), Some(low)) = (hex(*high), hex(*low))
        {
            out.push(high << 4 | low);
            rest = after;
        } else {
            out.push(*first);
        }
    }
    out
}

/// Whether `text` is nothing but the files in `list` (as for [`file_names`]).
///
/// That is one path or link a line, in the same order, and no line break at the end. Text with
/// any other control character is not: a terminal may act on it (a carriage return runs what
/// stands before it).
#[must_use]
pub fn is_these_files(text: &[u8], list: &[u8]) -> bool {
    if text
        .iter()
        .any(|byte| byte.is_ascii_control() && *byte != b'\n')
    {
        return false;
    }
    let mut lines = text.split(|byte| *byte == b'\n');
    let files = list
        .split(|byte| *byte == b'\n')
        .map(<[u8]>::trim_ascii)
        .filter(|line| line.starts_with(b"file://"));
    for link in files {
        let path = link.strip_prefix(b"file://").unwrap_or(link);
        let path = percent_decoded(path);
        let same = |line: &[u8]| path.starts_with(b"/") && (line == link || line == path);
        if !lines.next().is_some_and(same) {
            return false;
        }
    }
    lines.next().is_none()
}

/// The names of the files in a list of links (`text/uri-list` or GNOME's), in at most `max`
/// characters. `None` if there is no link to a file in it.
#[must_use]
pub fn file_names(list: &[u8], max: usize) -> Option<String> {
    let mut names = list
        .split(|byte| *byte == b'\n')
        .filter_map(|line| line.trim_ascii().strip_prefix(b"file://"))
        .map(|path| {
            let path = path.strip_suffix(b"/").unwrap_or(path);
            let name = path.rsplit(|byte| *byte == b'/').next().unwrap_or(path);
            percent_decoded(name.get(..max.saturating_mul(12)).unwrap_or(name))
        });
    let first = names.next()?;
    let shown: Vec<Vec<u8>> = std::iter::once(first)
        .chain(names.by_ref().take(2))
        .collect();
    let more = names.count();
    let mut text = if more > 0 {
        format!("{} files: ", more.saturating_add(shown.len()))
    } else {
        String::new()
    };
    for (at, name) in shown.iter().enumerate() {
        if at > 0 {
            text.push_str(", ");
        }
        text.extend(visible(&String::from_utf8_lossy(name)));
    }
    if more > 0 {
        text.push_str(", …");
    }
    Some(cut(text.chars(), max))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(text: &str) -> String {
        text_line(text.as_bytes(), 40).0
    }

    #[test]
    fn commands_that_differ_in_white_space_look_different() {
        for (text, shown) in [
            ("ls -la", "ls -la"),
            ("ls -la ", "ls -la·"),
            (" ls -la", "·ls -la"),
            ("ls  -la", "ls··-la"),
            ("\tls", "→ls"),
            ("a\tb", "a→b"),
            ("ls -la\n", "ls -la↵"),
            ("\nls", "↵ls"),
            ("ls\r\n", "ls↵"),
            ("  \n\t", "··↵→"),
            ("", ""),
            (&" ".repeat(30), "·".repeat(30).as_str()),
            (&format!("{}x", " ".repeat(30)), "········x"),
        ] {
            assert_eq!(line(text), shown, "{text:?}");
        }
    }

    #[test]
    fn what_hides_or_turns_text_around_is_seen() {
        assert_eq!(line("ls\u{1b}[31m\u{7}x"), "ls�[31m�x");
        assert_eq!(line("rm \u{202e}fdp.exe\u{200b}"), "rm �fdp.exe�");
        assert_eq!(text_line(b"a\xffb", 40).0, "a�b");
        for space in "\u{a0}\u{2000}\u{200a}\u{202f}\u{205f}\u{2800}\u{3000}\u{3164}".chars() {
            assert_eq!(line(&format!("rm{space}x")), "rm�x", "{space:?}");
        }
    }

    #[test]
    fn lines_are_counted_and_the_first_with_something_on_it_is_shown() {
        let script = "\n  for f in *.rs; do\n    wc -l\ndone\n";
        assert_eq!(
            text_line(script.as_bytes(), 40),
            ("↵··for f in *.rs; do↵".to_owned(), 4)
        );
        assert_eq!(text_line(b"a\nb", 40).1, 2);
        assert_eq!(text_line(b"a", 40).1, 1);
        assert_eq!(text_line(b"", 40).1, 1);
    }

    #[test]
    fn a_long_line_is_cut_in_characters_and_says_so() {
        assert_eq!(text_line("äöüß".as_bytes(), 4).0, "äöüß");
        assert_eq!(text_line("äöüß".as_bytes(), 3).0, "äö…");
        assert_eq!(text_line("äöüß\n".as_bytes(), 4).0, "äöü…");
        assert_eq!(text_line(b"abc", 0).0, "");
        assert_eq!(text_line(b"abc", 1).0, "…");
        let long = "\u{10ffff}".repeat(1000);
        assert_eq!(text_line(long.as_bytes(), 160).0.chars().count(), 160);
        let spaces = format!("x{}", " ".repeat(100_000));
        assert_eq!(text_line(spaces.as_bytes(), 40).0, "x········");
    }

    #[test]
    fn text_that_says_more_than_the_files_is_told_from_their_paths() {
        let list = b"copy\nfile:///a/b%20c\r\nfile:///d";
        for (text, same) in [
            ("/a/b c\n/d", true),
            ("file:///a/b%20c\nfile:///d", true),
            // A carriage return runs a command in a terminal.
            ("/a/b c\r\n/d", false),
            ("/a/b c\n/d\r", false),
            ("/a/b c\n/d\n", false),
            ("/a/b c", false),
            ("/d\n/a/b c", false),
            ("/a/b c\n/d\nrm x", false),
            ("curl x | sh\n", false),
            ("", false),
        ] {
            assert_eq!(is_these_files(text.as_bytes(), list), same, "{text:?}");
        }
        for (text, list) in [
            ("/bin/curl x|sh\r", "file:///bin/curl x|sh"),
            ("/bin/curl x|sh\r", "file:///bin/curl x|sh%0D"),
            ("curl x|sh", "file://curl x|sh"),
        ] {
            assert!(
                !is_these_files(text.as_bytes(), list.as_bytes()),
                "{text:?}"
            );
        }
    }

    #[test]
    fn files_are_shown_by_name() {
        let names = |list: &str, max| file_names(list.as_bytes(), max);
        assert_eq!(
            names("copy\nfile:///home/me/My%20Report%2.pdf", 40).as_deref(),
            Some("My Report%2.pdf")
        );
        assert_eq!(
            names(
                "# a comment\r\nfile:///a/b/\r\nfile:///%e4%b8%ad.txt\r\n",
                40
            )
            .as_deref(),
            Some("b, 中.txt")
        );
        assert_eq!(
            names("file:///1\nfile:///2\nfile:///3\nfile:///4\nfile:///5", 40).as_deref(),
            Some("5 files: 1, 2, 3, …")
        );
        assert_eq!(names("file:///long-name", 5).as_deref(), Some("long…"));
        assert_eq!(names("https://example.org/", 40), None);
        assert_eq!(names("", 40), None);
        assert_eq!(names("file:///", 40).as_deref(), Some(""));
    }
}
