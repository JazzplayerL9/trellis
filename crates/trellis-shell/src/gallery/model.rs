//! What the drawer shows and what each control does, without Wayland or drawing.
//!
//! The keyboard and the pointer both work on [`Target`]s: the same value is what has the focus,
//! what the pointer is on and what a click activates, so nothing can be reached one way only.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use trellis_proto::ai_events::AiEvent;
use trellis_rhai_host::widgets::{MAX_DESCRIPTION_CHARS, MAX_TITLE_CHARS};

use super::wire::{Act, Picture, Reply, Request, State, Tool};
use crate::chat::clean::{clean_line, clean_text};
use crate::chat::editor::Editor;
use crate::widgets::place::PLACE_NAMES;

/// Longest status or answer shown under the box, in characters.
const MAX_STATUS: usize = 400;

/// How long nothing that changes a widget can be activated after the lists have moved: a click
/// or key that was meant for what was there before must not hit what is there now.
const HOLD: Duration = Duration::from_millis(300);

/// How long the drawer says why a click did nothing.
const NOT_YET: Duration = Duration::from_secs(2);

/// A control on one widget.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Button {
    /// Shows it large in the drawer, to be used there.
    Open,
    /// Puts it on the screen or takes it off.
    Screen,
    /// Saves it in the user's tools.
    Keep,
    /// Saves it there and takes it off the screen.
    ToolsOnly,
    /// Accepts what the AI changed in a saved one.
    KeepChange,
    /// Takes back what the AI changed.
    UndoChange,
    /// Opens or closes the choice of places.
    Place,
    /// One of [`PLACE_NAMES`], by position.
    Spot(usize),
    /// Floats it above windows, or puts it behind them.
    Float,
    /// Puts one away that is neither kept nor on the screen.
    Close,
    /// Takes note of a timer that ended without a notification.
    Seen,
    /// Deletes it.
    Delete,
    /// Brings a deleted one back.
    Restore,
}

/// Something that can be activated.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Target {
    /// The box for a new wish.
    Ask,
    /// Sends the wish.
    Send,
    /// Stops the AI.
    Stop,
    /// Closes the drawer.
    Close,
    /// Takes back the last change.
    Undo,
    /// A control of the widget with this id.
    Widget(i64, Button),
    /// Puts the ready-made widget with this id on the screen (`true`) or in the tools only.
    Add(u32, bool),
    /// Goes from the open widget back to the lists.
    Back,
    /// Brings the hidden widgets back.
    BringBack,
}

/// What the process has to do for the model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    /// Close the drawer.
    Close,
    /// Ask the AI for this.
    Ask(String),
    /// Stop the AI.
    Stop,
    /// Send this to the widget process.
    Tell(Request),
    /// Ask for the pictures that are on view now.
    Look,
}

/// The button went down on the open widget's picture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Touch {
    id: i64,
    /// The picture and the script the user saw.
    version: u64,
    script: u64,
    /// Where, in the picture's pixels.
    at: (u32, u32),
}

/// Whether anything may be shown.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Gate {
    /// The supervisor has not said yet.
    #[default]
    Waiting,
    /// Yes.
    Open,
    /// Privacy Blackout.
    Blackout,
    /// The screen is locked, which need not be a blackout.
    Locked,
    /// The supervisor is gone, and with it any word of a blackout.
    Alone,
}

/// What became of the wish.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Asking {
    /// Nothing was asked.
    #[default]
    Idle,
    /// The AI is at work on this.
    Running(String),
    /// What it said at the end.
    Answered(String),
    /// Why it did not work.
    Failed(String),
}

/// Why the widget process gave no answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Silence {
    /// It is not running.
    NotRunning,
    /// It is there, but took too long.
    Late,
    /// A change waited so long for its turn that it was not sent at all.
    NotSent,
}

