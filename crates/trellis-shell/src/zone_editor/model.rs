//! The set being edited, which zone is chosen, and what each key and button does to it. Pure.

use trellis_layout::Axis;
use trellis_layout::layouts::Zone;
use trellis_layout::layouts::zones::edit::{self, Border};

use crate::chat::editor::Motion;
use crate::chat::keys::{Command, Mods};

/// How far a key moves a border, in percent.
const STEP: f32 = 5.0;

/// What a key or a button does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// Cut the chosen zone into two beside each other.
    Beside,
    /// Cut it into two below each other.
    Below,
    /// Remove it.
    Remove,
    /// Take the last change back.
    Undo,
    /// Begin again with this one of [`starters`].
    Start(usize),
    /// Write the set down and use it.
    Save,
    /// Leave everything as it was.
    Cancel,
}

/// The buttons: what they do, their words and their key.
pub const BUTTONS: [(Action, &str, &str); 9] = [
    (Action::Beside, "Split side by side", "V"),
    (Action::Below, "Split one below the other", "H"),
    (Action::Remove, "Remove", "Del"),
    (Action::Undo, "Undo", "Ctrl+Z"),
    (Action::Start(0), "Three columns", "1"),
    (Action::Start(1), "One large, two small", "2"),
    (Action::Start(2), "Four quarters", "3"),
    (Action::Save, "Save and use", "Enter"),
    (Action::Cancel, "Cancel", "Esc"),
];

/// Sets to begin with.
#[must_use]
pub fn starters() -> [Vec<Zone>; 3] {
    let zone = |x, y, w, h| Zone { x, y, w, h };
    [
        vec![
            zone(0.0, 0.0, 25.0, 100.0),
            zone(25.0, 0.0, 50.0, 100.0),
            zone(75.0, 0.0, 25.0, 100.0),
        ],
        vec![
            zone(0.0, 0.0, 65.0, 100.0),
            zone(65.0, 0.0, 35.0, 50.0),
            zone(65.0, 50.0, 35.0, 50.0),
        ],
        vec![
            zone(0.0, 0.0, 50.0, 50.0),
            zone(50.0, 0.0, 50.0, 50.0),
            zone(0.0, 50.0, 50.0, 50.0),
            zone(50.0, 50.0, 50.0, 50.0),
        ],
    ]
}

/// A border being dragged, and the zones before that.
#[derive(Debug, Clone)]
struct Drag {
    border: Border,
    before: Vec<Zone>,
}

/// The editor's state.
#[derive(Debug, Clone)]
pub struct Model {
    zones: Vec<Zone>,
    chosen: usize,
    /// The border under the pointer, or being dragged.
    border: Option<Border>,
    drag: Option<Drag>,
    past: Vec<Vec<Zone>>,
}

impl Model {
    /// Edits `zones`.
    #[must_use]
    pub const fn new(zones: Vec<Zone>) -> Self {
        Self {
            zones,
            chosen: 0,
            border: None,
            drag: None,
            past: Vec::new(),
        }
    }

    /// The zones as they are now.
    #[must_use]
    pub fn zones(&self) -> &[Zone] {
        &self.zones
    }

    /// The zone that keys and buttons are about.
    #[must_use]
    pub const fn chosen(&self) -> usize {
        self.chosen
    }

    /// The border to show as one that can be dragged.
    #[must_use]
    pub const fn border(&self) -> Option<Border> {
        self.border
    }

    /// Whether there is something to take back.
    #[must_use]
    pub const fn can_undo(&self) -> bool {
        !self.past.is_empty()
    }

    fn take(&mut self, zones: Vec<Zone>) {
        self.past.push(std::mem::replace(&mut self.zones, zones));
        self.chosen = self.chosen.min(self.zones.len().saturating_sub(1));
        self.border = None;
    }

    /// Changes a copy of the zones with `change`, and keeps it if that says so.
    fn change(&mut self, change: impl FnOnce(&mut Vec<Zone>, usize) -> bool) {
        let mut zones = self.zones.clone();
        if change(&mut zones, self.chosen) {
            self.take(zones);
        }
    }

