//! Holding a key to talk must not approve anything.
//!
//! `Super+Ctrl+Space` and `Ctrl+Space` are held with Control down, so an Enter that slips in is
//! Ctrl+Enter, the chord that approves a command or a memory entry. From the press on, until the
//! message has been worked out and no modifier key is down any more, and for a moment after
//! that ([`super::confirm::SETTLE`]), nothing in the panel approves anything, by key or by click.
//!
//! # Research
//! `xdotool`'s `--clearmodifiers` (behaviour only) exists for the same trouble: keys that are
//! still held from a shortcut change the meaning of what follows.

use std::time::Instant;

use super::confirm::is_late;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Stage {
    #[default]
    Free,
    /// The key or the button is down.
    Down,
    /// It is up again; a modifier may not be, and the words may still be on their way.
    Lifting,
}

/// Whether the user is talking, or has only just finished.
#[derive(Debug, Clone, Copy, Default)]
pub struct Hold {
    stage: Stage,
    ended: Option<Instant>,
}

impl Hold {
    /// The key or the button to talk went down.
    pub const fn press(&mut self) {
        self.stage = Stage::Down;
    }

    /// It went up, or will not be heard of any more.
    pub const fn lift(&mut self) {
        if matches!(self.stage, Stage::Down) {
            self.stage = Stage::Lifting;
        }
    }

    /// `quiet`: no modifier is down, as far as the panel knows, and no spoken message is under
    /// way. Call it whenever one of these may have changed.
    pub const fn settle(&mut self, quiet: bool, now: Instant) {
        if quiet && matches!(self.stage, Stage::Lifting) {
            self.stage = Stage::Free;
            self.ended = Some(now);
        }
    }

    /// Whether the key or the button to talk is down.
    #[must_use]
    pub const fn is_down(&self) -> bool {
        matches!(self.stage, Stage::Down)
    }

    /// Whether nothing may be approved at `now`.
    #[must_use]
    pub fn blocks(&self, now: Instant) -> bool {
        self.stage != Stage::Free || is_late(self.ended, now)
    }
}

/// What helps when a click on Run did not count because of the talking.
///
/// `talking`: that still goes on. `focused`: the panel has had the keyboard for a while; without it nobody hears that
/// the keys are up, and the click that brings it is too early itself.
#[must_use]
pub const fn why_no_click(talking: bool, focused: bool) -> &'static str {
    if talking {
        "Nothing is approved while you talk; let go and click again"
    } else if focused {
        "Not yet: let go of all keys, and a moment later click again"
    } else {
        "The panel did not have the keyboard: click into it first, and a moment later on Run"
    }
}

#[cfg(test)]
mod tests {
    use super::super::confirm::SETTLE;
    use super::*;
    use std::time::Duration;

    #[test]
    fn it_blocks_until_everything_is_up_and_a_moment_longer() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut hold = Hold::default();
        hold.lift();
        hold.settle(true, at(0));
        assert!(!hold.blocks(at(0)), "nobody talked");
        hold.press();
        hold.settle(true, at(100));
        assert!(hold.blocks(at(60_000)), "the key is down");
        hold.lift();
        hold.settle(false, at(60_000));
        assert!(hold.blocks(at(90_000)), "Control is still down");
        hold.settle(true, at(90_000));
        assert!(hold.blocks(at(90_999)));
        assert!(!hold.blocks(at(90_000) + SETTLE));
        hold.settle(true, at(99_000));
        assert!(!hold.blocks(at(99_000)), "it ended before");
    }

    #[test]
    fn a_click_that_did_not_count_says_what_helps() {
        let mut hold = Hold::default();
        assert!(!hold.is_down());
        hold.press();
        assert!(hold.is_down());
        hold.lift();
        assert!(!hold.is_down(), "the talking is over, the block is not");
        assert!(why_no_click(true, true).contains("while you talk"));
        assert!(why_no_click(true, false).contains("while you talk"));
        assert!(why_no_click(false, true).contains("let go of all keys"));
        assert!(why_no_click(false, false).contains("click into it first"));
    }
}
