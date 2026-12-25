//! SQLite-backed Quiet Tool Archive implementing Trellis Desktop's organic
//! **"Software Is Just a Tool"** lifecycle:
//!
//! - **Ephemeral Sprout** (`ToolStage::Ephemeral`): On-demand Rhai tool (e.g., a Slide-Out
//!   status monitor) tracked quietly in SQLite without cluttering menus or projects.
//! - **Recall & Adapt:** Summoning and adapting a tool increments `recall_count` and
//!   `adaptation_count`. Once usage crosses [`DEFAULT_GRADUATION_THRESHOLD`], Trellis
//!   surfaces a gentle graduation suggestion (*"did you want to make it a permanent feature?"*).
//! - **Cold Storage (`ToolStage::ColdStorage`):** Preserves the tool's full Rhai source in the
//!   reference database while **freeing its active slug** so creating a brand-new tool with
//!   the same name (e.g., another `"status-monitor"`) causes zero confusion.
//! - **Forget / Compost:** Permanently deletes the tool's source code while retaining a
//!   distilled [`ConceptCard`] in `concept_cards` so architectural lessons survive for a
//!   future rebuild.
//! - **Graduate to Standalone Project:** Transitions the tool to `ToolStage::GraduatedProject`
//!   and scaffolds a clean standalone Rust + `egui` project directory (e.g., *Rusty Window*)
//!   ready to `git init`.

use std::fs;
use std::path::{Path, PathBuf};

use chrono::Utc;
use rusqlite::{Connection, OptionalExtension as _, params};
use serde::{Deserialize, Serialize};
use trellis_proto::tool_lifecycle::{ConceptCard, ToolStage, ToolSurfaceMode};

use crate::error::{Result, RhaiHostError};

/// Combined `recall_count + adaptation_count` threshold at which Trellis suggests graduating
/// an ephemeral tool into a permanent standalone Rust + `egui` project.
pub const DEFAULT_GRADUATION_THRESHOLD: u32 = 3;

/// How long to wait for another process that is writing to the archive.
const BUSY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);

/// Persistent record of a live, cold-stored, or graduated Rhai tool in SQLite.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchivedTool {
    /// Stable SQLite row identifier.
    pub id: i64,
    /// Human-readable slug (unique among active tools; preserved historically in Cold Storage).
    pub slug: String,
    /// Human-readable display title (e.g., `"System Status Monitor"`).
    pub display_name: String,
    /// Concise summary of what this tool does.
    pub description: String,
    /// Current organic lifecycle stage (matches `trellis_proto::ToolStage` verbatim).
    pub stage: ToolStage,
    /// Preferred UI presentation mode (`SlideOut`, `Scratchpad`, `BarWidget`, `Window`).
    pub surface_mode: ToolSurfaceMode,
    /// Stored Rhai source code.
    pub rhai_source: String,
    /// Number of times the user summoned this tool.
    pub recall_count: u32,
    /// Number of times the user adapted this tool to new requirements.
    pub adaptation_count: u32,
    /// Standalone project/repository name if graduated (e.g., `"rusty-window"`).
    pub graduation_repo_name: Option<String>,
    /// RFC 3339 creation timestamp.
    pub created_at: String,
    /// RFC 3339 last-updated timestamp.
    pub updated_at: String,
}

impl ArchivedTool {
    /// Returns `true` if cumulative recalls + adaptations meet the graduation suggestion threshold.
    #[must_use]
    pub const fn should_suggest_graduation(&self) -> bool {
        matches!(
            self.stage,
            ToolStage::Ephemeral { .. } | ToolStage::Pinned { .. }
        ) && self.recall_count.saturating_add(self.adaptation_count) >= DEFAULT_GRADUATION_THRESHOLD
    }
}

/// Result returned when adapting an active tool to a new role.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdaptationOutcome {
    /// Updated tool record.
    pub tool: ArchivedTool,
    /// `true` when usage crosses [`DEFAULT_GRADUATION_THRESHOLD`] and Trellis should offer
    /// graduating the tool into a permanent standalone project.
    pub suggest_graduation: bool,
}

