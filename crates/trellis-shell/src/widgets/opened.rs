//! The widget that is open in the drawer: its large picture, and what a click on it means.
//!
//! The drawer sends where the pointer went down and came up, and which picture was there. This
//! process remembers what was where on its last pictures, so a click does what the user saw
//! under the pointer or nothing: not what the script has put there since, and nothing at all
//! once the script itself is another one.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use super::card::Card;
use super::desk::Item;
use super::previews::{KEEP, first_version, fitted};
use super::scene::{Control, Look, Scene};
use crate::gallery::wire::{LARGE, Picture};

/// How long a script must have been on view before it takes clicks.
pub const MIN_VIEW: Duration = Duration::from_millis(300);

/// Pictures remembered. A widget that shows seconds makes one a second.
const REMEMBERED: usize = 8;

/// Why a click is refused.
const CHANGED: &str = "It has just changed. Look at it, then click again.";

struct Sent {
    id: i64,
    version: u64,
    script: u64,
    card: Card,
    look: (u64, u32),
    scene: Scene,
    size: (u32, u32),
}

/// A click in the drawer, in the picture's own pixels.
#[derive(Debug, Clone, Copy)]
pub struct Click {
    /// The picture that was there.
    pub version: u64,
    /// Where the button went down.
    pub from: (u32, u32),
    /// Where it came up.
    pub to: (u32, u32),
}

/// The open widget's last pictures.
pub struct Opened {
    sent: VecDeque<Sent>,
    /// The pixels of the last one.
    picture: Option<Picture>,
    version: u64,
    /// Which script of which widget is on view, and since when.
    since: Option<(i64, u64, Instant)>,
    looked: Option<Instant>,
}

impl Default for Opened {
    fn default() -> Self {
        Self {
            sent: VecDeque::new(),
            picture: None,
            version: first_version(),
            since: None,
            looked: None,
        }
    }
}

fn card(item: &Item) -> Option<Card> {
    // No picture of the screen may show it, and the drawer is in those.
    if item.reads_programs() {
        return None;
    }
    let title = &item.widget.title;
    Some(Card::at_rest(title, item.contents.clone()?, item.width))
}

impl Opened {
    /// The picture of `item`, whose script has the fingerprint `script`; `None` until it has
    /// run.
    pub fn picture(
        &mut self,
        item: &Item,
        script: u64,
        look: &Look,
        look_version: u64,
        now: Instant,
    ) -> Option<&Picture> {
        let id = item.widget.id;
        self.looked = Some(now);
        let card = card(item)?;
        if self
            .since
            .is_none_or(|(of, was, _)| (of, was) != (id, script))
        {
            self.since = Some((id, script, now));
        }
        let look_id = (look_version, look.scale);
        let same = self.sent.back().is_some_and(|s| {
            s.id == id && s.script == script && s.look == look_id && s.card == card
        });
        if !same {
            let scene = card.compose(look);
            let mut picture = fitted(&scene, look, LARGE)?;
            self.version += 1;
            (picture.id, picture.version) = (id, self.version);
            if self.sent.len() >= REMEMBERED {
                self.sent.pop_front();
            }
            self.sent.push_back(Sent {
                id,
                version: self.version,
                script,
                card,
                look: look_id,
                scene,
                size: picture.size,
            });
            self.picture = Some(picture);
        }
        self.picture.as_ref()
    }

    /// What `click` on `item` is on, if on anything.
    ///
    /// # Errors
    /// A sentence for the user if that is not there any more.
    pub fn control(
        &self,
        item: &Item,
        script: u64,
        click: &Click,
        look: &Look,
        now: Instant,
    ) -> Result<Option<Control>, &'static str> {
        let id = item.widget.id;
        let seen = self
            .sent
            .iter()
            .find(|s| s.id == id && s.version == click.version && s.script == script)
            .ok_or(CHANGED)?;
        let long_enough = self.since.is_some_and(|(of, was, at)| {
            (of, was) == (id, script) && now.saturating_duration_since(at) >= MIN_VIEW
        });
        if !long_enough {
            return Err(CHANGED);
        }
        let under = |(x, y): (u32, u32)| {
            // The middle of that pixel, on the card before it was made smaller to fit.
            let scaled = |v: u32, full: u32, shown: u32| {
                (f64::from(v) + 0.5) * f64::from(full) / f64::from(shown.max(1))
            };
            seen.scene.control_at((
                scaled(x, seen.scene.size.0, seen.size.0),
                scaled(y, seen.scene.size.1, seen.size.1),
            ))
        };
        let Some(control) = under(click.from).filter(|c| under(click.to) == Some(c)) else {
            return Ok(None);
        };
        // The frame's own controls are not drawn at rest; the script's are all there is.
        if !matches!(control, Control::Button { .. } | Control::Checkbox { .. }) {
            return Ok(None);
        }
        let still_there = card(item).is_some_and(|card| {
            let scene = card.compose(look);
            scene.hits.iter().any(|(_, c)| c == control)
        });
        if still_there {
            Ok(Some(control.clone()))
        } else {
            Err(CHANGED)
        }
    }

    /// When [`Self::tidy`] has something to do.
    #[must_use]
    pub fn due(&self) -> Option<Instant> {
        self.looked.map(|at| at + KEEP)
    }

    /// Forgets everything once the drawer has not asked for a while.
    pub fn tidy(&mut self, now: Instant) {
        if self.due().is_some_and(|at| at <= now) {
            (self.sent, self.picture) = (VecDeque::new(), None);
            (self.since, self.looked) = (None, None);
        }
    }
}

#[cfg(test)]
mod tests;