/// The state of the drawer.
#[derive(Debug, Default)]
pub struct Model {
    /// The box.
    pub editor: Editor,
    /// Whether anything may be shown.
    pub gate: Gate,
    /// What became of the wish.
    pub asking: Asking,
    /// The widget process's last answer; `None` before the first and while it is not there.
    pub reply: Option<Reply>,
    /// The widget process does not answer.
    pub missing: Option<Silence>,
    /// Pictures by widget.
    pub pictures: HashMap<i64, Picture>,
    /// The widget that is used inside the drawer. It takes the place of the lists.
    pub open: Option<i64>,
    /// Its picture.
    pub large: Option<Picture>,
    /// Its script has changed since it was opened.
    pub changed_since: bool,
    /// How long until its script runs again, as of the last answer.
    pub next_ms: Option<u32>,
    /// The widget whose choice of places is open.
    pub placing: Option<i64>,
    /// What came of the last change, and whether it was refused.
    pub said: Option<(String, bool)>,
    /// Why the last click did nothing, until the time beside it.
    pub not_yet: Option<(&'static str, Instant)>,
    /// The control under the pointer.
    pub hover: Option<Target>,
    /// Scroll this into view with the next frame.
    pub reveal: Option<Target>,
    focus: Option<Target>,
    /// Nothing that changes a widget is activated before this.
    held_until: Option<Instant>,
    /// The open widget takes no clicks before this.
    touch_held_until: Option<Instant>,
}

fn about(text: &str) -> String {
    clean_text(text).chars().take(MAX_STATUS).collect()
}

/// `reply` with every text in it short, on one line and without control characters. The widget
/// process cleans them too; what this one draws, it checks itself.
fn cleaned(mut reply: Reply) -> Reply {
    for tool in &mut reply.tools {
        tool.title = clean_line(&tool.title, MAX_TITLE_CHARS);
        tool.about = clean_line(&tool.about, MAX_DESCRIPTION_CHARS);
    }
    for closed in reply.closed.iter_mut().chain(&mut reply.deleted) {
        closed.title = clean_line(&closed.title, MAX_TITLE_CHARS);
        closed.when = clean_line(&closed.when, MAX_TITLE_CHARS);
    }
    for ready in &mut reply.ready {
        ready.title = clean_line(&ready.title, MAX_TITLE_CHARS);
        ready.about = clean_line(&ready.about, MAX_DESCRIPTION_CHARS);
    }
    for text in [&mut reply.said, &mut reply.undo].into_iter().flatten() {
        *text = clean_line(text, MAX_STATUS);
    }
    reply
}

/// Whether `target` is one of the lists', which can change under the pointer.
pub(super) const fn changes_a_widget(target: &Target) -> bool {
    matches!(target, Target::Add(_, _) | Target::Widget(_, _))
}

impl Model {
    /// The control the keyboard acts on.
    #[must_use]
    pub fn focus(&self) -> Target {
        self.focus.unwrap_or_else(|| {
            if self.open.is_some() {
                Target::Back
            } else {
                Target::Ask
            }
        })
    }

    /// The lists, if there are any to show.
    #[must_use]
    pub fn lists(&self) -> Option<&Reply> {
        self.reply
            .as_ref()
            .filter(|r| self.gate == Gate::Open && r.state == State::Ready)
    }

    /// Whether the user may ask for a widget now.
    #[must_use]
    pub fn may_ask(&self) -> bool {
        self.gate == Gate::Open && self.reply.as_ref().is_none_or(|r| r.state != State::Off)
    }

    /// Whether what is typed goes into the box.
    #[must_use]
    pub fn takes_text(&self) -> bool {
        self.may_ask() && self.open.is_none()
    }

    /// The widget that is used inside the drawer.
    #[must_use]
    pub fn opened(&self) -> Option<&Tool> {
        self.tool(self.open?)
    }

    fn tool(&self, id: i64) -> Option<&Tool> {
        self.lists()?.tools.iter().find(|t| t.id == id)
    }

    fn is_closed(&self, id: i64) -> bool {
        self.lists()
            .is_some_and(|r| r.closed.iter().any(|c| c.id == id))
    }

    fn is_deleted(&self, id: i64) -> bool {
        self.lists()
            .is_some_and(|r| r.deleted.iter().any(|c| c.id == id))
    }

