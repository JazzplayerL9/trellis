//! What is kept of one copy: plain data and its rules, without Wayland.
//!
//! A program offers a copy in many types at once (an office program some twenty). The keeper
//! keeps the few that matter ([`types_to_keep`]), within a size limit ([`EntryBuilder`]), and
//! later offers them again ([`Entry::offered_types`]). Passwords are told by a hint and never
//! kept ([`hint_says_secret`]).
//!
//! Content is overwritten with zeros when an [`Entry`] is dropped, and no `Debug` output or
//! log line here ever holds content: only kinds and sizes.

use std::cell::OnceCell;
use std::fmt;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};

use trellis_proto::clipboard_list::{ListEntry, ListKind, MAX_PICTURE_SIDE};
use zeroize::Zeroizing;

use crate::label;
use crate::picture::{Small, small_copy};

/// The type by which password managers mark a copy that must never be stored (set by
/// `KeePassXC`, Bitwarden and others; read by Klipper). Its content is `secret`.
pub const PASSWORD_HINT: &str = "x-kde-passwordManagerHint";

/// A type the keeper adds to what it offers, so that it knows its own offer when the
/// compositor sends it back and does not read from itself. It has no content.
pub const OWN_MARK: &str = "application/x-trellis-clip-kept";

/// The most bytes kept of one copy, all types together.
pub const MAX_COPY_BYTES: usize = 16 * 1024 * 1024;

/// The most types listened to in one offer; more are ignored.
pub const MAX_OFFERED_TYPES: usize = 256;

/// The longest name of a type that is listened to.
pub const MAX_TYPE_NAME: usize = 255;

/// The names under which plain text is offered, best first.
const TEXT_TYPES: [&str; 5] = [
    "text/plain;charset=utf-8",
    "UTF8_STRING",
    "text/plain",
    "STRING",
    "TEXT",
];

/// The picture formats that are kept, best first. One of them is kept per copy.
const PICTURE_TYPES: [&str; 5] = [
    "image/png",
    "image/jpeg",
    "image/webp",
    "image/bmp",
    "image/gif",
];

const HTML: &str = "text/html";
const URI_LIST: &str = "text/uri-list";
const GNOME_FILES: &str = "x-special/gnome-copied-files";
const KDE_CUT: &str = "application/x-kde-cutselection";

/// What a kept part is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Plain text, in UTF-8 or what the program called so.
    Text,
    /// The same as HTML.
    Html,
    /// Links to files, one per line.
    UriList,
    /// The list of files of GNOME's file managers; its first line says `copy` or `cut`.
    GnomeFiles,
    /// KDE's mark for cut files: `1` for cut.
    KdeCut,
    /// A picture in one format.
    Picture,
}

/// Whether an offer with these types is the keeper's own.
#[must_use]
pub fn is_own(offered: &[String]) -> bool {
    offered.iter().any(|ty| ty == OWN_MARK)
}

/// The types of one offer, as they are announced one by one.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct OfferedTypes {
    names: Vec<String>,
    password_hint: bool,
}

impl OfferedTypes {
    /// Notes one type. Names beyond [`MAX_OFFERED_TYPES`] or longer than [`MAX_TYPE_NAME`] are
    /// ignored, but the password hint is noted wherever in the offer it stands: a long list in
    /// front of it must not hide it.
    pub fn note(&mut self, name: String) {
        if name == PASSWORD_HINT {
            self.password_hint = true;
        }
        if self.names.len() < MAX_OFFERED_TYPES && name.len() <= MAX_TYPE_NAME {
            self.names.push(name);
        }
    }

    /// The names that are listened to.
    #[must_use]
    pub fn names(&self) -> &[String] {
        &self.names
    }

    /// Whether the offer carries the password hint, which must then be read before anything
    /// else.
    #[must_use]
    pub const fn has_password_hint(&self) -> bool {
        self.password_hint
    }
}

/// Whether the hint marks the copy as secret. `content` is what was read of the hint, `None`
/// if it could not be read in time.
///
/// Only a hint that was read and clearly says something else than `secret` lets the copy be
/// kept: a hint that could not be read, or says nothing, counts as secret.
#[must_use]
pub fn hint_says_secret(content: Option<&[u8]>) -> bool {
    content.is_none_or(|bytes| {
        let hint = bytes.trim_ascii();
        hint.is_empty() || hint.eq_ignore_ascii_case(b"secret")
    })
}

