//! Whether a widget is in the user's tools and whether it is on the screen: two answers that
//! change independently (see [`super::super`]).
//!
//! Nothing here loses a kept widget. Taking one off the screen changes one column and nothing
//! else; only [`WidgetStore::delete`] removes one from the tools, and for [`DELETED_FOR`] that
//! can be taken back.

use chrono::{DateTime, Utc};
use rusqlite::params;
use trellis_proto::tool_lifecycle::{ConceptCard, ToolSurfaceMode};

use super::super::{DELETED_FOR, MAX_WIDGETS, Origin, StoredWidget, Widget, folder};
use super::{SELECT_ACTIVE, WidgetStore, read_row};
use crate::api::state::STATE_FIELDS;
use crate::archive::ArchivedTool;
use crate::error::{Result, RhaiHostError};

/// Columns added since the first version of the table, and their definitions. More answers than
/// yes and no (on which workspaces, in which set) can go into columns or tables of their own.
const NEW_COLUMNS: [(&str, &str); 5] = [
    ("on_screen", "INTEGER NOT NULL DEFAULT 1"),
    ("deleted_at", "TEXT"),
    // When its tool record last changed at that moment; see `IS_DELETED`.
    ("deleted_row", "TEXT"),
    // Whether it was in the user's tools when it was deleted.
    ("deleted_kept", "INTEGER NOT NULL DEFAULT 0"),
    // Whether it has ever been in the user's tools: such a one is never dropped for being old.
    ("once_kept", "INTEGER NOT NULL DEFAULT 0"),
];

/// Whether the widget `w` of the tool `t` is deleted. A version of Trellis from before there was
/// deleting knows nothing of the mark and lists the widget as put away; if it touches the tool,
/// say by bringing it back, the mark no longer counts, so nothing used there is removed here.
pub(super) const IS_DELETED: &str = "(w.deleted_at IS NOT NULL AND w.deleted_row IS t.updated_at)";

impl WidgetStore {
    /// Brings an archive of an earlier version up to date. Every widget it shows stays on the
    /// screen, and what was put away stays available.
    pub(super) fn add_new_columns(&self) -> Result<()> {
        let missing = || -> Result<Vec<String>> {
            let connection = self.archive.connection();
            let mut query = connection.prepare("SELECT name FROM pragma_table_info('widgets')")?;
            let names = query
                .query_map([], |row| row.get(0))?
                .collect::<rusqlite::Result<Vec<String>>>()?;
            Ok(NEW_COLUMNS
                .iter()
                .filter(|(name, _)| !names.iter().any(|n| n == name))
                .map(|(name, kind)| format!("ALTER TABLE widgets ADD COLUMN {name} {kind}"))
                .collect())
        };
        if missing()?.is_empty() {
            return Ok(());
        }
        let tx = self.begin()?;
        // Another process may have been faster.
        for change in missing()? {
            tx.execute(&change, [])?;
        }
        tx.execute(
            "UPDATE widgets SET once_kept = 1 WHERE file_name IS NOT NULL",
            [],
        )?;
        tx.commit()?;
        Ok(())
    }

    fn row_of(&self, id: i64) -> Result<(Widget, Option<String>)> {
        self.archive
            .connection()
            .query_row(&format!("{SELECT_ACTIVE} AND t.id = ?1"), [id], read_row)
            .map_err(|err| match err {
                rusqlite::Error::QueryReturnedNoRows => unknown(id),
                other => other.into(),
            })
    }

    /// The widget `id`, on the screen or in the user's tools.
    ///
    /// # Errors
    /// [`RhaiHostError::ToolNotFound`] or [`RhaiHostError::Sqlite`].
    pub fn get(&self, id: i64) -> Result<Widget> {
        self.row_of(id).map(|(widget, _)| widget)
    }

    pub(super) fn has_room(&self) -> Result<bool> {
        let shown = self.active()?.iter().filter(|w| w.on_screen).count();
        Ok(shown < MAX_WIDGETS)
    }

    /// Whether there is room for another widget on the screen.
    pub(super) fn check_room(&self) -> Result<()> {
        if self.has_room()? {
            return Ok(());
        }
        Err(RhaiHostError::WidgetLimit(format!(
            "there are already {MAX_WIDGETS} widgets on the screen"
        )))
    }

    pub(super) fn set_on_screen(&self, id: i64, on_screen: bool) -> Result<()> {
        self.archive.connection().execute(
            "UPDATE widgets SET on_screen = ?1 WHERE tool_id = ?2",
            params![on_screen, id],
        )?;
        Ok(())
    }

    /// Takes a widget off the screen. A kept one stays in the user's tools with its file, its
    /// place, whether it floats and what it stored; any other is put with the recently closed
    /// ones. Returns the widget as it was.
    ///
    /// # Errors
    /// As for [`Self::find`].
    pub fn close(&self, slug: &str) -> Result<Widget> {
        let tx = self.begin()?;
        let (widget, _) = self.row(slug)?;
        if widget.kept {
            self.set_on_screen(widget.id, false)?;
        } else {
            self.store_row(&widget)?;
        }
        tx.commit()?;
        Ok(widget)
    }

