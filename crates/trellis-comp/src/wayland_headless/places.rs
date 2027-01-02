//! The places of windows from before a reload, which wait for their windows to come back.
//!
//! A program started again is known by its process, or by its name if it hands over to another
//! one, and several windows of one program come from a single process. So every place is here
//! once, whatever it is found by: who takes it takes it from all of them, and no two windows
//! get the same.

use std::time::Instant;

use trellis_proto::Rect;

use crate::workspace::SavedTab;

/// Where a window was.
#[derive(Debug, Clone, Copy)]
pub(super) struct Place {
    pub slot_index: usize,
    pub tag_mask: u16,
    pub floating: bool,
    /// Where it floated.
    pub rect: Option<Rect>,
    /// Its share of its row or column.
    pub share: f32,
    /// Which tab of a group it was.
    pub tab: Option<SavedTab>,
    pub focused: bool,
    pub has_focused_peer: bool,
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

#[derive(Debug, Default)]
pub(super) struct Places {
    waiting: Vec<Waiting>,
    next: usize,
}

impl Places {
    pub(super) fn clear(&mut self) {
        self.waiting.clear();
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
            }
        }
        self.drop_unreachable();
    }

    fn drop_unreachable(&mut self) {
        self.waiting
            .retain(|waiting| waiting.process.is_some() || waiting.app.is_some());
    }

    /// The place that waits for `process`.
    pub(super) fn of_process(&self, process: i32) -> Option<Place> {
        let mut all = self.waiting.iter();
        all.find(|waiting| waiting.process == Some(process))
            .map(|waiting| waiting.place)
    }

    /// Takes the place for a window of `process` and the program `app_id`. The process counts
    /// first. Of several places the first one is taken.
    pub(super) fn take(&mut self, process: Option<i32>, app_id: &str) -> Option<Place> {
        let now = Instant::now();
        for waiting in &mut self.waiting {
            waiting.app.take_if(|(_, until)| *until <= now);
        }
        self.drop_unreachable();
        let name = name_of(app_id);
        let by_process = |waiting: &Waiting| process.is_some() && waiting.process == process;
        let by_name = |waiting: &Waiting| {
            let own = waiting.app.as_ref().map(|(own, _)| own);
            own.is_some() && own == name.as_ref()
        };
        let at = self
            .waiting
            .iter()
            .position(by_process)
            .or_else(|| self.waiting.iter().position(by_name))?;
        Some(self.waiting.remove(at).place)
    }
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
            share: 1.0,
            tab: None,
            focused: false,
            has_focused_peer: false,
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
