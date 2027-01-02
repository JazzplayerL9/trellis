//! The places of windows from before a reload, which wait for their windows to come back.
//!
//! A program started again is known by its process, or by its name if it hands over to another
//! one, and several windows of one program come from a single process. So every place is here
//! once, whatever it is found by: who takes it takes it from all of them, and no two windows
//! get the same.
//!
//! A place nobody came for in time is kept as missing until [`Places::take_missing`], so that the
//! user is told and does not have to find out by looking.

use std::time::Instant;

use trellis_proto::Rect;

use crate::tags::TagMask;

use crate::workspace::SavedTab;

/// Where a window was.
#[derive(Debug, Clone, Copy)]
pub(super) struct Place {
    pub slot_index: usize,
    pub tag_mask: u16,
    pub floating: bool,
    /// Where it floated.
    pub rect: Option<Rect>,
    pub fullscreen: bool,
    /// Its share of its row or column.
    pub share: f32,
    /// Which tab of a group it was.
    pub tab: Option<SavedTab>,
    pub focused: bool,
}

/// Names one place, also after it was taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct PlaceId(usize);

#[derive(Debug)]
struct Waiting {
    id: PlaceId,
    place: Place,
    process: Option<i32>,
    /// In lower case, and until when a window of that name may have the place.
    app: Option<(String, Instant)>,
}

/// A window that did not come back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Missing {
    /// Its program, in lower case. `None`: a terminal.
    app: Option<String>,
    tag_mask: u16,
}

#[derive(Debug, Default)]
pub(super) struct Places {
    /// Whether the window that had the focus is among those to come back.
    pub focus_comes_back: bool,
    waiting: Vec<Waiting>,
    missing: Vec<Missing>,
    next: usize,
}

impl Places {
    pub(super) fn clear(&mut self) {
        self.waiting.clear();
        self.missing.clear();
    }

    fn add(
        &mut self,
        place: Place,
        process: Option<i32>,
        app: Option<(String, Instant)>,
    ) -> PlaceId {
        let id = PlaceId(self.next);
        self.next = self.next.wrapping_add(1);
        self.waiting.push(Waiting {
            id,
            place,
            process,
            app,
        });
        id
    }

    /// Only a window of `process` gets `place`.
    pub(super) fn keep_for_process(&mut self, place: Place, process: i32) {
        let _ = self.add(place, Some(process), None);
    }

    /// A window of `process` gets `place`, or until `until` one of the program `app_id`.
    pub(super) fn keep_for_app(
        &mut self,
        place: Place,
        process: Option<i32>,
        app_id: &str,
        until: Instant,
    ) -> PlaceId {
        let app = name_of(app_id).map(|name| (name, until));
        self.add(place, process, app)
    }

    /// The program that had the place `id` is now `process`, or none that is known. Nothing
    /// happens if the place is taken.
    pub(super) fn is_now(&mut self, id: PlaceId, process: Option<i32>) {
        for waiting in &mut self.waiting {
            if waiting.id == id {
                waiting.process = process;
            }
        }
        self.drop_unreachable();
    }

    /// `process` is gone; another one may get its number.
    pub(super) fn process_ended(&mut self, process: i32) {
        for waiting in &mut self.waiting {
            if waiting.process == Some(process) {
                waiting.process = None;
                if waiting.app.is_none() {
                    self.missing.push(Missing {
                        app: None,
                        tag_mask: waiting.place.tag_mask,
                    });
                }
            }
        }
        self.drop_unreachable();
    }

    fn drop_unreachable(&mut self) {
        self.waiting
            .retain(|waiting| waiting.process.is_some() || waiting.app.is_some());
    }

    /// From `now` on no window gets a place by a name that has waited too long.
    fn expire(&mut self, now: Instant) {
        for waiting in &mut self.waiting {
            if let Some((name, _)) = waiting.app.take_if(|(_, until)| *until <= now) {
                self.missing.push(Missing {
                    app: Some(name),
                    tag_mask: waiting.place.tag_mask,
                });
            }
        }
        self.drop_unreachable();
    }

    /// The windows that did not come back, each told once, when nothing is waited for by name any
    /// more. A program that is still running without a window counts, too.
    pub(super) fn take_missing(&mut self, now: Instant) -> Vec<Missing> {
        self.expire(now);
        if self.waiting.iter().any(|waiting| waiting.app.is_some()) {
            return Vec::new();
        }
        std::mem::take(&mut self.missing)
    }

    /// The place that waits for `process`.
    pub(super) fn of_process(&self, process: i32) -> Option<Place> {
        let mut all = self.waiting.iter();
        all.find(|waiting| waiting.process == Some(process))
            .map(|waiting| waiting.place)
    }

    /// Takes the place for a window of `process` and the program `app_id`. The process counts
    /// first, and among its places the one of a window with that name: a program can have windows
    /// with different ones, which come back in any order. Of several places the first one is
    /// taken.
    pub(super) fn take(&mut self, process: Option<i32>, app_id: &str) -> Option<Place> {
        self.expire(Instant::now());
        let name = name_of(app_id);
        let by_process = |waiting: &Waiting| process.is_some() && waiting.process == process;
        let by_name = |waiting: &Waiting| {
            let own = waiting.app.as_ref().map(|(own, _)| own);
            own.is_some() && own == name.as_ref()
        };
        let at = self
            .waiting
            .iter()
            .position(|waiting| by_process(waiting) && by_name(waiting))
            .or_else(|| self.waiting.iter().position(by_process))
            .or_else(|| self.waiting.iter().position(by_name))?;
        Some(self.waiting.remove(at).place)
    }
}