    /// Everything the keyboard can reach, row by row.
    #[must_use]
    pub fn rows(&self) -> Vec<Vec<Target>> {
        if !self.may_ask() {
            return Vec::new();
        }
        if let Some(tool) = self.opened() {
            let mut rows = vec![vec![Target::Back]];
            for line in open_buttons(tool, self.placing == Some(tool.id)) {
                let targets = line.into_iter().map(|b| Target::Widget(tool.id, b));
                rows.push(targets.collect());
            }
            if self.lists().is_some_and(|l| l.undo.is_some()) {
                rows.push(vec![Target::Undo]);
            }
            return rows;
        }
        let mut rows = vec![vec![Target::Ask]];
        if matches!(self.asking, Asking::Running(_)) {
            rows.push(vec![Target::Stop]);
        }
        let Some(lists) = self.lists() else {
            return rows;
        };
        if lists.hidden {
            rows.push(vec![Target::BringBack]);
        }
        for tool in &lists.tools {
            for line in tool_buttons(tool, self.placing == Some(tool.id)) {
                rows.push(
                    line.into_iter()
                        .map(|b| Target::Widget(tool.id, b))
                        .collect(),
                );
            }
        }
        for closed in &lists.closed {
            rows.push(
                CLOSED_BUTTONS
                    .iter()
                    .map(|b| Target::Widget(closed.id, *b))
                    .collect(),
            );
        }
        rows.extend(
            lists
                .deleted
                .iter()
                .map(|d| vec![Target::Widget(d.id, Button::Restore)]),
        );
        rows.extend(
            lists
                .ready
                .iter()
                .map(|r| [true, false].map(|shown| Target::Add(r.id, shown)).to_vec()),
        );
        if lists.undo.is_some() {
            rows.push(vec![Target::Undo]);
        }
        rows
    }

    /// Where the focus is in `rows`.
    fn position(&self, rows: &[Vec<Target>]) -> Option<(usize, usize)> {
        let focus = self.focus();
        rows.iter()
            .enumerate()
            .find_map(|(y, row)| row.iter().position(|t| *t == focus).map(|x| (y, x)))
    }

    const fn set_focus(&mut self, target: Option<&Target>) {
        if let Some(target) = target {
            self.focus = Some(*target);
            self.reveal = Some(*target);
        }
    }

    /// Moves the focus by one row, keeping the column as far as there is one.
    pub fn move_row(&mut self, down: bool) {
        let rows = self.rows();
        let (y, x) = self.position(&rows).unwrap_or_default();
        let to = if down {
            y + 1
        } else {
            let Some(up) = y.checked_sub(1) else { return };
            up
        };
        let row = rows.get(to);
        self.set_focus(row.and_then(|r| r.get(x).or_else(|| r.last())));
    }

    /// Moves the focus within its row.
    pub fn move_column(&mut self, right: bool) {
        let rows = self.rows();
        let (y, x) = self.position(&rows).unwrap_or_default();
        let to = if right { Some(x + 1) } else { x.checked_sub(1) };
        self.set_focus(to.and_then(|x| rows.get(y)?.get(x)));
    }

    /// Moves the focus to the next or previous control, around the ends.
    pub fn move_next(&mut self, forward: bool) {
        let all: Vec<Target> = self.rows().into_iter().flatten().collect();
        let Some(last) = all.len().checked_sub(1) else {
            return;
        };
        let at = all.iter().position(|t| *t == self.focus()).unwrap_or(0);
        let to = match (forward, at) {
            (true, at) if at == last => 0,
            (true, at) => at + 1,
            (false, 0) => last,
            (false, at) => at - 1,
        };
        self.set_focus(all.get(to));
    }

    /// Focuses `target` (it was clicked).
    pub fn focus_on(&mut self, target: Target) {
        if self.rows().iter().flatten().any(|t| *t == target) {
            self.focus = Some(target);
        }
    }

    /// Shows the widget `id` large, to be used.
    fn open(&mut self, id: i64, now: Instant) -> Option<Effect> {
        self.tool(id)?;
        self.open = Some(id);
        (self.large, self.changed_since) = (None, false);
        self.placing = None;
        self.said = None;
        self.focus = Some(Target::Back);
        self.reveal = None;
        self.hold(now);
        self.touch_held_until = Some(now + HOLD);
        Some(Effect::Look)
    }

    /// Goes back to the lists, to where the widget is.
    fn back(&mut self, now: Instant) -> Option<Effect> {
        let id = self.open.take()?;
        (self.large, self.placing) = (None, None);
        self.set_focus(Some(&Target::Widget(id, Button::Open)));
        self.hold(now);
        Some(Effect::Look)
    }

    fn may_touch(&mut self, now: Instant) -> bool {
        let held = self.touch_held_until.is_some_and(|until| now < until);
        if held {
            self.say_not_yet("Not yet: the widget has just opened or changed.", now);
        }
        !held
    }

