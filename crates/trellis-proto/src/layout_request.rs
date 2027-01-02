//! How the bar asks the compositor for another layout.
//!
//! A click in the bar's layout menu becomes one line in a private file
//! ([`layout_request_path`]), as for the chat ([`crate::chat_signal`]) and the stay-awake cup
//! ([`crate::stay_awake`]); the compositor takes the file away and acts on it. All the line can
//! say is which layout one output gets, or that its zones or the keyboard shortcuts are to be shown. The compositor checks the names, and throws the request
//! away while the session is locked.
//!
//! It is no part of the supervisor's IPC, so no AI tool and no MCP server can send one.
//!
//! This module is pure (no I/O).

use std::path::{Path, PathBuf};

use crate::layout_id::LayoutId;

/// Longest request, in bytes.
pub const MAX_LAYOUT_REQUEST_BYTES: u64 = 256;

/// The namespace of the layer surface of the editor for zones (`trellis-shell --zones`).
pub const ZONE_EDITOR_NAMESPACE: &str = "trellis-zone-editor";

/// Which layout is asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LayoutChange {
    /// This one.
    Set(LayoutId),
    /// The next one of `tiling.layout_cycle`, as with `Super+]`.
    Next,
    /// The one before, as with `Super+[`.
    Previous,
    /// No other one: open the editor for its zones, or for a set of the user's own.
    EditZones,
    /// No other one: show the list of all keyboard shortcuts.
    ShowKeys,
}

/// One request: the workspace shown on `output` gets another layout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LayoutRequest {
    /// Which layout.
    pub change: LayoutChange,
    /// Name of the output, as in [`crate::OutputState::name`].
    pub output: String,
}

impl LayoutRequest {
    /// The line in the file: `set fair eDP-1`, `next eDP-1`, `previous eDP-1`,
    /// `edit-zones eDP-1` or `show-keys eDP-1`.
    #[must_use]
    pub fn encode(&self) -> String {
        let output = &self.output;
        match self.change {
            LayoutChange::Set(layout) => format!("set {layout} {output}\n"),
            LayoutChange::Next => format!("next {output}\n"),
            LayoutChange::Previous => format!("previous {output}\n"),
            LayoutChange::EditZones => format!("edit-zones {output}\n"),
            LayoutChange::ShowKeys => format!("show-keys {output}\n"),
        }
    }

    /// Reads such a line; `None` for anything else. The output's name comes last, because it is
    /// the one part that may hold spaces.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        if u64::try_from(text.len()).map_or(true, |len| len > MAX_LAYOUT_REQUEST_BYTES) {
            return None;
        }
        let line = text.strip_suffix('\n').unwrap_or(text);
        let (word, rest) = line.split_once(' ')?;
        let (change, output) = match word {
            "set" => {
                let (layout, output) = rest.split_once(' ')?;
                (LayoutChange::Set(LayoutId::parse(layout).ok()?), output)
            }
            "next" => (LayoutChange::Next, rest),
            "previous" => (LayoutChange::Previous, rest),
            "edit-zones" => (LayoutChange::EditZones, rest),
            "show-keys" => (LayoutChange::ShowKeys, rest),
            _ => return None,
        };
        if output.trim().is_empty() || output.chars().any(char::is_control) {
            return None;
        }
        Some(Self {
            change,
            output: output.to_owned(),
        })
    }
}

/// The file the bar writes a [`LayoutRequest`] to: `<runtime_dir>/trellis/layout.trigger`.
#[must_use]
pub fn layout_request_path(runtime_dir: &Path) -> PathBuf {
    runtime_dir.join("trellis").join("layout.trigger")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_round_trip() {
        for (change, output, line) in [
            (
                LayoutChange::Set(LayoutId::MONOCLE),
                "eDP-1",
                "set monocle eDP-1\n",
            ),
            (LayoutChange::Next, "next", "next next\n"),
            (LayoutChange::Previous, "My screen", "previous My screen\n"),
            (LayoutChange::EditZones, "eDP-1", "edit-zones eDP-1\n"),
            (LayoutChange::ShowKeys, "eDP-1", "show-keys eDP-1\n"),
        ] {
            let request = LayoutRequest {
                change,
                output: output.to_owned(),
            };
            assert_eq!(request.encode(), line);
            assert_eq!(LayoutRequest::parse(line), Some(request.clone()));
            assert_eq!(LayoutRequest::parse(line.trim_end()), Some(request));
        }
    }

    #[test]
    fn anything_else_is_refused() {
        for bad in [
            "",
            "\n",
            "set",
            "set fair",
            "set fair ",
            "set  eDP-1",
            "set ../x eDP-1",
            "next",
            "next ",
            "next \n",
            "Next eDP-1",
            "exec eDP-1",
            "next eDP-1\nset fair eDP-1\n",
            "next eDP-1\0",
        ] {
            assert_eq!(LayoutRequest::parse(bad), None, "{bad:?}");
        }
        let longest = format!("next {}", "x".repeat(251));
        assert!(LayoutRequest::parse(&longest).is_some());
        assert_eq!(LayoutRequest::parse(&format!("{longest}x")), None);
    }

    #[test]
    fn the_file_is_in_the_private_folder() {
        assert_eq!(
            layout_request_path(Path::new("/run/user/1000")),
            Path::new("/run/user/1000/trellis/layout.trigger")
        );
    }
}
