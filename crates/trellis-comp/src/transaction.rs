//! Layout transactions: tiled windows change geometry on screen together, in one frame.
//!
//! When a tiled window opens, closes, or the layout changes, [`crate::CompositorCore`]
//! recomputes every tile at once, but each client needs a moment to answer its `configure`
//! with a buffer at the new size. Drawing the new tiles straight away shows each window's old
//! buffer clipped to (or not filling) its new tile, an empty hole where a closed window was,
//! and a different half-finished layout in every frame until the slowest client catches up:
//! that reads as flicker, and it gets worse under CPU load.
//!
//! A [`LayoutTransactions`] keeps the layout that is on screen apart from the layout the core
//! wants. A relayout that changes tiled geometry starts a transaction: configures still go out
//! at once, but the affected windows keep being drawn at the geometry they had (with the
//! buffer they had, which the Wayland frontend saves), and a window that closes during it
//! leaves a snapshot of its last frame in its tile (a [`Ghost`]). The transaction commits,
//! showing every new geometry in the same frame, once every window it waits for has answered,
//! or after [`LAYOUT_TRANSACTION_TIMEOUT`] so a frozen client never freezes the layout.
//!
//! This module only decides; it holds no Wayland objects. The snapshot type `S` is whatever
//! the frontend uses for a closed window's pixels; the frontend draws [`Presented`] answers.
//!
//! # Research (Rule #5; see `ATTRIBUTION.md`)
//! Read in upstream source, 2026-12-23:
//! - **sway** (`sway/desktop/transaction.c`, MIT): every arrange collects dirty nodes into a
//!   transaction; `transaction_commit` sends configures, records each view's configure serial
//!   as an "instruction", and saves the views' current buffers (`view_save_buffer`) only if
//!   the transaction will wait. A view is ready when it commits the acked serial
//!   (`transaction_notify_view_ready_by_serial`); `Xwayland` views have no serials and are
//!   ready when they commit the requested geometry
//!   (`transaction_notify_view_ready_by_geometry`). A timer (`txn_timeout_ms`, default
//!   200 ms) applies the transaction anyway, and late acks after that are harmless. A
//!   destroyed view keeps its saved buffer until the transaction that removes it applies.
//!   Only one transaction is in flight; later arranges queue behind it.
//! - **niri** (`src/utils/transaction.rs`, GPL-3.0-or-later): resizes that must appear
//!   together share a `Transaction` with a 300 ms `TIME_LIMIT` deadline; instead of saving
//!   buffers, niri holds each client's commit back (a Smithay commit `Blocker`) until all of
//!   them are ready, "to avoid hanging when a client fails to respond to a configure
//!   promptly". Closing windows are drawn from a snapshot (`ClosingWindow`).
//!
//! Trellis follows sway's model (saved buffers, serial readiness, geometry readiness for
//! X11, a 200 ms timeout) because it needs no Smithay commit blockers and keeps clients
//! running at full speed. Two simplifications: a relayout while a transaction is pending
//! merges into it instead of queueing a second one, and the deadline is fixed when the
//! transaction starts, so a stream of relayouts can never hold the layout longer than the
//! timeout. Floating windows, popups, layer surfaces and the lock surface are never part of a
//! transaction; the frontend drops every transaction (and its snapshots) the moment the
//! session locks or Privacy Blackout starts.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use trellis_proto::Rect;

/// How long a layout transaction waits for clients before showing the new layout anyway.
///
/// sway uses 200 ms (`txn_timeout_ms`) and niri 300 ms (`TIME_LIMIT`). 200 ms is long
/// enough for a loaded terminal to redraw at its new size and short enough that a frozen
/// client only delays the layout by a noticeable but brief moment.
pub const LAYOUT_TRANSACTION_TIMEOUT: Duration = Duration::from_millis(200);

