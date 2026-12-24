//! [`WidgetStore`]: every change to a widget, in the archive and the folder together.

use std::path::{Path, PathBuf};

use chrono::{DateTime, TimeDelta, Utc};
use rusqlite::{OptionalExtension as _, Row, Transaction, TransactionBehavior, params};
use trellis_proto::tool_lifecycle::{ConceptCard, ToolStage, ToolSurfaceMode};

use super::folder::{self, ScriptFile};
use super::{
    MAX_AI_TEMPORARY, MAX_DESCRIPTION_CHARS, MAX_STORED_TEMPORARY, MAX_TITLE_CHARS, MAX_VERSIONS,
    MAX_WIDGETS, NewWidget, Origin, Place, StoredWidget, TEMPORARY_LIFETIME, Widget, brief,
    clean_line,
};
use crate::api::state::STATE_FIELDS;
use crate::archive::{ToolArchiveStore, normalize_package_name};
use crate::error::{Result, RhaiHostError};
use crate::storage::WidgetStorage;

const SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS widgets (
        tool_id    INTEGER PRIMARY KEY REFERENCES tools(id) ON DELETE CASCADE,
        origin     TEXT NOT NULL,
        file_name  TEXT,
        on_top     INTEGER NOT NULL DEFAULT 0,
        storage    TEXT NOT NULL DEFAULT '{}',
        error      TEXT,
        expires_at TEXT,
        -- What a kept widget ran before the AI changed it, until the user keeps or undoes that.
        before_ai  TEXT
    );
    CREATE TABLE IF NOT EXISTS widget_places (
        tool_id INTEGER NOT NULL REFERENCES tools(id) ON DELETE CASCADE,
        output  TEXT NOT NULL,
        x       INTEGER NOT NULL,
        y       INTEGER NOT NULL,
        PRIMARY KEY (tool_id, output)
    );
    CREATE TABLE IF NOT EXISTS widget_versions (
        id      INTEGER PRIMARY KEY AUTOINCREMENT,
        tool_id INTEGER NOT NULL REFERENCES tools(id) ON DELETE CASCADE,
        script  TEXT NOT NULL
    );";

const SELECT_ACTIVE: &str = "
    SELECT t.id, t.slug, t.display_name, t.description, t.rhai_source, t.stage_kind = 'pinned',
           w.origin, w.on_top, w.storage, w.error, w.expires_at, w.file_name,
           w.before_ai IS NOT NULL
    FROM tools t JOIN widgets w ON w.tool_id = t.id
    WHERE t.stage_kind IN ('ephemeral', 'pinned')";

/// The widgets in the archive and the folder of kept ones.
pub struct WidgetStore {
    archive: ToolArchiveStore,
    folder: PathBuf,
    lifetime: TimeDelta,
}

/// A widget with the name of its file, if it is kept.
type Row_ = (Widget, Option<String>);

impl WidgetStore {
    /// Opens the archive at `db_path`, with kept widgets as files in `folder`.
    ///
    /// # Errors
    /// [`RhaiHostError::Io`] or [`RhaiHostError::Sqlite`].
    pub fn open(db_path: &Path, folder: &Path) -> Result<Self> {
        let archive = ToolArchiveStore::open(db_path)?;
        archive.connection().execute_batch(SCHEMA)?;
        Ok(Self {
            archive,
            folder: folder.to_path_buf(),
            lifetime: TEMPORARY_LIFETIME,
        })
    }

    /// The same store with another lifetime for the widgets it makes temporary from now on.
    #[must_use]
    pub const fn with_lifetime(mut self, lifetime: TimeDelta) -> Self {
        self.lifetime = lifetime;
        self
    }

    /// The archive's usual place, `~/.local/share/trellis/tools.db`.
    #[must_use]
    pub fn default_db_path() -> Option<PathBuf> {
        trellis_proto::xdg::trellis_path(trellis_proto::xdg::BaseDir::Data, "tools.db")
    }