    /// The button went down at `at` of the open widget's picture.
    pub fn touch(&mut self, at: (u32, u32), now: Instant) -> Option<Touch> {
        if !self.may_touch(now) {
            return None;
        }
        let tool = self.opened()?;
        Some(Touch {
            id: tool.id,
            version: self.large.as_ref()?.version,
            script: tool.seen,
            at,
        })
    }

    /// It came up again at `to`: a click, if the script is still the one the user pressed on.
    pub fn click(
        &mut self,
        touch: Touch,
        to: (u32, u32),
        scale: u32,
        now: Instant,
    ) -> Option<Effect> {
        let same = self
            .opened()
            .is_some_and(|t| (t.id, t.seen) == (touch.id, touch.script));
        if !same || !self.may_touch(now) {
            return None;
        }
        Some(Effect::Tell(Request::Click {
            id: touch.id,
            version: touch.version,
            from: touch.at,
            to,
            scale,
        }))
    }

    /// Escape: closes the choice of places, the open widget, or the drawer.
    pub fn escape(&mut self, now: Instant) -> Option<Effect> {
        match self.placing.take() {
            Some(id) => {
                self.focus = Some(Target::Widget(id, Button::Place));
                None
            }
            None if self.open.is_some() => self.back(now),
            None => Some(Effect::Close),
        }
    }

    /// Ignores what would change a widget for a moment, because things have moved.
    pub fn hold(&mut self, now: Instant) {
        self.held_until = Some(now + HOLD);
    }

    /// Says for a moment why a click did nothing.
    pub fn say_not_yet(&mut self, why: &'static str, now: Instant) {
        self.not_yet = Some((why, now + NOT_YET));
    }

    /// Forgets [`Self::not_yet`] when its time is up: returns whether it just was, or else how
    /// long that takes.
    pub fn forget_not_yet(&mut self, now: Instant) -> (bool, Option<Duration>) {
        let left = self
            .not_yet
            .map(|(_, until)| until.saturating_duration_since(now));
        if left == Some(Duration::ZERO) {
            self.not_yet = None;
            return (true, None);
        }
        (false, left)
    }

    /// Does what `target` is for.
    pub fn activate(&mut self, target: Target, now: Instant) -> Option<Effect> {
        // Undo stays where it is, and takes back the user's own last step whatever the AI does.
        if changes_a_widget(&target) && self.held_until.is_some_and(|until| now < until) {
            self.say_not_yet("Not yet: the list has just changed.", now);
            return None;
        }
        match target {
            Target::Close => Some(Effect::Close),
            Target::Back => self.back(now),
            Target::BringBack => Some(Effect::Tell(Request::HideAll(Some(false)))),
            Target::Widget(id, Button::Open) => self.open(id, now),
            Target::Ask => None,
            Target::Send => self.send(),
            Target::Stop => Some(Effect::Stop),
            Target::Undo => {
                // Also without a label: the change it is for may not have been answered yet. The
                // widget process says so if there is nothing to undo.
                self.lists()?;
                Some(Effect::Tell(Request::Undo))
            }
            Target::Add(id, on_screen) => {
                let ready = self.lists()?.ready.iter().find(|r| r.id == id)?;
                Some(Effect::Tell(Request::Add {
                    title: ready.title.clone(),
                    on_screen,
                }))
            }
            Target::Widget(id, button) => self.press(id, button),
        }
    }

