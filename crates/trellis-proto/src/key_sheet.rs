//! The list of keyboard shortcuts as `trellis-comp` hands it to its window
//! (`trellis-shell --keys`).
//!
//! The compositor makes the list from the table it resolves keys with, writes it once to the
//! window's stdin and closes the pipe. The window knows no shortcut of its own, so what it shows
//! is what works. When the table changes, the compositor closes the window instead of changing
//! it.
//!
//! This module is pure (no I/O).

use serde::{Deserialize, Serialize};

/// `wlr-layer-shell` namespace of the window's surface.
pub const KEY_SHEET_NAMESPACE: &str = "trellis-keys";

/// The largest list, in bytes. Less than a Linux pipe holds (64 KiB), so writing one never
/// waits for the reader.
pub const MAX_SHEET_BYTES: usize = 48 * 1024;

/// All shortcuts, as shown.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeySheet {
    /// The groups, in the order shown.
    pub groups: Vec<SheetGroup>,
}

/// Shortcuts under one heading.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SheetGroup {
    /// The heading.
    pub title: String,
    /// The shortcuts, in the order shown.
    pub lines: Vec<SheetLine>,
}

/// One thing the keyboard does.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SheetLine {
    /// The chords that do it, each as people read it: `Super+Shift+F`.
    pub chords: Vec<String>,
    /// What it does.
    pub text: String,
}

/// `sheet` as JSON.
///
/// # Errors
/// Returns the JSON error, or an error for a list over [`MAX_SHEET_BYTES`].
pub fn encode(sheet: &KeySheet) -> Result<String, serde_json::Error> {
    let json = serde_json::to_string(sheet)?;
    if json.len() > MAX_SHEET_BYTES {
        return Err(serde::ser::Error::custom("the list is too long"));
    }
    Ok(json)
}

/// Reads what [`encode`] wrote. `None` for anything else.
#[must_use]
pub fn decode(json: &str) -> Option<KeySheet> {
    if json.len() > MAX_SHEET_BYTES {
        return None;
    }
    serde_json::from_str(json).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sheet(text: String) -> KeySheet {
        KeySheet {
            groups: vec![SheetGroup {
                title: "Open".to_owned(),
                lines: vec![SheetLine {
                    chords: vec!["Super+←/→/↑/↓".to_owned(), "Super+\"".to_owned()],
                    text,
                }],
            }],
        }
    }

    #[test]
    fn a_list_comes_back_as_it_was() -> Result<(), serde_json::Error> {
        let sheet = sheet("Terminal".to_owned());
        assert_eq!(decode(&encode(&sheet)?), Some(sheet));
        Ok(())
    }

    #[test]
    fn a_list_that_would_not_fit_the_pipe_is_refused() -> Result<(), serde_json::Error> {
        let frame = encode(&sheet(String::new()))?.len();
        let fits = encode(&sheet("x".repeat(MAX_SHEET_BYTES - frame)))?;
        assert_eq!(fits.len(), MAX_SHEET_BYTES);
        assert!(decode(&fits).is_some());
        assert!(encode(&sheet("x".repeat(MAX_SHEET_BYTES - frame + 1))).is_err());
        assert_eq!(decode(&format!("{fits} ")), None);
        for broken in ["", "{}", "[]", "{\"groups\":[{}]}", "{\"groups\":[]"] {
            assert_eq!(decode(broken), None, "{broken}");
        }
        Ok(())
    }
}
