//! How the compositor talks to the chat panel (`trellis-shell --chat`).
//!
//! The panel is one resident process per Wayland display. It listens on a Unix *datagram*
//! socket ([`socket_path`]); the compositor sends it one short text message per event, which
//! never blocks and needs no connection. If nobody is listening, the compositor starts the
//! panel instead. Every message also says whether Privacy Blackout and the session lock are
//! on, so the panel can never act on a stale idea of either.
//!
//! The text is `trellis-chat/1 ACTION [blackout=0|1] [locked=0|1] [held=MILLISECONDS]`. The
//! flags are optional because a second `trellis-shell --chat` started by hand does not know
//! them. Unknown words are ignored; an unknown version or action is refused.
//!
//! The panel obeys all of this only from the process that started it, the compositor; from any
//! other it takes nothing but `toggle`, without the flags.

use std::path::{Path, PathBuf};

/// First word of every message: protocol name and version.
pub const CHAT_SIGNAL_MAGIC: &str = "trellis-chat/1";

/// Longest message, in bytes.
pub const MAX_CHAT_SIGNAL_BYTES: usize = 256;

/// Layer-shell namespace of the panel.
pub const CHAT_PANEL_NAMESPACE: &str = "trellis-chat";

/// Namespace of the drawer's layer surface. It gets the keyboard like the panel does.
pub const DRAWER_NAMESPACE: &str = "trellis-drawer";

/// What the panel should do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatAction {
    /// Open if closed, close if open (`Super+Space`; the compositor only sends it to an open
    /// panel that has the keyboard).
    Toggle,
    /// `Super+Ctrl+Space` went down: listen until [`Self::TalkEnd`]. Whether a closed panel opens
    /// for it is a setting ([`crate::ai_workflow_config`]).
    Talk,
    /// `Super+Ctrl+Space` went up: stop listening and send what was said.
    TalkEnd,
    /// Input went away (another terminal is shown): stop listening, however it was started, and
    /// forget what was said.
    TalkDrop,
    /// Something else takes the keyboard (the power menu): stop listening, however it was
    /// started, and leave what was said in the message box.
    TalkKeep,
    /// Close if open (another surface needs the keyboard).
    Hide,
    /// Only take note of the flags.
    Status,
}

impl ChatAction {
    const ALL: [Self; 7] = [
        Self::Toggle,
        Self::Talk,
        Self::TalkEnd,
        Self::TalkDrop,
        Self::TalkKeep,
        Self::Hide,
        Self::Status,
    ];

    const fn as_str(self) -> &'static str {
        match self {
            Self::Toggle => "toggle",
            Self::Talk => "talk",
            Self::TalkEnd => "talk-end",
            Self::TalkDrop => "talk-drop",
            Self::TalkKeep => "talk-keep",
            Self::Hide => "hide",
            Self::Status => "status",
        }
    }
}

/// One message to the panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChatSignal {
    /// What to do.
    pub action: ChatAction,
    /// Whether the user's Privacy Blackout is on; `None` if the sender does not know.
    pub blackout: Option<bool>,
    /// Whether the session is locked; `None` if the sender does not know.
    pub locked: Option<bool>,
    /// With [`ChatAction::TalkEnd`], how long the key was down in milliseconds, by the times of
    /// its events and not by when anybody got to handle them.
    pub held_ms: Option<u32>,
}

/// How long something was down: from the time of one Wayland event to that of another, in
/// milliseconds. Those times start anywhere and wrap around after 49.7 days.
#[must_use]
pub const fn event_ms(down: u32, up: u32) -> u32 {
    up.wrapping_sub(down)
}

impl ChatSignal {
    /// The message text.
    #[must_use]
    pub fn encode(&self) -> String {
        let mut out = format!("{CHAT_SIGNAL_MAGIC} {}", self.action.as_str());
        for (name, flag) in [("blackout", self.blackout), ("locked", self.locked)] {
            if let Some(on) = flag {
                out.extend([" ", name, if on { "=1" } else { "=0" }]);
            }
        }
        if let Some(ms) = self.held_ms {
            out.push_str(" held=");
            out.push_str(&ms.to_string());
        }
        out
    }

