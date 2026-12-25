//! What the user does to a widget as a whole, from its own menu and from the drawer: one
//! implementation for both, with the steps back.
//!
//! Every change is one transaction of [`WidgetStore`], the lock the command line and the AI's
//! tools go through too.
//!
//! [`WidgetStore`]: trellis_rhai_host::WidgetStore

use std::time::Instant;

use chrono::Utc;
use trellis_rhai_host::widgets::{Place, brief};
use trellis_rhai_host::{NewWidget, RhaiHostError, Widget};

use super::Desk;
use crate::gallery::ready;
use crate::gallery::wire::Act;

/// Most steps back.
const MAX_UNDO: usize = 20;

/// How to take one change back.
#[derive(Debug, Clone, PartialEq)]
enum Back {
    /// It was closed: put it back on the screen, floating if it did.
    Unclose,
    /// One of the user's tools was taken off the screen.
    Show,
    /// It was put on the screen.
    Close,
    /// It was deleted.
    Undelete,
    /// It was floated or put behind the windows.
    Float(bool),
    /// It was elsewhere on this output.
    Move(String, Place),
    /// The AI's change was undone.
    AiChange,
}

/// A step back: which widget, how, and what it takes back in words.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Step {
    id: i64,
    back: Back,
    label: String,
}

/// Where a widget is to go: the output, the place now and the new one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Move {
    /// The output's name.
    pub output: String,
    /// Where it is.
    pub from: Place,
    /// Where it goes.
    pub to: Place,
}

fn sentence(err: &RhaiHostError) -> String {
    match err {
        RhaiHostError::ToolNotFound(_) => "That widget is not there any more.".to_owned(),
        other => {
            let mut text = match other {
                RhaiHostError::InvalidTransition(why) | RhaiHostError::WidgetLimit(why) => {
                    brief(why)
                }
                other => brief(&other.to_string()),
            };
            if let Some(first) = text.get(..1).map(str::to_uppercase) {
                text.replace_range(..1, &first);
            }
            text
        }
    }
}

impl Desk {
    /// Fills the steps back with what was deleted lately, for a process that has just started.
    pub fn remember_deleted(&mut self) {
        let deleted = self.store.deleted().unwrap_or_default();
        self.steps = deleted
            .into_iter()
            .take(MAX_UNDO)
            .rev()
            .map(|w| Step {
                id: w.id,
                back: Back::Undelete,
                label: format!("Deleted \u{201c}{}\u{201d}", w.title),
            })
            .collect();
    }

    /// What [`Self::undo`] would take back.
    #[must_use]
    pub fn undo_label(&self) -> Option<&str> {
        self.steps.last().map(|s| s.label.as_str())
    }

    /// Carries out `act` on the widget `id` and loads the result. `to` is where a widget goes
    /// for [`Act::Place`].
    ///
    /// # Errors
    /// A sentence for the user; nothing changed.
    pub fn act(
        &mut self,
        id: i64,
        act: &Act,
        to: Option<&Move>,
        now: Instant,
    ) -> Result<String, String> {
        let done = self.change(id, act, to);
        let loaded = self.reload(now);
        let (label, back) = done.map_err(|e| sentence(&e))?;
        loaded.map_err(|e| sentence(&e))?;
        if let Some(back) = back {
            self.remember(id, back, label.clone());
        }
        Ok(label)
    }

    fn remember(&mut self, id: i64, back: Back, label: String) {
        if self.steps.len() >= MAX_UNDO {
            self.steps.remove(0);
        }
        self.steps.push(Step { id, back, label });
    }