/// One line for each program in `missing`, with its workspaces.
pub(super) fn describe_missing(missing: &[Missing]) -> String {
    let mut lines: Vec<String> = missing
        .iter()
        .map(|window| {
            let name = window.app.as_deref().unwrap_or("a terminal");
            let tags = TagMask::from_raw(window.tag_mask);
            let on: Vec<String> = (1..=9)
                .filter(|&tag| tags.contains_tag(tag))
                .map(|tag| tag.to_string())
                .collect();
            format!("{name} on workspace {}", on.join(", "))
        })
        .collect();
    lines.sort();
    lines.dedup();
    lines.join("\n")
}

fn name_of(app_id: &str) -> Option<String> {
    let name = app_id.trim().to_ascii_lowercase();
    (!name.is_empty()).then_some(name)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    const fn place(slot_index: usize) -> Place {
        Place {
            slot_index,
            tag_mask: 1,
            floating: false,
            rect: None,
            fullscreen: false,
            share: 1.0,
            tab: None,
            focused: false,
        }
    }

    /// Which of the places a window of `process` and `app_id` gets.
    fn taken(places: &mut Places, process: Option<i32>, app_id: &str) -> Option<usize> {
        places.take(process, app_id).map(|place| place.slot_index)
    }

    #[test]
    fn windows_of_one_process_get_every_place_once() {
        let soon = Instant::now() + Duration::from_secs(60);
        let mut places = Places::default();
        let first = places.keep_for_app(place(2), Some(10), "Browser", soon);
        for at in [3, 4] {
            let own = places.keep_for_app(place(at), Some(10), "browser", soon);
            places.is_now(own, None);
        }
        // Started again, as another process.
        places.is_now(first, Some(20));
        assert_eq!(places.of_process(20).map(|place| place.slot_index), Some(2));
        for at in [2, 3, 4] {
            assert_eq!(taken(&mut places, Some(20), "browser "), Some(at));
        }
        // The next one is a new window, and a late start does not bring a taken place back.
        places.is_now(first, Some(30));
        assert_eq!(taken(&mut places, Some(20), "browser"), None);
        assert_eq!(taken(&mut places, Some(30), "browser"), None);
    }

    #[test]
    fn a_process_that_lived_on_gets_all_its_places() {
        let soon = Instant::now() + Duration::from_secs(60);
        let mut places = Places::default();
        for at in [0, 1] {
            let _ = places.keep_for_app(place(at), Some(10), "", soon);
        }
        assert_eq!(taken(&mut places, Some(10), ""), Some(0));
        assert_eq!(taken(&mut places, Some(10), "other"), Some(1));
        assert_eq!(taken(&mut places, Some(10), ""), None);
        // In another order than before.
        let _ = places.keep_for_app(place(2), Some(10), "editor", soon);
        let _ = places.keep_for_app(place(3), Some(10), "player", soon);
        assert_eq!(taken(&mut places, Some(10), "player"), Some(3));
        assert_eq!(taken(&mut places, Some(10), "editor"), Some(2));
    }

    #[test]
    fn what_did_not_come_back_is_told_once() {
        let now = Instant::now();
        let soon = now + Duration::from_secs(30);
        let mut places = Places::default();
        places.keep_for_process(place(0), 10);
        places.keep_for_process(place(1), 11);
        for at in [2, 3, 4] {
            let _ = places.keep_for_app(place(at), None, "Org.Browser", soon);
        }
        assert_eq!(taken(&mut places, Some(10), "foot"), Some(0));
        places.process_ended(10);
        places.process_ended(11);
        assert_eq!(taken(&mut places, None, "org.browser"), Some(2));
        assert_eq!(places.take_missing(now), [], "the rest may still come");
        let missing = places.take_missing(soon);
        assert_eq!(missing.len(), 3);
        assert_eq!(
            describe_missing(&missing),
            "a terminal on workspace 1\norg.browser on workspace 1"
        );
        assert_eq!(places.take_missing(soon), []);
    }

    #[test]
    fn a_place_goes_when_nobody_can_come_for_it() {
        let now = Instant::now();
        let soon = now + Duration::from_secs(60);
        let mut places = Places::default();
        places.keep_for_process(place(0), 10);
        places.process_ended(10);
        assert_eq!(taken(&mut places, Some(10), "foot"), None);
        // By name it can still be had, but not for ever.
        let _ = places.keep_for_app(place(1), Some(11), "browser", soon);
        places.process_ended(11);
        assert_eq!(taken(&mut places, Some(11), "browser"), Some(1));
        let _ = places.keep_for_app(place(2), None, "browser", now);
        assert_eq!(taken(&mut places, None, "browser"), None);
        assert!(places.waiting.is_empty());
        // No name is no match.
        let _ = places.keep_for_app(place(3), Some(12), "", soon);
        assert_eq!(taken(&mut places, None, ""), None);
    }
}