/// What a window must do before the transaction stops waiting for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadyWhen {
    /// A commit whose acknowledged `xdg_surface` configure serial is this one or newer.
    AckedSerial(u32),
    /// A commit of a buffer with exactly this size in logical pixels (X11 windows, which
    /// have no configure serials). The frontend only uses it for X11 windows that grow:
    /// `Xwayland` need not commit after a shrink, and a shrunk window's old buffer, clipped,
    /// already fills its tile.
    BufferSize {
        /// Expected logical width.
        width: u32,
        /// Expected logical height.
        height: u32,
    },
}

/// One window of the layout the core wants, as the frontend reports it on every relayout.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LayoutEntry {
    /// Core window id.
    pub id: u64,
    /// Geometry the core gives the window.
    pub rect: Rect,
    /// `true` for a tiled window visible on the active tags. Only these take part in
    /// transactions; floating windows are listed so a window that becomes tiled can stay
    /// where it was until the transaction commits.
    pub tiled: bool,
    /// What the window must do to be ready, if the relayout sent it a configure that changes
    /// its size. `None` if it needs no new buffer (unchanged size, or only moved).
    pub wait: Option<ReadyWhen>,
}

/// How the frontend should draw a window right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Presented {
    /// Not part of a pending transaction: draw it from the core, with its latest buffer.
    Live,
    /// Part of the pending transaction: draw it at this (previous) geometry, with the
    /// buffer it had when the transaction started.
    At(Rect),
    /// New to the tiled layout in the pending transaction: draw nothing until it commits.
    Hidden,
}

/// The last frame of a tiled window that closed while a transaction is pending.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ghost<S> {
    /// Core window id the window had.
    pub id: u64,
    /// Geometry it was drawn at.
    pub rect: Rect,
    /// Tags it was on, so a tag switch during the transaction does not show it elsewhere.
    pub tag_mask: u16,
    /// The frontend's saved pixels.
    pub snapshot: S,
}

/// A geometry as it is on screen (or, for [`Pending::targets`], as it will be).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Placed {
    rect: Rect,
    tiled: bool,
}

#[derive(Debug)]
struct Pending<S> {
    /// When the transaction commits even if clients have not answered.
    deadline: Instant,
    /// Windows drawn at their previous geometry (or hidden) until the commit.
    members: HashSet<u64>,
    /// Members the transaction still waits for, with what they must do.
    waiting: HashMap<u64, ReadyWhen>,
    /// The layout that the commit shows.
    targets: HashMap<u64, Placed>,
    /// Closed windows still drawn from a snapshot.
    ghosts: Vec<Ghost<S>>,
}

/// What [`LayoutTransactions::relayout`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RelayoutOutcome {
    /// The new layout is on screen now (nothing to wait for).
    Applied,
    /// A transaction is pending (started now or extended); draw [`Presented`] answers.
    Pending,
    /// The pending transaction has nothing left to wait for: the caller must commit it now
    /// ([`LayoutTransactions::commit_now`]) and drop the saved buffers.
    Ready,
}

/// Layout transaction state for one output. See the module docs.
#[derive(Debug)]
pub struct LayoutTransactions<S> {
    /// Geometry of each window as it is on screen (the last committed layout).
    shown: HashMap<u64, Placed>,
    pending: Option<Pending<S>>,
    timeout: Duration,
    /// Somebody new has not drawn yet; see [`Self::hold`].
    held: bool,
    /// Privacy Blackout state at the last [`Self::observe_blackout`].
    blackout_seen: bool,
}

impl<S> Default for LayoutTransactions<S> {
    fn default() -> Self {
        Self::new()
    }
}

/// `true` if serial `acked` is `wanted` or newer, with wrap-around (Smithay's
/// `Serial::is_no_older_than` rule: newer means less than half the `u32` range ahead).
#[must_use]
pub const fn serial_reached(acked: u32, wanted: u32) -> bool {
    acked.wrapping_sub(wanted) < (1_u32 << 31)
}

impl<S> LayoutTransactions<S> {
    /// No windows and no transaction, with the default [`LAYOUT_TRANSACTION_TIMEOUT`].
    #[must_use]
    pub fn new() -> Self {
        Self::with_timeout(LAYOUT_TRANSACTION_TIMEOUT)
    }

