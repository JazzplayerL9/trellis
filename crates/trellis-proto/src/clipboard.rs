//! Conventions between the compositor and the clipboard keeper (`trellis-clip`).
//!
//! The keeper is the one program that may read every copy, so that what was copied stays when
//! its program closes and can be found in a list. It reads through the standard
//! `ext-data-control-v1` protocol. There is no socket in the file system for it: Trellis starts
//! the keeper itself and hands it one end of a private channel (a `SOCK_SEQPACKET` socket pair)
//! as its standard input. Each message on that channel is a [`KeeperMessage`]. Two of them may
//! carry one descriptor (`SCM_RIGHTS`): [`KeeperMessage::State`] a connected Wayland socket on
//! which the keeper is offered clipboard control, [`ListOrder::Open`] the socket to the window
//! that shows the list ([`crate::clipboard_list`]). The end of the channel means that the
//! session is over.
//!
//! Nothing that was copied ever passes through this channel: the compositor says "one step
//! back" and never learns which entry that is.

use crate::clipboard_config::DEFAULT_CLIPBOARD_ENTRIES;

/// The version of the channel, the first byte of every message.
///
/// A keeper started before an upgrade lives on through a live reload, so both sides check it. A keeper that does not
/// understand ends, and the one started in its place is the new program.
///
/// 1: pause and forget. 2: the list.
pub const KEEPER_CHANNEL_VERSION: u8 = 2;

/// The length of a message.
pub const KEEPER_MESSAGE_BYTES: usize = 5;

const STATE: u8 = 0;
const LIST: u8 = 1;

const PAUSED: u8 = 1;
const FORGET: u8 = 1 << 1;
const LOCKED: u8 = 1 << 2;
const CLEARED: u8 = 1 << 3;

/// How the keeper is to behave from now on, and what it is to drop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)] // Independent flags of one message.
pub struct KeeperOrder {
    /// Read no copy from now on, until an order without it. Set while the session is locked,
    /// during Privacy Blackout and while `[clipboard] enabled` is `false`.
    pub paused: bool,
    /// The session is locked: do not offer anything either, but wait for the end of the lock.
    pub locked: bool,
    /// Drop everything that is kept, now.
    pub forget: bool,
    /// A program is about to clear the clipboard on purpose: drop the current copy when the
    /// clipboard goes empty, instead of offering it. The entries before it stay.
    pub cleared: bool,
    /// The most entries to keep, at least one.
    pub entries: u16,
}

impl Default for KeeperOrder {
    fn default() -> Self {
        Self {
            paused: false,
            locked: false,
            forget: false,
            cleared: false,
            entries: DEFAULT_CLIPBOARD_ENTRIES,
        }
    }
}

/// What the user does with the list, as far as the compositor sees it: the shortcut and
/// letting go of its modifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListOrder {
    /// The list was opened; the message carries the socket to its window. A list that was open
    /// before is over.
    Open,
    /// One step to the entry copied before.
    Older,
    /// One step to the entry copied after.
    Newer,
    /// The entry reached becomes the clipboard, and the list is over.
    Take,
    /// The list is over and nothing changes.
    Close,
}

/// One message from the compositor to the keeper.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeeperMessage {
    /// How to behave from now on.
    State(KeeperOrder),
    /// Something about the list.
    List(ListOrder),
}

impl KeeperMessage {
    /// The bytes of this message.
    #[must_use]
    pub fn to_bytes(self) -> [u8; KEEPER_MESSAGE_BYTES] {
        match self {
            Self::State(order) => {
                let flags = [
                    (order.paused, PAUSED),
                    (order.forget, FORGET),
                    (order.locked, LOCKED),
                    (order.cleared, CLEARED),
                ];
                let flags = flags
                    .into_iter()
                    .filter(|(set, _)| *set)
                    .fold(0, |all, (_, flag)| all | flag);
                let [low, high] = order.entries.max(1).to_le_bytes();
                [KEEPER_CHANNEL_VERSION, STATE, flags, low, high]
            }
            Self::List(order) => {
                let code = match order {
                    ListOrder::Open => 0,
                    ListOrder::Older => 1,
                    ListOrder::Newer => 2,
                    ListOrder::Take => 3,
                    ListOrder::Close => 4,
                };
                [KEEPER_CHANNEL_VERSION, LIST, code, 0, 0]
            }
        }
    }

    /// Reads a message. `None` for another length, another version or anything unknown: an
    /// order that is not understood must not be taken for "nothing special".
    #[must_use]
    pub const fn from_bytes(message: &[u8]) -> Option<Self> {
        let [KEEPER_CHANNEL_VERSION, kind, first, low, high] = *message else {
            return None;
        };
        let number = u16::from_le_bytes([low, high]);
        match kind {
            STATE if first & !(PAUSED | FORGET | LOCKED | CLEARED) == 0 && number > 0 => {
                Some(Self::State(KeeperOrder {
                    paused: first & PAUSED != 0,
                    locked: first & LOCKED != 0,
                    forget: first & FORGET != 0,
                    cleared: first & CLEARED != 0,
                    entries: number,
                }))
            }
            LIST if number == 0 => Some(Self::List(match first {
                0 => ListOrder::Open,
                1 => ListOrder::Older,
                2 => ListOrder::Newer,
                3 => ListOrder::Take,
                4 => ListOrder::Close,
                _ => return None,
            })),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_state_survives_the_channel() {
        for bits in 0_u8..16 {
            let order = KeeperOrder {
                paused: bits & 1 != 0,
                forget: bits & 2 != 0,
                locked: bits & 4 != 0,
                cleared: bits & 8 != 0,
                entries: 300,
            };
            let bytes = KeeperMessage::State(order).to_bytes();
            assert_eq!(bytes, [2, 0, bits, 44, 1]);
            assert_eq!(
                KeeperMessage::from_bytes(&bytes),
                Some(KeeperMessage::State(order))
            );
        }
        // A list for nothing is not a message; it holds at least one.
        let none = KeeperOrder {
            entries: 0,
            ..KeeperOrder::default()
        };
        assert_eq!(KeeperMessage::State(none).to_bytes(), [2, 0, 0, 1, 0]);
        assert_eq!(KeeperOrder::default().entries, 100);
    }

    #[test]
    fn every_list_order_survives_the_channel() {
        for (code, order) in [
            (0, ListOrder::Open),
            (1, ListOrder::Older),
            (2, ListOrder::Newer),
            (3, ListOrder::Take),
            (4, ListOrder::Close),
        ] {
            let bytes = KeeperMessage::List(order).to_bytes();
            assert_eq!(bytes, [2, 1, code, 0, 0]);
            assert_eq!(
                KeeperMessage::from_bytes(&bytes),
                Some(KeeperMessage::List(order))
            );
        }
    }

    #[test]
    fn a_message_that_is_not_understood_is_refused() {
        for bad in [
            &[][..],
            &[2],
            &[1, 0],
            &[2, 0, 0, 1],
            &[2, 0, 0, 1, 0, 0],
            &[1, 0, 0, 1, 0],
            &[3, 0, 0, 1, 0],
            &[2, 0, 16, 1, 0],
            &[2, 0, 0, 0, 0],
            &[2, 1, 5, 0, 0],
            &[2, 1, 0, 1, 0],
            &[2, 2, 0, 0, 0],
        ] {
            assert_eq!(KeeperMessage::from_bytes(bad), None, "{bad:?}");
        }
    }
}