/// Summary of a newly scaffolded standalone Rust + `egui` project directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GraduatedScaffold {
    /// Updated tool record in `ToolStage::GraduatedProject`.
    pub tool: ArchivedTool,
    /// Normalized Cargo package / repo slug (e.g., `"rusty-window"`).
    pub package_name: String,
    /// Directory where the standalone project files were created.
    pub project_dir: PathBuf,
    /// Files generated inside `project_dir`.
    pub generated_files: Vec<PathBuf>,
}

/// Combined results from searching the Quiet Tool Archive reference database.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReferenceSearchResult {
    /// Matching tools currently preserved in [`ToolStage::ColdStorage`].
    pub cold_storage_tools: Vec<ArchivedTool>,
    /// Matching distilled [`ConceptCard`]s from previously forgotten/composted tools.
    pub concept_cards: Vec<ConceptCard>,
}

/// SQLite-backed Quiet Tool Archive store.
pub struct ToolArchiveStore {
    conn: Connection,
}

impl ToolArchiveStore {
    /// Opens or creates the SQLite Quiet Tool Archive at `db_path`.
    ///
    /// # Errors
    ///
    /// Returns [`RhaiHostError::Io`] or [`RhaiHostError::Sqlite`].
    pub fn open(db_path: &Path) -> Result<Self> {
        if let Some(parent) = db_path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent).map_err(|source| RhaiHostError::Io {
                path: parent.to_path_buf(),
                source,
            })?;
        }
        let conn = Connection::open(db_path)?;
        // The widget host and the AI's tools open the same archive.
        conn.busy_timeout(BUSY_TIMEOUT)?;
        let store = Self { conn };
        store.init_schema()?;
        Ok(store)
    }

    /// Opens an isolated in-memory SQLite archive (ideal for tests and ephemeral sandboxes).
    ///
    /// # Errors
    ///
    /// Returns [`RhaiHostError::Sqlite`].
    pub fn open_in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory()?;
        let store = Self { conn };
        store.init_schema()?;
        Ok(store)
    }

    /// The database, for the modules that keep more about a tool than this one does.
    pub(crate) const fn connection(&self) -> &Connection {
        &self.conn
    }

    fn init_schema(&self) -> Result<()> {
        self.conn.execute_batch(
            "PRAGMA foreign_keys = ON;
             CREATE TABLE IF NOT EXISTS tools (
                 id                   INTEGER PRIMARY KEY AUTOINCREMENT,
                 slug                 TEXT NOT NULL,
                 display_name         TEXT NOT NULL,
                 description          TEXT NOT NULL,
                 stage_kind           TEXT NOT NULL,
                 stage_json           TEXT NOT NULL,
                 surface_mode         TEXT NOT NULL,
                 rhai_source          TEXT NOT NULL,
                 recall_count         INTEGER NOT NULL DEFAULT 0,
                 adaptation_count     INTEGER NOT NULL DEFAULT 0,
                 graduation_repo_name TEXT,
                 created_at           TEXT NOT NULL,
                 updated_at           TEXT NOT NULL
             );
             CREATE UNIQUE INDEX IF NOT EXISTS idx_tools_active_slug
                 ON tools(slug)
                 WHERE stage_kind IN ('ephemeral', 'pinned');
             CREATE TABLE IF NOT EXISTS concept_cards (
                 id                INTEGER PRIMARY KEY AUTOINCREMENT,
                 slug              TEXT NOT NULL,
                 summary           TEXT NOT NULL,
                 useful_feeds_json TEXT NOT NULL,
                 lessons_json      TEXT NOT NULL,
                 composted_at      TEXT NOT NULL
             );",
        )?;
        Ok(())
    }

    /// Registers a new ephemeral Rhai tool with a unique active `slug`.
    ///
    /// # Errors
    ///
    /// Returns [`RhaiHostError::InvalidIdentifier`], [`RhaiHostError::ActiveSlugCollision`],
    /// [`RhaiHostError::Json`], or [`RhaiHostError::Sqlite`].
    pub fn create_ephemeral(
        &self,
        slug: &str,
        display_name: &str,
        description: &str,
        surface_mode: ToolSurfaceMode,
        rhai_source: &str,
    ) -> Result<ArchivedTool> {
        let clean_slug = validate_slug(slug)?;
        let clean_name = validate_non_empty(display_name, "display_name")?;
        let clean_desc = validate_non_empty(description, "description")?;

        if self.find_active_by_slug(&clean_slug)?.is_some() {
            return Err(RhaiHostError::ActiveSlugCollision { slug: clean_slug });
        }

        let now = Utc::now().to_rfc3339();
        let stage = ToolStage::Ephemeral {
            surface: surface_mode,
        };
        let stage_json = serde_json::to_string(&stage)?;
        let surface_str = surface_to_str(surface_mode);

        self.conn.execute(
            "INSERT INTO tools (slug, display_name, description, stage_kind, stage_json, surface_mode, rhai_source, created_at, updated_at)
             VALUES (?1, ?2, ?3, 'ephemeral', ?4, ?5, ?6, ?7, ?7)",
            params![
                clean_slug,
                clean_name,
                clean_desc,
                stage_json,
                surface_str,
                rhai_source,
                now
            ],
        )?;
        let id = self.conn.last_insert_rowid();
        self.get_by_id(id)?
            .ok_or_else(|| RhaiHostError::ToolNotFound(format!("id={id}")))
    }

    /// Summons an active tool by `slug`, incrementing its `recall_count`.
    ///
    /// # Errors
    ///
    /// Returns [`RhaiHostError::ToolNotFound`] if no active tool owns `slug`.
    pub fn summon_active(&self, slug: &str) -> Result<ArchivedTool> {
        let clean_slug = validate_slug(slug)?;
        let existing = self
            .find_active_by_slug(&clean_slug)?
            .ok_or_else(|| RhaiHostError::ToolNotFound(clean_slug.clone()))?;
        let now = Utc::now().to_rfc3339();
        self.conn.execute(
            "UPDATE tools SET recall_count = recall_count + 1, updated_at = ?1 WHERE id = ?2",
            params![now, existing.id],
        )?;
        self.get_by_id(existing.id)?
            .ok_or_else(|| RhaiHostError::ToolNotFound(clean_slug))
    }

    /// Adapts an active tool to a new role or extended feature set, incrementing
    /// `adaptation_count` and reporting whether graduation should be suggested.
    ///
    /// # Errors
    ///
    /// Returns [`RhaiHostError::ToolNotFound`] or [`RhaiHostError::InvalidIdentifier`].
    pub fn adapt_active(
        &self,
        slug: &str,
        new_description: &str,
        new_rhai_source: &str,
    ) -> Result<AdaptationOutcome> {
        let clean_slug = validate_slug(slug)?;
        let clean_desc = validate_non_empty(new_description, "description")?;
        let existing = self
            .find_active_by_slug(&clean_slug)?
            .ok_or_else(|| RhaiHostError::ToolNotFound(clean_slug.clone()))?;
        let now = Utc::now().to_rfc3339();
        self.conn.execute(
            "UPDATE tools
             SET description = ?1, rhai_source = ?2, adaptation_count = adaptation_count + 1, updated_at = ?3
             WHERE id = ?4",
            params![clean_desc, new_rhai_source, now, existing.id],
        )?;
        let tool = self
            .get_by_id(existing.id)?
            .ok_or_else(|| RhaiHostError::ToolNotFound(clean_slug))?;
        let suggest_graduation = tool.should_suggest_graduation();
        Ok(AdaptationOutcome {
            tool,
            suggest_graduation,
        })
    }

    /// Moves an active tool into [`ToolStage::ColdStorage`], preserving its full Rhai code in
    /// the reference database while immediately freeing its active slug for new tools.
    ///
    /// # Errors
    ///
    /// Returns [`RhaiHostError::ToolNotFound`] if no active tool owns `slug`.
    pub fn move_to_cold_storage(&self, slug: &str) -> Result<ArchivedTool> {
        let clean_slug = validate_slug(slug)?;
        let existing = self
            .find_active_by_slug(&clean_slug)?
            .ok_or_else(|| RhaiHostError::ToolNotFound(clean_slug.clone()))?;
        let now = Utc::now().to_rfc3339();
        let stage = ToolStage::ColdStorage {
            archive_ref: format!("sqlite:tools/{}", existing.id),
        };
        let stage_json = serde_json::to_string(&stage)?;
        self.conn.execute(
            "UPDATE tools SET stage_kind = 'cold_storage', stage_json = ?1, updated_at = ?2 WHERE id = ?3",
            params![stage_json, now, existing.id],
        )?;
        self.get_by_id(existing.id)?
            .ok_or_else(|| RhaiHostError::ToolNotFound(clean_slug))
    }

    /// Restores a cold-stored tool by `id` back into active duty (`ToolStage::Ephemeral`),
    /// optionally assigning a new `target_slug` to avoid colliding with a current active tool.
    ///
    /// # Errors
    ///
    /// Returns [`RhaiHostError::ToolNotFound`], [`RhaiHostError::InvalidTransition`], or
    /// [`RhaiHostError::ActiveSlugCollision`].
    pub fn restore_from_cold_storage(
        &self,
        id: i64,
        target_slug: Option<&str>,
    ) -> Result<ArchivedTool> {
        let existing = self
            .get_by_id(id)?
            .ok_or_else(|| RhaiHostError::ToolNotFound(format!("id={id}")))?;
        if !matches!(existing.stage, ToolStage::ColdStorage { .. }) {
            return Err(RhaiHostError::InvalidTransition(format!(
                "tool id={id} is in stage {:?}, expected ColdStorage",
                existing.stage
            )));
        }
        let next_slug = match target_slug {
            Some(s) => validate_slug(s)?,
            None => existing.slug,
        };
        if self.find_active_by_slug(&next_slug)?.is_some() {
            return Err(RhaiHostError::ActiveSlugCollision { slug: next_slug });
        }

        let now = Utc::now().to_rfc3339();
        let stage = ToolStage::Ephemeral {
            surface: existing.surface_mode,
        };
        let stage_json = serde_json::to_string(&stage)?;
        self.conn.execute(
            "UPDATE tools SET slug = ?1, stage_kind = 'ephemeral', stage_json = ?2, updated_at = ?3 WHERE id = ?4",
            params![next_slug, stage_json, now, id],
        )?;
        self.get_by_id(id)?
            .ok_or_else(|| RhaiHostError::ToolNotFound(format!("id={id}")))
    }

    /// Permanently deletes an active tool's source code while retaining its distilled
    /// [`ConceptCard`] in `concept_cards` for future rebuilds.
    ///
    /// # Errors
    ///
    /// Returns [`RhaiHostError::ToolNotFound`], [`RhaiHostError::Json`], or
    /// [`RhaiHostError::Sqlite`].
    pub fn forget_and_compost(&self, slug: &str, card: ConceptCard) -> Result<ConceptCard> {
        let clean_slug = validate_slug(slug)?;
        let existing = self
            .find_active_by_slug(&clean_slug)?
            .ok_or_else(|| RhaiHostError::ToolNotFound(clean_slug.clone()))?;
        self.compost(existing.id, &clean_slug, &card)?;
        Ok(card)
    }

    /// Deletes the tool `id` in whatever stage, leaving `card` under `slug`.
    pub(crate) fn compost(&self, id: i64, slug: &str, card: &ConceptCard) -> Result<()> {
        let now = Utc::now().to_rfc3339();
        let feeds_json = serde_json::to_string(&card.useful_feeds)?;
        let lessons_json = serde_json::to_string(&card.lessons)?;
        self.conn.execute(
            "INSERT INTO concept_cards (slug, summary, useful_feeds_json, lessons_json, composted_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![slug, card.summary, feeds_json, lessons_json, now],
        )?;
        self.conn
            .execute("DELETE FROM tools WHERE id = ?1", params![id])?;
        Ok(())
    }

    /// Graduates an active tool into a standalone Rust + `egui` project scaffold (for example
    /// *"Rusty Window"*), writing `Cargo.toml`, `src/main.rs`, `README.md`, and
    /// `ATTRIBUTION.md` into `target_dir` and marking the archive record as
    /// [`ToolStage::GraduatedProject`].
    ///
    /// # Errors
    ///
    /// Returns [`RhaiHostError::ToolNotFound`], [`RhaiHostError::InvalidIdentifier`],
    /// [`RhaiHostError::TargetDirNotEmpty`], [`RhaiHostError::Io`], or
    /// [`RhaiHostError::Sqlite`].
    pub fn graduate_to_project(
        &self,
        slug: &str,
        project_name: &str,
        target_dir: &Path,
    ) -> Result<GraduatedScaffold> {
        let clean_slug = validate_slug(slug)?;
        let clean_display = validate_non_empty(project_name, "project_name")?;
        let package_name = normalize_package_name(&clean_display)?;

        let existing = self
            .find_active_by_slug(&clean_slug)?
            .ok_or_else(|| RhaiHostError::ToolNotFound(clean_slug.clone()))?;

        ensure_empty_or_missing_dir(target_dir)?;
        let generated_files = write_graduated_scaffold_files(
            target_dir,
            &package_name,
            &clean_display,
            &clean_slug,
            &existing,
        )?;

        let now = Utc::now().to_rfc3339();
        let stage = ToolStage::GraduatedProject {
            repo_path: target_dir.display().to_string(),
            surface: existing.surface_mode,
        };
        let stage_json = serde_json::to_string(&stage)?;
        self.conn.execute(
            "UPDATE tools
             SET stage_kind = 'graduated_project', stage_json = ?1, graduation_repo_name = ?2, updated_at = ?3
             WHERE id = ?4",
            params![stage_json, package_name, now, existing.id],
        )?;

        let tool = self
            .get_by_id(existing.id)?
            .ok_or_else(|| RhaiHostError::ToolNotFound(clean_slug))?;

        Ok(GraduatedScaffold {
            tool,
            package_name,
            project_dir: target_dir.to_path_buf(),
            generated_files,
        })
    }

    /// Searches Cold Storage tools and composted [`ConceptCard`]s by case-insensitive keyword.
    ///
    /// Strictly blocked when `privacy_active == true` so private sessions never query or leak
    /// archive history into AI context.
    ///
    /// # Errors
    ///
    /// Returns [`RhaiHostError::BlockedByPrivacyBlackout`], [`RhaiHostError::Sqlite`], or
    /// [`RhaiHostError::Json`].
    pub fn search_reference_db(
        &self,
        query: &str,
        privacy_active: bool,
    ) -> Result<ReferenceSearchResult> {
        if privacy_active {
            return Err(RhaiHostError::BlockedByPrivacyBlackout);
        }
        let pattern = format!("%{}%", query.trim().to_lowercase());

        let mut tool_stmt = self.conn.prepare(
            "SELECT id, slug, display_name, description, stage_json, surface_mode, rhai_source,
                    recall_count, adaptation_count, graduation_repo_name, created_at, updated_at
             FROM tools
             WHERE stage_kind = 'cold_storage'
               AND (lower(slug) LIKE ?1 OR lower(display_name) LIKE ?1 OR lower(description) LIKE ?1)
             ORDER BY updated_at DESC",
        )?;
        let cold_storage_tools = tool_stmt
            .query_map(params![pattern], row_to_tool)?
            .collect::<std::result::Result<Vec<_>, _>>()?;

        let mut card_stmt = self.conn.prepare(
            "SELECT summary, useful_feeds_json, lessons_json
             FROM concept_cards
             WHERE lower(slug) LIKE ?1 OR lower(summary) LIKE ?1
             ORDER BY composted_at DESC",
        )?;
        let mut concept_cards = Vec::new();
        let rows = card_stmt.query_map(params![pattern], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })?;
        for row in rows {
            let (summary, feeds_s, lessons_s) = row?;
            concept_cards.push(ConceptCard {
                summary,
                useful_feeds: serde_json::from_str(&feeds_s)?,
                lessons: serde_json::from_str(&lessons_s)?,
            });
        }

        Ok(ReferenceSearchResult {
            cold_storage_tools,
            concept_cards,
        })
    }

    /// Looks up the currently active (`Ephemeral` or `Pinned`) tool owning `slug`, if any.
    ///
    /// # Errors
    ///
    /// Returns [`RhaiHostError::Sqlite`].
    pub fn find_active_by_slug(&self, slug: &str) -> Result<Option<ArchivedTool>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, slug, display_name, description, stage_json, surface_mode, rhai_source,
                    recall_count, adaptation_count, graduation_repo_name, created_at, updated_at
             FROM tools
             WHERE slug = ?1 AND stage_kind IN ('ephemeral', 'pinned')
             LIMIT 1",
        )?;
        Ok(stmt.query_row(params![slug], row_to_tool).optional()?)
    }

    /// Looks up any tool record by primary key `id`.
    ///
    /// # Errors
    ///
    /// Returns [`RhaiHostError::Sqlite`].
    pub fn get_by_id(&self, id: i64) -> Result<Option<ArchivedTool>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, slug, display_name, description, stage_json, surface_mode, rhai_source,
                    recall_count, adaptation_count, graduation_repo_name, created_at, updated_at
             FROM tools
             WHERE id = ?1",
        )?;
        Ok(stmt.query_row(params![id], row_to_tool).optional()?)
    }
}

