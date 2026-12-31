//! The notification center: which notifications are open and for how long.
//!
//! Pure state with time passed in, shared by the D-Bus thread (which adds and closes
//! notifications and emits signals) and the Wayland thread (which draws them and reports
//! clicks); see the [crate docs](crate).
//!
//! ## Rules
//! - A notification is *open* until it expires, is dismissed, or its app closes it. Then it
//!   moves to the history (unless `transient`), unread unless the user dismissed it.
//! - **Timers** run while popups may be seen. They stand still while the session is locked and
//!   while the pointer rests on a card. Critical notifications have no timer.
//! - **Away**: the timer of a card starts once somebody is there to see it. One that comes while
//!   the user touches nothing ([`AWAY_AFTER`]) waits for the next key or movement and has its
//!   whole time then. The rule is GNOME Shell's (`js/ui/messageTray.js`; the behaviour, not the
//!   code).
//! - **Locked**: nothing is shown. Everything is held and appears after the unlock with at
//!   least [`MIN_AFTER_UNLOCK`] to read it; transient ones keep expiring meanwhile.
//! - **Do not disturb**: only critical notifications pop up. The rest go to the history almost
//!   at once (their app is told they expired).
//! - Everything is bounded: [`MAX_PER_SENDER`] open per bus client, [`MAX_OPEN`] in all,
//!   [`MAX_HISTORY`] remembered. What has to go comes from the client with the most open.
//! - **Ownership**: a notification belongs to the bus client that sent it. No other client can
//!   replace or close it until its owner has left the bus ([`Center::disown`]); a script that
//!   runs `notify-send --replace-id` again and again is a new client every time.

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration;

use trellis_draw::icon::IconImage;

/// How long a notification stays when its app does not say, until [`Center::configure`].
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(6);

/// How many cards are shown at once, until [`Center::configure`].
pub const DEFAULT_VISIBLE: usize = 5;

/// Most notifications open at once.
pub const MAX_OPEN: usize = 50;

/// Most notifications one bus client has open at once: fewer than fit on the screen by default,
/// so a single app can neither fill the stack nor push out the others.
pub const MAX_PER_SENDER: usize = 3;

/// Most closed notifications remembered.
pub const MAX_HISTORY: usize = 50;

/// Least time a held popup stays up once the session is unlocked.
pub const MIN_AFTER_UNLOCK: Duration = Duration::from_secs(3);

/// How long without any input until a new card counts as not seen. As in GNOME Shell.
pub const AWAY_AFTER: Duration = Duration::from_secs(1);

/// How long the history stays open without the pointer on it.
pub const HISTORY_OPEN: Duration = Duration::from_secs(15);

/// How long a silenced notification counts as open. Not zero, so its app has received the
/// notification's id before it hears that it expired.
const SILENT_LIFE: Duration = Duration::from_millis(100);

/// Presses on a card are ignored for this long after a new one appears, so a popup sliding in
/// under the pointer is not clicked by accident.
pub const CLICK_GUARD: Duration = Duration::from_millis(250);

/// How urgent the sender says a notification is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Urgency {
    /// Can wait.
    Low,
    /// The default.
    #[default]
    Normal,
    /// Stays until dismissed and ignores do-not-disturb.
    Critical,
}

impl Urgency {
    /// From the `urgency` hint; anything unknown is normal.
    #[must_use]
    pub const fn from_hint(value: Option<i64>) -> Self {
        match value {
            Some(0) => Self::Low,
            Some(2) => Self::Critical,
            _ => Self::Normal,
        }
    }
}

/// A button the sender offers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Action {
    /// The key sent back in `ActionInvoked`.
    pub key: String,
    /// The button's text.
    pub label: String,
}

/// The key of the action a plain click runs (never drawn as a button).
pub const DEFAULT_ACTION: &str = "default";

/// A notification's (already cleaned and bounded) content.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Content {
    /// Name of the sending app.
    pub app_name: String,
    /// One-line title.
    pub summary: String,
    /// Plain body text; may hold line breaks.
    pub body: String,
    /// Picture or app icon.
    pub icon: Option<Arc<IconImage>>,
    /// Urgency.
    pub urgency: Urgency,
    /// Offered actions, including [`DEFAULT_ACTION`].
    pub actions: Vec<Action>,
    /// Never enters the history.
    pub transient: bool,
    /// Stays open after one of its actions ran.
    pub resident: bool,
}

/// When the sender wants the notification to expire.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Expiry {
    /// Whatever the desktop is configured for.
    Default,
    /// Not on its own.
    Never,
    /// After this long.
    After(Duration),
}

impl Expiry {
    /// From `Notify`'s `expire_timeout` in milliseconds (`-1` default, `0` never).
    #[must_use]
    pub fn from_millis(ms: i32) -> Self {
        match u64::try_from(ms) {
            Ok(0) => Self::Never,
            Ok(ms) => Self::After(Duration::from_millis(ms)),
            Err(_) => Self::Default,
        }
    }
}

