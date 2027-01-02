//! The widgets themselves, without any Wayland: loading them, running their scripts when due,
//! and carrying out clicks.
//!
//! [`Desk`] is what the resident process drives and what the tests drive directly, with their
//! own clock.
//!
//! # When a script runs
//! Only when its result may differ: at its own interval if it reads the clock or the machine
//! ([`WidgetOutput::refresh`]), shortly after the desktop state changed if it reads `state`,
//! and after a click. Intervals end on whole multiples of wall-clock time, so ten widgets that
//! show seconds cost one wake-up a second, not ten.
//!
//! A widget that is off the screen, hidden or making way for a window runs only while the drawer
//! shows its picture ([`Desk::watch`]).
//!
//! A timer needs no script to finish: its handler leaves the time and the text with `alert_at`,
//! and [`Desk::due_alerts`] hands them out when it is time, wherever the widget is.
//!
//! A script that keeps hitting a limit is paused after [`MAX_LIMIT_HITS`] runs: it costs
//! nothing until someone changes it or clicks it. Any other failure is tried again, ever more
//! slowly.

mod acts;

pub use acts::Move;

use std::collections::BTreeSet;
use std::hash::{BuildHasher as _, RandomState};
use std::time::{Duration, Instant};

use chrono::{DateTime, Local, Utc};
use trellis_proto::{StateSnapshot, is_twelve_hour_clock};
use trellis_rhai_host::api::state::{
    groups_read, publish_desktop, publish_machine, state_map, without_programs,
};
use trellis_rhai_host::sandbox::toggled;
use trellis_rhai_host::storage::Alert;
use trellis_rhai_host::widgets::brief;
use trellis_rhai_host::{
    RhaiHost, RhaiHostError, Widget, WidgetInput, WidgetOutput, WidgetScript, WidgetStore,
};
use trellis_values::Values;
use trellis_watch::record::Record;

use super::alerts::Alerts;
use super::card::Contents;
use super::scene::Control;
use super::steady::SteadyClock;
use super::system::Sampler;

/// What a widget's script is called in the record, followed by the title.
const SCRIPT_OF: &str = "script of ";

fn script_name(item: &Item) -> String {
    format!("{SCRIPT_OF}{}", item.widget.title)
}

/// A piece of the widgets that takes longer holds up the others long enough to be seen.
pub const MAX_TURN: Duration = Duration::from_millis(50);

/// Runs that may hit the operation or time limit before the widget is paused.
pub const MAX_LIMIT_HITS: u8 = 3;

/// How long state changes are collected before widgets run again.
const STATE_DELAY: Duration = Duration::from_millis(100);

/// Shortest time between two machine samples.
const SAMPLE_GAP: Duration = Duration::from_millis(900);

/// Longest wait before a failing script is tried again.
const MAX_RETRY: Duration = Duration::from_secs(300);

/// A widget and what its script last gave.
pub struct Item {
    /// Its record.
    pub widget: Widget,
    script: Result<WidgetScript, String>,
    /// What to show; `None` until it has run.
    pub contents: Option<Contents>,
    /// The width it asked for.
    pub width: Option<u32>,
    /// The parts of the desktop's state its script may read.
    reads: Vec<&'static str>,
    due: Option<Instant>,
    /// It was due while nobody could see it.
    missed: bool,
    /// How long after a run its script wants the next one.
    every: Option<Duration>,
    /// When this script came.
    changed: Instant,
    failures: u8,
    limit_hits: u8,
}

impl Item {
    fn new(host: &RhaiHost, widget: Widget, now: Instant) -> Self {
        Self {
            script: host.compile(&widget.script).map_err(|e| e.to_string()),
            contents: None,
            width: None,
            reads: groups_read(&widget.script),
            due: Some(now),
            missed: false,
            every: None,
            changed: now,
            failures: 0,
            limit_hits: 0,
            widget,
        }
    }

    fn reads_system(&self) -> bool {
        self.script.as_ref().is_ok_and(WidgetScript::reads_system)
    }

