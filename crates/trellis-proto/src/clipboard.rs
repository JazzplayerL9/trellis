//! Conventions between the compositor and the clipboard keeper (`trellis-clip`).
//!
//! The keeper is the one program that may read every copy, so that what was copied stays when
//! its program closes. It reads through the standard `ext-data-control-v1` protocol. There is
//! no socket in the file system for it: Trellis starts the keeper itself and hands it one end
//! of a private channel (a `SOCK_SEQPACKET` socket pair) as its standard input. Each message
//! on that channel is a [`KeeperOrder`], and may carry one descriptor (`SCM_RIGHTS`): a
//! connected Wayland socket on which the keeper is offered clipboard control. The end of the
//! channel means that the session is over.
//!
//! Only the form of an order lives here; nothing that was copied ever passes through this
//! crate or this channel.

/// The version of the channel, the first byte of every message. A keeper started before an
/// upgrade lives on through a live reload, so both sides check it.
pub const KEEPER_CHANNEL_VERSION: u8 = 1;

/// The length of a message.
pub const KEEPER_ORDER_BYTES: usize = 2;

const PAUSED: u8 = 1;
const FORGET: u8 = 1 << 1;

/// What the compositor tells the keeper.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct KeeperOrder {
    /// Read no copy from now on, until an order without it. Set while the session is locked
    /// and during Privacy Blackout.
    pub paused: bool,
    /// Drop what is kept, now: the session was locked, or the clipboard was cleared on purpose.
    pub forget: bool,
}

impl KeeperOrder {
    /// The message for this order.
    #[must_use]
    pub const fn to_bytes(self) -> [u8; KEEPER_ORDER_BYTES] {
        let mut flags = 0;
        if self.paused {
            flags |= PAUSED;
        }
        if self.forget {
            flags |= FORGET;
        }
        [KEEPER_CHANNEL_VERSION, flags]
    }

    /// Reads a message. `None` for another length, another version or an unknown flag: an
    /// order that is not understood must not be taken for "nothing special".
    #[must_use]
    pub fn from_bytes(message: &[u8]) -> Option<Self> {
        let [KEEPER_CHANNEL_VERSION, flags] = *message else {
            return None;
        };
        (flags & !(PAUSED | FORGET) == 0).then_some(Self {
            paused: flags & PAUSED != 0,
            forget: flags & FORGET != 0,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_order_survives_the_channel() {
        for (paused, forget, bytes) in [
            (false, false, [1, 0]),
            (true, false, [1, 1]),
            (false, true, [1, 2]),
            (true, true, [1, 3]),
        ] {
            let order = KeeperOrder { paused, forget };
            assert_eq!(order.to_bytes(), bytes);
            assert_eq!(KeeperOrder::from_bytes(&bytes), Some(order));
        }
    }

    #[test]
    fn an_order_that_is_not_understood_is_refused() {
        for bad in [
            &[][..],
            &[1],
            &[1, 0, 0],
            &[0, 0],
            &[2, 0],
            &[1, 4],
            &[1, 255],
        ] {
            assert_eq!(KeeperOrder::from_bytes(bad), None, "{bad:?}");
        }
    }
}
