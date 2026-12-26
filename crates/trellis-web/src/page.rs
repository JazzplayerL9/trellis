//! The text of an HTML page: what is left without tags, scripts and styles.
//!
//! This is no browser. It does not build a tree, run anything or load anything, and what a page
//! hides with a style sheet comes out as text too. That is fine for its one use, giving a model
//! something to read which it is told not to trust.
//!
//! # Research
//! - **WHATWG HTML Standard §13.2** (tokenization), behaviour only: comments, raw text elements
//!   that end at their own end tag alone, attribute values that may hold `>`, and character
//!   references, of which the common names are known here and all numbers.

/// Longest text returned, in characters.
pub const MAX_TEXT_CHARS: usize = 20_000;

/// Elements whose contents are not text for a reader.
const SKIPPED: [&str; 8] = [
    "script", "style", "noscript", "template", "svg", "iframe", "object", "select",
];

/// Elements that begin a line of their own.
const LINES: [&str; 27] = [
    "p",
    "div",
    "br",
    "li",
    "ul",
    "ol",
    "tr",
    "table",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "section",
    "article",
    "header",
    "footer",
    "main",
    "nav",
    "aside",
    "blockquote",
    "pre",
    "dt",
    "dd",
    "hr",
    "title",
];

/// Character references by name.
const NAMED: [(&str, &str); 24] = [
    ("amp", "&"),
    ("lt", "<"),
    ("gt", ">"),
    ("quot", "\""),
    ("apos", "'"),
    ("nbsp", " "),
    ("ensp", " "),
    ("emsp", " "),
    ("thinsp", " "),
    ("shy", ""),
    ("ndash", "–"),
    ("mdash", "—"),
    ("lsquo", "‘"),
    ("rsquo", "’"),
    ("ldquo", "“"),
    ("rdquo", "”"),
    ("hellip", "…"),
    ("middot", "·"),
    ("times", "×"),
    ("deg", "°"),
    ("micro", "µ"),
    ("plusmn", "±"),
    ("frac12", "½"),
    ("copy", "©"),
];

/// The text of `html`, at most [`MAX_TEXT_CHARS`] of it, with blank lines and spaces squeezed.
#[must_use]
pub fn text(html: &str) -> String {
    let mut out = Text::default();
    let mut rest = html;
    while !out.is_full() {
        let Some(open) = rest.find('<') else {
            out.add(rest);
            break;
        };
        let (before, tag) = rest.split_at_checked(open).unwrap_or((rest, ""));
        out.add(before);
        rest = after_tag(tag, &mut out);
    }
    out.finish()
}

/// Handles what begins with `<` and returns what follows it.
fn after_tag<'a>(tag: &'a str, out: &mut Text) -> &'a str {
    if let Some(comment) = tag.strip_prefix("<!--") {
        // `<!-->` is a whole comment.
        return comment
            .strip_prefix('>')
            .unwrap_or_else(|| comment.split_once("-->").map_or("", |(_, after)| after));
    }
    let inner = tag.get(1..).unwrap_or_default();
    let closing = inner.starts_with('/');
    let name: String = inner
        .trim_start_matches('/')
        .chars()
        .take_while(char::is_ascii_alphanumeric)
        .take(16)
        .collect::<String>()
        .to_ascii_lowercase();
    if name.is_empty() && !inner.starts_with(['!', '?', '/']) {
        // "a < b"
        out.add("<");
        return inner;
    }
    let after = end_of_tag(inner);
    if LINES.contains(&name.as_str()) {
        out.new_line();
        if name == "li" && !closing {
            out.add("- ");
        }
    } else if matches!(name.as_str(), "td" | "th") {
        out.add(" ");
    }
    if !closing && SKIPPED.contains(&name.as_str()) && !is_self_closed(inner, after) {
        return after_element(after, &name);
    }
    after
}

fn is_self_closed(inner: &str, after: &str) -> bool {
    inner
        .get(..inner.len().saturating_sub(after.len()))
        .is_some_and(|tag| tag.ends_with("/>"))
}

/// What follows the tag `inner` is the inside of. A `>` in a quoted value does not end it.
fn end_of_tag(inner: &str) -> &str {
    let mut quote = None;
    let mut after_equals = false;
    for (at, byte) in inner.bytes().enumerate() {
        match quote {
            Some(open) if byte == open => quote = None,
            None if byte == b'>' => return inner.get(at + 1..).unwrap_or_default(),
            None if after_equals && matches!(byte, b'"' | b'\'') => quote = Some(byte),
            Some(_) | None => {}
        }
        if !byte.is_ascii_whitespace() {
            after_equals = byte == b'=';
        }
    }
    ""
}

