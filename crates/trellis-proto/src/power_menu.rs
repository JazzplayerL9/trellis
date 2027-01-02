//! The lines between `trellis-comp` and its power menu (`trellis-shell --power-menu`).
//!
//! The compositor starts the menu and talks to it over that process's own stdin and stdout, one
//! JSON object per line. There is no socket and no file, so no other program can choose
//! something in the menu, and nothing in it is written to a disk or a log.
//!
//! The menu only *asks*. Whether an action needs a question first is decided by the compositor,
//! which knows what is running ([`MenuReply::Confirm`]), and it carries nothing out that it
//! asked about until the menu answers with [`MenuRequest::Confirm`].
//!
//! This module is pure (no I/O).

use serde::{Deserialize, Serialize};

/// `wlr-layer-shell` namespace of the menu's surface.
pub const POWER_MENU_NAMESPACE: &str = "trellis-power-menu";

/// Longest line either side accepts, newline included.
pub const MAX_LINE_BYTES: usize = 16 * 1024;

/// What the menu offers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PowerAction {
    /// Lock the session.
    Lock,
    /// Lock, then sleep.
    Sleep,
    /// Restart the machine.
    Restart,
    /// Power the machine off.
    ShutDown,
    /// End the Trellis session.
    LogOut,
}

impl PowerAction {
    /// Every action in the order shown. The first is selected when the menu opens, so it must
    /// stay one that loses nothing.
    pub const ALL: [Self; 5] = [
        Self::Lock,
        Self::Sleep,
        Self::Restart,
        Self::ShutDown,
        Self::LogOut,
    ];

    /// The words shown for it.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Lock => "Lock",
            Self::Sleep => "Sleep",
            Self::Restart => "Restart",
            Self::ShutDown => "Shut down",
            Self::LogOut => "Log out",
        }
    }

    /// Whether it closes programs.
    #[must_use]
    pub const fn ends_programs(self) -> bool {
        matches!(self, Self::Restart | Self::ShutDown | Self::LogOut)
    }
}

/// From the menu to the compositor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum MenuRequest {
    /// The user picked this in the list.
    Choose {
        /// What was picked.
        action: PowerAction,
    },
    /// The user saw [`MenuReply::Confirm`] for this action and said yes.
    Confirm {
        /// What was confirmed.
        action: PowerAction,
    },
    /// The answer to [`MenuReply::Ping`].
    Pong,
}

/// From the compositor to the menu.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum MenuReply {
    /// Ask the user before doing this.
    Confirm {
        /// The action.
        action: PowerAction,
        /// Programs it closes, one line each.
        closes: Vec<String>,
        /// Programs that keep running and come back at the next login.
        keeps: Vec<String>,
    },
    /// The action did not happen; this says why.
    Message {
        /// Text for the user.
        text: String,
    },
    /// Are you still there?
    Ping,
}

/// `message` as one line, newline included.
///
/// # Errors
/// Returns the JSON error, or an error for a line over [`MAX_LINE_BYTES`].
pub fn encode<T: Serialize>(message: &T) -> Result<String, serde_json::Error> {
    let mut line = serde_json::to_string(message)?;
    line.push('\n');
    if line.len() > MAX_LINE_BYTES {
        return Err(serde::ser::Error::custom("the message is too long"));
    }
    Ok(line)
}

/// Reads one line. `None` for anything that is not exactly such a message.
#[must_use]
pub fn decode<'a, T: Deserialize<'a>>(line: &'a str) -> Option<T> {
    if line.len() > MAX_LINE_BYTES {
        return None;
    }
    serde_json::from_str(line.trim()).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_action_loses_nothing() {
        assert_eq!(PowerAction::ALL.first(), Some(&PowerAction::Lock));
        assert!(!PowerAction::Lock.ends_programs());
        assert!(!PowerAction::Sleep.ends_programs());
        for action in [
            PowerAction::Restart,
            PowerAction::ShutDown,
            PowerAction::LogOut,
        ] {
            assert!(action.ends_programs(), "{action:?}");
        }
    }

    #[test]
    fn every_action_is_shown_under_its_own_name() {
        assert_eq!(
            PowerAction::ALL.map(PowerAction::label),
            ["Lock", "Sleep", "Restart", "Shut down", "Log out"]
        );
    }

    /// The AI's actions are a closed list. Adding one stops this from compiling until somebody
    /// has looked at whether it reaches the power menu or anything in it.
    #[test]
    fn no_action_of_the_ai_is_a_power_action() {
        use crate::ai_actions::DesktopAction as A;
        let reaches_power = |action: &A| match action {
            A::FocusWindow { .. }
            | A::MoveWindow(_)
            | A::SwitchTag(_)
            | A::Arrange(_)
            | A::LaunchApp { .. }
            | A::StartScene { .. }
            | A::SaveScene { .. }
            | A::OpenDocument { .. }
            | A::OpenWith { .. }
            | A::CloseWindow { .. }
            | A::SetVolume { .. }
            | A::SetBrightness { .. }
            | A::Conjure { .. } => false,
        };
        assert!(!reaches_power(&A::CloseWindow { window_id: 1 }));
    }

    #[test]
    fn messages_survive_the_pipe_and_junk_does_not() -> Result<(), serde_json::Error> {
        for action in PowerAction::ALL {
            for request in [
                MenuRequest::Choose { action },
                MenuRequest::Confirm { action },
            ] {
                let line = encode(&request)?;
                assert_eq!(line.matches('\n').count(), 1);
                assert_eq!(decode(&line), Some(request));
            }
        }
        let reply = MenuReply::Confirm {
            action: PowerAction::Restart,
            closes: vec!["two\nlines".to_owned()],
            keeps: Vec::new(),
        };
        let line = encode(&reply)?;
        assert_eq!(line.matches('\n').count(), 1, "names cannot split a line");
        assert_eq!(decode(&line), Some(reply));

        for junk in [
            "",
            "restart",
            "{}",
            r#"{"type":"choose","action":"explode"}"#,
        ] {
            assert_eq!(decode::<MenuRequest>(junk), None, "{junk}");
        }
        let long = MenuReply::Message {
            text: "x".repeat(MAX_LINE_BYTES),
        };
        assert!(encode(&long).is_err());
        Ok(())
    }

    #[test]
    fn a_line_may_have_exactly_16_kib() -> Result<(), serde_json::Error> {
        assert_eq!(MAX_LINE_BYTES, 16_384);
        let message = |text: usize| MenuReply::Message {
            text: "x".repeat(text),
        };
        let frame = encode(&message(0))?.len();
        let fits = message(MAX_LINE_BYTES - frame);
        let line = encode(&fits)?;
        assert_eq!(line.len(), MAX_LINE_BYTES);
        assert_eq!(decode(&line), Some(fits));
        assert!(encode(&message(MAX_LINE_BYTES - frame + 1)).is_err());
        assert_eq!(decode::<MenuReply>(&format!("{line} ")), None);
        Ok(())
    }
}