    /// Reads a message; `None` if it is not one.
    #[must_use]
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        if bytes.len() > MAX_CHAT_SIGNAL_BYTES {
            return None;
        }
        let mut words = std::str::from_utf8(bytes).ok()?.split_ascii_whitespace();
        if words.next() != Some(CHAT_SIGNAL_MAGIC) {
            return None;
        }
        let action = words.next()?;
        let action = ChatAction::ALL.into_iter().find(|a| a.as_str() == action)?;
        let mut signal = Self {
            action,
            blackout: None,
            locked: None,
            held_ms: None,
        };
        for word in words {
            match word {
                "blackout=0" => signal.blackout = Some(false),
                "blackout=1" => signal.blackout = Some(true),
                "locked=0" => signal.locked = Some(false),
                "locked=1" => signal.locked = Some(true),
                _ => {
                    if let Some(ms) = word.strip_prefix("held=") {
                        signal.held_ms = ms.parse().ok();
                    }
                }
            }
        }
        Some(signal)
    }
}

/// The file whose appearance asks the compositor to open or close the chat, beside the other
/// request files in `runtime_dir`. The bar writes it for a click on the AI's name. The compositor
/// has to start the panel, because the panel only listens to `Super+Ctrl+Space` for the process
/// that started it.
#[must_use]
pub fn chat_request_path(runtime_dir: &Path) -> PathBuf {
    runtime_dir.join("trellis").join("chat.trigger")
}

/// The panel's socket for the display `wayland_display` (its name, or a path to its socket)
/// in `runtime_dir`.
#[must_use]
pub fn socket_path(runtime_dir: &Path, wayland_display: &str) -> PathBuf {
    let name = Path::new(wayland_display)
        .file_name()
        .map_or_else(|| "default".into(), std::ffi::OsStr::to_string_lossy);
    runtime_dir.join(format!("trellis-chat-{name}.sock"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_round_trip() {
        for action in ChatAction::ALL {
            for blackout in [None, Some(false), Some(true)] {
                for locked in [None, Some(false), Some(true)] {
                    for held_ms in [None, Some(0), Some(u32::MAX)] {
                        let signal = ChatSignal {
                            action,
                            blackout,
                            locked,
                            held_ms,
                        };
                        assert_eq!(
                            ChatSignal::parse(signal.encode().as_bytes()),
                            Some(signal),
                            "{signal:?}"
                        );
                    }
                }
            }
        }
        assert_eq!(
            ChatSignal {
                action: ChatAction::Toggle,
                blackout: Some(true),
                locked: Some(false),
                held_ms: None,
            }
            .encode(),
            "trellis-chat/1 toggle blackout=1 locked=0"
        );
    }

    #[test]
    fn anything_else_is_refused() {
        let long = format!("trellis-chat/1 toggle {}", "x".repeat(300));
        for bad in [
            "",
            "toggle",
            "trellis-chat/2 toggle",
            "trellis-chat/1",
            "trellis-chat/1 explode",
            long.as_str(),
        ] {
            assert_eq!(ChatSignal::parse(bad.as_bytes()), None, "{bad}");
        }
        assert_eq!(ChatSignal::parse(&[0xff, 0xfe]), None);
        assert_eq!(
            ChatSignal::parse(b"trellis-chat/1 hide future=1 locked=2 held=-1"),
            Some(ChatSignal {
                action: ChatAction::Hide,
                blackout: None,
                locked: None,
                held_ms: None,
            })
        );
    }

    #[test]
    fn event_times_wrap_around() {
        assert_eq!(event_ms(100, 350), 250);
        assert_eq!(event_ms(u32::MAX - 99, 150), 250);
    }

    #[test]
    fn each_display_has_its_own_socket() {
        let dir = Path::new("/run/user/1000");
        assert_eq!(
            socket_path(dir, "wayland-trellis-0"),
            Path::new("/run/user/1000/trellis-chat-wayland-trellis-0.sock")
        );
        assert_eq!(
            socket_path(dir, "/elsewhere/wayland-9"),
            Path::new("/run/user/1000/trellis-chat-wayland-9.sock"),
            "an absolute WAYLAND_DISPLAY cannot move the socket"
        );
    }
}
