//! The name of a terminal survives a reload.
//!
//! What runs in a terminal goes on through a reload, but the window is a new one. Programs set
//! the title once and do not know that anybody forgot it, so the window, its tab and the bar
//! would say "foot" until the program has something new to say. Until then the old title is
//! shown.
//!
//! # Rules
//! - Only for terminals whose session goes on. In a fresh shell the old name would be wrong.
//! - The first title a new window gives itself is the one every window of that terminal
//!   starts with. Any other one comes from the program inside, and from then on the window
//!   is believed again.

use super::HeadlessWaylandState;

/// Longest title carried over, characters.
const MAX_CHARS: usize = 256;

/// A title from before the reload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct KeptTitle {
    title: String,
    /// What the new window called itself first.
    first: Option<String>,
}

impl KeptTitle {
    pub(super) const fn new(title: String) -> Self {
        Self { title, first: None }
    }

    pub(super) fn title(&self) -> &str {
        &self.title
    }

    /// The title to show while the window calls itself `own`; `None` once that is its own.
    pub(super) fn instead_of(&mut self, own: Option<&str>) -> Option<&str> {
        if let Some(own) = own.filter(|own| !own.is_empty()) {
            let first = self.first.get_or_insert_with(|| own.to_owned());
            if first != own {
                return None;
            }
        }
        Some(&self.title)
    }
}

/// `title` as it is saved for the next compositor, if there is one.
pub(super) fn to_keep(title: &str) -> Option<String> {
    let title: String = title.chars().take(MAX_CHARS).collect();
    (!title.trim().is_empty()).then_some(title)
}

impl HeadlessWaylandState {
    /// The terminal that process `pid` is about to open was called `title`.
    pub(super) fn keep_title(&mut self, pid: i32, title: Option<&String>) {
        if let Some(title) = title {
            self.pending_titles
                .insert(pid, KeptTitle::new(title.clone()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_old_title_stays_until_the_program_gives_another() {
        let mut kept = KeptTitle::new("notes".to_owned());
        assert_eq!(kept.instead_of(None), Some("notes"));
        assert_eq!(kept.instead_of(Some("")), Some("notes"));
        assert_eq!(kept.instead_of(Some("foot")), Some("notes"));
        assert_eq!(kept.instead_of(Some("foot")), Some("notes"));
        assert_eq!(kept.instead_of(Some("vim")), None);
    }

    #[test]
    fn an_empty_title_is_not_kept_and_a_long_one_is_cut() {
        assert_eq!(to_keep(" "), None);
        assert_eq!(to_keep("notes").as_deref(), Some("notes"));
        assert_eq!(
            to_keep(&"ü".repeat(999)).map(|t| t.chars().count()),
            Some(256)
        );
    }
}
