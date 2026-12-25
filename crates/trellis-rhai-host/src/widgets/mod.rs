//! Desktop widgets: scripts from the tool archive that live on the desktop.
//!
//! A widget is a tool ([`crate::archive`]) shown with [`ToolSurfaceMode::Desktop`]. This module
//! adds what only a widget has: who made it, whether it floats, where it sits on each output,
//! what it stored, its last error, and when it goes away.
//!
//! # Life of a widget
//! A widget is one thing with two independent answers: is it in the user's tools (kept), and is
//! it on the screen?
//! ```text
//!           on the screen              off the screen
//! kept      ┌───────────┐ ── close ──▶ ┌───────────────┐
//!           │   shown   │ ◀── show ─── │ in the tools  │
//!           └───────────┘              └───────────────┘
//!                 ▲ keep                       ▲ keep
//! not kept  ┌───────────┐ ── close ──▶ ┌───────────────┐
//! (AI) ───▶ │ temporary │ ◀── show ─── │ recently      │
//!           └───────────┘  or a day    │ closed        │
//!                          passes      └───────────────┘
//! delete (the user only), from anywhere: gone a day later, and until then it can be undone
//! ```
//! Closing a kept widget changes nothing but whether it is on the screen: its file, place,
//! memory and whether it floats stay ([`WidgetStore::close`]). A temporary widget survives
//! reloads and logins, and closes [`TEMPORARY_LIFETIME`] after its last change. Nothing the AI
//! can do loses a script: replacing one keeps the version before it ([`WidgetStore::undo`]), and
//! what the AI calls removing a widget is closing it.
//!
//! # The folder
//! Every kept widget is a file in `~/.config/trellis/sprouts/`, exactly as written, and the
//! file wins: editing it changes the widget, adding one makes a widget, deleting one puts the
//! widget with the recently closed ones ([`WidgetStore::sync_folder`]). Temporary widgets exist only in the archive.
//!
//! # Several processes
//! The widget host and the AI's tool process use the archive at the same time. Everything that
//! touches both the database and the folder runs inside one immediate `SQLite` transaction, so
//! neither can see the other half way.
//!
//! # Research (Rule #5); see `ATTRIBUTION.md`
//! - KDE Plasma keeps applet positions per screen and activity and leaves an applet's own
//!   configuration to it, within the applet's config group; Übersicht and Conky read widget
//!   scripts from one folder and reload on change. Trellis takes the per-output place, the
//!   per-widget storage and the watched folder.
//! - Plasma's removed widgets linger in the trash with an undo; stored widgets are that, kept
//!   for good.

mod folder;
mod store;

pub use store::WidgetStore;

use chrono::{DateTime, Utc};
#[cfg(doc)]
use trellis_proto::ToolSurfaceMode;

use crate::storage::WidgetStorage;

/// How long a temporary widget stays after its last change, unless configured
/// ([`WidgetStore::with_lifetime`]).
pub const TEMPORARY_LIFETIME: chrono::TimeDelta = chrono::TimeDelta::hours(24);

/// Most temporary widgets the AI may have on the desktop at once.
pub const MAX_AI_TEMPORARY: usize = 8;

/// Most widgets on the screen at once, whoever made them.
pub const MAX_WIDGETS: usize = 32;

/// Most files read from the folder of the user's tools.
pub const MAX_TOOLS: usize = 256;

/// How long a deleted widget can be had back.
pub const DELETED_FOR: chrono::TimeDelta = chrono::TimeDelta::hours(24);

/// Most stored widgets that were never kept. Older ones are dropped, so an AI making widgets
/// all day cannot fill the disk.
pub const MAX_STORED_TEMPORARY: usize = 100;

/// Longest error message of a script passed on.
pub const MAX_ERROR_CHARS: usize = 300;

/// Earlier versions remembered for each widget.
pub const MAX_VERSIONS: usize = 10;

/// Longest widget title, in characters.
pub const MAX_TITLE_CHARS: usize = 40;

/// Longest description, in characters.
pub const MAX_DESCRIPTION_CHARS: usize = 300;

/// Who made a widget.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    /// The desktop's AI, through its tools.
    Ai,
    /// The user, with a file in the sprouts folder.
    User,
}

impl Origin {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Ai => "ai",
            Self::User => "user",
        }
    }
}

/// A widget to create.
#[derive(Debug, Clone, Copy)]
pub struct NewWidget<'a> {
    /// Name shown on the widget; its slug is derived from it.
    pub title: &'a str,
    /// What it is for, in a sentence.
    pub description: &'a str,
    /// The Rhai script.
    pub script: &'a str,
}

/// A widget on the screen or in the user's tools.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)] // independent answers, not a state
pub struct Widget {
    /// Id of its tool record.
    pub id: i64,
    /// Its unique name (`battery-and-countdown`).
    pub slug: String,
    /// The name people see.
    pub title: String,
    /// What it is for.
    pub description: String,
    /// The script.
    pub script: String,
    /// In the user's tools, as opposed to temporary.
    pub kept: bool,
    /// On the screen. Only a kept widget can be off it.
    pub on_screen: bool,
    /// Who made it.
    pub origin: Origin,
    /// Whether it floats above windows.
    pub on_top: bool,
    /// What it has stored.
    pub storage: WidgetStorage,
    /// Why it last failed on the desktop, if it is failing.
    pub error: Option<String>,
    /// When it is put away unless the user keeps it. `None` once kept.
    pub expires_at: Option<DateTime<Utc>>,
    /// The AI has changed the script since the user kept it.
    pub changed_by_ai: bool,
}

/// A recently closed widget.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredWidget {
    /// Id of its tool record.
    pub id: i64,
    /// The name it was found by, which another widget may have by now.
    pub slug: String,
    /// The name people saw.
    pub title: String,
    /// What it was for.
    pub description: String,
    /// When it was closed, or deleted (RFC 3339).
    pub stored_at: String,
    /// It was in the user's tools before.
    pub was_kept: bool,
}

/// A position on an output: the top-left corner in logical pixels from the corner of the area
/// the bar leaves free.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Place {
    /// Pixels from the left.
    pub x: i32,
    /// Pixels from the top.
    pub y: i32,
}

/// An error message as it is stored, shown and told to the AI: one clean line of at most
/// [`MAX_ERROR_CHARS`]. A script can put anything into its errors.
#[must_use]
pub fn brief(message: &str) -> String {
    clean_line(message, MAX_ERROR_CHARS)
}

/// `text` as one trimmed line of at most `max` characters, without control characters or the
/// direction overrides that can make a name read as something else.
pub(crate) fn clean_line(text: &str, max: usize) -> String {
    crate::archive::sanitize_for_line_comment(text)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(max)
        .collect::<String>()
        .trim_end()
        .to_owned()
}