    fn press(&mut self, id: i64, button: Button) -> Option<Effect> {
        let tell = |act| Some(Effect::Tell(Request::Do { id, act }));
        if self.is_closed(id) {
            return match button {
                Button::Screen => tell(Act::Show),
                Button::Keep => tell(Act::Keep { seen: 0 }),
                Button::Delete => tell(Act::Delete),
                _ => None,
            };
        }
        if self.is_deleted(id) {
            return (button == Button::Restore)
                .then(|| tell(Act::Undelete))
                .flatten();
        }
        let tool = self.tool(id)?;
        let (on_screen, floats, seen) = (tool.on_screen, tool.floats, tool.seen);
        match button {
            Button::Screen if on_screen => tell(Act::Close),
            Button::Screen => tell(Act::Show),
            Button::Keep | Button::KeepChange => tell(Act::Keep { seen }),
            Button::ToolsOnly => tell(Act::ToolsOnly { seen }),
            Button::UndoChange => tell(Act::UndoAi),
            Button::Float => tell(Act::Float(!floats)),
            Button::Delete => tell(Act::Delete),
            Button::Close => tell(Act::Close),
            Button::Seen => {
                let at = tool.missed.as_ref()?.at;
                tell(Act::AlertSeen { at })
            }
            Button::Restore | Button::Open => None,
            Button::Place => {
                let open = self.placing != Some(id);
                self.placing = open.then_some(id);
                if open {
                    self.set_focus(Some(&Target::Widget(id, Button::Spot(0))));
                }
                None
            }
            Button::Spot(n) => {
                let name = (*PLACE_NAMES.get(n)?).to_owned();
                self.placing = None;
                self.focus = Some(Target::Widget(id, Button::Place));
                tell(Act::Place(name))
            }
        }
    }

    /// Enter in the box: the wish, if there is one and the AI is free.
    pub fn send(&mut self) -> Option<Effect> {
        if !self.takes_text() || matches!(self.asking, Asking::Running(_)) {
            return None;
        }
        let wish = self.editor.take()?;
        self.asking = Asking::Running("Asking\u{2026}".to_owned());
        Some(Effect::Ask(wish))
    }

    /// Follows the AI's work.
    pub fn hear(&mut self, event: AiEvent) {
        if !matches!(self.asking, Asking::Running(_)) {
            return;
        }
        self.asking = match event {
            AiEvent::Tool { label, .. } => Asking::Running(clean_line(&label, MAX_STATUS)),
            AiEvent::Done { result, .. } => Asking::Answered(about(result.trim())),
            AiEvent::Error { message, .. } => Asking::Failed(about(&message)),
            _ => return,
        };
    }

    /// The AI's process is gone; `why` matters if it had not answered.
    pub fn run_ended(&mut self, why: &str) {
        if matches!(self.asking, Asking::Running(_)) {
            self.asking = Asking::Failed(about(why));
        }
        self.keep_focus();
    }

    /// The user stopped it, or a blackout did.
    pub fn stopped(&mut self) {
        if matches!(self.asking, Asking::Running(_)) {
            self.asking = Asking::Failed("Stopped.".to_owned());
        }
        self.keep_focus();
    }

    /// What there is to activate, and on what script it would act.
    fn offered(&self) -> (Vec<Vec<Target>>, Vec<u64>) {
        let seen = self.lists().map(|l| l.tools.iter().map(|t| t.seen));
        let mut rows = self.rows();
        // The others stay where they are.
        rows.retain(|row| row.iter().all(changes_a_widget));
        (rows, seen.into_iter().flatten().collect())
    }

    /// Takes the widget process's answer. Returns whether anything on view changed.
    pub fn take(&mut self, reply: Reply, now: Instant) -> bool {
        let mut reply = cleaned(reply);
        let before = self.offered();
        let script = self.opened().map(|t| t.seen);
        self.next_ms = reply.next_ms.take();
        let mut changed = !reply.pictures.is_empty() || self.missing.is_some();
        self.missing = None;
        if let Some(said) = reply.said.take() {
            self.said = Some((said, reply.refused));
            changed = true;
        }
        reply.refused = false;
        for picture in reply.pictures.drain(..) {
            self.pictures.insert(picture.id, picture);
        }
        if let Some(large) = reply.large.take()
            && self.open == Some(large.id)
        {
            self.large = Some(large);
            changed = true;
        }
        if self.reply.as_ref() != Some(&reply) {
            changed = true;
            // Bring one that has just been conjured or added into view.
            let had_lists = self.lists().is_some();
            if let Some(lists) = self.lists() {
                let gone = lists.closed.iter().chain(&lists.deleted).map(|c| c.id);
                let known: HashSet<i64> = lists.tools.iter().map(|t| t.id).chain(gone).collect();
                let fresh = reply.tools.iter().rev().find(|t| !known.contains(&t.id));
                if let Some(tool) = fresh {
                    self.reveal = Some(Target::Widget(tool.id, Button::Screen));
                }
            }
            let there: HashSet<i64> = reply.tools.iter().map(|t| t.id).collect();
            self.pictures.retain(|id, _| there.contains(id));
            self.reply = Some(reply);
            self.follow_open(script, now);
            self.keep_focus();
            if had_lists && self.offered() != before {
                self.hold(now);
            }
        }
        changed
    }