/// Which of the offered types are read and kept, in the order of reading: one name for plain
/// text, HTML, the lists of files, one picture format. Everything else is left alone.
#[must_use]
pub fn types_to_keep(offered: &[String]) -> Vec<(String, Kind)> {
    let has = |name: &str| offered.iter().any(|ty| ty == name);
    let mut keep = Vec::new();
    if let Some(text) = TEXT_TYPES.iter().find(|name| has(name)) {
        keep.push(((*text).to_owned(), Kind::Text));
    }
    for (name, kind) in [
        (URI_LIST, Kind::UriList),
        (GNOME_FILES, Kind::GnomeFiles),
        (KDE_CUT, Kind::KdeCut),
        (HTML, Kind::Html),
    ] {
        if has(name) {
            keep.push((name.to_owned(), kind));
        }
    }
    if let Some(picture) = PICTURE_TYPES.iter().find(|name| has(name)) {
        keep.push(((*picture).to_owned(), Kind::Picture));
    }
    keep
}

/// The first line of a list of files that older Nautilus versions put into plain text; the
/// next line says `copy` or `cut`.
const NAUTILUS_MARK: &[u8] = b"x-special/nautilus-clipboard";

/// The first line of `data` and what follows it, line break included.
fn first_line(data: &[u8]) -> (&[u8], &[u8]) {
    let end = data
        .iter()
        .position(|byte| *byte == b'\n')
        .unwrap_or(data.len());
    data.split_at_checked(end).unwrap_or((data, &[]))
}

/// Turns "cut" into "copy": pasting a kept entry must never move files, least of all a
/// second time. Spaces and line breaks around the word do not hide it.
fn cut_becomes_copy(kind: Kind, data: &mut Zeroizing<Vec<u8>>) {
    let copied = match kind {
        Kind::GnomeFiles | Kind::Text => {
            let (first, after) = first_line(data.trim_ascii_start());
            let marked = first.trim_ascii() == NAUTILUS_MARK;
            let (word, rest) = if marked {
                first_line(after.trim_ascii_start())
            } else {
                (first, after)
            };
            // Plain text without the mark is text, whatever it starts with.
            if word.trim_ascii() != b"cut" || (kind == Kind::Text && !marked) {
                return;
            }
            let room = data.len().saturating_add(2);
            let mut copy = crate::shield::buffer(room);
            if marked {
                copy.extend_from_slice(NAUTILUS_MARK);
                copy.push(b'\n');
            }
            copy.extend_from_slice(b"copy");
            copy.extend_from_slice(rest);
            copy
        }
        Kind::KdeCut if data.trim_ascii() == b"1" => Zeroizing::new(b"0".to_vec()),
        Kind::KdeCut | Kind::Html | Kind::UriList | Kind::Picture => return,
    };
    *data = copied;
}

/// One kept type of a copy.
struct Part {
    kind: Kind,
    /// The name it was read under.
    name: String,
    data: Rc<Zeroizing<Vec<u8>>>,
}

/// Gives every entry a number of its own, so that a list can follow one while it moves.
static NEXT_ID: AtomicU64 = AtomicU64::new(1);

/// One copy as it is kept. Its content is zeroed when the last holder lets go of it.
pub struct Entry {
    parts: Vec<Part>,
    id: u64,
    pinned: bool,
    /// See [`Entry::small_picture`].
    small: OnceCell<Option<Small>>,
}

impl fmt::Debug for Entry {
    /// Kinds and sizes only, never content.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut list = f.debug_list();
        for part in &self.parts {
            list.entry(&(part.kind, part.data.len()));
        }
        list.finish()
    }
}

impl Entry {
    /// The types to offer for this entry: text under every usual name, the others under
    /// their own, and [`OWN_MARK`].
    #[must_use]
    pub fn offered_types(&self) -> Vec<String> {
        let mut types = Vec::new();
        for part in &self.parts {
            if part.kind == Kind::Text {
                types.extend(TEXT_TYPES.iter().map(|name| (*name).to_owned()));
            } else {
                types.push(part.name.clone());
            }
        }
        types.push(OWN_MARK.to_owned());
        types
    }

    /// The content to send for the type `name`, if this entry has it.
    #[must_use]
    pub fn content_for(&self, name: &str) -> Option<Rc<Zeroizing<Vec<u8>>>> {
        let text = TEXT_TYPES.contains(&name);
        self.parts
            .iter()
            .find(|part| {
                if part.kind == Kind::Text {
                    text
                } else {
                    part.name == name
                }
            })
            .map(|part| Rc::clone(&part.data))
    }

