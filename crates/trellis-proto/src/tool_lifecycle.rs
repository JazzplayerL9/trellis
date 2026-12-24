//! Organic Living Tool Lifecycle contract (`Ephemeral` -> `ColdStorage` / `CompostedConcept` /
//! `GraduatedProject`).
//!
//! Trellis avoids the false binary between "permanently installed bloat" and "lost forever":
//! - **Active (`Ephemeral` / `Pinned`):** Live tools summoned as slide-out drawers, scratchpads,
//!   status bar pills, or windows. Active tool slugs are unique so voice commands like
//!   *"status monitor slide-out"* stay unambiguous.
//! - **Cold Storage (`ColdStorage`):** Moved out of active slots into a reference database
//!   (`~/.local/share/trellis/cold_storage/`). Frees the active slug (e.g., `"status-monitor"`)
//!   so you can build a completely different status monitor without confusion, while preserving
//!   the exact runnable artifact to thaw later.
//! - **Forgotten / Composted (`CompostedConcept`):** Deletes the runnable code/artifact while
//!   retaining only a lightweight [`ConceptCard`] summarizing what worked (data sources, layout
//!   notes, preferences) for future rebuilds.
//! - **Graduated Project (`GraduatedProject`):** Promoted into a real standalone Rust + `egui`
//!   Git repository (e.g., `~/Projects/RustyWindow/`).

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::error::ProtoError;

/// Presentation mode for an active Living Tool.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ToolSurfaceMode {
    /// Docked layer-shell slide-out drawer (e.g., *"status monitor slide-out please"*).
    SlideOut,
    /// Hotkey-toggled floating scratchpad persisted across tags.
    Scratchpad,
    /// Inline status bar widget pill.
    BarWidget,
    /// Standard tiled or floating Wayland window.
    Window,
    /// A widget on the desktop itself, drawn by `trellis-shell --widgets`.
    Desktop,
}

/// Lifecycle stage of a Living Tool tracked by `trellis-supervisor`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "stage", rename_all = "snake_case")]
pub enum ToolStage {
    /// Active disposable Rhai tool created on demand.
    Ephemeral {
        /// Presentation surface currently bound to this tool.
        surface: ToolSurfaceMode,
    },
    /// Active pinned tool registered in the launcher/bar.
    Pinned {
        /// Presentation surface bound to this tool.
        surface: ToolSurfaceMode,
    },
    /// Archived verbatim in the Cold Storage Reference DB; holds NO active slug or launcher slot.
    ColdStorage {
        /// Archive storage path or content hash for verbatim thaw.
        archive_ref: String,
    },
    /// Runnable code deleted; only the distilled [`ConceptCard`] remains for future rebuilds.
    CompostedConcept {
        /// Distilled design lessons retained after forgetting the concrete app.
        concept: ConceptCard,
    },
    /// Promoted into a standalone Git repository (e.g., `~/Projects/RustyWindow`).
    GraduatedProject {
        /// Path to the standalone Git repository.
        repo_path: String,
        /// Presentation surface bound to the compiled native app.
        surface: ToolSurfaceMode,
    },
}

impl ToolStage {
    /// Returns `true` if this tool currently occupies an active desktop slug/slot.
    #[must_use]
    pub const fn is_active(&self) -> bool {
        matches!(
            self,
            Self::Ephemeral { .. } | Self::Pinned { .. } | Self::GraduatedProject { .. }
        )
    }
}

/// Distilled design memory retained when the user chooses *"forget that app"*.
///
/// Contains zero executable code—only compact notes about data sources, UX preferences, and
/// pitfalls so a future rebuild starts smarter without carrying dead software.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ConceptCard {
    /// Short summary of what the tool did.
    pub summary: String,
    /// State Graph / MCP feeds that proved useful (e.g., `sys.cpu`, `net.throughput`).
    pub useful_feeds: Vec<String>,
    /// Concise lessons or user preferences learned (e.g., *"prefers slide-out drawer"*).
    pub lessons: Vec<String>,
}

/// Metadata record for a Living Tool across its entire organic lifecycle.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ToolRecord {
    /// Stable monotonic tool identifier.
    pub id: u64,
    /// Logical command slug (e.g., `"status-monitor"` or `"rusty-window"`).
    pub slug: String,
    /// Human-readable display name.
    pub display_name: String,
    /// Current lifecycle stage.
    pub stage: ToolStage,
    /// Number of times the tool was summoned or launched (outside Privacy Blackout).
    pub use_count: u32,
    /// Number of times the user iterated or adapted this tool into a new role.
    pub adapt_count: u32,
}

