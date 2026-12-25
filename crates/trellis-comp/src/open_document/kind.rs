//! What a document is. Its name says what it should be, and its content must agree.

use std::os::unix::fs::FileExt as _;

use trellis_proto::{ActionError, ActionErrorCode};

use super::place::Found;
use super::refused;

/// How much of a file is read to tell what it is.
const LOOK_AT: usize = 64 * 1024;

/// The largest Markdown file opened: all of it is searched for active content.
const MAX_MARKDOWN: usize = 1024 * 1024;

/// A kind of document.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Plain text, and logs.
    Text,
    /// Markdown.
    Markdown,
    /// Comma-separated values.
    Csv,
    /// Tab-separated values.
    Tsv,
    /// PDF.
    Pdf,
    /// PNG.
    Png,
    /// JPEG.
    Jpeg,
    /// GIF.
    Gif,
    /// WebP.
    Webp,
    /// BMP.
    Bmp,
    /// TIFF.
    Tiff,
}

/// Every accepted file name ending, in lower case.
const ENDINGS: &[(&str, Kind)] = &[
    ("txt", Kind::Text),
    ("text", Kind::Text),
    ("log", Kind::Text),
    ("md", Kind::Markdown),
    ("markdown", Kind::Markdown),
    ("csv", Kind::Csv),
    ("tsv", Kind::Tsv),
    ("pdf", Kind::Pdf),
    ("png", Kind::Png),
    ("jpg", Kind::Jpeg),
    ("jpeg", Kind::Jpeg),
    ("gif", Kind::Gif),
    ("webp", Kind::Webp),
    ("bmp", Kind::Bmp),
    ("tif", Kind::Tiff),
    ("tiff", Kind::Tiff),
];

/// Build scripts that end like a text file, in lower case.
const BUILD_SCRIPTS: [&str; 3] = ["cmakelists.txt", "meson_options.txt", "conanfile.txt"];

impl Kind {
    /// Its MIME types, most exact first. Text formats may fall back to a text editor.
    #[must_use]
    pub const fn mimes(self) -> &'static [&'static str] {
        match self {
            Self::Text => &["text/plain"],
            Self::Markdown => &["text/markdown", "text/x-markdown", "text/plain"],
            Self::Csv => &["text/csv", "text/plain"],
            Self::Tsv => &["text/tab-separated-values", "text/plain"],
            Self::Pdf => &["application/pdf"],
            Self::Png => &["image/png"],
            Self::Jpeg => &["image/jpeg"],
            Self::Gif => &["image/gif"],
            Self::Webp => &["image/webp"],
            Self::Bmp => &["image/bmp"],
            Self::Tiff => &["image/tiff"],
        }
    }

    /// Whether a file of this kind can start with `head`. `whole` says that this is all of it.
    fn fits(self, head: &[u8], whole: bool) -> bool {
        let starts = |magic: &[u8]| head.starts_with(magic);
        match self {
            Self::Text | Self::Markdown | Self::Csv | Self::Tsv => is_plain_text(head, whole),
            Self::Pdf => starts(b"%PDF-"),
            Self::Png => starts(b"\x89PNG\r\n\x1a\n"),
            Self::Jpeg => starts(b"\xff\xd8\xff"),
            Self::Gif => starts(b"GIF87a") || starts(b"GIF89a"),
            Self::Webp => starts(b"RIFF") && head.get(8..12) == Some(b"WEBP"),
            Self::Bmp => starts(b"BM"),
            Self::Tiff => starts(b"II*\0") || starts(b"MM\0*"),
        }
    }
}

/// UTF-8 without control characters other than white space, that is not something else in
/// disguise: a script, a desktop entry or markup.
fn is_plain_text(head: &[u8], whole: bool) -> bool {
    let text = match std::str::from_utf8(head) {
        Ok(text) => text,
        // The last character may be cut off, but only there.
        Err(e) if !whole && e.error_len().is_none() => {
            let good = head.get(..e.valid_up_to()).unwrap_or_default();
            std::str::from_utf8(good).unwrap_or("\0")
        }
        Err(_) => return false,
    };
    if text.contains(|c: char| c.is_control() && !matches!(c, '\n' | '\r' | '\t' | '\x0c')) {
        return false;
    }
    let start: String = text
        .trim_start_matches(|c: char| c.is_whitespace() || c == '\u{feff}')
        .chars()
        .take(16)
        .flat_map(char::to_lowercase)
        .collect();
    let disguised = [
        "#!",
        "[desktop entry]",
        "<?xml",
        "<!doctype",
        "<html",
        "<svg",
        "<script",
    ];
    !disguised.iter().any(|other| start.starts_with(other))
}

/// Elements that run something, load something or change how the rest is read.
const ACTIVE_ELEMENTS: [&str; 16] = [
    "script", "iframe", "frame", "frameset", "object", "embed", "applet", "svg", "math", "style",
    "link", "meta", "base", "form", "template", "noscript",
];

/// Whether Markdown contains HTML that a preview might run. Errs on the side of yes; it does not
/// parse HTML, so it is a second line behind the preview's own protection.
fn has_active_html(text: &str) -> bool {
    let text = text.to_ascii_lowercase();
    let mut has_element = false;
    for after in text.split('<').skip(1) {
        let name: &str = after
            .split(|c: char| !c.is_ascii_alphanumeric())
            .next()
            .unwrap_or_default();
        has_element |= !name.is_empty();
        if ACTIVE_ELEMENTS.contains(&name) {
            return true;
        }
    }
    text.contains("javascript:") || (has_element && has_event_handler(&text))
}