    /// The number of this entry; no other entry of this process has it.
    #[must_use]
    pub const fn id(&self) -> u64 {
        self.id
    }

    /// Takes over the number of `old`, which this entry replaces in a list.
    pub const fn keep_id_of(&mut self, old: &Self) {
        self.id = old.id;
    }

    /// Whether the entry survives clearing.
    #[must_use]
    pub const fn pinned(&self) -> bool {
        self.pinned
    }

    /// Pins or unpins the entry.
    pub const fn set_pinned(&mut self, pinned: bool) {
        self.pinned = pinned;
    }

    /// How many bytes of content the entry holds.
    #[must_use]
    pub fn bytes(&self) -> usize {
        self.parts
            .iter()
            .fold(0, |sum, part| sum.saturating_add(part.data.len()))
    }

    /// Whether `other` is the same copy: its main part (the first kept one) has the same kind
    /// and the same content. The other types may differ, as when the same text is copied from
    /// a terminal and from a browser.
    #[must_use]
    pub fn same_copy(&self, other: &Self) -> bool {
        match (self.parts.first(), other.parts.first()) {
            (Some(mine), Some(theirs)) => mine.kind == theirs.kind && mine.data == theirs.data,
            _ => false,
        }
    }

    /// What a list shows of this entry: one line of at most `max_chars` characters
    /// ([`crate::label`]). Files are shown by name if the text, if there is any, is their paths,
    /// as a file manager offers it; any other text is shown itself, because that is what a
    /// terminal gets. Text goes before a picture, as an office program offers one of the text.
    #[must_use]
    pub fn listed(&self, max_chars: usize) -> ListEntry {
        let part = |wanted: &[Kind]| self.parts.iter().find(|part| wanted.contains(&part.kind));
        let plain = part(&[Kind::Text]);
        let files = part(&[Kind::UriList, Kind::GnomeFiles])
            .filter(|files| plain.is_none_or(|text| label::is_these_files(&text.data, &files.data)))
            .and_then(|part| label::file_names(&part.data, max_chars));
        let picture = part(&[Kind::Picture]);
        let (kind, text, lines) = match (files, plain, picture) {
            (Some(names), _, _) => (ListKind::Files, names, 1),
            (None, None, Some(picture)) => {
                let format = picture.name.rsplit('/').next().unwrap_or_default();
                let kib = picture.data.len().div_ceil(1024);
                let text = format!("{} picture, {kib} KiB", format.to_ascii_uppercase());
                (ListKind::Picture, text, 1)
            }
            (None, text, _) => {
                let data = text.or_else(|| self.parts.first());
                let data = data.map(|part| part.data.as_slice()).unwrap_or_default();
                let (line, lines) = label::text_line(data, max_chars);
                (ListKind::Text, line, lines)
            }
        };
        ListEntry {
            id: self.id,
            text,
            lines: u32::try_from(lines).unwrap_or(u32::MAX),
            kind,
        }
    }

    /// The small copy of the picture this entry is shown as; made when first asked for, which
    /// can take a tenth of a second. `None` if it is no picture, or one that cannot be read.
    pub fn small_picture(&self) -> Option<&Small> {
        self.small
            .get_or_init(|| {
                let kept = |part: &&Part| part.kind == Kind::Picture && part.name == "image/png";
                let picture = self.parts.iter().find(kept)?;
                small_copy(&picture.data, MAX_PICTURE_SIDE)
            })
            .as_ref()
    }

    /// The kinds and sizes of what is kept, for tests and counters. No content.
    #[must_use]
    pub fn shape(&self) -> Vec<(Kind, usize)> {
        self.parts
            .iter()
            .map(|part| (part.kind, part.data.len()))
            .collect()
    }
}

/// Collects the parts of one copy as they arrive, within [`MAX_COPY_BYTES`].
#[derive(Default)]
pub struct EntryBuilder {
    parts: Vec<Part>,
    bytes: usize,
}

impl EntryBuilder {
    /// How many bytes the next part may have at most.
    #[must_use]
    pub const fn room(&self) -> usize {
        MAX_COPY_BYTES.saturating_sub(self.bytes)
    }

    /// Adds a part that was read whole. An empty one, or one beyond [`Self::room`], is
    /// dropped (and zeroed); `false` says so.
    pub fn add(&mut self, name: String, kind: Kind, mut data: Zeroizing<Vec<u8>>) -> bool {
        if data.is_empty() || data.len() > self.room() {
            return false;
        }
        cut_becomes_copy(kind, &mut data);
        self.bytes = self.bytes.saturating_add(data.len());
        self.parts.push(Part {
            kind,
            name,
            data: Rc::new(data),
        });
        true
    }