    /// Like [`Self::new`] with a different timeout (tests).
    #[must_use]
    pub fn with_timeout(timeout: Duration) -> Self {
        Self {
            shown: HashMap::new(),
            pending: None,
            timeout,
            held: false,
            blackout_seen: false,
        }
    }

    /// While `held`, a window that has not drawn is new to the layout, and the others have not been
    /// told of it: nothing becomes due, and what the others draw is seen. Their time to answer
    /// begins when that ends.
    pub fn hold(&mut self, now: Instant, held: bool) {
        if std::mem::replace(&mut self.held, held)
            && !held
            && let Some(pending) = &mut self.pending
        {
            pending.deadline = now.checked_add(self.timeout).unwrap_or(now);
        }
    }

    /// Records whether Privacy Blackout is active and returns `true` only when it just
    /// started, so the caller can drop a pending transaction's snapshots at once.
    pub const fn observe_blackout(&mut self, active: bool) -> bool {
        let started = active && !self.blackout_seen;
        self.blackout_seen = active;
        started
    }

    /// Changes the timeout for transactions started from now on (tests, slow machines).
    pub const fn set_timeout(&mut self, timeout: Duration) {
        self.timeout = timeout;
    }

    /// How long a transaction started now waits.
    #[must_use]
    pub const fn timeout(&self) -> Duration {
        self.timeout
    }

    /// `true` while a transaction is pending.
    #[must_use]
    pub const fn is_pending(&self) -> bool {
        self.pending.is_some()
    }

    /// `true` if the new buffers of `id` must be kept aside (the frontend saves the one it had
    /// when the transaction started).
    #[must_use]
    pub fn keeps_old_buffers(&self, id: u64) -> bool {
        self.pending
            .as_ref()
            .is_some_and(|p| p.members.contains(&id) && (!self.held || p.waiting.contains_key(&id)))
    }

    /// `true` if `id` is drawn where it was.
    #[must_use]
    pub fn is_member(&self, id: u64) -> bool {
        self.pending
            .as_ref()
            .is_some_and(|p| p.members.contains(&id))
    }

    /// Windows the pending transaction still waits for (empty when none is pending).
    #[must_use]
    pub fn waiting_ids(&self) -> Vec<u64> {
        let mut ids: Vec<u64> = self
            .pending
            .as_ref()
            .map(|p| p.waiting.keys().copied().collect())
            .unwrap_or_default();
        ids.sort_unstable();
        ids
    }

    /// The tiled geometry `id` is drawn at on screen, if it is a visible tiled window there.
    #[must_use]
    pub fn shown_tiled_rect(&self, id: u64) -> Option<Rect> {
        self.shown
            .get(&id)
            .filter(|placed| placed.tiled)
            .map(|placed| placed.rect)
    }

    /// How to draw window `id` now.
    #[must_use]
    pub fn presented(&self, id: u64) -> Presented {
        if !self.is_member(id) {
            return Presented::Live;
        }
        self.shown
            .get(&id)
            .map_or(Presented::Hidden, |placed| Presented::At(placed.rect))
    }

    /// Snapshots of closed windows to draw in the tiled layer (empty when none is pending).
    pub fn ghosts(&self) -> impl Iterator<Item = &Ghost<S>> {
        self.pending.iter().flat_map(|p| p.ghosts.iter())
    }