    /// Puts the widget `id` on the screen: one of the user's tools as it was there before, or a
    /// recently closed one as for [`Self::restore`].
    ///
    /// # Errors
    /// As for [`Self::restore`].
    pub fn show(&self, id: i64, now: DateTime<Utc>) -> Result<Widget> {
        let tx = self.begin()?;
        let Ok((widget, _)) = self.row_of(id) else {
            drop(tx);
            return self.restore(id, now);
        };
        if !widget.on_screen {
            self.check_room()?;
            self.set_on_screen(id, true)?;
        }
        tx.commit()?;
        self.get(id)
    }

    /// The recently closed widget `id`.
    fn closed(&self, id: i64) -> Result<ArchivedTool> {
        let deleted: bool = self
            .archive
            .connection()
            .query_row(
                &format!(
                    "SELECT {IS_DELETED} FROM widgets w JOIN tools t ON t.id = w.tool_id
                     WHERE t.id = ?1"
                ),
                [id],
                |row| row.get(0),
            )
            .map_err(|_| unknown(id))?;
        self.archive
            .get_by_id(id)?
            .filter(|tool| tool.surface_mode == ToolSurfaceMode::Desktop && !deleted)
            .ok_or_else(|| unknown(id))
    }

    /// Takes back an alert of the widget `id` that was due while it was closed: it is no news any
    /// more.
    fn forget_missed_alert(&self, id: i64) -> Result<()> {
        let mut storage = self.get(id)?.storage;
        if storage
            .alert()
            .is_some_and(|a| a.at <= Utc::now().timestamp())
        {
            // Removing a value breaks no bound.
            let _ = storage.set_alert(None);
            self.set_storage(id, &storage)?;
        }
        Ok(())
    }

    /// Takes the widget `id` off the screen and nothing else, kept or not.
    ///
    /// # Errors
    /// [`RhaiHostError::Sqlite`].
    pub fn hide(&self, id: i64) -> Result<()> {
        self.set_on_screen(id, false)
    }

    /// Brings a recently closed widget back as a temporary one behind the windows, with what it
    /// had stored. If its name is in use by now it gets a number.
    ///
    /// # Errors
    /// [`RhaiHostError::ToolNotFound`] for an unknown id, [`RhaiHostError::InvalidTransition`]
    /// if it is not closed, [`RhaiHostError::WidgetLimit`] if the screen is full.
    pub fn restore(&self, id: i64, now: DateTime<Utc>) -> Result<Widget> {
        self.reopen(id, now, false)
    }

    /// Takes back closing a temporary widget: like [`Self::restore`], but it also floats again
    /// if it did. Only for the user, who alone may float one.
    ///
    /// # Errors
    /// As for [`Self::restore`].
    pub fn unclose(&self, id: i64, now: DateTime<Utc>) -> Result<Widget> {
        self.reopen(id, now, true)
    }

    fn reopen(&self, id: i64, now: DateTime<Utc>, floating: bool) -> Result<Widget> {
        let tx = self.begin()?;
        self.check_room()?;
        let tool = self.closed(id)?;
        let connection = self.archive.connection();
        let by_ai: bool = connection.query_row(
            "SELECT origin = ?1 FROM widgets WHERE tool_id = ?2",
            params![Origin::Ai.as_str(), id],
            |row| row.get(0),
        )?;
        if by_ai {
            self.check_temporary()?;
        }
        let slug = self.free_slug(&tool.slug)?;
        self.archive.restore_from_cold_storage(id, Some(&slug))?;
        connection.execute(
            "UPDATE widgets SET once_kept = once_kept OR file_name IS NOT NULL,
                    file_name = NULL, error = NULL, before_ai = NULL,
                    on_top = on_top AND ?2, on_screen = 1
             WHERE tool_id = ?1",
            params![id, floating],
        )?;
        self.expire_at(id, Some(now + self.lifetime))?;
        self.forget_missed_alert(id)?;
        tx.commit()?;
        self.get(id)
    }

    /// Saves a recently closed widget in the user's tools, off the screen.
    ///
    /// # Errors
    /// As for [`Self::restore`], or [`RhaiHostError::Io`].
    pub fn keep_closed(&self, id: i64) -> Result<Widget> {
        let tx = self.begin()?;
        self.closed(id)?;
        self.back_to_tools(id)?;
        self.set_on_screen(id, false)?;
        tx.commit()?;
        self.get(id)
    }

    /// Makes the stored tool `id` a kept widget again, with a file.
    fn back_to_tools(&self, id: i64) -> Result<()> {
        let tool = self.archive.get_by_id(id)?.ok_or_else(|| unknown(id))?;
        let slug = self.free_slug(&tool.slug)?;
        // Before it is back itself: its own old file name is free.
        let taken: Vec<String> = self.rows()?.into_iter().filter_map(|(_, f)| f).collect();
        self.archive.restore_from_cold_storage(id, Some(&slug))?;
        let mut name = format!("{slug}.rhai");
        // Far more than the folder may hold. If it cannot be read at all no name is certainly
        // free, and writing says why.
        for n in 2..=1000_u32 {
            // A file of the user's own under that name is left alone.
            if !taken.contains(&name) && folder::is_gone(&self.folder, &name) {
                break;
            }
            name = format!("{slug}-{n}.rhai");
        }
        self.mark_kept(id, &name)?;
        self.forget_missed_alert(id)?;
        folder::write(&self.folder, &name, &tool.rhai_source, false)
    }