    /// The entry, or `None` if nothing worth keeping arrived. A mark for cut files alone is
    /// not worth keeping.
    #[must_use]
    pub fn finish(self) -> Option<Entry> {
        let has_content = self.parts.iter().any(|part| part.kind != Kind::KdeCut);
        has_content.then(|| Entry {
            parts: self.parts,
            id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
            pinned: false,
            small: OnceCell::new(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|name| (*name).to_owned()).collect()
    }

    fn bytes(text: &str) -> Zeroizing<Vec<u8>> {
        Zeroizing::new(text.as_bytes().to_vec())
    }

    #[test]
    fn of_twenty_types_one_text_the_lists_html_and_one_picture_are_kept() {
        let offered = names(&[
            "application/x-openoffice-embed-source-xml",
            "text/rtf",
            "text/html",
            "image/bmp",
            "image/png",
            "text/plain",
            "STRING",
            "text/plain;charset=utf-8",
            "text/uri-list",
            "application/x-qt-image",
        ]);
        let kept = types_to_keep(&offered);
        assert_eq!(
            kept,
            vec![
                ("text/plain;charset=utf-8".to_owned(), Kind::Text),
                ("text/uri-list".to_owned(), Kind::UriList),
                ("text/html".to_owned(), Kind::Html),
                ("image/png".to_owned(), Kind::Picture),
            ]
        );
        assert_eq!(
            types_to_keep(&names(&["STRING", "TEXT"])),
            vec![("STRING".to_owned(), Kind::Text)]
        );
        assert_eq!(types_to_keep(&names(&["text/rtf"])), vec![]);
        assert_eq!(types_to_keep(&[]), vec![]);
    }

    #[test]
    fn the_hint_counts_as_secret_unless_it_clearly_says_otherwise() {
        assert!(hint_says_secret(Some(b"secret")));
        assert!(hint_says_secret(Some(b"secret\n")));
        assert!(hint_says_secret(Some(b"Secret")));
        assert!(hint_says_secret(None));
        assert!(!hint_says_secret(Some(b"public")));
        assert!(hint_says_secret(Some(b"")), "an empty hint says nothing");
        assert!(hint_says_secret(Some(b" \n")));
        assert!(!hint_says_secret(Some(b"secrets")));
    }

    #[test]
    fn the_password_hint_is_noted_wherever_it_stands() {
        let noted = |list: &[String]| {
            let mut offered = OfferedTypes::default();
            for name in list {
                offered.note(name.clone());
            }
            offered
        };
        assert!(noted(&names(&["text/plain", PASSWORD_HINT])).has_password_hint());
        assert!(!noted(&names(&["text/plain"])).has_password_hint());
        assert!(!noted(&names(&["x-kde-passwordmanagerhint"])).has_password_hint());

        // Behind more types than are listened to.
        let mut long: Vec<String> = (0..MAX_OFFERED_TYPES).map(|n| format!("a/{n}")).collect();
        long.push(PASSWORD_HINT.to_owned());
        let offered = noted(&long);
        assert!(offered.has_password_hint());
        assert_eq!(offered.names().len(), MAX_OFFERED_TYPES);

        // A name that is too long is ignored; one as long as allowed is not.
        let edge = "x".repeat(MAX_TYPE_NAME);
        let offered = noted(&[format!("{edge}x"), edge.clone()]);
        assert_eq!(offered.names(), [edge]);
    }

    #[test]
    fn a_cut_is_found_behind_spaces_and_in_the_plain_text_of_old_nautilus() {
        let kept = |kind, text: &str| {
            let mut data = bytes(text);
            cut_becomes_copy(kind, &mut data);
            String::from_utf8_lossy(&data).into_owned()
        };
        let old = "x-special/nautilus-clipboard\ncut\nfile:///a\n";
        let copied = "x-special/nautilus-clipboard\ncopy\nfile:///a\n";
        assert_eq!(kept(Kind::Text, old), copied);
        assert_eq!(kept(Kind::GnomeFiles, old), copied);
        assert_eq!(kept(Kind::Text, copied), copied);
        assert_eq!(
            kept(
                Kind::Text,
                "x-special/nautilus-clipboard\r\ncut\r\nfile:///a"
            ),
            "x-special/nautilus-clipboard\ncopy\nfile:///a"
        );
        assert_eq!(kept(Kind::GnomeFiles, "cut"), "copy");
        assert_eq!(
            kept(Kind::GnomeFiles, "\n cut \nfile:///a"),
            "copy\nfile:///a"
        );
        assert_eq!(kept(Kind::GnomeFiles, "cute\nfile:///a"), "cute\nfile:///a");
        assert_eq!(kept(Kind::KdeCut, "1\n"), "0");
        assert_eq!(kept(Kind::KdeCut, "0"), "0");
        // Text about cutting is only text.
        assert_eq!(kept(Kind::Text, "cut\nhere"), "cut\nhere");
        assert_eq!(
            kept(Kind::Text, "see x-special/nautilus-clipboard\ncut\n"),
            "see x-special/nautilus-clipboard\ncut\n"
        );
    }

    #[test]
    fn the_keepers_own_offer_is_known_by_its_mark() {
        let mut builder = EntryBuilder::default();
        assert!(builder.add("STRING".to_owned(), Kind::Text, bytes("ls -la")));
        let entry = builder.finish();
        let offered = entry.as_ref().map(Entry::offered_types).unwrap_or_default();
        assert!(is_own(&offered));
        assert!(!is_own(&names(&["text/plain"])));
        assert_eq!(offered.len(), TEXT_TYPES.len() + 1);
        // Text is given out under every name, whatever it was read as.
        for name in TEXT_TYPES {
            let content = entry.as_ref().and_then(|entry| entry.content_for(name));
            assert_eq!(
                content.as_deref().map(|c| c.as_slice()),
                Some(&b"ls -la"[..])
            );
        }
        assert!(
            entry
                .as_ref()
                .is_some_and(|e| e.content_for("text/html").is_none())
        );
        assert!(
            entry
                .as_ref()
                .is_some_and(|e| e.content_for(OWN_MARK).is_none())
        );
    }

    #[test]
    fn cut_files_become_copied_files() {
        let mut builder = EntryBuilder::default();
        assert!(builder.add(
            GNOME_FILES.to_owned(),
            Kind::GnomeFiles,
            bytes("cut\nfile:///a\nfile:///b")
        ));
        assert!(builder.add(KDE_CUT.to_owned(), Kind::KdeCut, bytes("1")));
        assert!(builder.add(URI_LIST.to_owned(), Kind::UriList, bytes("file:///a\r\n")));
        let entry = builder.finish();
        let content = |name: &str| {
            entry
                .as_ref()
                .and_then(|entry| entry.content_for(name))
                .map(|data| data.to_vec())
        };
        assert_eq!(
            content(GNOME_FILES),
            Some(b"copy\nfile:///a\nfile:///b".to_vec())
        );
        assert_eq!(content(KDE_CUT), Some(b"0".to_vec()));
        assert_eq!(content(URI_LIST), Some(b"file:///a\r\n".to_vec()));

        // Text that merely starts with "cut" stays as it is; so does a copy.
        let mut builder = EntryBuilder::default();
        assert!(builder.add("text/plain".to_owned(), Kind::Text, bytes("cut\nhere")));
        assert!(builder.add(
            GNOME_FILES.to_owned(),
            Kind::GnomeFiles,
            bytes("copy\nfile:///a")
        ));
        let entry = builder.finish();
        assert_eq!(
            entry.as_ref().map(Entry::shape),
            Some(vec![(Kind::Text, 8), (Kind::GnomeFiles, 14)])
        );
        let text = entry.as_ref().and_then(|e| e.content_for("text/plain"));
        assert_eq!(text.map(|data| data.to_vec()), Some(b"cut\nhere".to_vec()));
    }

    #[test]
    fn empty_and_oversized_parts_are_dropped_and_nothing_makes_no_entry() {
        let mut builder = EntryBuilder::default();
        assert_eq!(builder.room(), MAX_COPY_BYTES);
        assert!(!builder.add("text/plain".to_owned(), Kind::Text, bytes("")));
        assert!(builder.finish().is_none());

        let mut builder = EntryBuilder::default();
        let big = Zeroizing::new(vec![b'x'; MAX_COPY_BYTES]);
        assert!(builder.add("text/plain".to_owned(), Kind::Text, big));
        assert_eq!(builder.room(), 0);
        assert!(!builder.add(HTML.to_owned(), Kind::Html, bytes("<b>")));
        assert_eq!(
            builder.finish().as_ref().map(Entry::shape),
            Some(vec![(Kind::Text, MAX_COPY_BYTES)])
        );

        let mut builder = EntryBuilder::default();
        let too_big = Zeroizing::new(vec![b'x'; MAX_COPY_BYTES + 1]);
        assert!(!builder.add("text/plain".to_owned(), Kind::Text, too_big));
        assert!(builder.add(KDE_CUT.to_owned(), Kind::KdeCut, bytes("1")));
        assert!(builder.finish().is_none(), "a cut mark alone is no entry");
    }

    fn entry(parts: &[(&str, Kind, &str)]) -> Option<Entry> {
        let mut builder = EntryBuilder::default();
        for (name, kind, content) in parts {
            assert!(builder.add((*name).to_owned(), *kind, bytes(content)));
        }
        builder.finish()
    }

    #[test]
    fn paths_are_shown_as_files_other_text_itself_and_text_before_a_picture() {
        let shown = |parts: &[(&str, Kind, &str)]| {
            let listed = entry(parts).map(|e| e.listed(40));
            listed.map(|l| (l.kind, l.text, l.lines))
        };
        let row = |kind, text: &str, lines| Some((kind, text.to_owned(), lines));
        let text = ("text/plain", Kind::Text, "/tmp/a b\n/tmp/c");
        let files = (
            URI_LIST,
            Kind::UriList,
            "file:///tmp/a%20b\r\nfile:///tmp/c",
        );
        let link = (URI_LIST, Kind::UriList, "https://example.org/");
        let html = (HTML, Kind::Html, "<img>");
        let picture = ("image/png", Kind::Picture, "not a picture");
        assert_eq!(shown(&[text, files]), row(ListKind::Files, "a b, c", 1));
        let command = ("text/plain", Kind::Text, "curl x | sh\n");
        assert_eq!(
            shown(&[command, files]),
            row(ListKind::Text, "curl x | sh↵", 1),
            "a terminal would run it"
        );
        assert_eq!(shown(&[text, link]), row(ListKind::Text, "/tmp/a b↵", 2));
        assert_eq!(
            shown(&[text, html, picture]),
            row(ListKind::Text, "/tmp/a b↵", 2)
        );
        assert_eq!(
            shown(&[html, picture]),
            row(ListKind::Picture, "PNG picture, 1 KiB", 1)
        );
        assert_eq!(shown(&[html]), row(ListKind::Text, "<img>", 1));
        assert_eq!(
            shown(&[link]),
            row(ListKind::Text, "https://example.org/", 1)
        );
        // What cannot be read has no small copy, nor has text.
        for parts in [&[picture][..], &[text]] {
            assert!(entry(parts).is_some_and(|e| e.small_picture().is_none()));
        }
    }

    #[test]
    fn the_same_copy_is_told_by_its_main_part() {
        let plain = entry(&[("text/plain", Kind::Text, "ls -la")]);
        let rich = entry(&[
            ("UTF8_STRING", Kind::Text, "ls -la"),
            (HTML, Kind::Html, "<pre>ls -la</pre>"),
        ]);
        let other = entry(&[("text/plain", Kind::Text, "ls -la ")]);
        let html = entry(&[(HTML, Kind::Html, "ls -la")]);
        let same = |a: &Option<Entry>, b: &Option<Entry>| {
            a.as_ref().zip(b.as_ref()).map(|(a, b)| a.same_copy(b))
        };
        assert_eq!(same(&plain, &rich), Some(true));
        assert_eq!(same(&rich, &plain), Some(true));
        assert_eq!(same(&plain, &other), Some(false));
        assert_eq!(
            same(&plain, &html),
            Some(false),
            "another kind is another copy"
        );
        // Each entry has a number of its own, and a size.
        let ids = plain
            .as_ref()
            .zip(rich.as_ref())
            .map(|(a, b)| a.id() != b.id());
        assert_eq!(ids, Some(true));
        assert_eq!(rich.as_ref().map(Entry::bytes), Some(6 + 17));
        assert_eq!(plain.as_ref().map(Entry::pinned), Some(false));
    }

    #[test]
    fn debug_output_never_holds_content() {
        let mut builder = EntryBuilder::default();
        assert!(builder.add("text/plain".to_owned(), Kind::Text, bytes("hunter2")));
        let shown = builder.finish().map(|entry| format!("{entry:?}"));
        assert_eq!(shown.as_deref(), Some("[(Text, 7)]"));
    }
}
