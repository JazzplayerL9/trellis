//! What the clipboard keeper and the window with its list say to each other.
//!
//! `trellis-comp` starts `trellis-shell --clipboard` for `Super+V` and makes a socket pair: one
//! end is the window's standard input, the other goes to the keeper over its private channel
//! ([`crate::clipboard`]). Neither end has a name, so no other program can listen or take part,
//! and the compositor itself keeps neither.
//!
//! The keeper sends what one row shows of each entry, never more: a text cut to one line
//! ([`MAX_LABEL_CHARS`]), and for a picture a small copy of it. The window sends back which entry
//! the user is on, and what to do with it. Entries are named by a number that means nothing
//! outside the keeper.
//!
//! # Form
//! A message is the version, a kind, the length of the rest in four bytes (little endian), and
//! the rest. This module only turns messages into bytes and back; it does no I/O.

use serde::{Deserialize, Serialize};

/// `wlr-layer-shell` namespace of the window's surface. A name for people who look at it: any
/// program can use it, so nothing is decided by it.
pub const CLIPBOARD_LIST_NAMESPACE: &str = "trellis-clipboard";

/// The version of the messages. The keeper may be older than the window after an upgrade.
pub const CLIPBOARD_LIST_VERSION: u8 = 1;

/// The most characters sent of an entry.
pub const MAX_LABEL_CHARS: usize = 160;

/// The longest side of the small copy of a picture, in pixels.
pub const MAX_PICTURE_SIDE: u32 = 192;

/// The longest message without its head. Enough for the longest list with the longest labels.
pub const MAX_MESSAGE_BYTES: usize = 1024 * 1024;

const HEAD: usize = 6;

const ENTRIES: u8 = 0;
const AT: u8 = 1;
const PICTURE: u8 = 2;
const WINDOW_AT: u8 = 16;
const TAKE: u8 = 17;
const REMOVE: u8 = 18;
const CLEAR: u8 = 19;

/// What an entry mainly is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ListKind {
    /// Text; most of it is commands.
    Text,
    /// Files, by name.
    Files,
    /// A picture.
    Picture,
}

/// What the list shows of one entry.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListEntry {
    /// The number to name it by.
    pub id: u64,
    /// One line, with white space made visible.
    pub text: String,
    /// How many lines the whole text has; 1 for anything else.
    pub lines: u32,
    /// What it is.
    pub kind: ListKind,
}

impl std::fmt::Debug for ListEntry {
    /// Never the text.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ListEntry")
            .field("id", &self.id)
            .field("kind", &self.kind)
            .finish_non_exhaustive()
    }
}

/// A small copy of a picture.
#[derive(Clone, PartialEq, Eq)]
pub struct ListPicture {
    /// The entry it belongs to.
    pub id: u64,
    /// Width in pixels, `1..=MAX_PICTURE_SIDE`.
    pub width: u32,
    /// Height in pixels, `1..=MAX_PICTURE_SIDE`.
    pub height: u32,
    /// Rows of blue, green, red and alpha, premultiplied.
    pub bgra: Vec<u8>,
}

impl std::fmt::Debug for ListPicture {
    /// Never the pixels.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ListPicture")
            .field("id", &self.id)
            .field("size", &(self.width, self.height))
            .finish_non_exhaustive()
    }
}

/// From the keeper to the window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToWindow {
    /// The whole list, newest first, and the entry the user is on.
    Entries {
        /// What to show.
        entries: Vec<ListEntry>,
        /// The entry the user is on; `None` only for an empty list.
        at: Option<u64>,
    },
    /// The user is on this entry now: the shortcut was tapped again.
    At(u64),
    /// The small copy of an entry's picture. They come one by one, after the list.
    Picture(ListPicture),
}

/// From the window to the keeper.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FromWindow {
    /// The user went to this entry.
    At(u64),
    /// This entry becomes the clipboard. The keeper closes the socket when that is done.
    Take(u64),
    /// Drop this entry. The keeper answers with the new list.
    Remove(u64),
    /// Drop all entries and the current copy. The keeper closes the socket when that is done.
    Clear,
}