    fn change(
        &self,
        id: i64,
        act: &Act,
        to: Option<&Move>,
    ) -> trellis_rhai_host::Result<(String, Option<Back>)> {
        let store = &self.store;
        let now = Utc::now();
        let named = |widget: &Widget| format!("\u{201c}{}\u{201d}", widget.title);
        Ok(match act {
            Act::Delete => (
                format!("Deleted \u{201c}{}\u{201d}", store.delete(id, now)?),
                Some(Back::Undelete),
            ),
            Act::Show => {
                let widget = store.show(id, now)?;
                let text = format!("Put {} on the screen", named(&widget));
                (text, Some(Back::Close))
            }
            Act::Keep { seen } => {
                let widget = match self.items.iter().find(|i| i.widget.id == id) {
                    // What the user saw is what is kept, not what the AI made of it since.
                    Some(item) if self.fingerprint(&item.widget.script) == *seen => {
                        store.keep_seen(&item.widget.slug, &item.widget.script)?;
                        store.get(id)?
                    }
                    Some(_) => {
                        let why = "it has just changed; look at it again, then keep it";
                        return Err(RhaiHostError::InvalidTransition(why.to_owned()));
                    }
                    None => store.keep_closed(id)?,
                };
                (format!("{} is in your tools", named(&widget)), None)
            }
            Act::UndoAi => {
                let widget = store.get(id)?;
                store.undo_ai(&widget.slug, now)?;
                let text = format!("Undid the AI\u{2019}s change to {}", named(&widget));
                (text, Some(Back::AiChange))
            }
            Act::Float(on_top) => {
                let widget = store.get(id)?;
                store.set_on_top(id, *on_top)?;
                let how = if *on_top {
                    "floats above windows"
                } else {
                    "is behind the windows"
                };
                let text = format!("{} {how}", named(&widget));
                (text, Some(Back::Float(widget.on_top)))
            }
            Act::Place(_) => {
                let widget = store.get(id)?;
                let Some(Move { output, from, to }) = to else {
                    let why = "it is not on the screen, so it has no place there";
                    return Err(RhaiHostError::InvalidTransition(why.to_owned()));
                };
                store.set_place(id, output, *to)?;
                let text = format!("Moved {}", named(&widget));
                (text, Some(Back::Move(output.clone(), *from)))
            }
            Act::Close => {
                let widget = store.close(&store.get(id)?.slug)?;
                if widget.kept {
                    let text = format!("Took {} off the screen", named(&widget));
                    (text, widget.on_screen.then_some(Back::Show))
                } else {
                    (format!("Closed {}", named(&widget)), Some(Back::Unclose))
                }
            }
        })
    }

    /// Puts the ready-made widget called `title` on the screen.
    ///
    /// # Errors
    /// A sentence for the user; nothing changed.
    pub fn add_ready(&mut self, title: &str, now: Instant) -> Result<String, String> {
        let made = ready::ALL
            .iter()
            .find(|r| r.title == title)
            .ok_or("There is no such widget.")?;
        let new = NewWidget {
            title: made.title,
            description: made.about,
            script: made.script,
        };
        let widget = self.store.add(new, Utc::now()).map_err(|e| sentence(&e))?;
        self.reload(now).map_err(|e| sentence(&e))?;
        let label = format!("Added \u{201c}{}\u{201d}", widget.title);
        self.remember(widget.id, Back::Close, label.clone());
        Ok(label)
    }

    /// Takes the last change back.
    ///
    /// # Errors
    /// A sentence for the user. A step that has become impossible is dropped, so the next one
    /// can be tried.
    pub fn undo(&mut self, now: Instant) -> Result<String, String> {
        let step = self.steps.pop().ok_or("There is nothing to undo.")?;
        let store = &self.store;
        let wall = Utc::now();
        let id = step.id;
        let done = match &step.back {
            Back::Unclose => store.unclose(id, wall).map(drop),
            Back::Show => store.show(id, wall).map(drop),
            Back::Close => store.get(id).and_then(|w| store.close(&w.slug)).map(drop),
            Back::Undelete => store.undelete(id),
            Back::Float(on_top) => store.get(id).and_then(|_| store.set_on_top(id, *on_top)),
            Back::Move(output, place) => store
                .get(id)
                .and_then(|_| store.set_place(id, output, *place)),
            Back::AiChange => store.get(id).and_then(|w| store.undo(&w.slug, wall)),
        };
        let loaded = self.reload(now);
        done.and(loaded).map_err(|e| sentence(&e))?;
        Ok(format!("Undone: {}", step.label))
    }
}