/// Why a notification closed: the `reason` codes of `NotificationClosed`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseReason {
    /// Its time ran out.
    Expired = 1,
    /// The user dismissed it (or ran one of its actions).
    Dismissed = 2,
    /// `CloseNotification` was called.
    Closed = 3,
    /// Pushed out by newer ones.
    Undefined = 4,
}

/// A signal the D-Bus thread has to emit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// `ActionInvoked`.
    Action {
        /// Notification id.
        id: u32,
        /// Action key.
        key: String,
    },
    /// `NotificationClosed`.
    Closed {
        /// Notification id.
        id: u32,
        /// Reason code.
        reason: CloseReason,
    },
}

/// A card to draw.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Card {
    /// Notification id.
    pub id: u32,
    /// What it says.
    pub content: Arc<Content>,
    /// From the history: its app no longer waits for it, so it has no working actions.
    pub past: bool,
}

/// What the popup stack shows.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct View {
    /// Cards, newest first, at most the configured number.
    pub cards: Vec<Card>,
    /// How many more there are.
    pub more: usize,
}

/// The bar's notification indicator.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Badge {
    /// Notifications in the history the user has not seen.
    pub unread: usize,
    /// Do-not-disturb is on.
    pub dnd: bool,
}

struct Open {
    id: u32,
    content: Arc<Content>,
    /// Time left; `None` stays until closed.
    left: Option<Duration>,
    /// Never shown (do-not-disturb).
    silent: bool,
    /// It came while the user was away, who has not come back since.
    unseen: bool,
    /// The bus client it belongs to; `None` once that has left the bus.
    sender: Option<Arc<str>>,
    /// When its content was swapped for something else; [`CLICK_GUARD`] runs from here too.
    guarded_from: Option<Duration>,
}

struct Past {
    id: u32,
    content: Arc<Content>,
    seen: bool,
    /// As for the open notification.
    sender: Option<Arc<str>>,
}

/// See the module docs.
#[expect(
    clippy::struct_excessive_bools,
    reason = "each is a fact of its own, told from outside"
)]
pub struct Center {
    default_timeout: Duration,
    max_visible: usize,
    /// Oldest first.
    open: Vec<Open>,
    /// Oldest first.
    history: VecDeque<Past>,
    last_id: u32,
    dnd: bool,
    locked: bool,
    hovered: bool,
    away: bool,
    /// Time left until the open history closes; `None`: not open.
    history_left: Option<Duration>,
    /// When the newest popup appeared.
    popped_at: Option<Duration>,
    now: Duration,
    events: VecDeque<Event>,
    generation: u64,
}

impl Default for Center {
    fn default() -> Self {
        Self::new()
    }
}