    /// Whether it is told which programs run. Then nothing of it is for the AI: no picture, no
    /// stored value, and not whether it works.
    #[must_use]
    pub fn reads_programs(&self) -> bool {
        self.script.as_ref().is_ok_and(WidgetScript::reads_programs)
    }

    const fn paused(&self) -> bool {
        self.limit_hits >= MAX_LIMIT_HITS
    }
}

/// The widgets on the screen and in the user's tools.
pub struct Desk {
    store: WidgetStore,
    host: RhaiHost,
    sampler: Sampler,
    sampled: Option<Instant>,
    snapshot: StateSnapshot,
    /// What scripts may know, by name and with its age.
    values: Values,
    /// What the widgets take.
    record: Record,
    /// The widgets, oldest first.
    items: Vec<Item>,
    version: Option<i64>,
    /// What the user did last, newest at the end.
    steps: Vec<acts::Step>,
    /// The widgets the user has hidden for now, all with one key. They are still on the screen as
    /// far as their own record goes.
    away: BTreeSet<i64>,
    /// Whether floating widgets are making way for a window.
    aside: bool,
    /// Whether the desktop is being shown so that the widgets can be seen: then the hidden ones
    /// are seen too, and stay hidden as far as [`Self::away`] goes.
    peek: bool,
    /// The widgets on the screen that nobody can see now: it is dark, or a window hides them.
    unseen: BTreeSet<i64>,
    /// Widgets off the screen whose picture is on view, and until when to believe that.
    watched: Option<(Vec<i64>, Instant)>,
    /// For [`Self::fingerprint`].
    hasher: RandomState,
    /// How far the telling of alerts is.
    alerts: Alerts,
    /// For what is lost for good when its time is up.
    clock: SteadyClock,
}

impl Desk {
    /// The widgets in `store`. Nothing is loaded until [`Self::reload`].
    #[must_use]
    pub fn new(store: WidgetStore, sampler: Sampler) -> Self {
        let mut values = Values::default();
        publish_desktop(&mut values, &StateSnapshot::default(), Instant::now());
        Self {
            store,
            host: RhaiHost::default(),
            sampler,
            sampled: None,
            snapshot: StateSnapshot::default(),
            values,
            record: Record::new(None),
            items: Vec::new(),
            version: None,
            steps: Vec::new(),
            away: BTreeSet::new(),
            aside: false,
            peek: false,
            unseen: BTreeSet::new(),
            watched: None,
            hasher: RandomState::new(),
            alerts: Alerts::default(),
            clock: SteadyClock::start(),
        }
    }

    /// The widgets, oldest first.
    #[must_use]
    pub fn items(&self) -> &[Item] {
        &self.items
    }

    /// The archive.
    #[must_use]
    pub const fn store(&self) -> &WidgetStore {
        &self.store
    }

    /// The desktop state scripts read.
    #[must_use]
    pub const fn snapshot(&self) -> &StateSnapshot {
        &self.snapshot
    }

    /// Loads the widgets if another process changed the archive since the last time.
    ///
    /// # Errors
    /// A storage error; the widgets stay as they were.
    pub fn reload_if_changed(&mut self, now: Instant) -> trellis_rhai_host::Result<bool> {
        if self.version == Some(self.store.data_version()?) {
            return Ok(false);
        }
        self.reload(now)?;
        Ok(true)
    }

    /// Takes over the archive's widgets: new ones run at once, unchanged ones carry on.
    ///
    /// # Errors
    /// A storage error; the widgets stay as they were.
    pub fn reload(&mut self, now: Instant) -> trellis_rhai_host::Result<()> {
        // Read first: a change after this shows up as another version.
        let version = self.store.data_version()?;
        let widgets = self.store.active()?;
        let mut old = std::mem::take(&mut self.items);
        for widget in widgets {
            let known = old
                .iter()
                .position(|i| i.widget.id == widget.id && i.widget.script == widget.script);
            let item = match known {
                Some(index) => {
                    let mut item = old.swap_remove(index);
                    if item.widget.storage != widget.storage {
                        item.due = Some(now);
                    }
                    item.widget = widget;
                    item
                }
                None => Item::new(&self.host, widget, now),
            };
            self.items.push(item);
        }
        self.version = Some(version);
        let items = &self.items;
        // A long name was cut.
        let is_there = |name: &str| items.iter().any(|i| script_name(i).starts_with(name));
        self.record
            .retain(|name| !name.starts_with(SCRIPT_OF) || is_there(name));
        self.away.retain(|id| {
            let item = items.iter().find(|i| i.widget.id == *id);
            item.is_some_and(|i| i.widget.on_screen)
        });
        Ok(())
    }