    /// Leaves the open widget if it is gone, and notes when its script, `before` this answer, is
    /// another one.
    fn follow_open(&mut self, before: Option<u64>, now: Instant) {
        match self.opened().map(|t| t.seen) {
            None => (self.open, self.large) = (None, None),
            seen if before.is_some() && seen != before => {
                self.changed_since = true;
                self.touch_held_until = Some(now + HOLD);
            }
            Some(_) => {}
        }
    }

    /// A change got no answer, for this reason.
    pub fn change_failed(&mut self, why: Silence) {
        let text = match why {
            Silence::NotRunning => {
                self.lost(why);
                return;
            }
            Silence::Late => "The widgets did not answer in time. Check above whether it was done.",
            Silence::NotSent => "Not done: the widgets were busy for too long. Try again.",
        };
        self.said = Some((text.to_owned(), true));
    }

    /// The widget process did not answer a look. Returns whether that is news.
    pub fn lost(&mut self, why: Silence) -> bool {
        let news = self.missing != Some(why);
        self.missing = Some(why);
        self.reply = None;
        self.pictures.clear();
        (self.open, self.large) = (None, None);
        self.keep_focus();
        news
    }

    /// Sets whether anything may be shown. Nothing of the widgets is kept while it may not.
    /// Returns whether it changed.
    pub fn set_gate(&mut self, gate: Gate) -> bool {
        let changed = std::mem::replace(&mut self.gate, gate) != gate;
        if gate != Gate::Open {
            self.reply = None;
            self.pictures.clear();
            self.said = None;
            self.not_yet = None;
            self.placing = None;
            (self.open, self.large) = (None, None);
            self.hover = None;
        }
        if matches!(gate, Gate::Blackout | Gate::Locked) {
            self.asking = Asking::Idle;
        }
        changed
    }

    /// Keeps the focus on the same widget when its control is gone, and never moves it to
    /// another one that has taken its place.
    fn keep_focus(&mut self) {
        if self
            .placing
            .is_some_and(|id| self.tool(id).is_none_or(|t| !t.on_screen))
        {
            self.placing = None;
        }
        let rows = self.rows();
        if self.position(&rows).is_some() {
            return;
        }
        let focus = self.focus();
        // It may only have moved to another list. These two can always be taken back.
        self.focus = rows
            .iter()
            .flatten()
            .find(|t| match (**t, focus) {
                (Target::Widget(a, Button::Screen | Button::Restore), Target::Widget(b, _)) => {
                    a == b
                }
                _ => false,
            })
            .copied();
    }
}

/// The controls of a recently closed widget.
pub const CLOSED_BUTTONS: [Button; 3] = [Button::Screen, Button::Keep, Button::Delete];

/// The controls of `tool` while it is open.
#[must_use]
pub fn open_buttons(tool: &Tool, placing: bool) -> Vec<Vec<Button>> {
    let mut lines = tool_buttons(tool, placing);
    for line in &mut lines {
        line.retain(|b| *b != Button::Open);
    }
    lines
}

/// The controls of `tool`, line by line; `placing` adds the places.
#[must_use]
pub fn tool_buttons(tool: &Tool, placing: bool) -> Vec<Vec<Button>> {
    let mut lines = Vec::new();
    if tool.missed.is_some() {
        lines.push(vec![Button::Seen]);
    }
    if tool.changed_by_ai {
        lines.push(vec![Button::KeepChange, Button::UndoChange]);
    }
    let mut line = vec![Button::Open];
    if !tool.kept {
        line.push(Button::Keep);
        if tool.on_screen {
            line.push(Button::ToolsOnly);
        }
    }
    line.push(Button::Screen);
    if tool.on_screen {
        line.extend([Button::Place, Button::Float]);
    }
    if tool.kept {
        line.push(Button::Delete);
    } else if !tool.on_screen {
        line.push(Button::Close);
    }
    lines.push(line);
    if placing && tool.on_screen {
        for row in 0..3 {
            lines.push((0..3).map(|n| Button::Spot(row * 3 + n)).collect());
        }
    }
    lines
}

#[cfg(test)]
mod tests;