/// Whether `text` has something like `onload=`. The shortest real ones have three letters after
/// the `on`, which leaves out "one =" and "only =".
fn has_event_handler(text: &str) -> bool {
    text.match_indices('=').any(|(at, _)| {
        let before = text.get(..at).unwrap_or_default().trim_end();
        let word = before
            .rsplit(|c: char| !c.is_ascii_alphabetic())
            .next()
            .unwrap_or_default();
        word.len() >= 5 && word.starts_with("on")
    })
}

/// The kind of document `found` is.
///
/// # Errors
/// If it is none, or its name and content disagree.
pub fn of(found: &Found) -> Result<Kind, ActionError> {
    let name = found.name().to_ascii_lowercase();
    let ending = name.rsplit_once('.').map(|(_, ending)| ending);
    let kind = ENDINGS
        .iter()
        .find(|(known, _)| ending == Some(*known))
        .filter(|_| !BUILD_SCRIPTS.contains(&name.as_str()))
        .map(|(_, kind)| *kind);
    let Some(kind) = kind else {
        return refused(
            "Only plain text, Markdown, CSV, PDF and pictures can be opened. Programs, scripts, \
             source code, office files and web pages cannot. Tell the user where it is instead.",
        );
    };
    let limit = if kind == Kind::Markdown {
        MAX_MARKDOWN
    } else {
        LOOK_AT
    };
    let (head, whole) = read_start(found, limit)
        .map_err(|_| ActionError::new(ActionErrorCode::Failed, "The document cannot be read."))?;
    if !kind.fits(&head, whole) {
        return refused("The document's content is not what its name says, so it is not opened.");
    }
    if kind == Kind::Markdown
        && !(whole && std::str::from_utf8(&head).is_ok_and(|text| !has_active_html(text)))
    {
        return refused(
            "That Markdown file is very large or contains active HTML, so it is not opened.",
        );
    }
    Ok(kind)
}

/// At most the first `limit` bytes, and whether that is all.
fn read_start(found: &Found, limit: usize) -> std::io::Result<(Vec<u8>, bool)> {
    let mut start = vec![0_u8; limit.saturating_add(1)];
    let mut filled = 0;
    while let Some(rest) = start.get_mut(filled..).filter(|rest| !rest.is_empty()) {
        let at = u64::try_from(filled).unwrap_or(u64::MAX);
        match found.file().read_at(rest, at) {
            Ok(0) => break,
            Ok(read) => filled += read,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    start.truncate(filled.min(limit));
    Ok((start, filled <= limit))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn content_must_fit_the_name() {
        for (kind, good) in [
            (Kind::Text, &b"hello \xc3\xa9\n\tthere"[..]),
            (Kind::Text, b""),
            (Kind::Csv, b"a,b\r\n1,2"),
            (Kind::Pdf, b"%PDF-1.7\n"),
            (Kind::Png, b"\x89PNG\r\n\x1a\n...."),
            (Kind::Jpeg, b"\xff\xd8\xff\xe0"),
            (Kind::Gif, b"GIF89a"),
            (Kind::Webp, b"RIFF1234WEBPVP8 "),
            (Kind::Bmp, b"BM...."),
            (Kind::Tiff, b"II*\0"),
        ] {
            assert!(kind.fits(good, true), "{kind:?}");
            if kind != Kind::Text && kind != Kind::Csv {
                assert!(!kind.fits(b"plain text", true), "{kind:?}");
            }
        }
        for bad in [
            &b"#!/bin/sh\nid"[..],
            b"\n \xef\xbb\xbf#!/bin/sh",
            b"[Desktop Entry]\nExec=sh",
            b"<!DOCTYPE html>",
            b"<HTML>",
            b"<?xml version='1.0'?>",
            b"\x7fELF\x02\x01\x01\0",
            b"a\0b",
            b"a\x1b[8m",
            b"\xff\xfea",
            b"cut \xc3",
        ] {
            assert!(!Kind::Text.fits(bad, true), "{bad:?}");
        }
        assert!(Kind::Text.fits(b"cut \xc3", false), "cut by the limit");
        assert!(!Kind::Text.fits(b"bad \xc3 inside", false));
    }

    #[test]
    fn active_html_is_found_in_markdown() {
        for bad in [
            "a <script>x</script>",
            "<SCRIPT\nsrc=x>",
            "<img src=x onerror=alert(1)>",
            "<img src=x onerror = alert(1)>",
            "<p title='<' ONCLICK='x'>",
            "[x](javascript:alert(1))",
            "<iframe src='file:///etc/passwd'>",
            "<svg/onload=x>",
            "<x/onfocus=y autofocus>",
        ] {
            assert!(has_active_html(bad), "{bad}");
        }
        for good in [
            "# Title\n\nsome <b>bold</b> text",
            "<p align=\"center\"><img src=\"logo.png\" width=\"20\"></p>",
            "if a < b and one = 1 then `Vec<String>`",
            "<https://example.org>",
            "options: online = true",
        ] {
            assert!(!has_active_html(good), "{good}");
        }
    }
}