    /// The folder's usual place, `~/.config/trellis/sprouts`.
    #[must_use]
    pub fn default_folder() -> Option<PathBuf> {
        trellis_proto::xdg::trellis_path(trellis_proto::xdg::BaseDir::Config, "sprouts")
    }

    /// A number that changes when another process has changed the archive.
    ///
    /// # Errors
    /// [`RhaiHostError::Sqlite`].
    pub fn data_version(&self) -> Result<i64> {
        Ok(self
            .archive
            .connection()
            .query_row("PRAGMA data_version", [], |row| row.get(0))?)
    }

    fn begin(&self) -> Result<Transaction<'_>> {
        Ok(Transaction::new_unchecked(
            self.archive.connection(),
            TransactionBehavior::Immediate,
        )?)
    }

    /// The widgets on the desktop, oldest first.
    ///
    /// # Errors
    /// [`RhaiHostError::Sqlite`].
    pub fn active(&self) -> Result<Vec<Widget>> {
        Ok(self.rows()?.into_iter().map(|(widget, _)| widget).collect())
    }

    fn rows(&self) -> Result<Vec<Row_>> {
        let mut query = self
            .archive
            .connection()
            .prepare(&format!("{SELECT_ACTIVE} ORDER BY t.id"))?;
        let rows = query.query_map([], read_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    fn row(&self, slug: &str) -> Result<Row_> {
        self.archive
            .connection()
            .query_row(
                &format!(
                    "{SELECT_ACTIVE} AND (t.slug = ?1 OR t.display_name = ?1 COLLATE NOCASE)
                     ORDER BY t.slug = ?1 DESC, t.id LIMIT 1"
                ),
                params![slug.trim()],
                read_row,
            )
            .optional()?
            .ok_or_else(|| RhaiHostError::ToolNotFound(slug.to_owned()))
    }

    /// The widget with this slug, or else this title.
    ///
    /// # Errors
    /// [`RhaiHostError::ToolNotFound`] or [`RhaiHostError::Sqlite`].
    pub fn find(&self, slug: &str) -> Result<Widget> {
        self.row(slug).map(|(widget, _)| widget)
    }

    /// The newest `limit` widgets that have been put away.
    ///
    /// # Errors
    /// [`RhaiHostError::Sqlite`].
    pub fn stored(&self, limit: u32) -> Result<Vec<StoredWidget>> {
        let mut query = self.archive.connection().prepare(
            "SELECT t.id, t.display_name, t.description, t.updated_at, t.slug
             FROM tools t JOIN widgets w ON w.tool_id = t.id
             WHERE t.stage_kind = 'cold_storage' ORDER BY t.updated_at DESC, t.id DESC LIMIT ?1",
        )?;
        let rows = query.query_map(params![limit], |row| {
            Ok(StoredWidget {
                id: row.get(0)?,
                title: row.get(1)?,
                description: row.get(2)?,
                stored_at: row.get(3)?,
                slug: row.get(4)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// The widget put away last under `name`, its slug or its title.
    ///
    /// # Errors
    /// [`RhaiHostError::ToolNotFound`] or [`RhaiHostError::Sqlite`].
    pub fn find_stored(&self, name: &str) -> Result<StoredWidget> {
        let name = name.trim();
        self.stored(u32::MAX)?
            .into_iter()
            .find(|w| w.slug == name || w.title.eq_ignore_ascii_case(name))
            .ok_or_else(|| RhaiHostError::ToolNotFound(name.to_owned()))
    }

    /// Creates a temporary widget for the AI. The caller has checked the script.
    ///
    /// # Errors
    /// [`RhaiHostError::WidgetLimit`] when there are too many,
    /// [`RhaiHostError::ActiveSlugCollision`] when the name is taken, or a storage error.
    pub fn create(&self, new: NewWidget<'_>, now: DateTime<Utc>) -> Result<Widget> {
        let tx = self.begin()?;
        self.check_temporary()?;
        let title = title_of(new.title)?;
        let slug = normalize_package_name(&title).unwrap_or_else(|_| "widget".to_owned());
        let id = self.insert(&slug, &title, new.description, new.script, Origin::Ai)?;
        self.expire_at(id, Some(now + self.lifetime))?;
        tx.commit()?;
        self.find(&slug)
    }

    /// Adds the tool and widget records; the caller holds the transaction.
    fn insert(
        &self,
        slug: &str,
        title: &str,
        description: &str,
        script: &str,
        origin: Origin,
    ) -> Result<i64> {
        self.check_room()?;
        let description = clean_line(description, MAX_DESCRIPTION_CHARS);
        let description = if description.is_empty() {
            title
        } else {
            &description
        };
        let tool = self.archive.create_ephemeral(
            slug,
            title,
            description,
            ToolSurfaceMode::Desktop,
            script,
        )?;
        self.archive.connection().execute(
            "INSERT INTO widgets (tool_id, origin) VALUES (?1, ?2)",
            params![tool.id, origin.as_str()],
        )?;
        Ok(tool.id)
    }

    /// Whether there is room for another temporary widget of the AI's.
    fn check_temporary(&self) -> Result<()> {
        let active = self.active()?;
        let temporary = active
            .iter()
            .filter(|w| w.origin == Origin::Ai && !w.kept)
            .count();
        if temporary < MAX_AI_TEMPORARY {
            return Ok(());
        }
        Err(RhaiHostError::WidgetLimit(format!(
            "there are already {MAX_AI_TEMPORARY} temporary widgets; remove or change one, or \
             ask the user which to keep"
        )))
    }

    fn check_room(&self) -> Result<()> {
        if self.active()?.len() < MAX_WIDGETS {
            return Ok(());
        }
        Err(RhaiHostError::WidgetLimit(format!(
            "there are already {MAX_WIDGETS} widgets on the desktop"
        )))
    }

    /// Replaces a widget's script for the AI, keeping the old one for [`Self::undo`]. A kept
    /// widget's file changes with it, and the user can go back with [`Self::undo_ai`].
    ///
    /// # Errors
    /// As for [`Self::find`], or [`RhaiHostError::Io`].
    pub fn set_script(&self, slug: &str, script: &str, now: DateTime<Utc>) -> Result<()> {
        let tx = self.begin()?;
        let (widget, file) = self.row(slug)?;
        if widget.script != script {
            self.push_version(widget.id, &widget.script)?;
            self.replace_script(&widget, file.as_deref(), script, now)?;
            self.note_ai_change(&widget, script)?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Goes back to the script before the last [`Self::set_script`], for the AI.
    ///
    /// # Errors
    /// [`RhaiHostError::InvalidTransition`] when there is none.
    pub fn undo(&self, slug: &str, now: DateTime<Utc>) -> Result<()> {
        let tx = self.begin()?;
        let (widget, file) = self.row(slug)?;
        let connection = self.archive.connection();
        let (version, script): (i64, String) = connection
            .query_row(
                "SELECT id, script FROM widget_versions WHERE tool_id = ?1
                 ORDER BY id DESC LIMIT 1",
                params![widget.id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?
            .ok_or_else(|| {
                RhaiHostError::InvalidTransition(format!("{slug} has no earlier version"))
            })?;
        connection.execute(
            "DELETE FROM widget_versions WHERE id = ?1",
            params![version],
        )?;
        self.replace_script(&widget, file.as_deref(), &script, now)?;
        self.note_ai_change(&widget, &script)?;
        tx.commit()?;
        Ok(())
    }

    /// Remembers what a kept `widget` ran before the AI first changed it to `script`. However
    /// often the AI changes it, the user's version stays, unlike the ones [`Self::undo`] uses.
    fn note_ai_change(&self, widget: &Widget, script: &str) -> Result<()> {
        if widget.kept {
            self.archive.connection().execute(
                "UPDATE widgets SET before_ai = NULLIF(COALESCE(before_ai, ?1), ?2)
                 WHERE tool_id = ?3",
                params![widget.script, script, widget.id],
            )?;
        }
        Ok(())
    }

    /// Takes the script as it is for the user's own.
    fn accept(&self, id: i64) -> Result<()> {
        self.archive.connection().execute(
            "UPDATE widgets SET before_ai = NULL WHERE tool_id = ?1",
            params![id],
        )?;
        Ok(())
    }

    /// Brings back what a kept widget ran before the AI changed it.
    ///
    /// # Errors
    /// [`RhaiHostError::InvalidTransition`] when the AI has not changed it.
    pub fn undo_ai(&self, slug: &str, now: DateTime<Utc>) -> Result<()> {
        let tx = self.begin()?;
        let (widget, file) = self.row(slug)?;
        let script: Option<String> = self.archive.connection().query_row(
            "SELECT before_ai FROM widgets WHERE tool_id = ?1",
            params![widget.id],
            |row| row.get(0),
        )?;
        let script = script.ok_or_else(|| {
            RhaiHostError::InvalidTransition(format!("the AI has not changed {slug}"))
        })?;
        self.push_version(widget.id, &widget.script)?;
        self.replace_script(&widget, file.as_deref(), &script, now)?;
        self.accept(widget.id)?;
        tx.commit()?;
        Ok(())
    }

    fn replace_script(
        &self,
        widget: &Widget,
        file: Option<&str>,
        script: &str,
        now: DateTime<Utc>,
    ) -> Result<()> {
        self.archive
            .adapt_active(&widget.slug, &widget.description, script)?;
        self.set_error(widget.id, None)?;
        if !widget.kept {
            self.expire_at(widget.id, Some(now + self.lifetime))?;
        }
        if let Some(name) = file {
            folder::write(&self.folder, name, script, true)?;
        }
        Ok(())
    }

    fn push_version(&self, id: i64, script: &str) -> Result<()> {
        let connection = self.archive.connection();
        connection.execute(
            "INSERT INTO widget_versions (tool_id, script) VALUES (?1, ?2)",
            params![id, script],
        )?;
        connection.execute(
            "DELETE FROM widget_versions WHERE tool_id = ?1 AND id NOT IN
             (SELECT id FROM widget_versions WHERE tool_id = ?1 ORDER BY id DESC LIMIT ?2)",
            params![id, i64::try_from(MAX_VERSIONS).unwrap_or(i64::MAX)],
        )?;
        Ok(())
    }

    /// Changes the shown name. The slug and the file stay, so nothing that refers to them breaks.
    ///
    /// # Errors
    /// As for [`Self::find`], or [`RhaiHostError::InvalidIdentifier`] for an empty title.
    pub fn set_title(&self, slug: &str, title: &str) -> Result<()> {
        let id = self.find(slug)?.id;
        self.archive.connection().execute(
            "UPDATE tools SET display_name = ?1 WHERE id = ?2",
            params![title_of(title)?, id],
        )?;
        Ok(())
    }

    /// Keeps a temporary widget: it no longer expires and becomes a file in the folder.
    /// For a kept one it accepts what the AI changed since.
    ///
    /// # Errors
    /// As for [`Self::find`]; [`RhaiHostError::WidgetLimit`] if a different file has its name.
    pub fn keep(&self, slug: &str) -> Result<()> {
        let tx = self.begin()?;
        let (widget, _) = self.row(slug)?;
        if !widget.kept {
            let name = format!("{}.rhai", widget.slug);
            self.mark_kept(widget.id, &name)?;
            folder::write(&self.folder, &name, &widget.script, false)?;
        }
        self.accept(widget.id)?;
        tx.commit()?;
        Ok(())
    }

    fn mark_kept(&self, id: i64, file_name: &str) -> Result<()> {
        let stage = serde_json::to_string(&ToolStage::Pinned {
            surface: ToolSurfaceMode::Desktop,
        })?;
        let connection = self.archive.connection();
        connection.execute(
            "UPDATE tools SET stage_kind = 'pinned', stage_json = ?1, updated_at = ?2
             WHERE id = ?3",
            params![stage, Utc::now().to_rfc3339(), id],
        )?;
        connection.execute(
            "UPDATE widgets SET file_name = ?1, expires_at = NULL WHERE tool_id = ?2",
            params![file_name, id],
        )?;
        Ok(())
    }

    /// Puts a widget away: off the desktop and out of the folder, but restorable.
    ///
    /// # Errors
    /// As for [`Self::find`], or [`RhaiHostError::Io`].
    pub fn put_away(&self, slug: &str) -> Result<StoredWidget> {
        let tx = self.begin()?;
        let (widget, file) = self.row(slug)?;
        self.store_row(&widget)?;
        if let Some(name) = file {
            folder::remove(&self.folder, &name)?;
        }
        tx.commit()?;
        Ok(StoredWidget {
            id: widget.id,
            slug: widget.slug,
            title: widget.title,
            description: widget.description,
            stored_at: Utc::now().to_rfc3339(),
        })
    }

    fn store_row(&self, widget: &Widget) -> Result<()> {
        self.archive.move_to_cold_storage(&widget.slug)?;
        self.archive.connection().execute(
            "DELETE FROM tools WHERE id IN
             (SELECT t.id FROM tools t JOIN widgets w ON w.tool_id = t.id
              WHERE t.stage_kind = 'cold_storage' AND w.file_name IS NULL
              ORDER BY t.updated_at DESC, t.id DESC LIMIT -1 OFFSET ?1)",
            params![i64::try_from(MAX_STORED_TEMPORARY).unwrap_or(i64::MAX)],
        )?;
        Ok(())
    }

    /// Brings a stored widget back as a temporary one behind the windows, with what it had
    /// stored. If its name is in use by now it gets a number.
    ///
    /// # Errors
    /// [`RhaiHostError::ToolNotFound`] for an unknown id, [`RhaiHostError::InvalidTransition`]
    /// if it is not stored, [`RhaiHostError::WidgetLimit`] if the desktop is full.
    pub fn restore(&self, id: i64, now: DateTime<Utc>) -> Result<Widget> {
        let tx = self.begin()?;
        self.check_room()?;
        let tool = self
            .archive
            .get_by_id(id)?
            .filter(|tool| tool.surface_mode == ToolSurfaceMode::Desktop)
            .ok_or_else(|| RhaiHostError::ToolNotFound(format!("stored widget {id}")))?;
        let by_ai: bool = self.archive.connection().query_row(
            "SELECT origin = ?1 FROM widgets WHERE tool_id = ?2",
            params![Origin::Ai.as_str(), id],
            |row| row.get(0),
        )?;
        if by_ai {
            self.check_temporary()?;
        }
        let slug = self.free_slug(&tool.slug)?;
        self.archive.restore_from_cold_storage(id, Some(&slug))?;
        self.archive.connection().execute(
            "UPDATE widgets SET file_name = NULL, error = NULL, before_ai = NULL, on_top = 0
             WHERE tool_id = ?1",
            params![id],
        )?;
        self.expire_at(id, Some(now + self.lifetime))?;
        tx.commit()?;
        self.find(&slug)
    }

    /// `slug`, or with the first number that makes it unused.
    fn free_slug(&self, slug: &str) -> Result<String> {
        let mut candidate = slug.to_owned();
        for n in 2_u32.. {
            if self.archive.find_active_by_slug(&candidate)?.is_none() {
                break;
            }
            candidate = format!("{slug}-{n}");
        }
        Ok(candidate)
    }

    /// Deletes a widget's script for good, leaving a concept card of what it was for.
    ///
    /// # Errors
    /// As for [`Self::put_away`].
    pub fn forget(&self, slug: &str) -> Result<()> {
        let tx = self.begin()?;
        let (widget, file) = self.row(slug)?;
        let card = ConceptCard {
            summary: format!("{}: {}", widget.title, widget.description),
            useful_feeds: STATE_FIELDS
                .iter()
                .filter(|(path, _)| widget.script.contains(path))
                .map(|(path, _)| (*path).to_owned())
                .collect(),
            lessons: Vec::new(),
        };
        self.archive.forget_and_compost(&widget.slug, card)?;
        if let Some(name) = file {
            folder::remove(&self.folder, &name)?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Puts away the temporary widgets whose time is up. Returns when the next one is due.
    ///
    /// # Errors
    /// [`RhaiHostError::Sqlite`].
    pub fn put_away_expired(&self, now: DateTime<Utc>) -> Result<Option<DateTime<Utc>>> {
        let mut next: Option<DateTime<Utc>> = None;
        for widget in self.active()? {
            match widget.expires_at {
                Some(at) if at <= now => {
                    self.put_away(&widget.slug)?;
                }
                Some(at) => next = Some(next.map_or(at, |n| n.min(at))),
                None => {}
            }
        }
        Ok(next)
    }

    fn expire_at(&self, id: i64, at: Option<DateTime<Utc>>) -> Result<()> {
        self.archive.connection().execute(
            "UPDATE widgets SET expires_at = ?1 WHERE tool_id = ?2",
            params![at.map(|at| at.to_rfc3339()), id],
        )?;
        Ok(())
    }

    /// Floats a widget above windows, or puts it back on the desktop.
    ///
    /// # Errors
    /// [`RhaiHostError::Sqlite`].
    pub fn set_on_top(&self, id: i64, on_top: bool) -> Result<()> {
        self.archive.connection().execute(
            "UPDATE widgets SET on_top = ?1 WHERE tool_id = ?2",
            params![on_top, id],
        )?;
        Ok(())
    }

    /// Remembers what a widget stored.
    ///
    /// # Errors
    /// [`RhaiHostError::Sqlite`].
    pub fn set_storage(&self, id: i64, storage: &WidgetStorage) -> Result<()> {
        self.archive.connection().execute(
            "UPDATE widgets SET storage = ?1 WHERE tool_id = ?2",
            params![storage.to_json(), id],
        )?;
        Ok(())
    }

    /// Records why a widget is failing on the desktop, or that it works again. The reason is cut
    /// to [`brief`] text: a script chooses it.
    ///
    /// # Errors
    /// [`RhaiHostError::Sqlite`].
    pub fn set_error(&self, id: i64, error: Option<&str>) -> Result<()> {
        self.archive.connection().execute(
            "UPDATE widgets SET error = ?1 WHERE tool_id = ?2",
            params![error.map(brief), id],
        )?;
        Ok(())
    }

    /// Where widget `id` was last put on `output`.
    ///
    /// # Errors
    /// [`RhaiHostError::Sqlite`].
    pub fn place(&self, id: i64, output: &str) -> Result<Option<Place>> {
        Ok(self
            .archive
            .connection()
            .query_row(
                "SELECT x, y FROM widget_places WHERE tool_id = ?1 AND output = ?2",
                params![id, output],
                |row| {
                    Ok(Place {
                        x: row.get(0)?,
                        y: row.get(1)?,
                    })
                },
            )
            .optional()?)
    }

    /// Remembers where widget `id` is on `output`.
    ///
    /// # Errors
    /// [`RhaiHostError::Sqlite`].
    pub fn set_place(&self, id: i64, output: &str, place: Place) -> Result<()> {
        self.archive.connection().execute(
            "INSERT INTO widget_places (tool_id, output, x, y) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (tool_id, output) DO UPDATE SET x = excluded.x, y = excluded.y",
            params![id, output, place.x, place.y],
        )?;
        Ok(())
    }

    /// Brings the archive in line with the folder; see the module docs.
    ///
    /// # Errors
    /// [`RhaiHostError::Io`] if the folder cannot be read (nothing changes then), or
    /// [`RhaiHostError::Sqlite`].
    pub fn sync_folder(&self) -> Result<()> {
        let tx = self.begin()?;
        let rows = self.rows()?;
        let kept = |name: &str| {
            rows.iter()
                .find(|(_, file)| file.as_deref() == Some(name))
                .map(|(widget, _)| widget)
        };
        let Some(files) = folder::read(&self.folder)? else {
            // The whole folder is gone, which nobody does to remove one widget: put it back.
            for (widget, file) in &rows {
                if let Some(name) = file {
                    folder::write(&self.folder, name, &widget.script, false)?;
                }
            }
            tx.commit()?;
            return Ok(());
        };
        for file in &files {
            let Some(script) = &file.script else {
                tracing::warn!(name = %file.name, "ignoring a widget file that is not a readable script");
                continue;
            };
            match kept(&file.name) {
                Some(widget) if widget.script != *script => {
                    self.push_version(widget.id, &widget.script)?;
                    self.replace_script(widget, None, script, Utc::now())?;
                    self.accept(widget.id)?;
                }
                Some(_) => {}
                None => self.adopt(file, script, &rows)?,
            }
        }
        for (widget, file) in &rows {
            if let Some(name) = file
                && !files.iter().any(|f| f.name == *name)
            {
                self.store_row(widget)?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Makes a kept widget of a new file in the folder.
    fn adopt(&self, file: &ScriptFile, script: &str, rows: &[Row_]) -> Result<()> {
        let stem = file.name.trim_end_matches(".rhai");
        let slug = normalize_package_name(stem).unwrap_or_else(|_| "widget".to_owned());
        // Keeping a widget was cut short after the file was written.
        if let Some((widget, _)) = rows
            .iter()
            .find(|(w, _)| !w.kept && w.slug == slug && w.script == script)
        {
            return self.mark_kept(widget.id, &file.name);
        }
        let title = title_of(stem).unwrap_or_else(|_| "Widget".to_owned());
        let slug = self.free_slug(&slug)?;
        match self.insert(&slug, &title, "", script, Origin::User) {
            Ok(id) => self.mark_kept(id, &file.name),
            Err(RhaiHostError::WidgetLimit(why)) => {
                tracing::warn!(name = %file.name, why, "not showing a widget file");
                Ok(())
            }
            Err(err) => Err(err),
        }
    }
}

fn title_of(title: &str) -> Result<String> {
    let title = clean_line(title, MAX_TITLE_CHARS);
    if title.is_empty() {
        return Err(RhaiHostError::InvalidIdentifier(
            "a widget needs a name".to_owned(),
        ));
    }
    Ok(title)
}

fn read_row(row: &Row<'_>) -> rusqlite::Result<Row_> {
    let origin: String = row.get(6)?;
    let storage: String = row.get(8)?;
    let expires_at: Option<String> = row.get(10)?;
    let widget = Widget {
        id: row.get(0)?,
        slug: row.get(1)?,
        title: row.get(2)?,
        description: row.get(3)?,
        script: row.get(4)?,
        kept: row.get(5)?,
        origin: if origin == Origin::User.as_str() {
            Origin::User
        } else {
            Origin::Ai
        },
        on_top: row.get(7)?,
        storage: WidgetStorage::from_json(&storage),
        error: row.get(9)?,
        expires_at: expires_at
            .and_then(|at| DateTime::parse_from_rfc3339(&at).ok())
            .map(|at| at.with_timezone(&Utc)),
        changed_by_ai: row.get(12)?,
    };
    let file: Option<String> = row.get(11)?;
    Ok((widget, file))
}