impl ToolRecord {
    /// Heuristic suggesting organic graduation to a permanent project when a tool sees
    /// sustained reuse or adaptation.
    #[must_use]
    pub const fn should_suggest_graduation(&self) -> bool {
        matches!(self.stage, ToolStage::Ephemeral { .. })
            && (self.use_count >= 5 || self.adapt_count >= 2)
    }
}

/// In-memory Living Tool registry enforcing unambiguous active slugs while preserving
/// Cold Storage references and Composted Concept Cards.
#[derive(Debug, Clone, Default)]
pub struct ToolRegistry {
    next_id: u64,
    records: BTreeMap<u64, ToolRecord>,
}

impl ToolRegistry {
    /// Creates an empty [`ToolRegistry`].
    #[must_use]
    pub const fn new() -> Self {
        Self {
            next_id: 1,
            records: BTreeMap::new(),
        }
    }

    /// Registers a new active ephemeral tool under `slug`.
    ///
    /// # Errors
    /// Returns [`ProtoError::Validation`] if `slug` is blank or another **active** tool
    /// already owns `slug` (tools in [`ToolStage::ColdStorage`] or
    /// [`ToolStage::CompostedConcept`] do NOT block reusing `slug`!).
    pub fn sprout_ephemeral(
        &mut self,
        slug: impl Into<String>,
        display_name: impl Into<String>,
        surface: ToolSurfaceMode,
    ) -> Result<u64, ProtoError> {
        let slug = slug.into();
        let display_name = display_name.into();
        if slug.trim().is_empty() {
            return Err(ProtoError::Validation {
                field: "tool.slug".to_owned(),
                reason: "tool slug cannot be blank".to_owned(),
            });
        }
        if self.active_by_slug(&slug).is_some() {
            return Err(ProtoError::Validation {
                field: "tool.slug".to_owned(),
                reason: format!(
                    "an active tool already owns slug `{slug}`; move it to cold storage or forget it first"
                ),
            });
        }

        let id = self.next_id.max(1);
        self.next_id = id.saturating_add(1);
        self.records.insert(
            id,
            ToolRecord {
                id,
                slug,
                display_name,
                stage: ToolStage::Ephemeral { surface },
                use_count: 1,
                adapt_count: 0,
            },
        );
        Ok(id)
    }

    /// Looks up the single currently active tool owning `slug`, ignoring Cold Storage and
    /// Composted Concepts.
    #[must_use]
    pub fn active_by_slug(&self, slug: &str) -> Option<&ToolRecord> {
        self.records
            .values()
            .find(|r| r.slug == slug && r.stage.is_active())
    }

    /// Looks up any tool record by its stable `id`.
    #[must_use]
    pub fn get(&self, id: u64) -> Option<&ToolRecord> {
        self.records.get(&id)
    }

    /// Records a user recall/adaptation on tool `id` and returns whether organic graduation
    /// should be suggested.
    #[must_use]
    pub fn record_adaptation(&mut self, id: u64) -> bool {
        let Some(rec) = self.records.get_mut(&id) else {
            return false;
        };
        rec.use_count = rec.use_count.saturating_add(1);
        rec.adapt_count = rec.adapt_count.saturating_add(1);
        rec.should_suggest_graduation()
    }

    /// Moves tool `id` into [`ToolStage::ColdStorage`], freeing its active slug immediately
    /// so a replacement tool with the same name causes zero confusion.
    ///
    /// # Errors
    /// Returns [`ProtoError::Validation`] if `id` does not exist, is already composted, or
    /// `archive_ref` is blank.
    pub fn move_to_cold_storage(
        &mut self,
        id: u64,
        archive_ref: impl Into<String>,
    ) -> Result<(), ProtoError> {
        let archive_ref = archive_ref.into();
        if archive_ref.trim().is_empty() {
            return Err(ProtoError::Validation {
                field: "tool.archive_ref".to_owned(),
                reason: "cold storage archive_ref cannot be blank".to_owned(),
            });
        }
        let Some(rec) = self.records.get_mut(&id) else {
            return Err(ProtoError::Validation {
                field: "tool.id".to_owned(),
                reason: format!("unknown tool id {id}"),
            });
        };
        if matches!(rec.stage, ToolStage::CompostedConcept { .. }) {
            return Err(ProtoError::Validation {
                field: "tool.stage".to_owned(),
                reason: "cannot move a forgotten/composted concept into cold storage".to_owned(),
            });
        }
        rec.stage = ToolStage::ColdStorage { archive_ref };
        Ok(())
    }

