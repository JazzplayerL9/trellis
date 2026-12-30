//! The name of a tiling layout, as the settings, the State Graph and reload checkpoints write it.
//!
//! Until protocol 0.2.0 this was a closed list (`tile`, `monocle`, `floating`). It is an open
//! name now, because the list of layouts lives in the `trellis-layout` crate's registry and a
//! later step lets the user add layouts as scripts, whose file name is the id. The three old
//! names are still valid ids, so settings files, checkpoints and AI tools written for the closed
//! list keep working.
//!
//! An id is short, lower-case ASCII and safe as a file name: `[a-z][a-z0-9_]*`, at most
//! [`LayoutId::MAX_LEN`] bytes. It is stored inline, so it stays `Copy` like the enum it
//! replaces. Whether a layout with that id *exists* is not known here: the compositor asks its
//! registry and falls back to [`LayoutId::TILE`].

use std::borrow::Cow;
use std::fmt;
use std::str::FromStr;

use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// The id of a tiling layout: `[a-z][a-z0-9_]*`, at most [`Self::MAX_LEN`] bytes.
///
/// Reading is forgiving (`"Tile-Left"` is `tile_left`), writing is always the plain id.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct LayoutId {
    /// Bytes used in `bytes`; the rest are zero, so derived equality compares ids.
    len: u8,
    bytes: [u8; Self::MAX_LEN],
}

/// Why a text is not a [`LayoutId`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LayoutIdError {
    /// Nothing but white space.
    #[error("a layout name is empty")]
    Empty,
    /// More than [`LayoutId::MAX_LEN`] bytes.
    #[error("the layout name `{0}` is longer than {max} characters", max = LayoutId::MAX_LEN)]
    TooLong(String),
    /// A character other than `a-z`, `0-9`, `_` (or `-`, read as `_`), or no letter in front.
    #[error("the layout name `{0}` may hold only a-z, 0-9 and _, and starts with a letter")]
    BadCharacter(String),
}

impl LayoutId {
    /// The longest id, in bytes.
    pub const MAX_LEN: usize = 31;

    /// Master and stack (`[]=`): the layout of a new workspace unless the settings say otherwise,
    /// and what the compositor falls back to.
    pub const TILE: Self = Self::literal("tile");
    /// Every window as large as the work area, the focused one on top (`[M]`).
    pub const MONOCLE: Self = Self::literal("monocle");
    /// No tiling: every window keeps its own place (`><>`).
    pub const FLOATING: Self = Self::literal("floating");

    /// An id from a literal in the code, for constants. To stay valid whatever it is given,
    /// bytes past [`Self::MAX_LEN`] are dropped, a character an id may not hold becomes `_`,
    /// and a first character that is no lower case letter (or no text at all) becomes `x`. Read
    /// text from outside with [`Self::parse`] instead, which reports such mistakes.
    #[must_use]
    pub const fn literal(text: &str) -> Self {
        let mut bytes = [0_u8; Self::MAX_LEN];
        let mut len = 0_u8;
        let mut from = text.as_bytes();
        let mut to: &mut [u8] = &mut bytes;
        while let Some((byte, rest)) = from.split_first() {
            let Some((slot, tail)) = to.split_first_mut() else {
                break;
            };
            let letter = byte.is_ascii_lowercase();
            *slot = if letter || (len > 0 && (byte.is_ascii_digit() || *byte == b'_')) {
                *byte
            } else if len == 0 {
                b'x'
            } else {
                b'_'
            };
            len = len.saturating_add(1);
            from = rest;
            to = tail;
        }
        if len == 0 {
            return Self::literal("x");
        }
        Self { len, bytes }
    }

    /// Reads an id: white space around it is dropped, upper case becomes lower case and `-`
    /// becomes `_`.
    ///
    /// # Errors
    /// [`LayoutIdError`] if what is left is empty, too long, does not start with a letter or
    /// holds another character.
    pub fn parse(text: &str) -> Result<Self, LayoutIdError> {
        let text = text.trim();
        if text.is_empty() {
            return Err(LayoutIdError::Empty);
        }
        if text.len() > Self::MAX_LEN {
            let shown: String = text.chars().take(Self::MAX_LEN).collect();
            return Err(LayoutIdError::TooLong(shown));
        }
        let mut bytes = [0_u8; Self::MAX_LEN];
        let mut len = 0_u8;
        for (index, (slot, byte)) in bytes.iter_mut().zip(text.bytes()).enumerate() {
            let byte = match byte.to_ascii_lowercase() {
                b'-' => b'_',
                other => other,
            };
            let letter = byte.is_ascii_lowercase();
            let allowed = letter || (index > 0 && (byte.is_ascii_digit() || byte == b'_'));
            if !allowed {
                return Err(LayoutIdError::BadCharacter(text.to_owned()));
            }
            *slot = byte;
            len = len.saturating_add(1);
        }
        Ok(Self { len, bytes })
    }