impl Center {
    /// An empty center with the default settings.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            default_timeout: DEFAULT_TIMEOUT,
            max_visible: DEFAULT_VISIBLE,
            open: Vec::new(),
            history: VecDeque::new(),
            last_id: 0,
            dnd: false,
            locked: false,
            hovered: false,
            away: false,
            history_left: None,
            popped_at: None,
            now: Duration::ZERO,
            events: VecDeque::new(),
            generation: 0,
        }
    }

    /// Bumps whenever [`Self::view`] or [`Self::badge`] may have changed.
    #[must_use]
    pub const fn generation(&self) -> u64 {
        self.generation
    }

    const fn changed(&mut self) {
        self.generation = self.generation.wrapping_add(1);
    }

    /// Applies the configured default timeout (for later notifications) and stack size.
    pub fn configure(&mut self, default_timeout: Duration, max_visible: usize) {
        self.default_timeout = default_timeout;
        let max_visible = max_visible.max(1);
        if self.max_visible != max_visible {
            self.max_visible = max_visible;
            self.changed();
        }
    }

    /// Adds a notification from bus client `sender`, or replaces its notification `replaces`
    /// (`0`: none) in place, and returns the id.
    ///
    /// An id that belongs to another sender is not touched: the caller gets a new one. An id
    /// nobody has is used as given, so a script can keep one popup under a number of its own.
    pub fn notify(
        &mut self,
        now: Duration,
        sender: &str,
        content: Content,
        expiry: Expiry,
        replaces: u32,
    ) -> u32 {
        self.tick(now);
        let id = if replaces == 0 || self.foreign_owner(replaces, sender).is_some() {
            self.fresh_id()
        } else {
            replaces
        };
        let critical = content.urgency == Urgency::Critical;
        let silent = self.dnd && !critical;
        let left = match expiry {
            _ if silent => Some(SILENT_LIFE),
            _ if critical => None,
            Expiry::Never => None,
            Expiry::Default => Some(self.default_timeout),
            Expiry::After(d) => Some(d),
        };
        let mut entry = Open {
            id,
            sender: Some(sender.into()),
            content: Arc::new(content),
            left,
            silent,
            unseen: self.away,
            guarded_from: None,
        };
        self.history.retain(|p| p.id != id);
        if let Some(existing) = self.open.iter_mut().find(|o| o.id == id) {
            // The same app with the same buttons is an update (a progress popup's Cancel must
            // stay clickable); anything else is a new thing under the pointer.
            let update = existing.sender == entry.sender
                && existing.content.actions == entry.content.actions;
            entry.guarded_from = if update {
                existing.guarded_from
            } else {
                Some(now)
            };
            *existing = entry;
        } else {
            self.make_room(sender);
            self.open.push(entry);
            if !silent {
                self.popped_at = Some(now);
            }
        }
        self.changed();
        id
    }

    /// The other bus client that notification `id` belongs to, if it is not `sender`'s.
    #[must_use]
    pub fn foreign_owner(&self, id: u32, sender: &str) -> Option<Arc<str>> {
        let open = self.open.iter().find(|o| o.id == id).map(|o| &o.sender);
        let past = self.history.iter().find(|p| p.id == id).map(|p| &p.sender);
        open.or(past)
            .and_then(Option::as_ref)
            .filter(|owner| &***owner != sender)
            .cloned()
    }

    /// Lets anyone replace or close the notifications of `sender`, which has left the bus.
    pub fn disown(&mut self, sender: &str) {
        let open = self.open.iter_mut().map(|o| &mut o.sender);
        let past = self.history.iter_mut().map(|p| &mut p.sender);
        for owner in open.chain(past) {
            if owner.as_deref() == Some(sender) {
                *owner = None;
            }
        }
    }

    /// Closes what has to go before `sender` may open one more: its own oldest at
    /// [`MAX_PER_SENDER`], and at [`MAX_OPEN`] the oldest of whoever has the most open.
    /// Critical ones go last.
    fn make_room(&mut self, sender: &str) {
        let count = |who: Option<&str>| {
            let theirs = self.open.iter().filter(|o| o.sender.as_deref() == who);
            theirs.count()
        };
        let own_full = count(Some(sender)) >= MAX_PER_SENDER;
        let victim = if own_full || self.open.len() >= MAX_OPEN {
            self.open
                .iter()
                .filter(|o| !own_full || o.sender.as_deref() == Some(sender))
                .min_by_key(|o| {
                    let critical = o.content.urgency == Urgency::Critical;
                    (std::cmp::Reverse(count(o.sender.as_deref())), critical)
                })
                .map(|o| o.id)
        } else {
            None
        };
        if let Some(id) = victim {
            let _ = self.close(id, CloseReason::Undefined);
        }
    }

    /// The next id nobody uses (never 0).
    fn fresh_id(&mut self) -> u32 {
        loop {
            self.last_id = self.last_id.checked_add(1).unwrap_or(1);
            let id = self.last_id;
            // At most MAX_OPEN + MAX_HISTORY ids are taken, so this ends.
            if !self.open.iter().any(|o| o.id == id) && !self.history.iter().any(|p| p.id == id) {
                return id;
            }
        }
    }

    /// Closes open notification `id`; `false` if there is none.
    pub fn close(&mut self, id: u32, reason: CloseReason) -> bool {
        let Some(at) = self.open.iter().position(|o| o.id == id) else {
            return false;
        };
        let gone = self.open.remove(at);
        if !gone.content.transient {
            if self.history.len() >= MAX_HISTORY {
                let _ = self.history.pop_front();
            }
            self.history.push_back(Past {
                id,
                sender: gone.sender,
                content: gone.content,
                seen: reason == CloseReason::Dismissed,
            });
        }
        self.events.push_back(Event::Closed { id, reason });
        self.changed();
        true
    }

    /// Whether open notification `o`'s timer runs right now.
    fn runs(&self, o: &Open) -> bool {
        if o.silent {
            true
        } else if self.locked {
            o.content.transient
        } else {
            !self.hovered && !o.unseen
        }
    }

    /// Advances to `now`, expiring what is due.
    pub fn tick(&mut self, now: Duration) {
        let passed = now.saturating_sub(self.now);
        self.now = self.now.max(now);
        if passed.is_zero() {
            return;
        }
        let running: Vec<bool> = self.open.iter().map(|o| self.runs(o)).collect();
        let mut expired = Vec::new();
        for (o, runs) in self.open.iter_mut().zip(running) {
            if let Some(left) = o.left.as_mut().filter(|_| runs) {
                *left = left.saturating_sub(passed);
                if left.is_zero() {
                    expired.push(o.id);
                }
            }
        }
        for id in expired {
            let _ = self.close(id, CloseReason::Expired);
        }
        if let Some(left) = self.history_left.as_mut().filter(|_| !self.hovered) {
            *left = left.saturating_sub(passed);
            if left.is_zero() {
                self.history_left = None;
                self.changed();
            }
        }
    }

    /// Time until something expires, if any timer runs.
    #[must_use]
    pub fn next_deadline(&self) -> Option<Duration> {
        self.open
            .iter()
            .filter(|o| self.runs(o))
            .filter_map(|o| o.left)
            .chain(self.history_left.filter(|_| !self.hovered))
            .min()
    }

    /// Takes the signals to emit, oldest first.
    pub fn take_events(&mut self) -> Vec<Event> {
        self.events.drain(..).collect()
    }

    /// The session was locked or unlocked.
    pub fn set_locked(&mut self, now: Duration, locked: bool) {
        self.tick(now);
        if self.locked == locked {
            return;
        }
        self.locked = locked;
        self.hovered = false;
        self.history_left = None;
        if !locked {
            for left in self.open.iter_mut().filter_map(|o| o.left.as_mut()) {
                *left = (*left).max(MIN_AFTER_UNLOCK);
            }
            self.popped_at = Some(now);
        }
        self.changed();
    }

    /// The user has touched nothing for [`AWAY_AFTER`], or did something again.
    pub fn set_away(&mut self, now: Duration, away: bool) {
        self.tick(now);
        self.away = away;
        if !away {
            for o in &mut self.open {
                o.unseen = false;
            }
        }
    }

    /// The pointer moved onto a card, or off all of them.
    pub fn set_hovered(&mut self, now: Duration, hovered: bool) {
        self.tick(now);
        self.hovered = hovered && !self.locked;
    }

    /// Turns do-not-disturb on or off. Popups already up, except critical ones, go to the
    /// history when it is turned on.
    pub fn toggle_dnd(&mut self, now: Duration) {
        self.set_dnd(now, !self.dnd);
    }

    /// Turns do-not-disturb on or off, as [`Self::toggle_dnd`].
    pub fn set_dnd(&mut self, now: Duration, on: bool) {
        self.tick(now);
        if self.dnd == on {
            return;
        }
        self.dnd = on;
        if self.dnd {
            for o in &mut self.open {
                if o.content.urgency != Urgency::Critical {
                    o.silent = true;
                    o.left = Some(SILENT_LIFE);
                }
            }
        }
        self.changed();
    }

    /// Shows the history under the open popups and marks it read, or hides it again.
    pub fn toggle_history(&mut self, now: Duration) {
        self.tick(now);
        if self.locked {
            return;
        }
        self.history_left = if self.history_left.is_some() || self.history.is_empty() {
            None
        } else {
            for p in &mut self.history {
                p.seen = true;
            }
            Some(HISTORY_OPEN)
        };
        self.changed();
    }

    /// Whether a press on card `id` counts: not while locked, nor right after the stack moved
    /// or the card's content was swapped.
    fn accepts_click(&self, id: u32) -> bool {
        let settled = |since: Option<Duration>| {
            since.is_none_or(|at| self.now.saturating_sub(at) >= CLICK_GUARD)
        };
        let swapped = self.open.iter().find(|o| o.id == id);
        !self.locked && settled(self.popped_at) && settled(swapped.and_then(|o| o.guarded_from))
    }

    /// The user cleared everything: closes all open notifications, critical ones included,
    /// marks the history read and hides it. Does nothing while locked.
    pub fn dismiss_all(&mut self, now: Duration) {
        self.tick(now);
        if self.locked {
            return;
        }
        let ids: Vec<u32> = self.open.iter().map(|o| o.id).collect();
        for id in ids {
            let _ = self.close(id, CloseReason::Dismissed);
        }
        for p in &mut self.history {
            p.seen = true;
        }
        self.history_left = None;
        self.changed();
    }

    /// The user dismissed card `id`: an open notification closes, a past one is forgotten.
    pub fn dismiss(&mut self, now: Duration, id: u32) {
        self.tick(now);
        if self.accepts_click(id) && !self.close(id, CloseReason::Dismissed) {
            self.history.retain(|p| p.id != id);
            if self.history.is_empty() {
                self.history_left = None;
            }
            self.changed();
        }
    }

    /// The user ran action `key` of notification `id`. Ignored unless it offered that action.
    pub fn invoke(&mut self, now: Duration, id: u32, key: &str) {
        self.tick(now);
        if !self.accepts_click(id) {
            return;
        }
        let Some(resident) = self
            .open
            .iter()
            .find(|o| o.id == id && o.content.actions.iter().any(|a| a.key == key))
            .map(|o| o.content.resident)
        else {
            return;
        };
        self.events.push_back(Event::Action {
            id,
            key: key.to_owned(),
        });
        if !resident {
            let _ = self.close(id, CloseReason::Dismissed);
        }
    }

    /// The user clicked card `id` itself: its default action if it has one, else dismiss.
    pub fn click(&mut self, now: Duration, id: u32) {
        let has_default = self
            .open
            .iter()
            .any(|o| o.id == id && o.content.actions.iter().any(|a| a.key == DEFAULT_ACTION));
        if has_default {
            self.invoke(now, id, DEFAULT_ACTION);
        } else {
            self.dismiss(now, id);
        }
    }

    /// What to draw. Empty while locked.
    #[must_use]
    pub fn view(&self) -> View {
        if self.locked {
            return View::default();
        }
        let open = self.open.iter().rev().filter(|o| !o.silent).map(|o| Card {
            id: o.id,
            content: Arc::clone(&o.content),
            past: false,
        });
        let past = self
            .history
            .iter()
            .rev()
            .filter(|_| self.history_left.is_some())
            .map(|p| Card {
                id: p.id,
                content: Arc::clone(&p.content),
                past: true,
            });
        let mut cards: Vec<Card> = open.chain(past).collect();
        let more = cards.len().saturating_sub(self.max_visible);
        cards.truncate(self.max_visible);
        View { cards, more }
    }

    /// The bar indicator. While locked it counts what is being held.
    #[must_use]
    pub fn badge(&self) -> Badge {
        let held = if self.locked { self.open.len() } else { 0 };
        Badge {
            unread: self
                .history
                .iter()
                .filter(|p| !p.seen)
                .count()
                .saturating_add(held),
            dnd: self.dnd,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const APP: &str = ":1.app";

    const fn secs(s: u64) -> Duration {
        Duration::from_secs(s)
    }

    const fn ms(m: u64) -> Duration {
        Duration::from_millis(m)
    }

    fn content(summary: &str) -> Content {
        Content {
            summary: summary.to_owned(),
            ..Content::default()
        }
    }

    fn with_actions(keys: &[&str]) -> Content {
        Content {
            actions: keys
                .iter()
                .map(|k| Action {
                    key: (*k).to_owned(),
                    label: k.to_uppercase(),
                })
                .collect(),
            ..content("actions")
        }
    }

    fn critical() -> Content {
        Content {
            urgency: Urgency::Critical,
            ..content("critical")
        }
    }

    fn add(c: &mut Center, now: Duration, content: Content) -> u32 {
        // A client of its own, so the per-sender limit stays out of the way.
        let sender = format!(":1.{}", c.last_id);
        c.notify(now, &sender, content, Expiry::Default, 0)
    }

    fn shown(c: &Center) -> Vec<u32> {
        c.view().cards.iter().map(|card| card.id).collect()
    }

    const fn closed(id: u32, reason: CloseReason) -> Event {
        Event::Closed { id, reason }
    }

    #[test]
    fn default_explicit_never_and_critical_timeouts() {
        let mut c = Center::new();
        c.configure(secs(6), 5);
        let default = add(&mut c, secs(0), content("default"));
        let short = c.notify(secs(0), APP, content("short"), Expiry::from_millis(1500), 0);
        let never = c.notify(secs(0), APP, content("never"), Expiry::from_millis(0), 0);
        let crit = c.notify(secs(0), APP, critical(), Expiry::from_millis(1000), 0);
        assert_eq!((default, short, never, crit), (1, 2, 3, 4));
        assert_eq!(c.next_deadline(), Some(ms(1500)));
        c.tick(ms(1499));
        assert_eq!(c.take_events(), vec![]);
        c.tick(ms(1500));
        assert_eq!(c.take_events(), vec![closed(short, CloseReason::Expired)]);
        c.tick(ms(5999));
        assert_eq!(shown(&c), vec![crit, never, default], "newest first");
        c.tick(ms(6000));
        assert_eq!(c.take_events(), vec![closed(default, CloseReason::Expired)]);
        c.tick(secs(100_000));
        assert_eq!(shown(&c), vec![crit, never]);
        assert_eq!(c.next_deadline(), None);
        // A clock that goes backwards changes nothing.
        c.tick(secs(1));
        assert_eq!(shown(&c), vec![crit, never]);
        assert_eq!(Expiry::from_millis(-7), Expiry::Default);
    }

    #[test]
    fn replacing_keeps_id_and_place_and_restarts_the_timer() {
        let mut c = Center::new();
        let a = c.notify(secs(0), APP, content("a"), Expiry::Default, 0);
        let b = add(&mut c, secs(0), content("b"));
        assert_eq!(c.notify(secs(4), APP, content("a2"), Expiry::Default, a), a);
        assert_eq!(shown(&c), vec![b, a]);
        assert_eq!(c.take_events(), vec![], "a replacement is not a close");
        c.tick(secs(6));
        assert_eq!(shown(&c), vec![a], "b expired, a started over at 4 s");
        assert_eq!(
            c.view().cards.first().map(|k| k.content.summary.clone()),
            Some("a2".to_owned())
        );
        c.tick(secs(10));
        assert_eq!(c.badge().unread, 2);
        // Replacing one that is gone shows it again under the same id, once.
        assert_eq!(
            c.notify(secs(11), APP, content("a3"), Expiry::Default, a),
            a
        );
        assert_eq!(shown(&c), vec![a]);
        assert_eq!(c.badge().unread, 1);
        // Ids given out never collide with ones clients chose, and wrap past 0.
        assert_eq!(c.notify(secs(11), APP, content("x"), Expiry::Default, 3), 3);
        assert_eq!(add(&mut c, secs(11), content("y")), 4);
        c.last_id = u32::MAX;
        assert_eq!(add(&mut c, secs(11), content("z")), 5, "0 to 4 are taken");
    }

    #[test]
    fn hovering_pauses_every_timer() {
        let mut c = Center::new();
        let id = add(&mut c, secs(0), content("a"));
        c.set_hovered(secs(5), true);
        assert_eq!(c.next_deadline(), None);
        c.tick(secs(500));
        assert_eq!(shown(&c), vec![id]);
        c.set_hovered(secs(500), false);
        c.tick(ms(500_999));
        assert_eq!(shown(&c), vec![id]);
        c.tick(secs(501));
        assert_eq!(shown(&c), Vec::<u32>::new());
    }

    #[test]
    fn clicks_run_actions_and_close_with_the_right_reason() {
        let mut c = Center::new();
        let act = add(&mut c, secs(0), with_actions(&["default", "reply"]));
        let plain = add(&mut c, secs(0), with_actions(&["reply"]));
        let resident = add(
            &mut c,
            secs(0),
            Content {
                resident: true,
                ..with_actions(&["next"])
            },
        );
        // Too soon after they appeared: a click meant for something else.
        c.click(ms(249), act);
        c.dismiss(ms(249), plain);
        c.invoke(ms(249), resident, "next");
        assert_eq!(c.take_events(), vec![]);

        c.invoke(ms(250), act, "not-offered");
        assert_eq!(c.take_events(), vec![]);
        c.click(ms(250), act);
        let action = |id, key: &str| Event::Action {
            id,
            key: key.to_owned(),
        };
        assert_eq!(
            c.take_events(),
            vec![action(act, "default"), closed(act, CloseReason::Dismissed)]
        );
        c.click(ms(250), plain);
        assert_eq!(c.take_events(), vec![closed(plain, CloseReason::Dismissed)]);
        c.invoke(ms(250), resident, "next");
        assert_eq!(c.take_events(), vec![action(resident, "next")]);
        assert_eq!(shown(&c), vec![resident], "resident stays");
        assert!(c.close(resident, CloseReason::Closed));
        assert!(!c.close(resident, CloseReason::Closed), "already gone");
        assert_eq!(c.take_events(), vec![closed(resident, CloseReason::Closed)]);
        assert_eq!(c.badge().unread, 1, "only the one the user did not dismiss");
    }

    #[test]
    fn a_card_nobody_was_there_to_see_waits_for_the_user() {
        let mut c = Center::new();
        let seen = add(&mut c, secs(0), content("seen"));
        c.set_away(secs(1), true);
        let missed = add(&mut c, secs(2), content("missed"));
        assert_eq!(c.next_deadline(), Some(secs(4)), "only the first one's");
        c.tick(secs(9000));
        assert_eq!(c.take_events(), vec![closed(seen, CloseReason::Expired)]);
        assert_eq!(shown(&c), vec![missed]);
        assert_eq!(c.next_deadline(), None);
        c.set_away(secs(9000), false);
        // Seen once is seen, also if nothing is touched while it is read.
        c.set_away(secs(9001), true);
        c.tick(ms(9_005_999));
        assert_eq!(shown(&c), vec![missed]);
        c.tick(secs(9006));
        assert_eq!(c.take_events(), vec![closed(missed, CloseReason::Expired)]);
    }

    #[test]
    fn an_update_nobody_saw_waits_and_a_silent_one_does_not() {
        let mut c = Center::new();
        let id = c.notify(secs(0), APP, content("one"), Expiry::Default, 0);
        c.set_away(secs(1), true);
        let again = c.notify(secs(2), APP, content("two"), Expiry::Default, id);
        assert_eq!(again, id);
        c.tick(secs(100));
        assert_eq!(shown(&c), vec![id]);
        c.toggle_dnd(secs(100));
        c.tick(secs(101));
        assert_eq!(shown(&c), Vec::<u32>::new());
    }

    #[test]
    fn a_locked_session_shows_nothing_and_holds_everything() {
        let mut c = Center::new();
        let before = add(&mut c, secs(0), content("before"));
        c.set_locked(secs(5), true);
        let during = add(&mut c, secs(6), content("during"));
        let transient = c.notify(
            secs(6),
            APP,
            Content {
                transient: true,
                ..content("volume")
            },
            Expiry::Default,
            0,
        );
        let crit = add(&mut c, secs(6), critical());
        assert_eq!(c.view(), View::default());
        assert_eq!(c.badge().unread, 4);
        c.toggle_history(secs(7));
        c.click(secs(7), during);
        c.invoke(secs(7), during, "default");
        c.dismiss(secs(7), before);
        assert_eq!(c.view(), View::default());
        assert_eq!(c.take_events(), vec![], "no clicks while locked");
        c.tick(secs(9000));
        assert_eq!(
            c.take_events(),
            vec![closed(transient, CloseReason::Expired)]
        );
        c.set_locked(secs(9000), false);
        assert_eq!(shown(&c), vec![crit, during, before]);
        assert_eq!(c.badge().unread, 0);
        // `before` had 1 s left: it gets the minimum. `during` had its full time.
        c.tick(ms(9_002_999));
        assert_eq!(shown(&c), vec![crit, during, before]);
        c.tick(secs(9003));
        assert_eq!(shown(&c), vec![crit, during]);
        c.tick(secs(9006));
        assert_eq!(shown(&c), vec![crit]);
    }

    #[test]
    fn do_not_disturb_files_everything_but_critical() {
        let mut c = Center::new();
        let up = add(&mut c, secs(0), content("up"));
        c.toggle_dnd(secs(1));
        assert!(c.badge().dnd);
        assert_eq!(shown(&c), Vec::<u32>::new());
        let quiet = c.notify(secs(1), APP, content("quiet"), Expiry::Never, 0);
        let crit = add(&mut c, secs(1), critical());
        assert_eq!(shown(&c), vec![crit]);
        // Hovering the critical card does not keep silent ones open.
        c.set_hovered(secs(1), true);
        assert_eq!(c.take_events(), vec![], "not before the app has its id");
        c.tick(ms(1100));
        assert_eq!(
            c.take_events(),
            vec![
                closed(up, CloseReason::Expired),
                closed(quiet, CloseReason::Expired)
            ]
        );
        assert_eq!(
            c.badge(),
            Badge {
                unread: 2,
                dnd: true
            }
        );
        c.toggle_dnd(secs(2));
        let loud = add(&mut c, secs(2), content("loud"));
        assert_eq!(shown(&c), vec![loud, crit]);
    }

    #[test]
    fn history_opens_marks_read_and_closes_itself() {
        let mut c = Center::new();
        c.toggle_history(secs(0));
        assert_eq!(c.next_deadline(), None, "nothing to open");
        let old = add(&mut c, secs(0), with_actions(&["default"]));
        let transient = Content {
            transient: true,
            ..content("transient")
        };
        let _ = add(&mut c, secs(0), transient);
        c.tick(secs(6));
        let _ = c.take_events();
        assert_eq!(c.badge().unread, 1, "transient ones are not kept");
        let new = add(&mut c, secs(6), content("new"));
        c.toggle_history(secs(7));
        assert_eq!(c.badge().unread, 0);
        let view = c.view();
        assert_eq!(
            view.cards
                .iter()
                .map(|k| (k.id, k.past))
                .collect::<Vec<_>>(),
            vec![(new, false), (old, true)]
        );
        // A past notification's action goes nowhere; clicking forgets it.
        c.invoke(secs(7), old, "default");
        assert_eq!(c.take_events(), vec![]);
        c.click(secs(7), old);
        assert_eq!(c.take_events(), vec![]);
        assert_eq!(shown(&c), vec![new]);

        c.tick(secs(12));
        c.toggle_history(secs(12));
        assert_eq!(shown(&c), vec![new]);
        c.set_hovered(secs(13), true);
        c.tick(secs(100));
        assert_eq!(shown(&c), vec![new], "open while the pointer is on it");
        c.set_hovered(secs(100), false);
        c.tick(ms(113_999));
        assert_eq!(shown(&c), vec![new]);
        c.tick(secs(114));
        assert_eq!(shown(&c), Vec::<u32>::new());
        c.toggle_history(secs(114));
        c.toggle_history(secs(114));
        assert_eq!(shown(&c), Vec::<u32>::new(), "a second toggle hides it");
    }

    #[test]
    fn counts_are_bounded_and_critical_ones_go_last() {
        let mut c = Center::new();
        let crit = add(&mut c, secs(0), critical());
        for _ in 1..MAX_OPEN {
            let _ = add(&mut c, secs(0), content("flood"));
        }
        assert_eq!(c.take_events(), vec![]);
        let _ = add(&mut c, secs(0), content("one too many"));
        assert_eq!(c.take_events(), vec![closed(2, CloseReason::Undefined)]);
        assert!(c.open.iter().any(|o| o.id == crit));
        assert_eq!(c.open.len(), MAX_OPEN);
        let view = c.view();
        assert_eq!((view.cards.len(), view.more), (5, MAX_OPEN - 5));
        for _ in 0..3 * MAX_OPEN {
            let _ = add(&mut c, secs(0), critical());
        }
        assert_eq!(c.open.len(), MAX_OPEN);
        assert_eq!(c.history.len(), MAX_HISTORY);
        c.configure(secs(1), 0);
        assert_eq!(c.view().cards.len(), 1);
    }

    #[test]
    fn one_app_cannot_push_out_the_others() {
        let mut c = Center::new();
        let from = |c: &mut Center, who: &str, what: Content| {
            c.notify(secs(0), who, what, Expiry::Never, 0)
        };
        let other = from(&mut c, "other", content("other"));
        let crit = from(&mut c, APP, critical());
        let mut last = 0;
        for _ in 0..2 * MAX_OPEN {
            last = from(&mut c, APP, content("flood"));
        }
        let mine: Vec<u32> = shown(&c);
        assert_eq!(mine, vec![last, last - 1, crit, other]);
        for _ in 0..MAX_PER_SENDER {
            last = from(&mut c, APP, critical());
        }
        assert_eq!(shown(&c), vec![last, last - 1, last - 2, other]);
        // With everything full, the one with the most open pays, critical or not.
        let mut c = Center::new();
        let other = from(&mut c, "other", content("other"));
        let hog = from(&mut c, APP, critical());
        let _ = from(&mut c, APP, critical());
        for n in 3..MAX_OPEN {
            let _ = from(&mut c, &n.to_string(), content("one each"));
        }
        assert_eq!(c.open.len(), MAX_OPEN);
        let _ = c.take_events();
        let _ = from(&mut c, "late", content("late"));
        assert_eq!(c.take_events(), vec![closed(hog, CloseReason::Undefined)]);
        assert!(c.open.iter().any(|o| o.id == other));
    }

    #[test]
    fn only_the_owner_can_replace_until_it_leaves_the_bus() {
        let mut c = Center::new();
        let replace = |c: &mut Center, who: &str, id: u32| {
            c.notify(secs(1), who, content(who), Expiry::Default, id)
        };
        let a = c.notify(secs(0), APP, content("a"), Expiry::Default, 0);
        assert_eq!(c.foreign_owner(a, APP), None);
        assert_eq!(c.foreign_owner(a, "thief").as_deref(), Some(APP));
        let b = replace(&mut c, "thief", a);
        assert_ne!(b, a);
        assert_eq!(shown(&c), vec![b, a]);
        // A closed one is protected too: its app may still act on the id.
        c.tick(secs(60));
        assert_eq!(shown(&c), Vec::<u32>::new());
        assert_ne!(replace(&mut c, "thief", a), a);
        c.disown("somebody else");
        assert_ne!(replace(&mut c, "thief", a), a);
        c.disown(APP);
        assert_eq!(replace(&mut c, "heir", a), a);
        assert_eq!(c.foreign_owner(a, APP).as_deref(), Some("heir"));
    }

    #[test]
    fn swapped_content_is_guarded_but_updates_stay_clickable() {
        let mut c = Center::new();
        let swap = |c: &mut Center, at: Duration, keys: &[&str], id: u32| {
            c.notify(at, APP, with_actions(keys), Expiry::Default, id)
        };
        let id = swap(&mut c, secs(0), &["cancel"], 0);
        assert_eq!(swap(&mut c, secs(1), &["delete"], id), id);
        c.invoke(ms(1249), id, "delete");
        c.dismiss(ms(1249), id);
        // Another update meanwhile does not shorten the guard.
        assert_eq!(swap(&mut c, ms(1249), &["delete"], id), id);
        c.invoke(ms(1249), id, "delete");
        assert_eq!(c.take_events(), vec![]);
        assert_eq!(swap(&mut c, ms(1250), &["delete"], id), id);
        c.invoke(ms(1250), id, "delete");
        assert_eq!(c.take_events().len(), 2, "action and close");
    }

    #[test]
    fn dismissing_all_clears_the_screen_and_the_count() {
        let mut c = Center::new();
        let old = add(&mut c, secs(0), content("old"));
        c.tick(secs(6));
        let crit = add(&mut c, secs(6), critical());
        let new = add(&mut c, secs(6), content("new"));
        let _ = c.take_events();
        c.set_locked(secs(6), true);
        c.dismiss_all(secs(6));
        assert_eq!(c.take_events(), vec![], "not from behind the lock");
        c.set_locked(secs(6), false);
        c.toggle_history(secs(6));
        assert_eq!(shown(&c), vec![new, crit, old]);
        c.dismiss_all(secs(6));
        let gone = |id| closed(id, CloseReason::Dismissed);
        assert_eq!(c.take_events(), vec![gone(crit), gone(new)]);
        assert_eq!((shown(&c), c.badge().unread), (vec![], 0));
        assert_eq!(c.history.len(), 3, "still in the history");
    }
}