    /// Forgets tool `id` (deleting its active binding/runnable artifact) while retaining a
    /// distilled [`ConceptCard`] for future rebuilds.
    ///
    /// # Errors
    /// Returns [`ProtoError::Validation`] if `id` does not exist or `concept.summary` is blank.
    pub fn forget_keep_concept(&mut self, id: u64, concept: ConceptCard) -> Result<(), ProtoError> {
        if concept.summary.trim().is_empty() {
            return Err(ProtoError::Validation {
                field: "concept.summary".to_owned(),
                reason: "concept summary cannot be blank".to_owned(),
            });
        }
        let Some(rec) = self.records.get_mut(&id) else {
            return Err(ProtoError::Validation {
                field: "tool.id".to_owned(),
                reason: format!("unknown tool id {id}"),
            });
        };
        rec.stage = ToolStage::CompostedConcept { concept };
        Ok(())
    }

    /// Graduates tool `id` into a standalone Git project repository with an optional new
    /// display name and slug (for example `"rusty-window"` / `"Rusty Window"`).
    ///
    /// # Errors
    /// Returns [`ProtoError::Validation`] if `id` does not exist, `repo_path` or `new_slug`
    /// is blank, or another active tool already owns `new_slug`.
    pub fn graduate_to_project(
        &mut self,
        id: u64,
        new_slug: impl Into<String>,
        new_display_name: impl Into<String>,
        repo_path: impl Into<String>,
        surface: ToolSurfaceMode,
    ) -> Result<(), ProtoError> {
        let new_slug = new_slug.into();
        let new_display_name = new_display_name.into();
        let repo_path = repo_path.into();
        if new_slug.trim().is_empty() || repo_path.trim().is_empty() {
            return Err(ProtoError::Validation {
                field: "tool.graduation".to_owned(),
                reason: "graduated project slug and repo_path must be non-empty".to_owned(),
            });
        }
        if self
            .records
            .values()
            .any(|r| r.id != id && r.slug == new_slug && r.stage.is_active())
        {
            return Err(ProtoError::Validation {
                field: "tool.slug".to_owned(),
                reason: format!("another active tool already owns slug `{new_slug}`"),
            });
        }
        let Some(rec) = self.records.get_mut(&id) else {
            return Err(ProtoError::Validation {
                field: "tool.id".to_owned(),
                reason: format!("unknown tool id {id}"),
            });
        };
        rec.slug = new_slug;
        rec.display_name = new_display_name;
        rec.stage = ToolStage::GraduatedProject { repo_path, surface };
        Ok(())
    }

    /// Returns all Cold Storage tools matching `slug` (ordered oldest to newest).
    #[must_use]
    pub fn cold_storage_by_slug(&self, slug: &str) -> Vec<&ToolRecord> {
        self.records
            .values()
            .filter(|r| r.slug == slug && matches!(r.stage, ToolStage::ColdStorage { .. }))
            .collect()
    }

