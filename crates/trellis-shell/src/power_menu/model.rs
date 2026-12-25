//! The menu's pages and selection, without any drawing or Wayland.

use trellis_proto::power_menu::{MenuReply, MenuRequest, PowerAction};

/// What the user did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Input {
    /// One row up, around the end.
    Up,
    /// One row down, around the end.
    Down,
    /// To the first row.
    First,
    /// To the last row.
    Last,
    /// Take the selected row.
    Accept,
    /// Leave without doing anything.
    Cancel,
}

impl Input {
    /// The input for an `evdev` key code. Every other key does nothing.
    #[must_use]
    pub const fn from_evdev(code: u32) -> Option<Self> {
        Some(match code {
            1 => Self::Cancel,
            28 | 96 => Self::Accept,
            103 => Self::Up,
            // Down, Tab
            108 | 15 => Self::Down,
            102 => Self::First,
            107 => Self::Last,
            _ => return None,
        })
    }
}

/// What the process has to do next.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    /// Nothing more than drawing again.
    None,
    /// Tell the compositor.
    Send(MenuRequest),
    /// Exit.
    Close,
}

/// What a row does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Row {
    Choose(PowerAction),
    Confirm(PowerAction),
    Cancel,
}

/// What is shown.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
enum Page {
    /// The list of actions.
    #[default]
    Actions,
    /// The question before `action`.
    Question {
        action: PowerAction,
        closes: Vec<String>,
        keeps: Vec<String>,
    },
    /// Why something did not happen.
    Message(String),
}

/// How a line above the rows looks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineKind {
    /// Introduces what follows.
    Heading,
    /// One program.
    Item,
    /// A remark.
    Note,
}

/// The menu's state.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Model {
    page: Page,
    selected: usize,
    /// The compositor is working on the last pick; until it answers, only cancelling works.
    waiting: bool,
}

impl Model {
    fn row_kinds(&self) -> Vec<Row> {
        match &self.page {
            Page::Actions => PowerAction::ALL.into_iter().map(Row::Choose).collect(),
            Page::Question { action, .. } => vec![Row::Cancel, Row::Confirm(*action)],
            Page::Message(_) => vec![Row::Cancel],
        }
    }

