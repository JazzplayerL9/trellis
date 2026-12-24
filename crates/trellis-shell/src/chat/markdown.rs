//! The small part of Markdown that chat replies use, turned into blocks the panel can lay out.
//!
//! Paragraphs, headings, bullet and numbered lists, fenced code, tables (kept as fixed-width
//! lines), `**bold**`, `` `code` `` and links. Everything else is shown as the text it is. No
//! HTML, no images, and links are never followed: `[label](url)` becomes `label (url)`, so the
//! real target is always visible and nothing is clickable.
//!
//! # Research (Rule #5)
//! The block and fence rules follow the `CommonMark` 0.31 specification (fences of three or more
//! backticks or tildes, closed by at least as many of the same; list markers `-`, `+`, `*` and
//! one to nine digits with `.` or `)`; a delimiter run opens only before a non-space). Two
//! deliberate differences suit chat: a single newline stays a line break, as chat clients show
//! it, and an unclosed fence runs to the end, so a reply still being written already looks right.
//! `pulldown-cmark` was considered; its full event model (HTML, footnotes, reference links) is
//! more than a panel with one font weight can show, and everything it would add here is attack
//! surface for untrusted text.

/// A stretch of text with one style.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Inline {
    /// The text; may contain newlines (line breaks inside a paragraph).
    pub text: String,
    /// Bold.
    pub bold: bool,
    /// Inline code.
    pub code: bool,
    /// The target shown after a link's label; speech leaves it out.
    pub url: bool,
}

/// A block of a reply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Block {
    /// A paragraph.
    Paragraph(Vec<Inline>),
    /// A heading of any level.
    Heading(Vec<Inline>),
    /// One list item.
    Item {
        /// Nesting depth from 0, at most [`MAX_LIST_DEPTH`].
        depth: u8,
        /// What to draw before it: `•` or its number (`3.`).
        marker: String,
        /// Its text.
        text: Vec<Inline>,
    },
    /// Fixed-width lines: a code block, or a table.
    Code(Vec<String>),
}

/// Deepest list nesting shown.
pub const MAX_LIST_DEPTH: u8 = 4;

/// Parses `text` (already cleaned, see [`super::clean`]) into blocks.
#[must_use]
pub fn parse(text: &str) -> Vec<Block> {
    let mut out = Vec::new();
    // Lines of the open paragraph or list item, joined with newlines.
    let mut open = Open::None;
    let mut lines = text.lines();
    while let Some(line) = lines.next() {
        let trimmed = line.trim_start();
        if let Some(fence) = Fence::opening(line) {
            open.close(&mut out);
            out.push(Block::Code(
                lines
                    .by_ref()
                    .take_while(|l| !fence.closed_by(l))
                    .map(|l| fence.unindent(l).to_owned())
                    .collect(),
            ));
        } else if trimmed.is_empty() {
            open.close(&mut out);
        } else if trimmed.starts_with('|') {
            open.close(&mut out);
            if let Some(Block::Code(rows)) = out.last_mut()
                && rows.first().is_some_and(|row| row.starts_with('|'))
            {
                rows.push(trimmed.to_owned());
            } else {
                out.push(Block::Code(vec![trimmed.to_owned()]));
            }
        } else if let Some(title) = heading(trimmed) {
            open.close(&mut out);
            out.push(Block::Heading(inlines(title)));
        } else if let Some((marker, rest)) = list_marker(trimmed) {
            open.close(&mut out);
            let indent = line.chars().count() - trimmed.chars().count();
            let depth = u8::try_from(indent / 2).map_or(MAX_LIST_DEPTH, |d| d.min(MAX_LIST_DEPTH));
            open = Open::Item(depth, marker, rest.to_owned());
        } else {
            open.add_line(trimmed.trim_end());
        }
    }
    open.close(&mut out);
    out
}

/// The paragraph or list item being read.
enum Open {
    None,
    Paragraph(String),
    Item(u8, String, String),
}

impl Open {
    fn add_line(&mut self, line: &str) {
        match self {
            Self::None => *self = Self::Paragraph(line.to_owned()),
            Self::Paragraph(text) | Self::Item(_, _, text) => {
                text.push('\n');
                text.push_str(line);
            }
        }
    }