    /// Records the layout the core wants after a relayout, starting or extending a
    /// transaction if a tiled window's geometry changed and some window has to answer.
    ///
    /// A window is a member (drawn from its saved state) if it is tiled now and its geometry
    /// on screen differs or it was not a visible tiled window before. With no transaction
    /// pending and no member to wait for, the layout applies at once.
    pub fn relayout(&mut self, now: Instant, entries: &[LayoutEntry]) -> RelayoutOutcome {
        let targets: HashMap<u64, Placed> = entries
            .iter()
            .map(|e| {
                (
                    e.id,
                    Placed {
                        rect: e.rect,
                        tiled: e.tiled,
                    },
                )
            })
            .collect();
        let changed: Vec<&LayoutEntry> = entries
            .iter()
            .filter(|e| {
                e.tiled
                    && self
                        .shown
                        .get(&e.id)
                        .is_none_or(|placed| !placed.tiled || placed.rect != e.rect)
            })
            .collect();

        let Some(pending) = self.pending.as_mut() else {
            let waiting: HashMap<u64, ReadyWhen> = changed
                .iter()
                .filter_map(|e| e.wait.map(|w| (e.id, w)))
                .collect();
            if waiting.is_empty() {
                self.shown = targets;
                return RelayoutOutcome::Applied;
            }
            self.pending = Some(Pending {
                deadline: now.checked_add(self.timeout).unwrap_or(now),
                members: changed.iter().map(|e| e.id).collect(),
                waiting,
                targets,
                ghosts: Vec::new(),
            });
            return RelayoutOutcome::Pending;
        };

        pending.members.extend(changed.iter().map(|e| e.id));
        // A member that closed or stopped being tiled (now floating, or on a hidden tag) is
        // drawn live again and no longer waited for.
        let still_tiled = |id: &u64| targets.get(id).is_some_and(|placed| placed.tiled);
        pending.members.retain(|id| still_tiled(id));
        pending.waiting.retain(|id, _| still_tiled(id));
        for entry in entries {
            if let Some(wait) = entry.wait
                && pending.members.contains(&entry.id)
            {
                pending.waiting.insert(entry.id, wait);
            }
        }
        pending.targets = targets;
        if pending.waiting.is_empty() {
            return RelayoutOutcome::Ready;
        }
        RelayoutOutcome::Pending
    }

    /// Keeps a closed window's last frame on screen until the next commit.
    ///
    /// Only a window that is a visible tiled window on screen gets a ghost; otherwise the
    /// snapshot is handed back so the caller can free it. With no transaction pending, this
    /// starts one that the following [`Self::relayout`] fills in (or commits at once if no
    /// window has to answer), so call it just before unmapping the window from the core.
    ///
    /// # Errors
    /// Returns the snapshot when the window was not shown tiled.
    pub fn add_ghost(
        &mut self,
        now: Instant,
        id: u64,
        tag_mask: u16,
        snapshot: S,
    ) -> Result<(), S> {
        let Some(rect) = self.shown_tiled_rect(id) else {
            return Err(snapshot);
        };
        let timeout = self.timeout;
        let shown = &self.shown;
        let pending = self.pending.get_or_insert_with(|| Pending {
            deadline: now.checked_add(timeout).unwrap_or(now),
            members: HashSet::new(),
            waiting: HashMap::new(),
            targets: shown.clone(),
            ghosts: Vec::new(),
        });
        pending.ghosts.push(Ghost {
            id,
            rect,
            tag_mask,
            snapshot,
        });
        Ok(())
    }

    /// Reports a commit from window `id`: its acknowledged configure serial (Wayland) and
    /// the logical size of the buffer it now shows, if any.
    ///
    /// Returns `true` if the transaction no longer waits for anyone, so the caller should
    /// [`Self::commit_now`] before drawing the next frame.
    pub fn notify_commit(
        &mut self,
        id: u64,
        acked_serial: Option<u32>,
        buffer_size: Option<(u32, u32)>,
    ) -> bool {
        let Some(pending) = self.pending.as_mut() else {
            return false;
        };
        let Some(wait) = pending.waiting.get(&id).copied() else {
            return pending.waiting.is_empty();
        };
        let ready = match wait {
            ReadyWhen::AckedSerial(wanted) => {
                acked_serial.is_some_and(|acked| serial_reached(acked, wanted))
            }
            ReadyWhen::BufferSize { width, height } => buffer_size == Some((width, height)),
        };
        if ready {
            let _ = pending.waiting.remove(&id);
        }
        pending.waiting.is_empty()
    }

    /// `true` if a pending transaction should commit now: nobody left to wait for, or its
    /// deadline has passed.
    #[must_use]
    pub fn due(&self, now: Instant) -> bool {
        self.pending
            .as_ref()
            .is_some_and(|p| !self.held && (p.waiting.is_empty() || now >= p.deadline))
    }

