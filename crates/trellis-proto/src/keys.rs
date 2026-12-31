//! Keyboard shortcuts in the settings (`[keys]`).
//!
//! A [`Chord`] is written as people read it: `Super+Alt+F`. It names the main key `Super` also
//! where another key plays its part (a nested session). Every chord has `Super`: anything else
//! would take keys away from programs.
//!
//! The compositor's table of shortcuts takes the chords in; it decides about clashes with the
//! shortcuts it has already.

use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::scene::is_scene_id;
use crate::{LayoutId, ProtoError};

/// The most layouts that can have a key.
pub const MAX_LAYOUT_KEYS: usize = 64;
/// The most shortcuts for scenes.
const MAX_SCENE_KEYS: usize = 32;

/// The key of a [`Chord`], without the modifiers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ChordKey {
    /// A letter, lowercase.
    Letter(char),
    /// A digit, `0` to `9`.
    Digit(u8),
    /// `F1` to `F12`.
    Function(u8),
    /// `Space`.
    Space,
    /// `Enter`.
    Enter,
    /// `Escape`.
    Escape,
    /// `Tab`.
    Tab,
    /// `Left`.
    Left,
    /// `Right`.
    Right,
    /// `Up`.
    Up,
    /// `Down`.
    Down,
    /// `PageUp`.
    PageUp,
    /// `PageDown`.
    PageDown,
    /// `[`.
    BracketLeft,
    /// `]`.
    BracketRight,
}

/// `Super`, further modifiers and one key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Chord {
    /// `Ctrl` is held too.
    pub ctrl: bool,
    /// `Alt` is held too.
    pub alt: bool,
    /// `Shift` is held too.
    pub shift: bool,
    /// The key.
    pub key: ChordKey,
}

/// Why a text is no [`Chord`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ChordError {
    /// `Super` is missing.
    #[error("`{0}`: a shortcut starts with Super, for example Super+Alt+F")]
    NoSuper(String),
    /// Not one key after the modifiers, or one Trellis does not know.
    #[error(
        "`{0}`: after Super, Ctrl, Alt and Shift comes one key: a letter, a digit, F1 to F12, \
         Space, Enter, Escape, Tab, Left, Right, Up, Down, \
         PageUp, PageDown, [ or ]"
    )]
    Key(String),
    /// A modifier is there twice.
    #[error("`{0}`: a modifier is named twice")]
    Twice(String),
}

fn parse_key(text: &str) -> Option<ChordKey> {
    let lower = text.to_ascii_lowercase();
    let mut chars = lower.chars();
    if let (Some(only), None) = (chars.next(), chars.next()) {
        return match only {
            'a'..='z' => Some(ChordKey::Letter(only)),
            '0'..='9' => only
                .to_digit(10)
                .and_then(|digit| u8::try_from(digit).ok())
                .map(ChordKey::Digit),
            '[' => Some(ChordKey::BracketLeft),
            ']' => Some(ChordKey::BracketRight),
            _ => None,
        };
    }
    Some(match lower.as_str() {
        "space" => ChordKey::Space,
        "enter" | "return" => ChordKey::Enter,
        "escape" | "esc" => ChordKey::Escape,
        "tab" => ChordKey::Tab,
        "left" => ChordKey::Left,
        "right" => ChordKey::Right,
        "up" => ChordKey::Up,
        "down" => ChordKey::Down,
        "pageup" => ChordKey::PageUp,
        "pagedown" => ChordKey::PageDown,
        other => {
            let number: u8 = other.strip_prefix('f')?.parse().ok()?;
            return (1..=12)
                .contains(&number)
                .then_some(ChordKey::Function(number));
        }
    })
}

impl FromStr for Chord {
    type Err = ChordError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let shown = || text.chars().filter(|c| !c.is_control()).take(40).collect();
        let mut parts: Vec<&str> = text.split('+').map(str::trim).collect();
        let key = parts.pop().unwrap_or_default();
        let (mut main, mut ctrl, mut alt, mut shift) = (false, false, false, false);
        for part in parts {
            let held = match part.to_ascii_lowercase().as_str() {
                "super" | "mod" | "win" | "meta" => &mut main,
                "ctrl" | "control" => &mut ctrl,
                "alt" => &mut alt,
                "shift" => &mut shift,
                _ => return Err(ChordError::Key(shown())),
            };
            if std::mem::replace(held, true) {
                return Err(ChordError::Twice(shown()));
            }
        }
        if !main {
            return Err(ChordError::NoSuper(shown()));
        }
        let key = parse_key(key).ok_or_else(|| ChordError::Key(shown()))?;
        Ok(Self {
            ctrl,
            alt,
            shift,
            key,
        })
    }
}

impl TryFrom<String> for Chord {
    type Error = ChordError;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        text.parse()
    }
}

impl From<Chord> for String {
    fn from(chord: Chord) -> Self {
        chord.to_string()
    }
}

impl fmt::Display for Chord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Super+")?;
        for (held, name) in [
            (self.ctrl, "Ctrl+"),
            (self.alt, "Alt+"),
            (self.shift, "Shift+"),
        ] {
            if held {
                f.write_str(name)?;
            }
        }
        match self.key {
            ChordKey::Letter(letter) => write!(f, "{}", letter.to_ascii_uppercase()),
            ChordKey::Digit(digit) => write!(f, "{digit}"),
            ChordKey::Function(number) => write!(f, "F{number}"),
            ChordKey::BracketLeft => f.write_str("["),
            ChordKey::BracketRight => f.write_str("]"),
            named => write!(f, "{named:?}"),
        }
    }
}