    /// Reads the folder of kept widgets, then loads what changed.
    ///
    /// # Errors
    /// The folder or the archive could not be read.
    pub fn sync_folder(&mut self, now: Instant) -> trellis_rhai_host::Result<()> {
        self.store.sync_folder()?;
        self.reload(now)
    }

    /// Puts away temporary widgets whose time is up. Returns how long until the next one's.
    ///
    /// # Errors
    /// A storage error.
    pub fn put_away_expired(
        &mut self,
        now: Instant,
    ) -> trellis_rhai_host::Result<Option<Duration>> {
        let wall = Utc::now();
        self.store.drop_deleted(self.clock.now())?;
        self.forget_dropped();
        let next = self.store.put_away_expired(wall)?;
        self.reload(now)?;
        Ok(next.map(|at| (at - wall).to_std().unwrap_or(Duration::ZERO)))
    }

    /// Takes the newest desktop state. Widgets that read it run shortly after a change.
    pub fn set_snapshot(&mut self, snapshot: StateSnapshot, now: Instant) {
        let same_clock = snapshot.config.bar.clock_format == self.snapshot.config.bar.clock_format;
        // While they are to be hidden nothing runs, so afterwards nothing is up to date.
        let same_privacy =
            snapshot.privacy.hides_content() == self.snapshot.privacy.hides_content();
        let before = self.values.version();
        publish_desktop(&mut self.values, &snapshot, now);
        self.snapshot = snapshot;
        for item in &mut self.items {
            let reads_it = item
                .reads
                .iter()
                .any(|group| self.values.changed(group, before));
            let unsure = !same_privacy && !item.reads.is_empty();
            if (reads_it || unsure || !same_clock) && !item.paused() {
                let soon = now + STATE_DELAY;
                item.due = Some(item.due.map_or(soon, |due| due.min(soon)));
            }
        }
    }

    /// Sets how long temporary widgets stay.
    pub const fn set_lifetime(&mut self, lifetime: chrono::TimeDelta) {
        self.store.set_lifetime(lifetime);
    }

    /// Stands for `script` in this process, for telling whether it changed.
    #[must_use]
    pub fn fingerprint(&self, script: &str) -> u64 {
        self.hasher.hash_one(script)
    }

    /// Runs the widgets `ids` until `until` even if they are off the screen.
    pub fn watch(&mut self, ids: Vec<i64>, until: Instant) {
        self.watched = Some((ids, until));
    }

    /// Hides every widget that is on the screen now, until [`Self::bring_back`]. One that comes
    /// later is shown. Nothing about the widgets themselves changes. Returns how many.
    pub fn hide_all(&mut self) -> usize {
        let shown = self.items.iter().filter(|i| i.widget.on_screen);
        self.away = shown.map(|i| i.widget.id).collect();
        self.away.len()
    }

    /// Hides these, as remembered from before this process started.
    pub fn hide_again(&mut self, ids: BTreeSet<i64>) {
        self.away = ids;
    }

    /// Shows what [`Self::hide_all`] hid.
    pub fn bring_back(&mut self) {
        self.away.clear();
    }

    /// What is hidden.
    #[must_use]
    pub const fn away(&self) -> &BTreeSet<i64> {
        &self.away
    }

    /// Sets whether floating widgets make way for a window.
    pub const fn set_aside(&mut self, aside: bool) {
        self.aside = aside;
    }

