//! The clipboard keeper of Trellis Desktop: what was copied stays when its program closes.
//!
//! On Wayland a copy is a promise: the program that copied hands the data over only when
//! another one pastes. When it closes, the promise is gone and the clipboard is empty. The
//! keeper is a small process that reads each copy while its program lives and offers it
//! again afterwards. It also holds the list of earlier copies, which the user walks through
//! with `Super+V`; the window that shows it is `trellis-shell --clipboard`.
//!
//! # What this crate owns
//! - [`entry`]: the rules for one copy, as plain data without Wayland: which of the offered
//!   types are kept, the size limit, the password hint, "cut" becoming "copy".
//! - [`history`]: the list of entries: the same copy twice is one entry, walking through the
//!   list reorders nothing, clearing overwrites, limits on entries and bytes.
//! - [`label`] and [`picture`]: what the list shows of an entry, one line or a small picture.
//! - [`offers`]: what the keeper offered as the clipboard, and whether it was accepted.
//! - [`open_list`]: the socket to the window with the list, and what the user does there.
//! - [`transfer`]: pipes that never block, with a size limit.
//! - [`keeper`]: the Wayland client (`ext-data-control-v1`) and its loop.
//! - [`channel`]: the private channel to the compositor that started the keeper.
//! - [`shield`]: what the process does to itself so that the content stays in it.
//! - [`run_handed_over`] and [`run`]: what the program `trellis-clip` does.
//!
//! # What it does not own
//! - **Who may be the keeper.** Trellis starts the keeper itself and hands it its connection
//!   over a private channel, so no other program can take its place (`trellis-comp`,
//!   `clipboard_process` and `clipboard_keeper`).
//! - **Pasting.** The keeper makes an entry the current copy; the user pastes. It never
//!   presses a key.
//! - **The primary selection** (select and middle click): not kept, it changes all the time.
//!
//! # Promises about what was copied
//! - In memory only: nothing on disk, nothing in a log (log lines and `Debug` output hold
//!   kinds and sizes, never content), nothing for the AI. No other program can ask the keeper
//!   for anything; it has no socket of its own and no D-Bus name. The window with the list gets
//!   its socket from the compositor, and one line of each entry.
//! - A copy marked with the password hint (`x-kde-passwordManagerHint` = `secret`) is never
//!   read beyond the hint. This cannot be switched off. A password copied from a program
//!   that sets no hint cannot be told from other text.
//! - The current copy is dropped when the clipboard is cleared on purpose, all when the user
//!   clears the list, and, with `[clipboard] clear_on_lock`, when the session is locked.
//!   Nothing is read while it is locked or in Privacy Blackout. (Under Trellis, which says so on
//!   the channel.)
//! - Content is overwritten with zeros when it is dropped; the process writes no core dump
//!   and cannot be read with a debugger by another program of the user; under Trellis it can
//!   open no file and no socket. Content is locked in memory, out of swap, as far as the
//!   system's limit for that goes: a large picture may be beyond it ([`shield`]).
//! - A keeper that crashed starts empty. A compositor that reloads finds the keeper still
//!   there, with what it kept. When the session ends, the keeper ends.
//!
//! # Using it without the rest of Trellis
//! `trellis-clip` without arguments keeps copies on any compositor that offers
//! `ext-data-control-v1` on its normal socket (`KWin`, sway, niri, Hyprland).
//! As a library:
//!
//! ```no_run
//! use std::sync::atomic::AtomicBool;
//! let stop = AtomicBool::new(false);
//! trellis_clip::run(std::path::Path::new("/run/user/1000/wayland-1"), &stop);
//! ```
//!
//! # Research (Rule #0 and #5; see `ATTRIBUTION.md`), upstream source read 2026-12-30
//! - **Klipper** (plasma-workspace `139ed4b`, `klipper/systemclipboard.cpp`,
//!   `historymodel.cpp`; GPL, behaviour only). It reads every copy when it is made, so it
//!   still has it when the program closes, and puts the newest entry back when the clipboard
//!   goes empty, marked with `application/x-kde-onlyReplaceEmpty` so that it knows its own
//!   offer. A copy whose `x-kde-passwordManagerHint` is `secret` never enters the history.
//!   Trellis does all three; its mark is [`entry::OWN_MARK`]. Klipper keeps pictures only
//!   when switched on and reads on the program's main loop; here pictures are kept within
//!   the size limit and no read ever blocks.
//! - **wl-clipboard** (`5ec4f89`, GPL-3, behaviour only): `wl-copy` forks and serves pastes
//!   until another copy replaces it; `wl-paste --watch` follows the clipboard through data
//!   control. It showed that pipes are the whole transport and that a sender must expect
//!   readers that go away.
//! - **cliphist** (`9dc71f4`, GPL-3, behaviour only): a history fed by `wl-paste --watch`,
//!   stored in a database on disk, one type per entry, with a limit on entry size. Trellis
//!   keeps nothing on disk and several types per entry, so that a kept link stays a link.
//! - **Smithay** 0.7 (MIT): its `ext_data_control` server side is what the keeper talks to.
//! - **ext-data-control-v1** (wayland-protocols, MIT): the standard successor of
//!   `wlr-data-control`; nothing of Trellis's own was needed (Rule #10).
//!
//! No code was copied from any of them.

