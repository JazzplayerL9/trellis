//! What a document is. Its name says what it should be, and its content must agree.

use std::os::unix::fs::FileExt as _;

use trellis_proto::documents::DocumentRisk;
use trellis_proto::{ActionError, ActionErrorCode};

use super::office::{self, Parts};
use super::place::Found;
use super::{pictures, refused};

/// How much of anything but text is read to tell what it is.
const LOOK_AT: usize = 256;

/// The largest text file of any kind opened: all of it is read and searched.
const MAX_TEXT: usize = 1024 * 1024;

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
    /// Word (`.docx`).
    Docx,
    /// Excel (`.xlsx`).
    Xlsx,
    /// `PowerPoint` (`.pptx`).
    Pptx,
    /// `OpenDocument` text.
    Odt,
    /// `OpenDocument` spreadsheet.
    Ods,
    /// `OpenDocument` presentation.
    Odp,
    /// Word before 2007.
    Doc,
    /// Excel before 2007.
    Xls,
    /// `PowerPoint` before 2007.
    Ppt,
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
    ("docx", Kind::Docx),
    ("xlsx", Kind::Xlsx),
    ("pptx", Kind::Pptx),
    ("odt", Kind::Odt),
    ("ods", Kind::Ods),
    ("odp", Kind::Odp),
    ("doc", Kind::Doc),
    ("xls", Kind::Xls),
    ("ppt", Kind::Ppt),
];

/// Office types made to carry macros, or in a format that hides them (`.xlsb`).
const MACRO_ENDINGS: [&str; 12] = [
    "docm", "dotm", "xlsm", "xltm", "xlsb", "xlam", "xla", "pptm", "potm", "ppsm", "ppam", "sldm",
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
            Self::Docx => {
                &["application/vnd.openxmlformats-officedocument.wordprocessingml.document"]
            }
            Self::Xlsx => &["application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"],
            Self::Pptx => {
                &["application/vnd.openxmlformats-officedocument.presentationml.presentation"]
            }
            Self::Odt => &["application/vnd.oasis.opendocument.text"],
            Self::Ods => &["application/vnd.oasis.opendocument.spreadsheet"],
            Self::Odp => &["application/vnd.oasis.opendocument.presentation"],
            Self::Doc => &["application/msword"],
            Self::Xls => &["application/vnd.ms-excel"],
            Self::Ppt => &["application/vnd.ms-powerpoint"],
        }
    }

    /// Whether this is a picture.
    #[must_use]
    pub const fn is_picture(self) -> bool {
        matches!(
            self,
            Self::Png | Self::Jpeg | Self::Gif | Self::Webp | Self::Bmp | Self::Tiff
        )
    }

    /// Whether this is text, to be read as a whole.
    const fn is_text(self) -> bool {
        matches!(self, Self::Text | Self::Markdown | Self::Csv | Self::Tsv)
    }

    /// Whether a file of this kind can start with `head`, or be `head` if it is text.
    fn fits(self, head: &[u8]) -> bool {
        let starts = |magic: &[u8]| head.starts_with(magic);
        match self {
            Self::Text | Self::Markdown | Self::Csv | Self::Tsv => is_plain_text(head),
            Self::Pdf => starts(b"%PDF-"),
            Self::Png => starts(b"\x89PNG\r\n\x1a\n"),
            Self::Jpeg => starts(b"\xff\xd8\xff"),
            Self::Gif => starts(b"GIF87a") || starts(b"GIF89a"),
            Self::Webp => starts(b"RIFF") && head.get(8..12) == Some(b"WEBP"),
            Self::Bmp => starts(b"BM"),
            Self::Tiff => starts(b"II*\0") || starts(b"MM\0*"),
            Self::Docx | Self::Xlsx | Self::Pptx => starts(b"PK\x03\x04"),
            Self::Odt | Self::Ods | Self::Odp => {
                self.mimes().iter().any(|mime| is_open_document(head, mime))
            }
            Self::Doc | Self::Xls | Self::Ppt => starts(b"\xd0\xcf\x11\xe0\xa1\xb1\x1a\xe1"),
        }
    }
}