fn ensure_empty_or_missing_dir(target_dir: &Path) -> Result<()> {
    if target_dir.exists() {
        let mut entries = fs::read_dir(target_dir).map_err(|source| RhaiHostError::Io {
            path: target_dir.to_path_buf(),
            source,
        })?;
        if entries.next().is_some() {
            return Err(RhaiHostError::TargetDirNotEmpty {
                path: target_dir.to_path_buf(),
            });
        }
    }
    Ok(())
}

fn write_graduated_scaffold_files(
    target_dir: &Path,
    package_name: &str,
    display_name: &str,
    slug: &str,
    existing: &ArchivedTool,
) -> Result<Vec<PathBuf>> {
    let src_dir = target_dir.join("src");
    fs::create_dir_all(&src_dir).map_err(|source| RhaiHostError::Io {
        path: src_dir.clone(),
        source,
    })?;

    let cargo_path = target_dir.join("Cargo.toml");
    let main_path = src_dir.join("main.rs");
    let readme_path = target_dir.join("README.md");
    let attribution_path = target_dir.join("ATTRIBUTION.md");

    // User-controlled text is never spliced raw into generated code: TOML values go through
    // the `toml` serializer and Rust gets a `{:?}` string literal plus a comment-safe copy.
    let cargo_toml = format!(
        "[package]\nname = {name}\nversion = \"0.1.0\"\nedition = \"2024\"\nlicense = \"MIT\"\ndescription = {desc}\n\n[dependencies]\neframe = \"0.37\"\negui = \"0.37\"\n",
        name = toml_string(package_name),
        desc = toml_string(&existing.description),
    );
    let main_rs = format!(
        "//! {title} — graduated from Trellis Desktop ephemeral sprout `{slug}`.\n\n/// Original prototype description.\nconst ORIGINAL_DESCRIPTION: &str = {desc_literal:?};\n\nfn main() {{\n    // Original prototype description: {desc_comment}\n    println!(\"{{ORIGINAL_DESCRIPTION}}\");\n}}\n",
        title = sanitize_for_line_comment(display_name),
        slug = sanitize_for_line_comment(slug),
        desc_literal = existing.description,
        desc_comment = sanitize_for_line_comment(&existing.description),
    );
    let readme_md = format!(
        "# {display_name}\n\nGraduated from Trellis Desktop ephemeral sprout `{slug}`.\n\n## Purpose\n\n{desc}\n\n## Prototype Rhai Source\n\n```rhai\n{src}\n```\n",
        desc = existing.description,
        src = existing.rhai_source
    );
    let attribution_md = format!(
        "# Attribution\n\nGraduated from Trellis Desktop (`MIT`) ephemeral sprout `{slug}`.\n"
    );

    for (path, content) in [
        (&cargo_path, cargo_toml),
        (&main_path, main_rs),
        (&readme_path, readme_md),
        (&attribution_path, attribution_md),
    ] {
        fs::write(path, content).map_err(|source| RhaiHostError::Io {
            path: path.clone(),
            source,
        })?;
    }

    Ok(vec![cargo_path, main_path, readme_path, attribution_path])
}

