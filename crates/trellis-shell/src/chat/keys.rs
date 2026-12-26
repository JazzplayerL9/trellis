//! What each key does in the chat panel.
//!
//! [`command_for`] is a pure table from a key press to a [`Command`]; the text keys follow
//! what GTK, Qt and `readline` share. The compositor's own chords (`Super+…`) never get here,
//! but a press with Super held is ignored anyway, so a chord it does not know cannot type.

use xkbcommon::xkb;
use xkbcommon::xkb::keysyms as k;

use super::editor::Motion;

/// Something a key asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    /// Close the panel; a running reply goes on.
    Close,
    /// Send the message.
    Send,
    /// Stop the running reply.
    Stop,
    /// Start a new conversation.
    New,
    /// Go on with the other conversation ([`super::thread`]).
    Switch,
    /// Copy the newest reply.
    Copy,
    /// Insert the clipboard.
    Paste,
    /// Put the last memory change back (`trellis-ai memory undo`).
    MemoryUndo,
    /// Approve what the AI proposed, or, when nothing is proposed, accept the waiting memory
    /// entry on show or share the local-only one. Never plain Enter: that sends a message,
    /// and a habit must not approve anything. It never sends one.
    Confirm,
    /// Insert this text.
    Insert(String),
    /// Move the cursor.
    Move(Motion),
    /// Delete from the cursor.
    Delete(Motion),
    /// Line above, or the previous message.
    Up,
    /// Line below, or the next message.
    Down,
    /// Scroll a page towards older messages (`true`) or newer ones.
    Page(bool),
    /// Talk instead of typing, for as long as the key is held.
    Talk,
    /// Scroll to the oldest message (`true`) or the newest.
    Edge(bool),
}

impl Command {
    /// Whether it happens again while its key is held.
    #[must_use]
    pub const fn repeats(&self) -> bool {
        matches!(
            self,
            Self::Insert(_)
                | Self::Move(_)
                | Self::Delete(_)
                | Self::Up
                | Self::Down
                | Self::Page(_)
        )
    }
}

/// The modifiers held with a key.
#[allow(clippy::struct_excessive_bools)] // four independent keys, not a state
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Mods {
    /// Shift.
    pub shift: bool,
    /// Control.
    pub ctrl: bool,
    /// Alt.
    pub alt: bool,
    /// Super.
    pub logo: bool,
}

impl Mods {
    /// The modifiers active in `state`.
    #[must_use]
    pub fn of(state: &xkb::State) -> Self {
        let on = |name: &str| state.mod_name_is_active(name, xkb::STATE_MODS_EFFECTIVE);
        Self {
            shift: on(xkb::MOD_NAME_SHIFT),
            ctrl: on(xkb::MOD_NAME_CTRL),
            alt: on(xkb::MOD_NAME_ALT),
            logo: on(xkb::MOD_NAME_LOGO),
        }
    }
}

/// The command for keysym `sym`, which types `text`.
#[must_use]
pub fn command_for(sym: u32, text: &str, mods: Mods) -> Option<Command> {
    use Command as C;
    if mods.logo {
        return None;
    }
    let by = |word: Motion, single: Motion| if mods.ctrl { word } else { single };
    let command = match sym {
        k::KEY_Escape => C::Close,
        k::KEY_Return | k::KEY_KP_Enter if mods.shift => C::Insert("\n".to_owned()),
        k::KEY_Return | k::KEY_KP_Enter if mods.ctrl => {
            return (!mods.alt).then_some(C::Confirm);
        }
        k::KEY_Return | k::KEY_KP_Enter => C::Send,
        k::KEY_Up | k::KEY_KP_Up => C::Up,
        k::KEY_Down | k::KEY_KP_Down => C::Down,
        k::KEY_Left | k::KEY_KP_Left => C::Move(by(Motion::WordLeft, Motion::Left)),
        k::KEY_Right | k::KEY_KP_Right => C::Move(by(Motion::WordRight, Motion::Right)),
        k::KEY_Home | k::KEY_KP_Home if mods.ctrl => C::Edge(true),
        k::KEY_End | k::KEY_KP_End if mods.ctrl => C::Edge(false),
        k::KEY_Home | k::KEY_KP_Home => C::Move(Motion::LineStart),
        k::KEY_End | k::KEY_KP_End => C::Move(Motion::LineEnd),
        k::KEY_Page_Up | k::KEY_KP_Page_Up => C::Page(true),
        k::KEY_Page_Down | k::KEY_KP_Page_Down => C::Page(false),
        k::KEY_BackSpace => C::Delete(by(Motion::WordLeft, Motion::Left)),
        k::KEY_Delete | k::KEY_KP_Delete => C::Delete(by(Motion::WordRight, Motion::Right)),
        k::KEY_Insert if mods.shift => C::Paste,
        k::KEY_Insert if mods.ctrl => C::Copy,
        _ if mods.ctrl && !mods.alt => return control(sym),
        // AltGr types characters without counting as Alt; plain Alt chords type nothing.
        _ if mods.alt || text.is_empty() || text.chars().any(char::is_control) => return None,
        _ => C::Insert(text.to_owned()),
    };
    Some(command)
}