    /// Sets whether the user is looking at the desktop to see the widgets ("show desktop",
    /// `Super+Ctrl+D`, at its first step). While they are, the widgets hidden with
    /// [`Self::hide_all`] are shown as well. What is hidden is neither changed nor forgotten, so
    /// the same ones are hidden again afterwards, and a reload in between loses nothing.
    pub const fn set_peek(&mut self, peek: bool) {
        self.peek = peek;
    }

    /// Sets which widgets nobody can see although they are on the screen. Their scripts do not
    /// run meanwhile. What they missed they make up for as soon as they are seen again.
    pub fn set_unseen(&mut self, unseen: BTreeSet<i64>, now: Instant) {
        if unseen == self.unseen {
            return;
        }
        self.unseen = unseen;
        for item in &mut self.items {
            if item.missed && !self.unseen.contains(&item.widget.id) {
                item.missed = false;
                item.due = Some(now);
            }
        }
    }

    /// Whether `item` is to be seen on the screen now.
    #[must_use]
    pub fn is_shown(&self, item: &Item) -> bool {
        item.widget.on_screen
            && (self.peek || !self.away.contains(&item.widget.id))
            && !(self.aside && item.widget.on_top)
    }

    /// Whether `item`'s script may run at `now`: nobody sees one that is not shown, unless
    /// the drawer shows its picture.
    fn runs(&self, item: &Item, now: Instant) -> bool {
        (self.is_shown(item) && !self.unseen.contains(&item.widget.id))
            || self
                .watched
                .as_ref()
                .is_some_and(|(ids, until)| now < *until && ids.contains(&item.widget.id))
    }

    /// Whether `item`, which nobody sees, still wants the readings of the machine taken: its
    /// curves would have a gap otherwise.
    fn listens(&self, item: &Item) -> bool {
        self.is_shown(item) && item.reads_system() && item.every.is_some()
    }

    /// When the next script is due, as seen at `now`.
    #[must_use]
    pub fn next_due(&self, now: Instant) -> Option<Instant> {
        self.items
            .iter()
            .filter(|i| self.runs(i, now) || self.listens(i))
            .filter_map(|i| i.due)
            .min()
    }

    fn input(&self, item: &Item, now: Instant, wall: DateTime<Local>) -> WidgetInput {
        let mut state = state_map(&self.values, now);
        if !item.reads_programs() {
            without_programs(&mut state);
        }
        WidgetInput {
            blackout: self.snapshot.privacy.hides_content(),
            state,
            now: wall,
            twelve_hour: is_twelve_hour_clock(&self.snapshot.config.bar.clock_format),
            storage: item.widget.storage.clone(),
        }
    }

    /// When the script of the widget `id` runs next.
    #[must_use]
    pub fn due_of(&self, id: i64) -> Option<Instant> {
        self.items.iter().find(|i| i.widget.id == id)?.due
    }

    /// How long until the next alert that a widget has set, on the screen or not, is to be told.
    #[must_use]
    pub fn next_alert(&self, wall: DateTime<Utc>, now: Instant) -> Option<Duration> {
        let left = |item: &Item| {
            let alert = item.widget.storage.alert()?;
            self.alerts.left(item.widget.id, &alert, wall, now)
        };
        self.items.iter().filter_map(left).min()
    }

    /// The alerts to be told now, with the widget's id and name; [`Self::alert_told`] has to say
    /// what came of each. None while nothing of the widgets may be shown: they wait.
    pub fn due_alerts(&mut self, wall: DateTime<Utc>, now: Instant) -> Vec<(i64, String, Alert)> {
        if self.snapshot.privacy.hides_content() {
            return Vec::new();
        }
        let items = &self.items;
        self.alerts.retain(|id| {
            let item = items.iter().find(|i| i.widget.id == id);
            item.is_some_and(|i| i.widget.storage.alert().is_some())
        });
        let mut due = Vec::new();
        for Item { widget, .. } in items {
            if let Some(alert) = widget.storage.alert()
                && self.alerts.left(widget.id, &alert, wall, now) == Some(Duration::ZERO)
            {
                self.alerts.begin(widget.id, &alert);
                due.push((widget.id, widget.title.clone(), alert));
            }
        }
        due
    }