    /// Does `action`, except for [`Action::Save`] and [`Action::Cancel`], which are not about the
    /// zones. Not while a border is dragged.
    pub fn act(&mut self, action: Action) {
        if self.drag.is_some() {
            return;
        }
        match action {
            Action::Beside => self.change(|zones, at| edit::split(zones, at, Axis::Horizontal)),
            Action::Below => self.change(|zones, at| edit::split(zones, at, Axis::Vertical)),
            Action::Remove => self.change(edit::remove),
            Action::Undo => {
                if let Some(zones) = self.past.pop() {
                    self.zones = zones;
                    self.chosen = self.chosen.min(self.zones.len().saturating_sub(1));
                    self.border = None;
                }
            }
            Action::Start(at) => {
                if let Some(zones) = starters().into_iter().nth(at)
                    && zones != self.zones
                {
                    self.take(zones);
                }
            }
            Action::Save | Action::Cancel => {}
        }
    }

    /// An arrow: chooses the zone on that side, or with `border` moves a border of the chosen one
    /// that way: the right or lower one, or the other if that is the edge of the screen.
    fn arrow(&mut self, axis: Axis, before: bool, border: bool) {
        if self.drag.is_some() {
            return;
        }
        if !border {
            let next = edit::beside(&self.zones, self.chosen, axis, before);
            self.chosen = next.unwrap_or(self.chosen);
            return;
        }
        let Some(zone) = self.zones.get(self.chosen) else {
            return;
        };
        let (from, length) = match axis {
            Axis::Horizontal => (zone.x, zone.w),
            Axis::Vertical => (zone.y, zone.h),
        };
        let by = if before { -STEP } else { STEP };
        let moved = [(false, from + length), (true, from)]
            .into_iter()
            .find_map(|(near, line)| {
                let border = Border {
                    zone: self.chosen,
                    axis,
                    near,
                };
                edit::move_border(&self.zones, border, line + by)
            });
        if let Some(zones) = moved {
            self.take(zones);
        }
    }

    /// What `command` means. What is left to do outside is given back.
    pub fn key(&mut self, command: &Command, mods: Mods) -> Option<Action> {
        let action = match command {
            Command::Close => Action::Cancel,
            Command::Send => Action::Save,
            Command::MemoryUndo => Action::Undo,
            Command::Delete(_) => Action::Remove,
            Command::Insert(text) => match text.to_lowercase().as_str() {
                "v" => Action::Beside,
                "h" => Action::Below,
                "1" => Action::Start(0),
                "2" => Action::Start(1),
                "3" => Action::Start(2),
                _ => return None,
            },
            Command::Up | Command::Down => {
                self.arrow(Axis::Vertical, *command == Command::Up, mods.shift);
                return None;
            }
            Command::Move(Motion::Left | Motion::Right) => {
                let before = *command == Command::Move(Motion::Left);
                self.arrow(Axis::Horizontal, before, mods.shift);
                return None;
            }
            _ => return None,
        };
        self.act(action);
        matches!(action, Action::Save | Action::Cancel).then_some(action)
    }

    /// The pointer is at `at`, in percent; `reach`: how near to a border counts as on it. Whether
    /// something has to be drawn.
    pub fn point(&mut self, at: (f32, f32), reach: (f32, f32)) -> bool {
        if let Some(drag) = &self.drag {
            let to = match drag.border.axis {
                Axis::Horizontal => at.0,
                Axis::Vertical => at.1,
            };
            // From how it was, so that going back brings everything back.
            let zones = edit::move_border(&drag.before, drag.border, to)
                .unwrap_or_else(|| drag.before.clone());
            return std::mem::replace(&mut self.zones, zones) != self.zones;
        }
        let border = edit::border_at(&self.zones, at, reach);
        std::mem::replace(&mut self.border, border) != border
    }

    /// The pointer is on a button: on no border.
    pub const fn point_away(&mut self) -> bool {
        self.drag.is_none() && self.border.take().is_some()
    }

