//! What was typed and which shortcuts match it.

use trellis_proto::key_sheet::{KeySheet, SheetGroup, SheetLine};

/// The most characters the filter takes.
const MAX_FILTER: usize = 64;

/// The list and its filter.
#[derive(Debug, Clone)]
pub struct Model {
    sheet: KeySheet,
    filter: String,
}

impl Model {
    /// A list with nothing typed yet.
    #[must_use]
    pub const fn new(sheet: KeySheet) -> Self {
        Self {
            sheet,
            filter: String::new(),
        }
    }

    /// The whole list.
    #[must_use]
    pub const fn sheet(&self) -> &KeySheet {
        &self.sheet
    }

    /// What was typed.
    #[must_use]
    pub fn filter(&self) -> &str {
        &self.filter
    }

    /// Adds typed text. Spaces before the first word are dropped.
    pub fn insert(&mut self, text: &str) {
        for ch in text.chars().filter(|ch| !ch.is_control()) {
            let leading = self.filter.is_empty() && ch.is_whitespace();
            if !leading && self.filter.chars().count() < MAX_FILTER {
                self.filter.push(ch);
            }
        }
    }

    /// Takes the last character back, or with `all` everything.
    pub fn delete(&mut self, all: bool) {
        if all {
            self.filter.clear();
        } else {
            let _ = self.filter.pop();
        }
    }

    /// The groups with the lines that match, without empty ones.
    #[must_use]
    pub fn shown(&self) -> Vec<SheetGroup> {
        let typed = self.filter.to_lowercase();
        let words: Vec<&str> = typed.split_whitespace().collect();
        let groups = self.sheet.groups.iter().map(|group| SheetGroup {
            title: group.title.clone(),
            lines: group
                .lines
                .iter()
                .filter(|line| {
                    let text = searched(group, line);
                    words.iter().all(|word| text.contains(word))
                })
                .cloned()
                .collect(),
        });
        groups.filter(|group| !group.lines.is_empty()).collect()
    }
}

/// Everything a line is found by, in lowercase.
fn searched(group: &SheetGroup, line: &SheetLine) -> String {
    let chords = line.chords.join(" ");
    // Nobody types an arrow character.
    let arrows = if chords.contains('←') {
        "arrow left right up down"
    } else {
        ""
    };
    format!("{} {chords} {arrows} {}", group.title, line.text).to_lowercase()
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    pub fn line(chords: &[&str], text: &str) -> SheetLine {
        SheetLine {
            chords: chords.iter().map(|&chord| chord.to_owned()).collect(),
            text: text.to_owned(),
        }
    }

    pub fn sample() -> KeySheet {
        KeySheet {
            groups: vec![
                SheetGroup {
                    title: "Windows".to_owned(),
                    lines: vec![
                        line(&["Super+J"], "Next window"),
                        line(&["Super+←/→/↑/↓"], "Window on that side"),
                        line(&["Super+C", "Super+Shift+Q"], "Close the window"),
                    ],
                },
                SheetGroup {
                    title: "Open".to_owned(),
                    lines: vec![line(&["Super+Enter"], "Terminal (foot)")],
                },
            ],
        }
    }

    fn found(typed: &str) -> Vec<String> {
        let mut model = Model::new(sample());
        model.insert(typed);
        let lines = model.shown().into_iter().flat_map(|group| group.lines);
        lines.map(|line| line.text).collect()
    }

    #[test]
    fn lines_are_found_by_text_key_and_group() {
        assert_eq!(found("").len(), 4);
        assert_eq!(found("FOOT"), ["Terminal (foot)"]);
        assert_eq!(found("super+shift+q"), ["Close the window"]);
        assert_eq!(found("open"), ["Terminal (foot)"]);
        assert_eq!(found("left"), ["Window on that side"]);
        assert_eq!(found("window close"), ["Close the window"], "any order");
        assert_eq!(found("window terminal"), [""; 0], "every word counts");
    }

    #[test]
    fn typing_and_deleting() {
        let mut model = Model::new(sample());
        model.insert("  ");
        assert_eq!(model.filter(), "");
        model.insert("né\n");
        assert_eq!(model.filter(), "né");
        model.delete(false);
        assert_eq!(model.filter(), "n");
        model.insert(&"x".repeat(200));
        assert_eq!(model.filter().chars().count(), MAX_FILTER);
        model.delete(true);
        model.delete(false);
        assert_eq!(model.filter(), "");
    }
}