/// Whether an archive begins with an uncompressed entry `mimetype` that says exactly `mime`, as
/// ODF demands. (A template's type only begins the same.)
fn is_open_document(head: &[u8], mime: &str) -> bool {
    let no_extra = head.get(28..30) == Some(b"\0\0");
    let rest = head.get(30..).and_then(|h| h.strip_prefix(b"mimetype"));
    head.starts_with(b"PK\x03\x04")
        && no_extra
        && rest
            .and_then(|rest| rest.strip_prefix(mime.as_bytes()))
            .is_some_and(|rest| rest.starts_with(b"PK"))
}

/// UTF-8 without control characters other than white space, that is not something else in
/// disguise: a script, a desktop entry or markup.
fn is_plain_text(text: &[u8]) -> bool {
    let Ok(text) = std::str::from_utf8(text) else {
        return false;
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

/// Schemes of links that run something.
const ACTIVE_SCHEMES: [&str; 3] = ["javascript:", "vbscript:", "data:text/html"];

/// Whether text contains HTML or links that a preview might run. Errs on the side of yes; it does
/// not parse HTML, so it is a second line behind the preview's own protection. Not only for
/// Markdown: a Markdown editor may be the application for plain text.
///
/// `text` is in lower case.
fn has_active_html(text: &str) -> bool {
    let links = as_link_target(text);
    elements(text).any(|name| ACTIVE_ELEMENTS.contains(&name))
        || ACTIVE_SCHEMES.iter().any(|scheme| links.contains(scheme))
        || (has_element(text) && has_event_handler(text))
}

/// The names after each `<`.
fn elements(text: &str) -> impl Iterator<Item = &str> {
    text.split('<').skip(1).map(|after| {
        after
            .split(|c: char| !c.is_ascii_alphanumeric())
            .next()
            .unwrap_or_default()
    })
}

fn has_element(text: &str) -> bool {
    elements(text).any(|name| !name.is_empty())
}

/// `text` (lower case) the way a browser reads the start of a link in it: character references
/// decoded once, white space, control characters and Markdown's backslashes left out.
pub(super) fn as_link_target(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some((before, after)) = rest.split_once('&') {
        out.push_str(before);
        if let Some((c, after)) = character_reference(after) {
            // An encoded backslash is none of Markdown's; in an address it is read as a slash.
            out.push(if c == '\\' { '/' } else { c });
            rest = after;
        } else {
            out.push('&');
            rest = after;
        }
    }
    out.push_str(rest);
    out.retain(|c| !c.is_whitespace() && !c.is_control() && c != '\\');
    out
}

/// The character a reference stands for, and what follows it; `text` starts after its `&`. Of
/// the named ones only those that can be part of a scheme or hide in one. The final `;` may be
/// missing, as browsers allow.
fn character_reference(text: &str) -> Option<(char, &str)> {
    for (name, c) in [
        ("colon;", ':'),
        ("tab;", '\t'),
        ("newline;", '\n'),
        ("sol;", '/'),
        ("bsol;", '\\'),
    ] {
        if let Some(rest) = text.strip_prefix(name) {
            return Some((c, rest));
        }
    }
    let number = text.strip_prefix('#')?;
    let (digits, radix) = number
        .strip_prefix('x')
        .map_or((number, 10), |hex| (hex, 16));
    let end = digits
        .find(|c: char| !c.is_digit(radix))
        .unwrap_or(digits.len());
    let (value, rest) = digits.split_at_checked(end)?;
    let c = char::from_u32(u32::from_str_radix(value, radix).ok()?)?;
    Some((
        c.to_ascii_lowercase(),
        rest.strip_prefix(';').unwrap_or(rest),
    ))
}

/// Whether a table has a cell that a spreadsheet may take for a formula. Such a formula can fetch
/// from the network or start programs. Every separator counts, also inside quotes, since the
/// application chooses it.
fn has_formula(text: &str) -> bool {
    text.split([',', ';', '\t', '\n', '\r'])
        .any(|piece| is_formula(piece) || piece.split('|').any(is_formula))
}

/// Whether a cell starts with `=` or `@`, or with a sign that no plain number or word follows.
fn is_formula(cell: &str) -> bool {
    let cell = cell
        .trim_start_matches(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '\u{feff}'));
    let after = cell.trim_start_matches(['+', '-', '\u{ff0b}', '\u{ff0d}']);
    let signed = after.len() < cell.len();
    after.starts_with(['=', '@', '\u{ff1d}', '\u{ff20}'])
        || signed && (after.starts_with(char::is_alphabetic) || after.contains(['|', '!', '(']))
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

/// The kind of document `found` is, and what the user has to be warned about.
///
/// # Errors
/// If it is none, if its name and content disagree, or if it has something an application runs.
pub fn of(found: &Found) -> Result<(Kind, DocumentRisk), ActionError> {
    let name = found.name().to_ascii_lowercase();
    let ending = name.rsplit_once('.').map_or("", |(_, ending)| ending);
    if MACRO_ENDINGS.contains(&ending) {
        return refused(HAS_MACROS);
    }
    let kind = ENDINGS
        .iter()
        .find(|(known, _)| ending == *known)
        .filter(|_| !BUILD_SCRIPTS.contains(&name.as_str()))
        .map(|(_, kind)| *kind);
    let Some(kind) = kind else {
        return refused(
            "Only plain text, Markdown, CSV, PDF, pictures and office files can be opened. \
             Programs, scripts, source code and web pages cannot. Tell the user where it is \
             instead.",
        );
    };
    let limit = if kind.is_text() { MAX_TEXT } else { LOOK_AT };
    let (head, whole) = read_start(found, limit)
        .map_err(|_| ActionError::new(ActionErrorCode::Failed, "The document cannot be read."))?;
    if kind.is_text() && !whole {
        return refused(
            "That text file is over 1 MiB, too long to be checked, so it is not opened.",
        );
    }
    if !kind.fits(&head) {
        return refused(NOT_WHAT_IT_SAYS);
    }
    let risk = match kind {
        Kind::Text | Kind::Markdown | Kind::Csv | Kind::Tsv => {
            text_risk(kind, std::str::from_utf8(&head).unwrap_or_default())?
        }
        Kind::Docx => office_risk(found, "word/")?,
        Kind::Xlsx => office_risk(found, "xl/")?,
        Kind::Pptx => office_risk(found, "ppt/")?,
        Kind::Odt | Kind::Ods | Kind::Odp => office_risk(found, "")?,
        Kind::Doc | Kind::Xls | Kind::Ppt => match office::old_has_macros(found) {
            Ok(false) => DocumentRisk::OldOffice,
            Ok(true) => return refused(HAS_MACROS),
            Err(_) => {
                return Err(ActionError::new(
                    ActionErrorCode::Failed,
                    "The document cannot be read.",
                ));
            }
        },
        Kind::Pdf | Kind::Png | Kind::Jpeg | Kind::Gif | Kind::Webp | Kind::Bmp | Kind::Tiff => {
            DocumentRisk::None
        }
    };
    Ok((kind, risk))
}

/// Whether `found` is a model for printing or CAD, by its name and its content. No document of
/// [`of`]: what a program does with one is up to that program.
#[must_use]
pub fn is_model(found: &Found) -> bool {
    /// The header of a binary STL file, with the number of its triangles at the end.
    const STL_HEADER: usize = 84;
    let name = found.name().to_ascii_lowercase();
    let Ok((head, _)) = read_start(found, STL_HEADER) else {
        return false;
    };
    match name.rsplit_once('.').map(|(_, ending)| ending) {
        Some("3mf") => head.starts_with(b"PK\x03\x04"),
        Some("step" | "stp") => head.starts_with(b"ISO-10303-21;"),
        Some("stl") => {
            let count = head.last_chunk().filter(|_| head.len() == STL_HEADER);
            let bytes = count.map(|count| 84 + 50 * u64::from(u32::from_le_bytes(*count)));
            let size = found.file().metadata().map(|meta| meta.len()).ok();
            head.starts_with(b"solid ") || (bytes.is_some() && bytes == size)
        }
        _ => false,
    }
}

const NOT_WHAT_IT_SAYS: &str =
    "The document's content is not what its name says, so it is not opened.";

const HAS_MACROS: &str = "That office file has macros or other active content, so the AI cannot \
                          open it, not even with permission. Tell the user where it is instead.";

/// Refuses an office file that shows macros.
fn office_risk(found: &Found, main: &str) -> Result<DocumentRisk, ActionError> {
    match office::parts(found, main) {
        Parts::Fine => Ok(DocumentRisk::Office),
        Parts::Macros => refused(HAS_MACROS),
        Parts::Unclear => refused(NOT_WHAT_IT_SAYS),
    }
}

/// Refuses text that a previewer might run part of.
fn text_risk(kind: Kind, text: &str) -> Result<DocumentRisk, ActionError> {
    let lower = text.to_ascii_lowercase();
    if has_active_html(&lower) {
        return refused(
            "That file contains HTML or a link that a previewer might run (a script, a frame, an \
             event handler), perhaps only as text. It is not opened.",
        );
    }
    let table = matches!(kind, Kind::Csv | Kind::Tsv);
    Ok(if table && has_formula(text) {
        // Its card also warns of the internet.
        DocumentRisk::Formulas
    } else if pictures::may_load(&lower, has_element(&lower)) {
        DocumentRisk::RemotePictures
    } else {
        DocumentRisk::None
    })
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
            assert!(kind.fits(good), "{kind:?}");
            if kind != Kind::Text && kind != Kind::Csv {
                assert!(!kind.fits(b"plain text"), "{kind:?}");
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
            assert!(!Kind::Text.fits(bad), "{bad:?}");
        }
    }

    #[test]
    fn active_html_is_found_in_text() {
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
            "[x](&#106;avascript:x)",
            "[x](&#x6A;&#X61;vascript&colon;x)",
            "[x](java&Tab;script&#58x)",
            "[x](java&#0000010;script:x)",
            "[x](javascript\\:x)",
            "[x]: <java\nscript:x>",
            "<a href=' &#1; vbscript:x'>",
            "[x](data:text/html,x)",
        ] {
            assert!(has_active_html(&bad.to_ascii_lowercase()), "{bad}");
        }
        for good in [
            "# Title\n\nsome <b>bold</b> text",
            "<p align=\"center\"><img src=\"logo.png\" width=\"20\"></p>",
            "if a < b and one = 1 then `Vec<String>`",
            "<https://example.org>",
            "options: online = true",
            "a &amp; b &#128512; &#xffffffff; &# & javascript",
            "![](https://example.org/a.png?x=1&y=2)",
        ] {
            assert!(!has_active_html(&good.to_ascii_lowercase()), "{good}");
        }
    }

    #[test]
    fn formulas_are_found_in_tables() {
        for bad in [
            "=1",
            "a,=HYPERLINK(\"http://x\")",
            "a;\"=1\"",
            "a\t @SUM(1)",
            "a\n+cmd|' /C calc'!A0",
            "a,-A1",
            "a,-1+cmd|' /C calc'!A0",
            "a,--A1",
            "a,+=1",
            "a|=1",
            "a,\u{ff1d}1",
        ] {
            assert!(has_formula(bad), "{bad}");
        }
        for good in [
            "",
            "a,b\n1,-2.5,+3,-1e-5",
            "-5 kg,- item,-,--",
            "a=b,me@example.org",
            "a|b|-3",
        ] {
            assert!(!has_formula(good), "{good}");
        }
    }
}