/// Why a message cannot be written or read. The connection is of no use afterwards.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ListError {
    /// The other side is of another version.
    #[error("the clipboard list and its keeper are of different versions")]
    Version,
    /// Longer than [`MAX_MESSAGE_BYTES`].
    #[error("a message of the clipboard list is too long")]
    TooLong,
    /// Not a message of this protocol.
    #[error("a message of the clipboard list makes no sense")]
    Malformed,
}

/// Adds the head and what `write` adds after it to `out`; on failure `out` is as before.
fn frame(
    out: &mut Vec<u8>,
    kind: u8,
    write: impl FnOnce(&mut Vec<u8>) -> Result<(), ListError>,
) -> Result<(), ListError> {
    let start = out.len();
    out.extend_from_slice(&[CLIPBOARD_LIST_VERSION, kind, 0, 0, 0, 0]);
    let body = out.len();
    let written = write(out).and_then(|()| {
        let length = out.len().saturating_sub(body);
        if length > MAX_MESSAGE_BYTES {
            return Err(ListError::TooLong);
        }
        let length = u32::try_from(length).map_err(|_| ListError::TooLong)?;
        out.get_mut(start.saturating_add(2)..body)
            .ok_or(ListError::Malformed)?
            .copy_from_slice(&length.to_le_bytes());
        Ok(())
    });
    if written.is_err() {
        out.truncate(start);
    }
    written
}

impl ToWindow {
    /// At least as many bytes as [`Self::write`] adds, so that a buffer made with this room
    /// never moves and leaves no second copy in memory.
    #[must_use]
    pub fn room(&self) -> usize {
        let body = match self {
            // Quotes and backslashes take two bytes in JSON; labels hold no control characters.
            Self::Entries { entries, .. } => entries.iter().fold(64_usize, |sum, entry| {
                sum.saturating_add(entry.text.len().saturating_mul(2))
                    .saturating_add(96)
            }),
            Self::At(_) => 8,
            Self::Picture(picture) => picture.bgra.len().saturating_add(16),
        };
        body.saturating_add(HEAD)
    }

    /// Adds this message to `out`.
    ///
    /// # Errors
    /// [`ListError::TooLong`] beyond [`MAX_MESSAGE_BYTES`]; `out` is unchanged then.
    pub fn write(&self, out: &mut Vec<u8>) -> Result<(), ListError> {
        match self {
            Self::Entries { entries, at } => frame(out, ENTRIES, |out| {
                serde_json::to_writer(out, &(at, entries)).map_err(|_| ListError::Malformed)
            }),
            Self::At(id) => frame(out, AT, |out| {
                out.extend_from_slice(&id.to_le_bytes());
                Ok(())
            }),
            Self::Picture(picture) => frame(out, PICTURE, |out| {
                out.extend_from_slice(&picture.id.to_le_bytes());
                out.extend_from_slice(&picture.width.to_le_bytes());
                out.extend_from_slice(&picture.height.to_le_bytes());
                out.extend_from_slice(&picture.bgra);
                Ok(())
            }),
        }
    }
}

impl FromWindow {
    /// The bytes of this message.
    #[must_use]
    pub fn to_bytes(self) -> Vec<u8> {
        let (kind, id) = match self {
            Self::At(id) => (WINDOW_AT, Some(id)),
            Self::Take(id) => (TAKE, Some(id)),
            Self::Remove(id) => (REMOVE, Some(id)),
            Self::Clear => (CLEAR, None),
        };
        let mut out = Vec::new();
        // Eight bytes are never too long.
        let _ = frame(&mut out, kind, |out| {
            out.extend(id.into_iter().flat_map(u64::to_le_bytes));
            Ok(())
        });
        out
    }
}

/// Bytes that have arrived and are not whole messages yet.
#[derive(Default)]
pub struct Incoming {
    bytes: Vec<u8>,
}

impl std::fmt::Debug for Incoming {
    /// Only how much there is.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("Incoming").field(&self.bytes.len()).finish()
    }
}

fn number(bytes: &[u8]) -> Result<u64, ListError> {
    let bytes = bytes.try_into().map_err(|_| ListError::Malformed)?;
    Ok(u64::from_le_bytes(bytes))
}

fn small_number(bytes: &[u8]) -> Result<u32, ListError> {
    let bytes = bytes.try_into().map_err(|_| ListError::Malformed)?;
    Ok(u32::from_le_bytes(bytes))
}