/// `Ctrl` with a character key.
const fn control(sym: u32) -> Option<Command> {
    use Command as C;
    Some(match sym {
        k::KEY_space => C::Talk,
        k::KEY_period => C::Stop,
        k::KEY_n | k::KEY_N => C::New,
        k::KEY_o | k::KEY_O => C::Switch,
        k::KEY_c | k::KEY_C => C::Copy,
        k::KEY_v | k::KEY_V => C::Paste,
        k::KEY_a | k::KEY_A => C::Move(Motion::LineStart),
        k::KEY_e | k::KEY_E => C::Move(Motion::LineEnd),
        k::KEY_w | k::KEY_W => C::Delete(Motion::WordLeft),
        k::KEY_u | k::KEY_U => C::Delete(Motion::LineStart),
        k::KEY_k | k::KEY_K => C::Delete(Motion::LineEnd),
        k::KEY_z | k::KEY_Z => C::MemoryUndo,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const NONE: Mods = Mods {
        shift: false,
        ctrl: false,
        alt: false,
        logo: false,
    };
    const CTRL: Mods = Mods { ctrl: true, ..NONE };
    const SHIFT: Mods = Mods {
        shift: true,
        ..NONE
    };

    #[test]
    fn enter_sends_and_shift_enter_breaks_the_line() {
        assert_eq!(command_for(k::KEY_Return, "\r", NONE), Some(Command::Send));
        assert_eq!(
            command_for(k::KEY_KP_Enter, "\r", NONE),
            Some(Command::Send)
        );
        assert_eq!(
            command_for(k::KEY_Return, "\r", SHIFT),
            Some(Command::Insert("\n".into()))
        );
        assert_eq!(
            command_for(k::KEY_Escape, "\u{1b}", NONE),
            Some(Command::Close)
        );
    }

    #[test]
    fn only_ctrl_enter_confirms() {
        let both = Mods {
            shift: true,
            ctrl: true,
            ..NONE
        };
        for sym in [k::KEY_Return, k::KEY_KP_Enter] {
            assert_eq!(command_for(sym, "\r", CTRL), Some(Command::Confirm));
            assert_eq!(command_for(sym, "\r", NONE), Some(Command::Send));
            let with_alt = Mods { alt: true, ..CTRL };
            assert_eq!(command_for(sym, "\r", with_alt), None);
            for mods in [SHIFT, both] {
                let got = command_for(sym, "\r", mods);
                assert_eq!(got, Some(Command::Insert("\n".into())), "{mods:?}");
            }
        }
    }

    #[test]
    fn control_chords_never_type() {
        for (sym, want) in [
            (k::KEY_space, Some(Command::Talk)),
            (k::KEY_Return, Some(Command::Confirm)),
            (k::KEY_KP_Enter, Some(Command::Confirm)),
            (k::KEY_period, Some(Command::Stop)),
            (k::KEY_n, Some(Command::New)),
            (k::KEY_z, Some(Command::MemoryUndo)),
            (k::KEY_Z, Some(Command::MemoryUndo)),
            (k::KEY_c, Some(Command::Copy)),
            (k::KEY_C, Some(Command::Copy)),
            (k::KEY_v, Some(Command::Paste)),
            (k::KEY_w, Some(Command::Delete(Motion::WordLeft))),
            (k::KEY_Left, Some(Command::Move(Motion::WordLeft))),
            (k::KEY_Home, Some(Command::Edge(true))),
            (k::KEY_y, None),
        ] {
            assert_eq!(command_for(sym, "\u{1}", CTRL), want, "{sym:#x}");
        }
        assert_eq!(command_for(k::KEY_Insert, "", SHIFT), Some(Command::Paste));
    }

    #[test]
    fn only_printable_text_without_super_or_alt_is_typed() {
        let typed = |text: &str, mods| command_for(k::KEY_a, text, mods);
        assert_eq!(typed("é", NONE), Some(Command::Insert("é".into())));
        assert_eq!(typed("A", SHIFT), Some(Command::Insert("A".into())));
        assert_eq!(typed("", NONE), None);
        assert_eq!(typed("\u{7}", NONE), None);
        let alt = Mods { alt: true, ..NONE };
        assert_eq!(typed("a", alt), None);
        let logo = Mods { logo: true, ..NONE };
        assert_eq!(typed("a", logo), None);
        assert_eq!(command_for(k::KEY_Return, "\r", logo), None);
    }
}