    fn close(&mut self, out: &mut Vec<Block>) {
        match std::mem::replace(self, Self::None) {
            Self::None => {}
            Self::Paragraph(text) => out.push(Block::Paragraph(inlines(&text))),
            Self::Item(depth, marker, text) => out.push(Block::Item {
                depth,
                marker,
                text: inlines(&text),
            }),
        }
    }
}

/// An opening code fence.
struct Fence {
    mark: char,
    len: usize,
    indent: usize,
}

/// Whether `line` opens a code block.
pub(super) fn is_fence(line: &str) -> bool {
    Fence::opening(line).is_some()
}

impl Fence {
    fn opening(line: &str) -> Option<Self> {
        let body = line.trim_start_matches(' ');
        let mark = body.chars().next().filter(|c| matches!(c, '`' | '~'))?;
        let len = body.chars().take_while(|c| *c == mark).count();
        let info = body.get(len..)?;
        (len >= 3 && !(mark == '`' && info.contains('`'))).then_some(Self {
            mark,
            len,
            indent: line.len() - body.len(),
        })
    }

    fn closed_by(&self, line: &str) -> bool {
        let line = line.trim();
        line.chars().count() >= self.len && line.chars().all(|c| c == self.mark)
    }

    /// `line` without up to the fence's own indentation (a fence inside a list item).
    fn unindent<'l>(&self, line: &'l str) -> &'l str {
        let spaces = line
            .bytes()
            .take(self.indent)
            .take_while(|b| *b == b' ')
            .count();
        line.get(spaces..).unwrap_or(line)
    }
}

/// The title in `line`, if it is a heading.
pub(super) fn heading(line: &str) -> Option<&str> {
    let level = line.bytes().take_while(|b| *b == b'#').count();
    let rest = line.get(level..)?;
    ((1..=6).contains(&level) && rest.starts_with(' '))
        .then(|| rest.trim().trim_end_matches('#').trim_end())
}

/// The marker and the text of a list item's first line.
pub(super) fn list_marker(line: &str) -> Option<(String, &str)> {
    if let Some(rest) = ["- ", "* ", "+ "].iter().find_map(|m| line.strip_prefix(m)) {
        return Some(("\u{2022}".to_owned(), rest.trim_start()));
    }
    let digits = line.bytes().take_while(u8::is_ascii_digit).count();
    let rest = line.get(digits..)?;
    let after = rest
        .strip_prefix(". ")
        .or_else(|| rest.strip_prefix(") "))?;
    (1..=9)
        .contains(&digits)
        .then(|| (format!("{}.", line.get(..digits).unwrap_or("")), after))
}

/// Splits `text` into styled stretches.
fn inlines(text: &str) -> Vec<Inline> {
    let mut out = Vec::new();
    styled(text, false, &mut out);
    out
}

/// Appends `text` to `out`, bold or not, resolving code, bold and links.
fn styled(text: &str, bold: bool, out: &mut Vec<Inline>) {
    let mut plain = String::new();
    let mut rest = text;
    while let Some(ch) = rest.chars().next() {
        if let Some((inner, after)) = code_span(rest) {
            flush(&mut plain, bold, out);
            out.push(Inline {
                text: inner.to_owned(),
                bold,
                code: true,
                url: false,
            });
            rest = after;
        } else if let Some((inner, after)) = (!bold).then(|| bold_span(rest)).flatten() {
            flush(&mut plain, bold, out);
            styled(inner, true, out);
            rest = after;
        } else if let Some((label, url, after)) = link(rest) {
            plain.push_str(label);
            if label != url {
                flush(&mut plain, bold, out);
                out.push(Inline {
                    text: format!(" ({url})"),
                    bold,
                    code: false,
                    url: true,
                });
            }
            rest = after;
        } else {
            // A backslash before punctuation only quotes it.
            let quoted = (ch == '\\')
                .then(|| rest.chars().nth(1))
                .flatten()
                .filter(char::is_ascii_punctuation);
            let shown = quoted.unwrap_or(ch);
            plain.push(shown);
            let used = shown.len_utf8() + usize::from(quoted.is_some());
            // A run of backticks that opened nothing is plain text as a whole.
            let run = if quoted.is_none() && ch == '`' {
                rest.len() - rest.trim_start_matches('`').len()
            } else {
                used
            };
            plain.push_str(rest.get(used..run).unwrap_or(""));
            rest = rest.get(run.max(used)..).unwrap_or("");
        }
    }
    flush(&mut plain, bold, out);
}