    /// Shows the pending layout now and returns the closed windows' last frames for the
    /// caller to free or fade out. Does nothing (returns nothing) when no transaction is pending.
    ///
    /// Used for a normal commit, a timeout, and to fail closed (session lock, Privacy
    /// Blackout, output changes). In the last case the caller must free them at once.
    pub fn commit_now(&mut self) -> Vec<Ghost<S>> {
        let Some(pending) = self.pending.take() else {
            return Vec::new();
        };
        self.shown = pending.targets;
        pending.ghosts
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), String>;

    const fn rect(x: i32, y: i32, width: u32, height: u32) -> Rect {
        Rect {
            x,
            y,
            width,
            height,
        }
    }

    const fn tiled(id: u64, r: Rect, wait: Option<ReadyWhen>) -> LayoutEntry {
        LayoutEntry {
            id,
            rect: r,
            tiled: true,
            wait,
        }
    }

    const FULL: Rect = rect(0, 0, 1000, 500);
    const LEFT: Rect = rect(0, 0, 500, 500);
    const RIGHT: Rect = rect(500, 0, 500, 500);

    /// One window shown full-screen, no transaction.
    fn one_window() -> LayoutTransactions<&'static str> {
        let mut txn = LayoutTransactions::new();
        let _ = txn.relayout(Instant::now(), &[tiled(1, FULL, None)]);
        txn
    }

    #[test]
    fn first_layout_without_waits_applies_at_once() -> TestResult {
        let txn = one_window();
        if txn.is_pending() || txn.presented(1) != Presented::Live {
            return Err("nothing to wait for must apply at once".into());
        }
        if txn.shown_tiled_rect(1) != Some(FULL) {
            return Err(format!("shown {:?}", txn.shown_tiled_rect(1)));
        }
        Ok(())
    }

    #[test]
    fn opening_a_window_keeps_old_geometry_until_both_answer() -> TestResult {
        let mut txn = one_window();
        let now = Instant::now();
        let out = txn.relayout(
            now,
            &[
                tiled(1, LEFT, Some(ReadyWhen::AckedSerial(10))),
                tiled(2, RIGHT, Some(ReadyWhen::AckedSerial(11))),
            ],
        );
        if out != RelayoutOutcome::Pending {
            return Err(format!("outcome {out:?}"));
        }
        if txn.presented(1) != Presented::At(FULL) || txn.presented(2) != Presented::Hidden {
            return Err(format!("{:?} {:?}", txn.presented(1), txn.presented(2)));
        }
        if txn.waiting_ids() != vec![1, 2] {
            return Err(format!("waiting {:?}", txn.waiting_ids()));
        }
        // An older serial is not enough; the right one is.
        if txn.notify_commit(1, Some(9), Some((1000, 500))) || txn.waiting_ids() != vec![1, 2] {
            return Err("older serial accepted".into());
        }
        if txn.notify_commit(1, Some(10), None) || txn.waiting_ids() != vec![2] {
            return Err("serial 10 not accepted for window 1".into());
        }
        if txn.due(now) {
            return Err("due while window 2 has not answered".into());
        }
        if !txn.notify_commit(2, Some(12), None) || !txn.due(now) {
            return Err("newer serial must make window 2 ready and the transaction due".into());
        }
        let ghosts = txn.commit_now();
        if !ghosts.is_empty() || txn.is_pending() {
            return Err("commit left state behind".into());
        }
        if txn.presented(1) != Presented::Live || txn.shown_tiled_rect(2) != Some(RIGHT) {
            return Err("committed layout not shown".into());
        }
        Ok(())
    }

    #[test]
    fn timeout_commits_without_answers_exactly_at_the_deadline() -> TestResult {
        let mut txn = LayoutTransactions::<()>::with_timeout(Duration::from_millis(200));
        let start = Instant::now();
        let _ = txn.relayout(start, &[tiled(1, FULL, None)]);
        let _ = txn.relayout(start, &[tiled(1, LEFT, Some(ReadyWhen::AckedSerial(3)))]);
        let almost = start + Duration::from_millis(199);
        let deadline = start + Duration::from_millis(200);
        if txn.due(almost) {
            return Err("due before the deadline".into());
        }
        if !txn.due(deadline) {
            return Err("not due at the deadline".into());
        }
        let _ = txn.commit_now();
        if txn.shown_tiled_rect(1) != Some(LEFT) {
            return Err("timeout did not apply the new layout".into());
        }
        if txn.due(deadline + Duration::from_secs(1)) {
            return Err("due with no transaction pending".into());
        }
        Ok(())
    }

    #[test]
    fn later_relayouts_merge_and_never_extend_the_deadline() -> TestResult {
        let mut txn = LayoutTransactions::<()>::with_timeout(Duration::from_millis(200));
        let start = Instant::now();
        let _ = txn.relayout(start, &[tiled(1, FULL, None)]);
        let _ = txn.relayout(start, &[tiled(1, LEFT, Some(ReadyWhen::AckedSerial(5)))]);
        let later = start + Duration::from_millis(150);
        let out = txn.relayout(
            later,
            &[
                tiled(1, rect(0, 0, 300, 500), Some(ReadyWhen::AckedSerial(6))),
                tiled(2, rect(300, 0, 700, 500), Some(ReadyWhen::AckedSerial(7))),
            ],
        );
        if out != RelayoutOutcome::Pending || txn.presented(1) != Presented::At(FULL) {
            return Err(format!("{out:?} {:?}", txn.presented(1)));
        }
        // The first serial no longer satisfies window 1: it now waits for serial 6.
        let _ = txn.notify_commit(1, Some(5), None);
        if txn.waiting_ids() != vec![1, 2] {
            return Err(format!("waiting {:?}", txn.waiting_ids()));
        }
        if !txn.due(start + Duration::from_millis(200)) {
            return Err("a merged relayout extended the deadline".into());
        }
        Ok(())
    }

    #[test]
    fn closing_a_window_keeps_its_ghost_until_the_neighbour_answers() -> TestResult {
        let mut txn = LayoutTransactions::new();
        let now = Instant::now();
        let _ = txn.relayout(now, &[tiled(1, LEFT, None), tiled(2, RIGHT, None)]);
        txn.add_ghost(now, 2, 1, "right frame")
            .map_err(|_| "ghost of a shown tiled window refused")?;
        let out = txn.relayout(now, &[tiled(1, FULL, Some(ReadyWhen::AckedSerial(4)))]);
        if out != RelayoutOutcome::Pending {
            return Err(format!("outcome {out:?}"));
        }
        let ghosts: Vec<_> = txn.ghosts().map(|g| (g.id, g.rect, g.tag_mask)).collect();
        if ghosts != vec![(2, RIGHT, 1)] || txn.presented(1) != Presented::At(LEFT) {
            return Err(format!("{ghosts:?} {:?}", txn.presented(1)));
        }
        if !txn.notify_commit(1, Some(4), None) {
            return Err("neighbour's answer did not finish the transaction".into());
        }
        if txn
            .commit_now()
            .iter()
            .map(|g| g.snapshot)
            .ne(["right frame"])
            || txn.ghosts().next().is_some()
        {
            return Err("ghost not handed back on commit".into());
        }
        Ok(())
    }

    #[test]
    fn closing_the_last_window_hands_back_its_ghost_at_once() -> TestResult {
        let mut txn = one_window();
        let now = Instant::now();
        txn.add_ghost(now, 1, 1, "frame").map_err(|_| "refused")?;
        if txn.relayout(now, &[]) != RelayoutOutcome::Ready {
            return Err("nothing to wait for must be ready".into());
        }
        let handed_back = txn.commit_now().iter().map(|g| g.snapshot).eq(["frame"]);
        if !handed_back || txn.is_pending() {
            return Err("the last frame must come back on commit".into());
        }
        Ok(())
    }

    #[test]
    fn ghosts_only_for_windows_shown_tiled() -> TestResult {
        let mut txn = LayoutTransactions::new();
        let now = Instant::now();
        let _ = txn.relayout(
            now,
            &[LayoutEntry {
                id: 7,
                rect: LEFT,
                tiled: false,
                wait: None,
            }],
        );
        if txn.add_ghost(now, 7, 1, "floating") != Err("floating") {
            return Err("floating window got a ghost".into());
        }
        if txn.add_ghost(now, 99, 1, "unknown") != Err("unknown") || txn.is_pending() {
            return Err("unknown window got a ghost".into());
        }
        Ok(())
    }

    #[test]
    fn moves_without_waits_apply_at_once_and_floating_is_ignored() -> TestResult {
        let mut txn = LayoutTransactions::<()>::new();
        let now = Instant::now();
        let _ = txn.relayout(now, &[tiled(1, LEFT, None)]);
        // Moved, same size: no configure needed, nothing to wait for.
        if txn.relayout(now, &[tiled(1, RIGHT, None)]) != RelayoutOutcome::Applied {
            return Err("pure move must apply".into());
        }
        // A floating window's resize never starts a transaction, even with a wait.
        let floating = LayoutEntry {
            id: 2,
            rect: rect(10, 10, 200, 100),
            tiled: false,
            wait: Some(ReadyWhen::AckedSerial(1)),
        };
        if txn.relayout(now, &[tiled(1, RIGHT, None), floating]) != RelayoutOutcome::Applied {
            return Err("floating window started a transaction".into());
        }
        // An unchanged tiled window with a configure (focus change) never waits either.
        let refocus = tiled(1, RIGHT, Some(ReadyWhen::AckedSerial(2)));
        if txn.relayout(now, &[refocus]) != RelayoutOutcome::Applied {
            return Err("unchanged geometry started a transaction".into());
        }
        Ok(())
    }

    #[test]
    fn floating_window_becoming_tiled_stays_where_it_was() -> TestResult {
        let mut txn = LayoutTransactions::<()>::new();
        let now = Instant::now();
        let float_rect = rect(100, 100, 300, 200);
        let _ = txn.relayout(
            now,
            &[
                tiled(1, FULL, None),
                LayoutEntry {
                    id: 2,
                    rect: float_rect,
                    tiled: false,
                    wait: None,
                },
            ],
        );
        let _ = txn.relayout(
            now,
            &[
                tiled(1, LEFT, Some(ReadyWhen::AckedSerial(1))),
                tiled(2, RIGHT, Some(ReadyWhen::AckedSerial(2))),
            ],
        );
        if txn.presented(2) != Presented::At(float_rect) {
            return Err(format!("{:?}", txn.presented(2)));
        }
        Ok(())
    }

    #[test]
    fn x11_windows_are_ready_on_an_exact_buffer_size() -> TestResult {
        let mut txn = LayoutTransactions::<()>::new();
        let now = Instant::now();
        let _ = txn.relayout(now, &[tiled(1, FULL, None)]);
        let wait = ReadyWhen::BufferSize {
            width: 500,
            height: 500,
        };
        let _ = txn.relayout(now, &[tiled(1, LEFT, Some(wait))]);
        if txn.notify_commit(1, None, Some((1000, 500)))
            || txn.notify_commit(1, None, Some((500, 499)))
            || txn.notify_commit(1, None, None)
        {
            return Err("wrong size accepted".into());
        }
        if !txn.notify_commit(1, None, Some((500, 500))) {
            return Err("exact size not accepted".into());
        }
        Ok(())
    }

    #[test]
    fn windows_that_vanish_stop_being_waited_for() -> TestResult {
        let mut txn = LayoutTransactions::<()>::new();
        let now = Instant::now();
        let _ = txn.relayout(now, &[tiled(1, LEFT, None), tiled(2, RIGHT, None)]);
        let _ = txn.relayout(
            now,
            &[
                tiled(1, rect(0, 0, 400, 500), Some(ReadyWhen::AckedSerial(1))),
                tiled(2, rect(400, 0, 600, 500), Some(ReadyWhen::AckedSerial(2))),
            ],
        );
        let _ = txn.notify_commit(1, Some(1), None);
        // Window 2 closes before answering: nobody is left to wait for.
        let out = txn.relayout(now, &[tiled(1, FULL, None)]);
        if out != RelayoutOutcome::Ready || !txn.due(now) {
            return Err(format!("{out:?}"));
        }
        let _ = txn.commit_now();
        if txn.is_pending() || txn.shown_tiled_rect(1) != Some(FULL) {
            return Err(format!("{:?}", txn.shown_tiled_rect(1)));
        }
        Ok(())
    }

    #[test]
    fn notifications_without_a_transaction_or_from_others_are_harmless() -> TestResult {
        let mut txn = one_window();
        if txn.notify_commit(1, Some(1), None) {
            return Err("no transaction must never report due".into());
        }
        let _ = txn.relayout(
            Instant::now(),
            &[tiled(1, LEFT, Some(ReadyWhen::AckedSerial(3)))],
        );
        if txn.notify_commit(42, Some(3), None) || txn.waiting_ids() != vec![1] {
            return Err("an unrelated window's commit changed the transaction".into());
        }
        Ok(())
    }

    #[test]
    fn blackout_is_reported_once_when_it_starts() -> TestResult {
        let mut txn = LayoutTransactions::<()>::new();
        let seen = [
            txn.observe_blackout(false),
            txn.observe_blackout(true),
            txn.observe_blackout(true),
            txn.observe_blackout(false),
            txn.observe_blackout(true),
        ];
        if seen != [false, true, false, false, true] {
            return Err(format!("{seen:?}"));
        }
        Ok(())
    }

    #[test]
    fn a_member_that_floats_is_drawn_live_and_not_waited_for() -> TestResult {
        let mut txn = LayoutTransactions::<()>::new();
        let now = Instant::now();
        let _ = txn.relayout(now, &[tiled(1, LEFT, None), tiled(2, RIGHT, None)]);
        let _ = txn.relayout(
            now,
            &[
                tiled(1, rect(0, 0, 400, 500), Some(ReadyWhen::AckedSerial(1))),
                tiled(2, rect(400, 0, 600, 500), Some(ReadyWhen::AckedSerial(2))),
            ],
        );
        let float = LayoutEntry {
            id: 2,
            rect: rect(50, 50, 300, 200),
            tiled: false,
            wait: None,
        };
        let out = txn.relayout(
            now,
            &[tiled(1, FULL, Some(ReadyWhen::AckedSerial(3))), float],
        );
        if out != RelayoutOutcome::Pending || txn.presented(2) != Presented::Live {
            return Err(format!("{out:?} {:?}", txn.presented(2)));
        }
        if txn.waiting_ids() != vec![1] {
            return Err(format!("waiting {:?}", txn.waiting_ids()));
        }
        Ok(())
    }

    #[test]
    fn set_timeout_applies_to_the_next_transaction() -> TestResult {
        let mut txn = LayoutTransactions::<()>::new();
        txn.set_timeout(Duration::from_millis(50));
        let start = Instant::now();
        let _ = txn.relayout(start, &[tiled(1, FULL, None)]);
        let _ = txn.relayout(start, &[tiled(1, LEFT, Some(ReadyWhen::AckedSerial(1)))]);
        if !txn.is_pending() {
            return Err("a resize with a wait must leave a transaction pending".into());
        }
        if txn.due(start + Duration::from_millis(49)) || !txn.due(start + Duration::from_millis(50))
        {
            return Err("the shorter timeout was not used".into());
        }
        Ok(())
    }

    #[test]
    fn serial_comparison_wraps() -> TestResult {
        let checks = [
            (5, 5, true),
            (6, 5, true),
            (4, 5, false),
            (0, u32::MAX, true),
            (u32::MAX, 0, false),
            (1_u32 << 31, 0, false),
            ((1_u32 << 31) - 1, 0, true),
        ];
        for (acked, wanted, expect) in checks {
            if serial_reached(acked, wanted) != expect {
                return Err(format!("serial_reached({acked}, {wanted}) != {expect}"));
            }
        }
        Ok(())
    }
}