    /// Returns all retained [`ConceptCard`]s matching `slug`.
    #[must_use]
    pub fn concepts_by_slug(&self, slug: &str) -> Vec<&ConceptCard> {
        self.records
            .values()
            .filter_map(|r| match &r.stage {
                ToolStage::CompostedConcept { concept } if r.slug == slug => Some(concept),
                _ => None,
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cold_storage_frees_active_slug_so_new_status_monitor_causes_zero_confusion()
    -> Result<(), ProtoError> {
        let mut reg = ToolRegistry::new();
        let old_id = reg.sprout_ephemeral(
            "status-monitor",
            "Status Monitor v1",
            ToolSurfaceMode::SlideOut,
        )?;
        // Duplicate active slug must be rejected while old_id is active.
        assert!(
            reg.sprout_ephemeral("status-monitor", "Dup", ToolSurfaceMode::SlideOut)
                .is_err()
        );

        // Put v1 in Cold Storage -> active slot clears, reference DB retains v1!
        reg.move_to_cold_storage(old_id, "cold://status-monitor-v1")?;
        assert!(reg.active_by_slug("status-monitor").is_none());
        assert_eq!(reg.cold_storage_by_slug("status-monitor").len(), 1);

        // Now creating a fresh status monitor under the same slug succeeds cleanly!
        let new_id = reg.sprout_ephemeral(
            "status-monitor",
            "Status Monitor v2",
            ToolSurfaceMode::SlideOut,
        )?;
        assert_ne!(old_id, new_id);
        assert_eq!(
            reg.active_by_slug("status-monitor").map(|r| r.id),
            Some(new_id)
        );
        Ok(())
    }

    #[test]
    fn forget_removes_app_but_retains_concept_card_and_blocks_cold_storage()
    -> Result<(), ProtoError> {
        let mut reg = ToolRegistry::new();
        let id = reg.sprout_ephemeral("status-monitor", "Monitor", ToolSurfaceMode::SlideOut)?;
        reg.forget_keep_concept(
            id,
            ConceptCard {
                summary: "Slide-out CPU & net monitor".to_owned(),
                useful_feeds: vec!["sys.cpu".to_owned(), "net.throughput".to_owned()],
                lessons: vec!["user prefers docked slide-out over floating window".to_owned()],
            },
        )?;

        assert!(reg.active_by_slug("status-monitor").is_none());
        assert_eq!(reg.concepts_by_slug("status-monitor").len(), 1);
        assert!(reg.move_to_cold_storage(id, "cold://invalid").is_err());
        Ok(())
    }

    #[test]
    fn repeated_adaptation_triggers_graduation_suggestion_into_rusty_window()
    -> Result<(), ProtoError> {
        let mut reg = ToolRegistry::new();
        let id = reg.sprout_ephemeral("status-monitor", "Monitor", ToolSurfaceMode::SlideOut)?;
        assert!(!reg.record_adaptation(id)); // adapt_count == 1
        assert!(reg.record_adaptation(id)); // adapt_count == 2 -> suggest graduation!

        reg.graduate_to_project(
            id,
            "rusty-window",
            "Rusty Window",
            "/home/zajones/Projects/RustyWindow",
            ToolSurfaceMode::SlideOut,
        )?;
        let rec = reg.get(id);
        assert_eq!(rec.map(|r| r.display_name.as_str()), Some("Rusty Window"));
        assert!(matches!(
            rec.map(|r| &r.stage),
            Some(ToolStage::GraduatedProject { .. })
        ));
        assert!(!rec.is_some_and(ToolRecord::should_suggest_graduation));
        Ok(())
    }

    #[test]
    fn graduation_and_archive_queries_enforce_slug_isolation_and_input_validation()
    -> Result<(), ProtoError> {
        let mut reg = ToolRegistry::new();
        let a = reg.sprout_ephemeral("alpha", "Alpha", ToolSurfaceMode::Window)?;
        let b = reg.sprout_ephemeral("beta", "Beta", ToolSurfaceMode::SlideOut)?;

        // Blank slug or blank repo_path must fail independently.
        assert!(
            reg.graduate_to_project(a, "  ", "Alpha", "/tmp/a", ToolSurfaceMode::Window)
                .is_err()
        );
        assert!(
            reg.graduate_to_project(a, "alpha", "Alpha", "  ", ToolSurfaceMode::Window)
                .is_err()
        );
        // Colliding with another active tool's slug must fail.
        assert!(
            reg.graduate_to_project(a, "beta", "Alpha", "/tmp/a", ToolSurfaceMode::Window)
                .is_err()
        );
        // Keeping own slug while another active tool exists under a different slug must succeed.
        reg.graduate_to_project(a, "alpha", "Alpha", "/tmp/a", ToolSurfaceMode::Window)?;

        // Cold storage and concept lookups must strictly filter by BOTH stage AND slug.
        reg.move_to_cold_storage(b, "cold://beta-1")?;
        let b2 = reg.sprout_ephemeral("beta", "Beta 2", ToolSurfaceMode::SlideOut)?;
        assert_eq!(reg.cold_storage_by_slug("beta").len(), 1);
        assert_eq!(reg.cold_storage_by_slug("alpha").len(), 0);
        assert_eq!(reg.cold_storage_by_slug("nonexistent").len(), 0);

        reg.forget_keep_concept(
            b2,
            ConceptCard {
                summary: "Beta notes".to_owned(),
                useful_feeds: vec![],
                lessons: vec![],
            },
        )?;
        assert_eq!(reg.concepts_by_slug("beta").len(), 1);
        assert_eq!(reg.concepts_by_slug("alpha").len(), 0);
        Ok(())
    }
}