fn flush(plain: &mut String, bold: bool, out: &mut Vec<Inline>) {
    if !plain.is_empty() {
        out.push(Inline {
            text: std::mem::take(plain),
            bold,
            ..Inline::default()
        });
    }
}

/// `` `code` `` at the start of `text`: its content and what follows.
fn code_span(text: &str) -> Option<(&str, &str)> {
    let body = text.trim_start_matches('`');
    let ticks = text.len() - body.len();
    if ticks == 0 {
        return None;
    }
    let mut from = 0;
    loop {
        let start = from + body.get(from..)?.find('`')?;
        let after = body.get(start..)?.trim_start_matches('`');
        let end = body.len() - after.len();
        if end - start == ticks {
            let inner = body.get(..start)?;
            let inner = inner
                .strip_prefix(' ')
                .and_then(|i| i.strip_suffix(' '))
                .filter(|i| !i.trim().is_empty())
                .unwrap_or(inner);
            return Some((inner, after));
        }
        from = end;
    }
}

/// `**bold**` at the start of `text`. `__bold__` is left alone: in these replies it is far more
/// often a name like `__init__`.
fn bold_span(text: &str) -> Option<(&str, &str)> {
    let body = text.strip_prefix("**")?;
    let end = body.find("**")?;
    let inner = body.get(..end)?;
    let tight = !inner.is_empty()
        && !inner.starts_with(char::is_whitespace)
        && !inner.ends_with(char::is_whitespace);
    tight.then_some((inner, body.get(end + 2..)?))
}

/// Longest link label looked for, in bytes; bounds the search in text full of `[`.
const MAX_LABEL_BYTES: usize = 512;

/// Longest link target looked for, in bytes, for the same reason.
const MAX_URL_BYTES: usize = 2048;