    /// The rows' texts, top to bottom.
    #[must_use]
    pub fn rows(&self) -> Vec<&'static str> {
        let closing = matches!(self.page, Page::Message(_));
        self.row_kinds()
            .into_iter()
            .map(|row| match row {
                Row::Choose(action) | Row::Confirm(action) => action.label(),
                Row::Cancel if closing => "Close",
                Row::Cancel => "Cancel",
            })
            .collect()
    }

    /// The selected row.
    #[must_use]
    pub const fn selected(&self) -> usize {
        self.selected
    }

    /// Whether the compositor is working on the last pick.
    #[must_use]
    pub const fn waiting(&self) -> bool {
        self.waiting
    }

    /// The title.
    #[must_use]
    pub fn title(&self) -> String {
        match &self.page {
            Page::Actions => "Power".to_owned(),
            Page::Question { action, .. } => format!("{}?", action.label()),
            Page::Message(_) => "Not done".to_owned(),
        }
    }

    /// The lines between the title and the rows.
    #[must_use]
    pub fn lines(&self) -> Vec<(LineKind, String)> {
        match &self.page {
            Page::Actions => Vec::new(),
            Page::Message(text) => vec![(LineKind::Item, text.clone())],
            Page::Question {
                action,
                closes,
                keeps,
            } => {
                let mut lines = Vec::new();
                for (heading, names) in [
                    ("This closes:", closes),
                    ("These keep running for your next login:", keeps),
                ] {
                    if !names.is_empty() {
                        lines.push((LineKind::Heading, heading.to_owned()));
                        lines.extend(names.iter().map(|name| (LineKind::Item, name.clone())));
                    }
                }
                if *action != PowerAction::LogOut {
                    lines.push((
                        LineKind::Note,
                        "Programs without a window are not listed.".to_owned(),
                    ));
                }
                lines
            }
        }
    }

    /// The pointer moved onto row `row`.
    pub fn point_at(&mut self, row: usize) {
        if row < self.row_kinds().len() {
            self.selected = row;
        }
    }

    /// Handles a key, or a click ([`Input::Accept`] after [`Self::point_at`]).
    pub fn input(&mut self, input: Input) -> Effect {
        let rows = self.row_kinds();
        let last = rows.len().saturating_sub(1);
        if self.waiting && input != Input::Cancel {
            return Effect::None;
        }
        self.selected = match input {
            Input::Cancel => return Effect::Close,
            Input::Accept => return self.accept(rows.get(self.selected).copied()),
            Input::Up => self.selected.checked_sub(1).unwrap_or(last),
            Input::Down if self.selected >= last => 0,
            Input::Down => self.selected.saturating_add(1),
            Input::First => 0,
            Input::Last => last,
        };
        Effect::None
    }

    const fn accept(&mut self, row: Option<Row>) -> Effect {
        let request = match row {
            None | Some(Row::Cancel) => return Effect::Close,
            Some(Row::Choose(action)) => MenuRequest::Choose { action },
            Some(Row::Confirm(action)) => MenuRequest::Confirm { action },
        };
        self.waiting = true;
        Effect::Send(request)
    }

    /// Takes an answer of the compositor.
    pub fn reply(&mut self, reply: MenuReply) -> Effect {
        self.page = match reply {
            MenuReply::Ping => return Effect::Send(MenuRequest::Pong),
            MenuReply::Message { text } => Page::Message(text),
            MenuReply::Confirm {
                action,
                closes,
                keeps,
            } => Page::Question {
                action,
                closes,
                keeps,
            },
        };
        self.waiting = false;
        self.selected = 0;
        Effect::None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn question(action: PowerAction) -> MenuReply {
        MenuReply::Confirm {
            action,
            closes: vec!["Firefox".to_owned()],
            keeps: vec!["claude".to_owned()],
        }
    }

    #[test]
    fn enter_by_accident_only_locks() {
        let mut menu = Model::default();
        assert_eq!(
            menu.input(Input::Accept),
            Effect::Send(MenuRequest::Choose {
                action: PowerAction::Lock
            })
        );
    }

    #[test]
    fn a_question_starts_on_cancel() {
        for action in [
            PowerAction::Restart,
            PowerAction::ShutDown,
            PowerAction::LogOut,
        ] {
            let mut menu = Model::default();
            menu.input(Input::Last);
            assert_eq!(menu.reply(question(action)), Effect::None);
            assert_eq!(menu.rows(), ["Cancel", action.label()]);
            assert_eq!(menu.clone().input(Input::Accept), Effect::Close);
            menu.input(Input::Down);
            assert_eq!(
                menu.input(Input::Accept),
                Effect::Send(MenuRequest::Confirm { action })
            );
        }
    }

    #[test]
    fn escape_always_leaves() {
        let mut menu = Model::default();
        assert_eq!(menu.input(Input::Cancel), Effect::Close);
        menu.input(Input::Accept);
        assert_eq!(menu.input(Input::Cancel), Effect::Close, "while waiting");
        menu.reply(question(PowerAction::Restart));
        assert_eq!(menu.input(Input::Cancel), Effect::Close);
        menu.reply(MenuReply::Message {
            text: "no".to_owned(),
        });
        assert_eq!(menu.input(Input::Cancel), Effect::Close);
        assert_eq!(menu.input(Input::Accept), Effect::Close);
    }

    #[test]
    fn nothing_is_sent_twice_while_waiting() {
        let mut menu = Model::default();
        menu.input(Input::Down);
        assert!(matches!(menu.input(Input::Accept), Effect::Send(_)));
        assert_eq!(menu.input(Input::Accept), Effect::None);
        assert_eq!(menu.input(Input::Down), Effect::None);
        assert_eq!(menu.selected(), 1);
    }

    #[test]
    fn a_ping_changes_nothing_but_is_answered() {
        let mut menu = Model::default();
        menu.input(Input::Down);
        let before = menu.clone();
        assert_eq!(menu.reply(MenuReply::Ping), Effect::Send(MenuRequest::Pong));
        assert_eq!(menu, before);
    }

    #[test]
    fn the_selection_goes_around_and_stays_inside() {
        let mut menu = Model::default();
        menu.input(Input::Up);
        assert_eq!(menu.selected(), 4);
        menu.input(Input::Down);
        assert_eq!(menu.selected(), 0);
        menu.point_at(3);
        menu.point_at(99);
        assert_eq!(menu.selected(), 3);
    }

    #[test]
    fn the_question_names_everything() {
        let mut menu = Model::default();
        menu.reply(question(PowerAction::LogOut));
        let text: Vec<String> = menu.lines().into_iter().map(|(_, line)| line).collect();
        assert_eq!(
            text,
            [
                "This closes:",
                "Firefox",
                "These keep running for your next login:",
                "claude"
            ]
        );
        menu.reply(question(PowerAction::Restart));
        assert!(menu.lines().iter().any(|(kind, _)| *kind == LineKind::Note));
    }

    #[test]
    fn letters_and_the_power_key_do_nothing() {
        for code in [16, 19, 31, 57, 116, 356] {
            assert_eq!(Input::from_evdev(code), None, "{code}");
        }
    }
}