/// What follows the end tag of `name` in `rest`; nothing if it never ends.
fn after_element<'a>(rest: &'a str, name: &str) -> &'a str {
    let mut from = 0;
    while let Some(at) = rest.get(from..).and_then(|r| r.find("</")) {
        let inner = rest.get(from + at + 2..).unwrap_or_default();
        let named = inner
            .get(..name.len())
            .is_some_and(|n| n.eq_ignore_ascii_case(name))
            && !inner
                .get(name.len()..)
                .is_some_and(|r| r.starts_with(|c: char| c.is_ascii_alphanumeric()));
        if named {
            return end_of_tag(inner);
        }
        from += at + 2;
    }
    ""
}

/// Gathers text, squeezing spaces.
#[derive(Debug, Default)]
struct Text {
    out: String,
    chars: usize,
    /// White space since the last character.
    space: bool,
    /// Lines ended since then.
    lines: usize,
}

impl Text {
    const fn is_full(&self) -> bool {
        self.chars >= MAX_TEXT_CHARS
    }

    fn put(&mut self, c: char) {
        if !self.is_full() {
            self.chars += 1;
            self.out.push(c);
        }
    }

    fn character(&mut self, c: char) {
        if c.is_whitespace() {
            self.space = true;
            return;
        }
        if !self.out.is_empty() {
            if self.lines > 0 {
                self.put('\n');
            } else if self.space {
                self.put(' ');
            }
        }
        self.space = false;
        self.lines = 0;
        self.put(c);
    }

    const fn new_line(&mut self) {
        self.lines += 1;
    }

    fn add(&mut self, raw: &str) {
        let mut rest = raw;
        while !self.is_full()
            && let Some(at) = rest.find('&')
        {
            let (before, reference) = rest.split_at_checked(at).unwrap_or((rest, ""));
            before.chars().for_each(|c| self.character(c));
            let (meant, length) = reference_at(reference).unwrap_or_else(|| ("&".to_owned(), 1));
            meant.chars().for_each(|c| self.character(c));
            rest = reference.get(length..).unwrap_or_default();
        }
        for c in rest.chars() {
            if self.is_full() {
                break;
            }
            self.character(c);
        }
    }

    fn finish(self) -> String {
        self.out
    }
}

/// The character reference `text` begins with: what it means and how long it is.
fn reference_at(text: &str) -> Option<(String, usize)> {
    // The longest name here has 6 letters, the longest number 7 digits.
    let end = text.bytes().take(12).position(|b| b == b';')?;
    let name = text.get(1..end)?;
    let meant = if let Some(number) = name.strip_prefix('#') {
        let code = match number.strip_prefix(['x', 'X']) {
            Some(hex) => u32::from_str_radix(hex, 16).ok()?,
            None => number.parse().ok()?,
        };
        char::from_u32(code).filter(|c| *c != '\0')?.to_string()
    } else {
        let (_, meant) = NAMED.iter().find(|(known, _)| *known == name)?;
        (*meant).to_owned()
    };
    Some((meant, end + 1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_becomes_its_text() {
        let page = "<!doctype html><html><head><title>Bolts &amp; nuts</title>\
            <style>p { color: red }</style><script>if (a < b) { x('</p>') }</script></head>\
            <body class=\"a > b\"><h1>M6</h1><p>Torque:&nbsp;10&#160;N&#xB7;m,\n  dry</p>\
            <!-- hidden <p>no</p> --><ul><li>one<li>two</ul>\
            <table><tr><td>a</td><td>b</td></tr></table>x&lt;y</body></html>";
        assert_eq!(
            text(page),
            "Bolts & nuts\nM6\nTorque: 10 N·m, dry\n- one\n- two\na b\nx<y"
        );
    }

    #[test]
    fn broken_pages_end_quietly() {
        for (page, want) in [
            (
                "a < b & c &bogus; &#xD800; &#0;",
                "a < b & c &bogus; &#xD800; &#0;",
            ),
            ("a<script>never ends", "a"),
            ("a<b title='x", "a"),
            ("a<!-- never", "a"),
            ("a<!-->b", "ab"),
            ("a<style>x</styles>y</style >b", "ab"),
            ("a<svg/>b<svg><text>t</text></svg>c", "abc"),
            ("", ""),
            ("é<p>ü", "é\nü"),
            ("<a href=x'y>b</a>", "b"),
        ] {
            assert_eq!(text(page), want, "{page}");
        }
    }

    #[test]
    fn a_long_page_is_cut_and_does_not_take_long() {
        let long = "<p>wörd ".repeat(200_000);
        assert_eq!(text(&long).chars().count(), MAX_TEXT_CHARS);
        let started = std::time::Instant::now();
        // Nothing here may look at the rest of the page again for each tag.
        let _ = text(&"<script></scrip".repeat(300_000));
        let _ = text(&"<!--".repeat(1_000_000));
        let _ = text(&"&".repeat(1_000_000));
        let _ = text(&"<a b='".repeat(500_000));
        assert!(started.elapsed() < std::time::Duration::from_secs(10));
    }
}