/// Renders `value` as a correctly escaped TOML string value (quotes included).
fn toml_string(value: &str) -> String {
    toml::Value::String(value.to_owned()).to_string()
}

/// Makes `value` safe to embed in a Rust `//` / `//!` line comment.
///
/// Newlines would terminate the comment and let the remainder be compiled as code, bare
/// carriage returns are rejected in doc comments, and bidirectional overrides can make code
/// render differently than it compiles ("Trojan Source"). All control characters, Unicode
/// line/paragraph separators, and bidi controls are replaced with a space.
#[must_use]
pub fn sanitize_for_line_comment(value: &str) -> String {
    value
        .chars()
        .map(|ch| {
            if ch.is_control()
                || matches!(
                    ch,
                    '\u{2028}' | '\u{2029}' | '\u{200e}' | '\u{200f}' | '\u{061c}'
                )
                || ('\u{202a}'..='\u{202e}').contains(&ch)
                || ('\u{2066}'..='\u{2069}').contains(&ch)
            {
                ' '
            } else {
                ch
            }
        })
        .collect()
}

fn row_to_tool(row: &rusqlite::Row<'_>) -> rusqlite::Result<ArchivedTool> {
    let stage_json: String = row.get(4)?;
    let surface_s: String = row.get(5)?;
    let surface_mode = str_to_surface(&surface_s);
    let stage: ToolStage = serde_json::from_str(&stage_json).unwrap_or(ToolStage::Ephemeral {
        surface: surface_mode,
    });
    let recall_i64: i64 = row.get(7)?;
    let adapt_i64: i64 = row.get(8)?;
    Ok(ArchivedTool {
        id: row.get(0)?,
        slug: row.get(1)?,
        display_name: row.get(2)?,
        description: row.get(3)?,
        stage,
        surface_mode,
        rhai_source: row.get(6)?,
        recall_count: u32::try_from(recall_i64).unwrap_or(0),
        adaptation_count: u32::try_from(adapt_i64).unwrap_or(0),
        graduation_repo_name: row.get(9)?,
        created_at: row.get(10)?,
        updated_at: row.get(11)?,
    })
}