    /// The id as text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        self.bytes
            .get(..usize::from(self.len))
            .and_then(|bytes| std::str::from_utf8(bytes).ok())
            .unwrap_or("tile")
    }
}

impl Ord for LayoutId {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.as_str().cmp(other.as_str())
    }
}

impl PartialOrd for LayoutId {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Default for LayoutId {
    fn default() -> Self {
        Self::TILE
    }
}

impl fmt::Debug for LayoutId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "LayoutId({})", self.as_str())
    }
}

impl fmt::Display for LayoutId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for LayoutId {
    type Err = LayoutIdError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        Self::parse(text)
    }
}

impl PartialEq<str> for LayoutId {
    fn eq(&self, other: &str) -> bool {
        self.as_str() == other
    }
}

impl PartialEq<&str> for LayoutId {
    fn eq(&self, other: &&str) -> bool {
        self.as_str() == *other
    }
}

impl Serialize for LayoutId {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for LayoutId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = Cow::<str>::deserialize(deserializer)?;
        Self::parse(&text).map_err(serde::de::Error::custom)
    }
}

impl JsonSchema for LayoutId {
    fn schema_name() -> Cow<'static, str> {
        Cow::Borrowed("LayoutId")
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "type": "string",
            "description": "The id of a tiling layout, for example `tile`, `monocle` or `floating`.",
            "maxLength": Self::MAX_LEN,
            "pattern": "^[A-Za-z][A-Za-z0-9_-]*$"
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_old_closed_list_reads_and_writes_as_before() -> Result<(), serde_json::Error> {
        for (id, text) in [
            (LayoutId::TILE, "tile"),
            (LayoutId::MONOCLE, "monocle"),
            (LayoutId::FLOATING, "floating"),
        ] {
            assert_eq!(id.as_str(), text);
            assert_eq!(LayoutId::parse(text), Ok(id), "a constant is a valid id");
            assert_eq!(serde_json::to_string(&id)?, format!("\"{text}\""));
            assert_eq!(
                serde_json::from_str::<LayoutId>(&format!("\"{text}\""))?,
                id
            );
        }
        assert_eq!(LayoutId::default(), LayoutId::TILE);
        assert_ne!(LayoutId::TILE, LayoutId::MONOCLE);
        Ok(())
    }

    #[test]
    fn reading_is_forgiving_and_writing_is_plain() {
        assert_eq!(
            LayoutId::parse("  Tile-Left\n").map(|id| id.to_string()),
            Ok("tile_left".to_owned())
        );
        assert_eq!(
            LayoutId::parse("corner_nw2").map(|id| id.to_string()),
            Ok("corner_nw2".to_owned())
        );
        assert_eq!(LayoutId::TILE, "tile");
        assert_ne!(LayoutId::TILE, "tile ");
        assert_eq!(format!("{:?}", LayoutId::MONOCLE), "LayoutId(monocle)");
    }

    #[test]
    fn what_is_not_a_name_is_refused_with_the_reason() {
        assert_eq!(LayoutId::parse(""), Err(LayoutIdError::Empty));
        assert_eq!(LayoutId::parse(" \t"), Err(LayoutIdError::Empty));
        for bad in ["9lives", "_x", "-x", "a b", "a/b", "../x", "tïle", "a.b"] {
            assert_eq!(
                LayoutId::parse(bad),
                Err(LayoutIdError::BadCharacter(bad.to_owned())),
                "{bad}"
            );
        }
        let longest = "a".repeat(LayoutId::MAX_LEN);
        assert_eq!(
            LayoutId::parse(&longest).map(|id| id.as_str().len()),
            Ok(LayoutId::MAX_LEN)
        );
        let too_long = "a".repeat(LayoutId::MAX_LEN + 1);
        assert_eq!(
            LayoutId::parse(&too_long),
            Err(LayoutIdError::TooLong(longest))
        );
        assert!(serde_json::from_str::<LayoutId>("\"no way\"").is_err());
        assert!(serde_json::from_str::<LayoutId>("7").is_err());
    }

    #[test]
    fn ids_compare_and_sort_by_their_text() {
        let mut ids = [LayoutId::TILE, LayoutId::FLOATING, LayoutId::MONOCLE];
        ids.sort();
        assert_eq!(
            ids.map(|id| id.to_string()),
            ["floating", "monocle", "tile"].map(str::to_owned)
        );
        assert_eq!(LayoutId::parse("TILE"), Ok(LayoutId::TILE));
    }

    #[test]
    fn a_literal_is_always_a_valid_id() -> Result<(), LayoutIdError> {
        for text in ["tile", "corner_nw", "", "9lives", "A b-c", &"y".repeat(40)] {
            let id = LayoutId::literal(text);
            assert_eq!(LayoutId::parse(id.as_str())?, id, "{text:?}");
        }
        assert_eq!(LayoutId::literal("corner_nw").as_str(), "corner_nw");
        assert_eq!(LayoutId::literal("").as_str(), "x");
        Ok(())
    }
}