    /// The left button went down at `at`: takes the border there, or chooses the zone.
    pub fn press(&mut self, at: (f32, f32), reach: (f32, f32)) {
        self.point(at, reach);
        if let Some(border) = self.border {
            self.drag = Some(Drag {
                border,
                before: self.zones.clone(),
            });
        } else if let Some(zone) = edit::zone_at(&self.zones, at) {
            self.chosen = zone;
        }
    }

    /// The left button went up.
    pub fn release(&mut self) {
        if let Some(drag) = self.drag.take()
            && drag.before != self.zones
        {
            self.past.push(drag.before);
        }
    }

    /// Whether a border is being dragged.
    #[must_use]
    pub const fn is_dragging(&self) -> bool {
        self.drag.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NEAR: (f32, f32) = (1.0, 1.0);

    fn first_width(model: &Model) -> f32 {
        model.zones().first().map_or(0.0, |zone| zone.w)
    }

    fn is(one: f32, other: f32) -> bool {
        (one - other).abs() < 0.01
    }

    #[test]
    fn keys_cut_choose_and_take_back() {
        let mut model = Model::new(starters()[0].clone());
        let none = Mods::default();
        let typed = |text: &str| Command::Insert(text.to_owned());
        assert_eq!(model.key(&Command::Move(Motion::Right), none), None);
        assert_eq!(model.chosen(), 1);
        model.key(&typed("H"), none);
        assert_eq!(model.zones().len(), 4);
        model.key(&Command::Down, none);
        assert_eq!(model.chosen(), 2, "the lower half");
        model.key(&Command::Delete(Motion::Right), none);
        assert_eq!(model.zones(), starters()[0]);
        model.key(&typed("3"), none);
        assert_eq!(model.zones(), starters()[2]);
        for _ in 0..3 {
            assert!(model.can_undo());
            model.key(&Command::MemoryUndo, none);
        }
        assert_eq!(model.zones(), starters()[0]);
        assert!(!model.can_undo());
        assert_eq!(model.key(&Command::Send, none), Some(Action::Save));
        assert_eq!(model.key(&Command::Close, none), Some(Action::Cancel));
        assert_eq!(model.key(&typed("x"), none), None);
    }

    #[test]
    fn shift_and_an_arrow_move_a_border_that_way() {
        let mut model = Model::new(starters()[0].clone());
        let shift = Mods {
            shift: true,
            ..Mods::default()
        };
        model.key(&Command::Move(Motion::Right), shift);
        assert!(is(first_width(&model), 30.0));
        // The last one has the edge of the screen on its right: its left border moves.
        model.key(&Command::Move(Motion::Right), Mods::default());
        model.key(&Command::Move(Motion::Right), Mods::default());
        assert_eq!(model.chosen(), 2);
        model.key(&Command::Move(Motion::Left), shift);
        assert!(model.zones().last().is_some_and(|zone| is(zone.w, 30.0)));
        model.key(&Command::Up, shift);
        assert!(model.zones().iter().all(|zone| is(zone.h, 100.0)));
    }

    #[test]
    fn a_dragged_border_is_one_change() {
        let mut model = Model::new(starters()[0].clone());
        assert!(model.point((25.4, 50.0), NEAR));
        assert!(model.border().is_some());
        model.press((25.4, 50.0), NEAR);
        for to in [30.0, 40.0, 42.0] {
            model.point((to, 50.0), NEAR);
        }
        model.act(Action::Remove);
        assert!(is(first_width(&model), 42.0), "nothing else meanwhile");
        model.release();
        assert!(!model.is_dragging());
        model.act(Action::Undo);
        assert!(is(first_width(&model), 25.0));
        // Back where it was: no change.
        model.press((25.0, 50.0), NEAR);
        model.point((40.0, 50.0), NEAR);
        model.point((25.0, 50.0), NEAR);
        model.release();
        assert!(!model.can_undo());
        model.press((50.0, 50.0), NEAR);
        assert_eq!(model.chosen(), 1);
    }
}