const fn surface_to_str(mode: ToolSurfaceMode) -> &'static str {
    match mode {
        ToolSurfaceMode::SlideOut => "slide_out",
        ToolSurfaceMode::Scratchpad => "scratchpad",
        ToolSurfaceMode::BarWidget => "bar_widget",
        ToolSurfaceMode::Window => "window",
        ToolSurfaceMode::Desktop => "desktop",
    }
}

fn str_to_surface(s: &str) -> ToolSurfaceMode {
    match s {
        "scratchpad" => ToolSurfaceMode::Scratchpad,
        "bar_widget" => ToolSurfaceMode::BarWidget,
        "window" => ToolSurfaceMode::Window,
        "desktop" => ToolSurfaceMode::Desktop,
        _ => ToolSurfaceMode::SlideOut,
    }
}

fn validate_non_empty(value: &str, label: &str) -> Result<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(RhaiHostError::InvalidIdentifier(format!(
            "{label} cannot be empty"
        )));
    }
    Ok(trimmed.to_owned())
}

fn validate_slug(raw: &str) -> Result<String> {
    let slug = raw.trim().to_ascii_lowercase();
    if slug.is_empty()
        || !slug
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
    {
        return Err(RhaiHostError::InvalidIdentifier(format!(
            "slug '{raw}' must be non-empty lowercase ASCII alphanumeric, '-', or '_'"
        )));
    }
    Ok(slug)
}

/// Normalizes a human project title (e.g., `"Rusty Window"`) into a Cargo package slug
/// (`"rusty-window"`).
///
/// # Errors
///
/// Returns [`RhaiHostError::InvalidIdentifier`] if no ASCII alphanumeric characters remain.
pub fn normalize_package_name(display_name: &str) -> Result<String> {
    let mut out = String::new();
    let mut prev_dash = true;
    for ch in display_name.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash {
            out.push('-');
            prev_dash = true;
        }
    }
    let trimmed = out.trim_matches('-').to_owned();
    if trimmed.is_empty() {
        return Err(RhaiHostError::InvalidIdentifier(format!(
            "project name '{display_name}' contains no valid package characters"
        )));
    }
    Ok(trimmed)
}