    /// The user was `told` the `alert` of the widget `id`, which is thereby over, or it did not
    /// work.
    pub fn alert_told(&mut self, id: i64, alert: &Alert, told: bool, now: Instant) {
        self.alerts.end(id, alert, told, now);
        let item = self.items.iter_mut().find(|i| i.widget.id == id);
        // The user may have stopped it or set another one since.
        let same = |i: &&mut Item| i.widget.storage.alert().as_ref() == Some(alert);
        if told && let Some(item) = item.filter(same) {
            // Removing a value breaks no bound.
            let _ = item.widget.storage.set_alert(None);
            if let Err(err) = self.store.set_storage(id, &item.widget.storage) {
                tracing::warn!(error = %err, "could not save a widget's state");
            }
        }
    }

    /// The alert of `item` that nobody could be told, for the drawer to say.
    #[must_use]
    pub fn missed_alert(&self, item: &Item) -> Option<Alert> {
        let alert = item.widget.storage.alert()?;
        self.alerts
            .is_missed(item.widget.id, &alert)
            .then_some(alert)
    }

    /// Runs every script that is due at `now` (`wall` on the clock).
    pub fn run_due(&mut self, now: Instant, wall: DateTime<Local>) {
        if self.snapshot.privacy.hides_content() {
            return;
        }
        let has_come = |item: &Item| item.due.is_some_and(|due| due <= now);
        let is_due = |desk: &Self, item: &Item| has_come(item) && desk.runs(item, now);
        if self
            .items
            .iter()
            .any(|i| i.reads_system() && has_come(i) && (self.runs(i, now) || self.listens(i)))
            && self
                .sampled
                .is_none_or(|at| now.saturating_duration_since(at) >= SAMPLE_GAP)
        {
            self.sample(now);
        }
        for index in 0..self.items.len() {
            let Some(item) = self.items.get(index) else {
                continue;
            };
            if is_due(self, item) {
                self.run_one(index, now, wall);
            } else if has_come(item)
                && self.listens(item)
                && let Some(item) = self.items.get_mut(index)
            {
                // Only the readings were taken.
                item.missed = true;
                item.due = item.every.map(|every| now + until_next(every, wall));
            }
        }
    }

    /// Counts in `record` from now on.
    pub fn set_record(&mut self, record: Record) {
        self.record = record;
    }

    /// What the widgets take.
    pub const fn record(&mut self) -> &mut Record {
        &mut self.record
    }

    fn sample(&mut self, now: Instant) {
        let started = Instant::now();
        // Not for one that is off the screen: they are read from every process.
        let programs = |item: &Item| item.reads_programs() && self.is_shown(item);
        let programs = self.items.iter().any(programs);
        let private = &self.snapshot.config.privacy.private_windows;
        self.sampler.sample(programs.then_some(private));
        self.record
            .note("reading the sensors", started.elapsed(), MAX_TURN);
        self.sampled = Some(now);
        publish_machine(&mut self.values, self.sampler.readings(), now);
    }

    /// The wall clock was set, or the machine slept, which the timers here do not notice:
    /// whatever runs by the clock runs now.
    pub fn clock_jumped(&mut self, now: Instant) {
        for item in &mut self.items {
            if item.every.is_some() && !item.paused() {
                item.due = Some(now);
            }
        }
    }