    /// Deletes the widget `id`, wherever it is. For [`DELETED_FOR`] it can be had back with
    /// [`Self::undelete`]; then [`Self::drop_deleted`] removes it. Returns its name.
    ///
    /// # Errors
    /// [`RhaiHostError::ToolNotFound`], [`RhaiHostError::Io`] or [`RhaiHostError::Sqlite`].
    pub fn delete(&self, id: i64, now: DateTime<Utc>) -> Result<String> {
        let tx = self.begin()?;
        let active = self.row_of(id).ok();
        let title = match &active {
            Some((widget, _)) => widget.title.clone(),
            None => self.closed(id)?.display_name,
        };
        let kept = active.as_ref().is_some_and(|(widget, _)| widget.kept);
        if let Some((widget, file)) = active {
            if let Some(name) = &file
                && let Some(script) = folder::script(&self.folder, name)
                && script != widget.script
            {
                // An edit nobody has read yet must not go with the file.
                self.replace_script(&widget, None, &script, now)?;
            }
            self.store_row(&widget)?;
            if let Some(name) = file {
                folder::remove(&self.folder, &name)?;
            }
        }
        self.archive.connection().execute(
            "UPDATE widgets SET deleted_at = ?1, deleted_kept = ?2,
                    deleted_row = (SELECT updated_at FROM tools WHERE id = ?3)
             WHERE tool_id = ?3",
            params![now.to_rfc3339(), kept, id],
        )?;
        tx.commit()?;
        Ok(title)
    }

    /// Takes a [`Self::delete`] back: the widget is where it was, or in the user's tools but off
    /// the screen if that is full by now. One that was never kept comes back to the recently
    /// closed ones.
    ///
    /// # Errors
    /// [`RhaiHostError::ToolNotFound`] if it is not deleted or already gone for good,
    /// [`RhaiHostError::Io`] or [`RhaiHostError::Sqlite`].
    pub fn undelete(&self, id: i64) -> Result<()> {
        let tx = self.begin()?;
        let (kept, on_screen): (bool, bool) = self
            .archive
            .connection()
            .query_row(
                &format!(
                    "SELECT w.deleted_kept, w.on_screen
                     FROM widgets w JOIN tools t ON t.id = w.tool_id
                     WHERE t.id = ?1 AND {IS_DELETED}"
                ),
                [id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .map_err(|_| unknown(id))?;
        let room = self.has_room()?;
        self.archive.connection().execute(
            "UPDATE widgets SET deleted_at = NULL, deleted_row = NULL, deleted_kept = 0
             WHERE tool_id = ?1",
            [id],
        )?;
        if kept {
            self.back_to_tools(id)?;
            self.set_on_screen(id, on_screen && room)?;
        }
        tx.commit()?;
        Ok(())
    }

    /// The deleted widgets that can still be had back, the last one deleted first.
    ///
    /// # Errors
    /// [`RhaiHostError::Sqlite`].
    pub fn deleted(&self) -> Result<Vec<StoredWidget>> {
        let mut found = self.stored_where(IS_DELETED, u32::MAX)?;
        found.sort_by(|a, b| b.stored_at.cmp(&a.stored_at));
        Ok(found)
    }

    /// Removes the widgets deleted more than [`DELETED_FOR`] ago for good, leaving a concept
    /// card of what each was for.
    ///
    /// # Errors
    /// [`RhaiHostError::Sqlite`] or [`RhaiHostError::Json`].
    pub fn drop_deleted(&self, now: DateTime<Utc>) -> Result<()> {
        let old: Vec<StoredWidget> = self
            .deleted()?
            .into_iter()
            .filter(|w| {
                // A time that cannot be read must not keep a script for ever.
                DateTime::parse_from_rfc3339(&w.stored_at)
                    .map_or(true, |at| now - at.with_timezone(&Utc) >= DELETED_FOR)
            })
            .collect();
        if old.is_empty() {
            return Ok(());
        }
        let tx = self.begin()?;
        for widget in old {
            let script = self.archive.get_by_id(widget.id)?.map(|t| t.rhai_source);
            let card = ConceptCard {
                summary: format!("{}: {}", widget.title, widget.description),
                useful_feeds: STATE_FIELDS
                    .iter()
                    .filter(|(path, _)| script.as_ref().is_some_and(|s| s.contains(path)))
                    .map(|(path, _)| (*path).to_owned())
                    .collect(),
                lessons: Vec::new(),
            };
            self.archive.compost(widget.id, &widget.slug, &card)?;
        }
        tx.commit()?;
        Ok(())
    }
}

fn unknown(id: i64) -> RhaiHostError {
    RhaiHostError::ToolNotFound(format!("widget {id}"))
}