/// `[label](url)` at the start of `text`.
fn link(text: &str) -> Option<(&str, &str, &str)> {
    let body = text.strip_prefix('[')?;
    let near = body.get(..body.floor_char_boundary(MAX_LABEL_BYTES))?;
    let label = near.get(..near.find("](")?)?;
    let rest = body.get(label.len() + 2..)?;
    let near = rest.get(..rest.floor_char_boundary(MAX_URL_BYTES + 1))?;
    let url = near.get(..near.find(')')?)?;
    let after = rest.get(url.len() + 1..)?;
    let ok = !label.is_empty()
        && !url.is_empty()
        && !label.contains(['[', '\n'])
        && !url.contains(char::is_whitespace);
    ok.then_some((label, url, after))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(text: &str) -> Inline {
        Inline {
            text: text.to_owned(),
            ..Inline::default()
        }
    }
    fn b(text: &str) -> Inline {
        Inline {
            bold: true,
            ..t(text)
        }
    }
    fn c(text: &str) -> Inline {
        Inline {
            code: true,
            ..t(text)
        }
    }

    #[test]
    fn a_typical_reply_becomes_blocks() {
        let text = "# Plan\n\nFirst line\nsecond line\n\n- one **big** thing\n  - nested\n12) twelve\n\n```rust\nfn main() {}\n\n  indented\n```\nafter";
        assert_eq!(
            parse(text),
            [
                Block::Heading(vec![t("Plan")]),
                Block::Paragraph(vec![t("First line\nsecond line")]),
                Block::Item {
                    depth: 0,
                    marker: "\u{2022}".into(),
                    text: vec![t("one "), b("big"), t(" thing")]
                },
                Block::Item {
                    depth: 1,
                    marker: "\u{2022}".into(),
                    text: vec![t("nested")]
                },
                Block::Item {
                    depth: 0,
                    marker: "12.".into(),
                    text: vec![t("twelve")]
                },
                Block::Code(vec![
                    "fn main() {}".into(),
                    String::new(),
                    "  indented".into()
                ]),
                Block::Paragraph(vec![t("after")]),
            ]
        );
    }

    #[test]
    fn fences_close_only_with_their_own_kind_and_length() {
        assert_eq!(
            parse("````\n```\n~~~~\n````\nx"),
            [
                Block::Code(vec!["```".into(), "~~~~".into()]),
                Block::Paragraph(vec![t("x")])
            ]
        );
        assert_eq!(
            parse("```sh\nstill being writ"),
            [Block::Code(vec!["still being writ".into()])],
            "an unclosed fence runs to the end"
        );
        assert_eq!(
            parse("1. do\n   ```\n   a\n     b\n   ```"),
            [
                Block::Item {
                    depth: 0,
                    marker: "1.".into(),
                    text: vec![t("do")]
                },
                Block::Code(vec!["a".into(), "  b".into()])
            ]
        );
        assert_eq!(parse("``` a`b"), [Block::Paragraph(vec![t("``` a`b")])]);
    }

    #[test]
    fn code_spans_hide_markup_and_unclosed_marks_stay_text() {
        assert_eq!(
            inlines("use `**x**` or ``a`b``"),
            [t("use "), c("**x**"), t(" or "), c("a`b")]
        );
        assert_eq!(inlines("half **bol"), [t("half **bol")]);
        assert_eq!(inlines("tick ` alone"), [t("tick ` alone")]);
        assert_eq!(inlines("2 ** 3 ** 4"), [t("2 ** 3 ** 4")]);
        assert_eq!(
            inlines("**a `b` c**"),
            [
                b("a "),
                Inline {
                    bold: true,
                    ..c("b")
                },
                b(" c")
            ]
        );
        assert_eq!(inlines(r"\*\*not bold\*\*"), [t("**not bold**")]);
        assert_eq!(inlines("snake_case_name"), [t("snake_case_name")]);
        assert_eq!(inlines("def __init__(self)"), [t("def __init__(self)")]);
    }

    #[test]
    fn links_show_where_they_really_go() {
        let url = Inline {
            url: true,
            ..t(" (http://evil.example)")
        };
        assert_eq!(
            inlines("see [bank.example](http://evil.example)!"),
            [t("see bank.example"), url, t("!")]
        );
        assert_eq!(
            inlines("[http://a.example](http://a.example)"),
            [t("http://a.example")]
        );
        assert_eq!(inlines("a[0](x y)"), [t("a[0](x y)")]);
    }

    #[test]
    fn tables_and_non_markup_are_kept_as_written() {
        assert_eq!(
            parse("| a | b |\n|---|---|\n| 1 | 2 |"),
            [Block::Code(vec![
                "| a | b |".into(),
                "|---|---|".into(),
                "| 1 | 2 |".into()
            ])]
        );
        assert_eq!(parse("#hashtag"), [Block::Paragraph(vec![t("#hashtag")])]);
        assert_eq!(parse("<b>x</b>"), [Block::Paragraph(vec![t("<b>x</b>")])]);
        assert_eq!(
            parse("1234567890. x"),
            [Block::Paragraph(vec![t("1234567890. x")])]
        );
        assert_eq!(parse(" \n\n"), []);
    }

    #[test]
    fn hostile_input_terminates_quickly() {
        for text in ["`".repeat(20_000), "**".repeat(20_000), "[".repeat(20_000)] {
            let started = std::time::Instant::now();
            let blocks = parse(&text);
            assert_ne!(blocks, []);
            assert!(started.elapsed() < std::time::Duration::from_secs(2));
        }
    }

    #[test]
    fn a_link_target_is_only_looked_for_nearby() {
        let url = |len| format!("https://{}", "a".repeat(len));
        let shown = |url: &str| inlines(&format!("[x]({url})")).iter().any(|i| i.url);
        assert!(shown(&url(1_000)));
        assert!(shown(&"a".repeat(MAX_URL_BYTES)));
        assert!(!shown(&"a".repeat(MAX_URL_BYTES + 1)));
        assert!(
            !shown(&"\u{e9}".repeat(MAX_URL_BYTES)),
            "cut between characters"
        );
    }
}