fn read_picture(body: &[u8]) -> Result<ListPicture, ListError> {
    let part = |from: usize, to: usize| body.get(from..to).ok_or(ListError::Malformed);
    let (width, height) = (small_number(part(8, 12)?)?, small_number(part(12, 16)?)?);
    let sides = 1..=MAX_PICTURE_SIDE;
    let bgra = body.get(16..).unwrap_or_default();
    let bytes = usize::try_from(width.saturating_mul(height).saturating_mul(4));
    if !sides.contains(&width) || !sides.contains(&height) || bytes != Ok(bgra.len()) {
        return Err(ListError::Malformed);
    }
    Ok(ListPicture {
        id: number(part(0, 8)?)?,
        width,
        height,
        bgra: bgra.to_vec(),
    })
}

impl Incoming {
    /// Adds bytes that were read.
    pub fn push(&mut self, bytes: &[u8]) {
        self.bytes.extend_from_slice(bytes);
    }

    /// Takes the next whole message: its kind and what `read` makes of the rest.
    fn next<T>(
        &mut self,
        read: impl FnOnce(u8, &[u8]) -> Result<T, ListError>,
    ) -> Result<Option<T>, ListError> {
        if self
            .bytes
            .first()
            .is_some_and(|v| *v != CLIPBOARD_LIST_VERSION)
        {
            return Err(ListError::Version);
        }
        let (Some(&kind), Some(length)) = (self.bytes.get(1), self.bytes.get(2..HEAD)) else {
            return Ok(None);
        };
        let length = usize::try_from(small_number(length)?).map_err(|_| ListError::TooLong)?;
        if length > MAX_MESSAGE_BYTES {
            return Err(ListError::TooLong);
        }
        let end = HEAD.saturating_add(length);
        let Some(body) = self.bytes.get(HEAD..end) else {
            return Ok(None);
        };
        let message = read(kind, body)?;
        self.bytes.drain(..end);
        Ok(Some(message))
    }

    /// The next message from the keeper, if a whole one has arrived.
    ///
    /// # Errors
    /// [`ListError`]; nothing after it can be read.
    pub fn next_to_window(&mut self) -> Result<Option<ToWindow>, ListError> {
        self.next(|kind, body| match kind {
            ENTRIES => {
                let (at, entries): (Option<u64>, Vec<ListEntry>) =
                    serde_json::from_slice(body).map_err(|_| ListError::Malformed)?;
                Ok(ToWindow::Entries { entries, at })
            }
            AT => Ok(ToWindow::At(number(body)?)),
            PICTURE => Ok(ToWindow::Picture(read_picture(body)?)),
            _ => Err(ListError::Malformed),
        })
    }