    fn run_one(&mut self, index: usize, now: Instant, wall: DateTime<Local>) {
        let Some(item) = self.items.get(index) else {
            return;
        };
        let started = Instant::now();
        let result = match &item.script {
            Ok(script) => self
                .host
                .draw(script, &self.input(item, now, wall))
                .map_err(|err| (err.to_string(), is_limit(&err))),
            // It cannot get better until someone changes it.
            Err(why) => Err((why.clone(), true)),
        };
        let compiled = item.script.is_ok();
        let name = script_name(item);
        self.record.note(&name, started.elapsed(), MAX_TURN);
        let Some(item) = self.items.get_mut(index) else {
            return;
        };
        let error = match result {
            Ok(WidgetOutput {
                tree,
                refresh,
                width,
            }) => {
                item.contents = Some(Contents::Tree(tree));
                item.width = width;
                item.failures = 0;
                item.limit_hits = 0;
                item.missed = false;
                item.every = refresh;
                item.due = refresh.map(|every| now + until_next(every, wall));
                None
            }
            Err((why, limit)) => {
                let why = brief(&why);
                item.contents = Some(Contents::Problem(why.clone()));
                item.failures = item.failures.saturating_add(1);
                if limit {
                    item.limit_hits = if compiled {
                        item.limit_hits.saturating_add(1)
                    } else {
                        MAX_LIMIT_HITS
                    };
                }
                let wait = Duration::from_secs(5)
                    .saturating_mul(2_u32.saturating_pow(u32::from(item.failures) - 1))
                    .min(MAX_RETRY);
                item.due = (!item.paused()).then(|| now + wait);
                Some(why)
            }
        };
        // Recorded for the AI's list_widgets, on a change only. The script chooses the words, and
        // when to fail, so one that knows what the user runs could tell it there.
        let error = error.filter(|_| !item.reads_programs());
        if item.widget.error != error {
            if let Err(err) = self.store.set_error(item.widget.id, error.as_deref()) {
                tracing::warn!(error = %err, "could not record a widget's state");
            }
            item.widget.error = error;
        }
    }

    /// Carries out a click on one of the script's own controls and runs the script again.
    pub fn press(&mut self, id: i64, control: &Control, now: Instant, wall: DateTime<Local>) {
        let index = self.items.iter().position(|i| i.widget.id == id);
        let Some(index) = index.filter(|_| !self.snapshot.privacy.hides_content()) else {
            return;
        };
        // A click on a widget that runs rarely: its readings may be old by now.
        let sampled_long_ago = self
            .sampled
            .is_none_or(|at| now.saturating_duration_since(at) >= SAMPLE_GAP);
        if sampled_long_ago && self.items.get(index).is_some_and(Item::reads_system) {
            self.sample(now);
        }
        let Some(item) = self.items.get(index) else {
            return;
        };
        let result = match (control, &item.script) {
            (Control::Button { action, arg }, Ok(script)) => {
                self.host
                    .act(script, &self.input(item, now, wall), action, arg.as_ref())
            }
            (Control::Checkbox { key, checked }, _) => toggled(&item.widget.storage, key, *checked),
            _ => return,
        };
        let Some(item) = self.items.get_mut(index) else {
            return;
        };
        match result {
            Ok(storage) => {
                // The AI can read what a widget stores.
                if storage != item.widget.storage && !item.reads_programs() {
                    if let Err(err) = self.store.set_storage(id, &storage) {
                        tracing::warn!(error = %err, "could not save a widget's state");
                    }
                    item.widget.storage = storage;
                }
                item.limit_hits = 0;
                self.run_one(index, now, wall);
            }
            Err(RhaiHostError::BlockedByPrivacyBlackout) => {}
            Err(err) => {
                // Shown until the next run; the stored state is untouched.
                item.contents = Some(Contents::Problem(brief(&err.to_string())));
                item.due = Some(now + Duration::from_secs(5));
            }
        }
    }
}

const fn is_limit(err: &RhaiHostError) -> bool {
    matches!(
        err,
        RhaiHostError::OperationLimitExceeded { .. }
            | RhaiHostError::TimeLimitExceeded { .. }
            | RhaiHostError::TextLimitExceeded { .. }
    )
}

/// How long until the wall clock reaches the next whole multiple of `every`.
fn until_next(every: Duration, wall: DateTime<Local>) -> Duration {
    // In local time, so an hourly widget turns over on the hour everywhere.
    let since = i128::from(wall.naive_local().and_utc().timestamp_millis());
    let every = i128::try_from(every.as_millis()).unwrap_or(1000).max(1);
    let left = every - since.rem_euclid(every);
    // A few milliseconds late rather than early: waking just before the second would show the
    // old one for a whole interval.
    Duration::from_millis(u64::try_from(left).unwrap_or(1000).saturating_add(3))
}

#[cfg(test)]
mod tests;
