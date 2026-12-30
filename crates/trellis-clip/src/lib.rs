//! The clipboard keeper of Trellis Desktop: what was copied stays when its program closes.
//!
//! On Wayland a copy is a promise: the program that copied hands the data over only when
//! another one pastes. When it closes, the promise is gone and the clipboard is empty. The
//! keeper is a small process that reads each copy while its program lives and offers it
//! again afterwards. The rules for the list of earlier copies, the base of the clipboard
//! history, are here too ([`history`]); the keys and the surface that show the list and let
//! the user walk through it and clear it are not built yet, and until they are the keeper
//! holds one entry, the newest: nothing is kept that the user cannot see and remove.
//!
//! # What this crate owns
//! - [`entry`]: the rules for one copy, as plain data without Wayland: which of the offered
//!   types are kept, the size limit, the password hint, "cut" becoming "copy".
//! - [`history`]: the list of entries: the same copy twice is one entry, walking through the
//!   list reorders nothing, clearing overwrites, limits on entries and bytes.
//! - [`transfer`]: pipes that never block, with a size limit.
//! - [`keeper`]: the Wayland client (`ext-data-control-v1`) and its loop.
//! - [`run`] and [`harden_process`]: what the program `trellis-clip` does.
//!
//! # What it does not own
//! - **Who may be the keeper.** The compositor decides that. Trellis serves the protocol on a
//!   socket of its own, to one client at a time (`trellis-comp`, `clipboard_keeper`).
//! - **Pasting.** The keeper makes an entry the current copy; the user pastes. It never
//!   presses a key.
//! - **The primary selection** (select and middle click): not kept, it changes all the time.
//!
//! # Promises about what was copied
//! - In memory only: nothing on disk, nothing in a log (log lines and `Debug` output hold
//!   kinds and sizes, never content), nothing for the AI. No other program can ask the keeper
//!   for anything; it has no socket of its own and no D-Bus name.
//! - A copy marked with the password hint (`x-kde-passwordManagerHint` = `secret`) is never
//!   read beyond the hint. This cannot be switched off. A password copied from a program
//!   that sets no hint cannot be told from other text.
//! - Content is overwritten with zeros when it is dropped; the process writes no core dump
//!   and cannot be read with a debugger by another program of the user
//!   ([`harden_process`]); its systemd unit keeps its memory out of swap.
//! - A keeper that crashed starts empty. A compositor that restarts finds the keeper still
//!   there, with what it kept ([`run`] connects again).
//!
//! # Using it without the rest of Trellis
//! `trellis-clip --socket "$XDG_RUNTIME_DIR/$WAYLAND_DISPLAY"` keeps copies on any compositor
//! that offers `ext-data-control-v1` on its normal socket (`KWin`, sway, niri, Hyprland).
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

pub mod entry;
pub mod history;
pub mod keeper;
pub mod transfer;

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use keeper::Session;

/// How many entries [`run`] keeps: one, the newest, until the list can be seen and cleared by
/// the user. Nothing is held that the user cannot find and remove. The list for a hundred
/// ([`history::DEFAULT_ENTRIES`]) is ready for the day the keys and the surface exist.
const ENTRIES_FOR_NOW: usize = 1;

/// How long [`run`] waits before it tries the socket again.
const RETRY_EVERY: Duration = Duration::from_millis(500);

/// How long one turn of the loop may sleep; `stop` is looked at that often.
const TURN: Duration = Duration::from_millis(250);

/// Keeps the clipboard of the compositor at `socket` until `stop` is set.
///
/// When the connection ends (the compositor restarts, or is not there yet), what is kept
/// stays in memory and the socket is tried again every half second. A compositor that
/// answers but does not offer clipboard control (another keeper is connected) is tried again
/// as well; what was kept is dropped then, as it may be out of date by the time this keeper
/// gets in.
pub fn run(socket: &Path, stop: &AtomicBool) {
    let mut kept = history::History::new(ENTRIES_FOR_NOW, history::DEFAULT_BYTES);
    let mut told = false;
    while !stop.load(Ordering::SeqCst) {
        match Session::connect(socket, std::mem::take(&mut kept)) {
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

/// Makes this process harder to read from outside: no core dumps, and no debugger or
/// `/proc/<pid>/mem` for other programs of the same user.
///
/// Call it once, first thing. Both settings are for this process only and best effort: the
/// result says which did not take, for a log line. Swap is not handled here; the systemd unit
/// of `trellis-clip` sets `MemorySwapMax=0`.
#[must_use]
pub fn harden_process() -> Vec<&'static str> {
    use rustix::process::{DumpableBehavior, Resource, Rlimit, set_dumpable_behavior, setrlimit};
    let mut failed = Vec::new();
    let no_core = Rlimit {
        current: Some(0),
        maximum: Some(0),
    };
    if setrlimit(Resource::Core, no_core).is_err() {
        failed.push("core dump limit");
    }
    if set_dumpable_behavior(DumpableBehavior::NotDumpable).is_err() {
        failed.push("not dumpable");
    }
    failed
}