pub mod channel;
pub mod entry;
pub mod history;
pub mod keeper;
pub mod label;
pub mod offers;
pub mod open_list;
pub mod picture;
pub mod shield;
pub mod transfer;

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use channel::{Channel, ChannelError, News};
use keeper::{KeeperError, Session};
use trellis_proto::clipboard::KeeperOrder;

/// How many entries [`run`] keeps: one, the newest. The list is opened by Trellis's compositor;
/// on another one the user could not find and remove what is held.
const ENTRIES_WITHOUT_LIST: usize = 1;

/// How long the keeper waits after a connection ended or failed, before the next one.
const RETRY_EVERY: Duration = Duration::from_millis(500);

/// As [`RETRY_EVERY`], for a keeper that is handed its connections: the next one waits for it.
const NEXT_AFTER: Duration = Duration::from_millis(100);

/// How long one turn of the loop may sleep; `stop` is looked at that often.
const TURN: Duration = Duration::from_millis(250);

/// Keeps the clipboard of the compositor at `socket` until `stop` is set.
///
/// When the connection ends (the compositor restarts, or is not there yet), what is kept
/// stays in memory and the socket is tried again every half second. A compositor that
/// answers but does not offer clipboard control is tried again as well.
pub fn run(socket: &Path, stop: &AtomicBool) {
    let mut kept = history::History::new(ENTRIES_WITHOUT_LIST, history::DEFAULT_BYTES);
    let mut told = false;
    while !stop.load(Ordering::SeqCst) {
        match Session::connect(socket, &mut kept) {
            Ok(mut session) => {
                tracing::info!("keeping the clipboard");
                told = false;
                let lost = loop {
                    if stop.load(Ordering::SeqCst) {
                        return;
                    }
                    if let Err(err) = session.turn(TURN) {
                        break err;
                    }
                };
                tracing::info!(reason = %lost, "connection ended; what is kept stays");
                kept = session.into_history();
            }
            Err(err) => {
                if !told {
                    tracing::info!(reason = %err, "waiting for the compositor");
                    told = true;
                }
            }
        }
        std::thread::sleep(RETRY_EVERY);
    }
}

/// Keeps the clipboard of the compositor at the other end of `channel`.
///
/// The Wayland connection comes over the channel, too. It runs until the other end is closed
/// or `stop` is set. This is how Trellis runs it: nothing is connected to, so no other
/// program can take the keeper's place.
///
/// When a connection ends, what is kept stays in memory and the next connection is waited
/// for: a compositor that reloads sends one.
///
/// # Errors
/// [`channel::ChannelError`] when the channel failed or speaks another version. The end of the
/// session is no error.
pub fn run_handed_over(channel: &Channel, stop: &AtomicBool) -> Result<(), ChannelError> {
    let mut kept = history::History::default();
    let mut order = KeeperOrder::default();
    let mut next = None;
    while !stop.load(Ordering::SeqCst) {
        let Some(connection) = next.take() else {
            channel.wait(TURN)?;
            match channel.take() {
                Ok(news) => {
                    order = news.order.unwrap_or(order);
                    if news.forget {
                        kept.forget();
                    }
                    next = news.connection;
                }
                Err(ChannelError::Ended) => return Ok(()),
                Err(err) => return Err(err),
            }
            continue;
        };
        match Session::on(connection, &mut kept) {
            Ok(mut session) => {
                session.obey(&News {
                    order: Some(order),
                    paused_meanwhile: order.paused,
                    ..News::default()
                });
                tracing::info!("keeping the clipboard");
                let ended = loop {
                    if stop.load(Ordering::SeqCst) {
                        return Ok(());
                    }
                    match session.turn_with(TURN, Some(channel)) {
                        Ok(None) => {}
                        Ok(newer) => {
                            next = newer;
                            break None;
                        }
                        Err(KeeperError::Channel(ChannelError::Ended)) => return Ok(()),
                        Err(KeeperError::Channel(err)) => return Err(err),
                        Err(err) => break Some(err),
                    }
                };
                order = session.order();
                if let Some(reason) = ended {
                    tracing::info!(%reason, "connection ended; what is kept stays");
                }
                kept = session.into_history();
            }
            Err(err) => tracing::warn!(reason = %err, "the connection cannot be used"),
        }
        std::thread::sleep(NEXT_AFTER);
    }
    Ok(())
}