    /// The next message from the window, if a whole one has arrived.
    ///
    /// # Errors
    /// [`ListError`]; nothing after it can be read.
    pub fn next_from_window(&mut self) -> Result<Option<FromWindow>, ListError> {
        self.next(|kind, body| match kind {
            WINDOW_AT => Ok(FromWindow::At(number(body)?)),
            TAKE => Ok(FromWindow::Take(number(body)?)),
            REMOVE => Ok(FromWindow::Remove(number(body)?)),
            CLEAR if body.is_empty() => Ok(FromWindow::Clear),
            _ => Err(ListError::Malformed),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: u64, text: &str) -> ListEntry {
        ListEntry {
            id,
            text: text.to_owned(),
            lines: 2,
            kind: ListKind::Text,
        }
    }

    fn samples() -> Vec<ToWindow> {
        vec![
            ToWindow::Entries {
                entries: vec![entry(7, "ls \"\\\\\" ·→"), entry(u64::MAX, "")],
                at: Some(7),
            },
            ToWindow::Entries {
                entries: Vec::new(),
                at: None,
            },
            ToWindow::At(9),
            ToWindow::Picture(ListPicture {
                id: 3,
                width: 2,
                height: 1,
                bgra: vec![1, 2, 3, 4, 5, 6, 7, 8],
            }),
        ]
    }

    #[test]
    fn messages_come_back_whole_however_they_are_cut() -> Result<(), ListError> {
        let mut bytes = Vec::new();
        for message in samples() {
            let before = bytes.len();
            message.write(&mut bytes)?;
            assert!(bytes.len() - before <= message.room(), "{message:?}");
        }
        for step in [1, 5, 7, bytes.len()] {
            let (mut incoming, mut got) = (Incoming::default(), Vec::new());
            for chunk in bytes.chunks(step) {
                incoming.push(chunk);
                while let Some(message) = incoming.next_to_window()? {
                    got.push(message);
                }
            }
            assert_eq!(got, samples(), "in steps of {step}");
        }
        Ok(())
    }

    #[test]
    fn what_the_window_says_comes_back() -> Result<(), ListError> {
        let all = [
            FromWindow::At(1),
            FromWindow::Take(u64::MAX),
            FromWindow::Remove(0),
            FromWindow::Clear,
        ];
        let mut incoming = Incoming::default();
        for message in all {
            incoming.push(&message.to_bytes());
        }
        for message in all {
            assert_eq!(incoming.next_from_window()?, Some(message));
        }
        assert_eq!(incoming.next_from_window()?, None);
        Ok(())
    }

    #[test]
    fn strange_bytes_end_it() {
        let v = CLIPBOARD_LIST_VERSION;
        let picture = |width: u32, height: u32, bytes: usize| {
            let mut message = vec![v, PICTURE];
            let length = u32::try_from(16 + bytes).unwrap_or(0);
            message.extend_from_slice(&length.to_le_bytes());
            message.extend_from_slice(&[0; 8]);
            message.extend_from_slice(&width.to_le_bytes());
            message.extend_from_slice(&height.to_le_bytes());
            message.extend(std::iter::repeat_n(0, bytes));
            message
        };
        let cases: Vec<(Vec<u8>, ListError)> = vec![
            (vec![v + 1], ListError::Version),
            (vec![v, 99, 0, 0, 0, 0], ListError::Malformed),
            (vec![v, AT, 1, 0, 0, 0, 5], ListError::Malformed),
            (vec![v, ENTRIES, 1, 0, 0, 0, b'{'], ListError::Malformed),
            (vec![v, AT, 1, 0, 16, 0], ListError::TooLong),
            (picture(1, 1, 3), ListError::Malformed),
            (picture(0, 1, 0), ListError::Malformed),
            (picture(193, 1, 193 * 4), ListError::Malformed),
            (picture(u32::MAX, u32::MAX, 4), ListError::Malformed),
        ];
        for (bytes, expected) in cases {
            let mut incoming = Incoming::default();
            incoming.push(&bytes);
            assert_eq!(incoming.next_to_window(), Err(expected), "{bytes:?}");
        }
        // Neither side takes the other's messages.
        let mut incoming = Incoming::default();
        incoming.push(&FromWindow::Clear.to_bytes());
        assert_eq!(incoming.next_to_window(), Err(ListError::Malformed));
        let mut incoming = Incoming::default();
        incoming.push(&[v, CLEAR, 1, 0, 0, 0, 0]);
        assert_eq!(incoming.next_from_window(), Err(ListError::Malformed));
    }

    #[test]
    fn the_longest_list_fits_and_a_longer_message_leaves_nothing_behind() -> Result<(), ListError> {
        let label = "\u{10ffff}".repeat(MAX_LABEL_CHARS);
        let most = usize::from(crate::clipboard_config::MAX_CLIPBOARD_ENTRIES);
        let entries = vec![entry(u64::MAX, &label); most];
        let mut out = vec![1];
        ToWindow::Entries { entries, at: None }.write(&mut out)?;
        let mut out = vec![1];
        let long = ToWindow::Entries {
            entries: vec![entry(1, &"x".repeat(MAX_MESSAGE_BYTES))],
            at: None,
        };
        assert_eq!(long.write(&mut out), Err(ListError::TooLong));
        assert_eq!(out, [1]);
        Ok(())
    }

    #[test]
    fn debug_output_holds_no_content() {
        let text = format!("{:?}", samples());
        assert!(!text.contains("ls"), "{text}");
        let picture = ToWindow::Picture(ListPicture {
            id: 1,
            width: 1,
            height: 1,
            bgra: vec![201, 202, 203, 204],
        });
        assert!(!format!("{picture:?}").contains("201"));
    }
}