impl JsonSchema for Chord {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "Chord".into()
    }

    fn json_schema(generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
        String::json_schema(generator)
    }
}

/// The user's own shortcuts.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct KeysConfig {
    /// A shortcut that goes straight to a layout, by the layout's name: `fair = "Super+Alt+F"`.
    /// For `tile`, `monocle` and `floating` it replaces the shortcut they come with. A layout
    /// without one is reached with the next and previous layout keys.
    pub layouts: BTreeMap<LayoutId, Chord>,
    /// A shortcut that starts a scene, by the name of its file without `.toml`:
    /// `3d-printing = "Super+Alt+P"`.
    pub scenes: BTreeMap<String, Chord>,
}

impl KeysConfig {
    /// Checks what can be checked without the compositor's own shortcuts.
    ///
    /// # Errors
    /// Returns [`ProtoError::Validation`] if two of them have the same shortcut, there are
    /// too many, or a scene cannot have that name.
    pub fn validate(&self) -> Result<(), ProtoError> {
        if self.layouts.len() > MAX_LAYOUT_KEYS {
            return Err(ProtoError::Validation {
                field: "keys.layouts".to_owned(),
                reason: format!("at most {MAX_LAYOUT_KEYS} shortcuts"),
            });
        }
        if self.scenes.len() > MAX_SCENE_KEYS {
            return Err(ProtoError::Validation {
                field: "keys.scenes".to_owned(),
                reason: format!("at most {MAX_SCENE_KEYS} shortcuts"),
            });
        }
        if let Some(id) = self.scenes.keys().find(|id| !is_scene_id(id)) {
            return Err(ProtoError::Validation {
                field: "keys.scenes".to_owned(),
                reason: format!("{id:?} is no name of a scene's file"),
            });
        }
        let layouts = self.layouts.iter();
        let layouts = layouts.map(|(id, chord)| ("layouts", id.to_string(), chord));
        let scenes = self.scenes.iter();
        let scenes = scenes.map(|(id, chord)| ("scenes", id.clone(), chord));
        let mut taken: BTreeMap<Chord, String> = BTreeMap::new();
        for (table, id, chord) in layouts.chain(scenes) {
            if let Some(other) = taken.insert(*chord, id.clone()) {
                return Err(ProtoError::Validation {
                    field: format!("keys.{table}.{id}"),
                    reason: format!("{chord} is the shortcut of {other} already"),
                });
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::TrellisConfig;

    #[test]
    fn a_chord_is_read_as_people_write_it_and_written_one_way() -> Result<(), ChordError> {
        for (text, want) in [
            ("Super+F", "Super+F"),
            ("super + shift + alt + f", "Super+Alt+Shift+F"),
            ("Mod+Control+esc", "Super+Ctrl+Escape"),
            ("Super+Alt+0", "Super+Alt+0"),
            ("Super+F12", "Super+F12"),
            ("Super+return", "Super+Enter"),
            ("Super+[", "Super+["),
            ("Super+left", "Super+Left"),
        ] {
            let chord: Chord = text.parse()?;
            assert_eq!(chord.to_string(), want, "{text}");
            assert_eq!(want.parse::<Chord>()?, chord, "{want}");
        }
        Ok(())
    }

    #[test]
    fn what_is_no_chord_is_refused_with_the_reason() {
        let read = |text: &str| text.parse::<Chord>();
        for text in ["F", "", "Alt+F", "Ctrl+Shift+Tab"] {
            assert!(matches!(read(text), Err(ChordError::NoSuper(_))), "{text}");
        }
        for text in [
            "Super",
            "Super+",
            "Super+F13",
            "Super+F0",
            "Super+é",
            "Super+A+B",
            "Super+Hyper+A",
            "Super++",
        ] {
            assert!(read(text).is_err(), "{text}");
        }
        assert!(matches!(read("Super+Super+A"), Err(ChordError::Twice(_))));
    }

    #[test]
    fn the_settings_take_shortcuts_for_layouts_and_refuse_one_given_twice() -> Result<(), ProtoError>
    {
        let text = "[keys.layouts]\nfair = \"Super+Alt+F\"\nrows = \"Super+Alt+R\"\n";
        let config = TrellisConfig::parse_and_validate(text)?;
        assert_eq!(config.keys.layouts.len(), 2);
        let again = toml::to_string(&config.keys).unwrap_or_default();
        assert!(again.contains("fair = \"Super+Alt+F\""), "{again}");
        let twice = text.replace("Alt+R", "alt+f");
        assert!(matches!(
            TrellisConfig::parse_and_validate(&twice),
            Err(ProtoError::Validation { ref field, .. }) if field == "keys.layouts.rows"
        ));
        for bad in ["[keys.layouts]\nfair = \"Alt+F\"\n", "[keys]\nfair = 1\n"] {
            assert!(TrellisConfig::parse_and_validate(bad).is_err(), "{bad}");
        }
        assert!(TrellisConfig::default().keys.layouts.is_empty());

        let scenes = format!("{text}[keys.scenes]\n3d-printing = \"Super+Alt+P\"\n");
        let config = TrellisConfig::parse_and_validate(&scenes)?;
        assert_eq!(config.keys.scenes.len(), 1);
        for (bad, at) in [
            (scenes.replace("Alt+P", "Alt+F"), "keys.scenes.3d-printing"),
            (scenes.replace("3d-printing", "\"../x\""), "keys.scenes"),
        ] {
            assert!(
                matches!(
                    TrellisConfig::parse_and_validate(&bad),
                    Err(ProtoError::Validation { ref field, .. }) if field == at
                ),
                "{bad}"
            );
        }
        Ok(())
    }
}
