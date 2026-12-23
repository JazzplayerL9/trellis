//! Turning a remark into a queued note for the right project.
//!
//! The order of precedence:
//! 1. An explicit `--project <path>` wins. Its answer is remembered for the window's `app_id`,
//!    so the user only ever names a project once per application.
//! 2. Otherwise the window's process tree is examined ([`crate::discover`]).
//! 3. Otherwise a remembered answer for the window's `app_id` is used.
//! 4. Otherwise capture fails and asks the user to name the project once.
//!
//! The window is the one named by `--window-id` (the note popup records which window was
//! focused before it opened) or else the focused window.

use std::path::{Path, PathBuf};

use chrono::Utc;
use trellis_client::Answer;
use trellis_proto::StateSnapshot;
use trellis_proto::state::WindowSummary;

use crate::WorkshopError;
use crate::discover::{self, Evidence, ProjectMatch};
use crate::store::{LooseNote, Note, NoteKind, Store, WindowContext, note_id};

/// Longest remark accepted, in characters.
pub const MAX_NOTE_CHARS: usize = 2000;

/// What the user asked to capture.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptureRequest {
    /// The remark.
    pub text: String,
    /// A specific window, else the focused one.
    pub window_id: Option<u64>,
    /// A project named explicitly.
    pub project: Option<PathBuf>,
}

/// Validates and normalizes a remark: trimmed, non-empty, at most [`MAX_NOTE_CHARS`].
///
/// # Errors
/// Returns [`WorkshopError::BadNote`] for an empty or over-long remark.
pub fn clean_text(text: &str) -> Result<String, WorkshopError> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err(WorkshopError::BadNote("the note is empty".into()));
    }
    let chars = trimmed.chars().count();
    if chars > MAX_NOTE_CHARS {
        return Err(WorkshopError::BadNote(format!(
            "the note is {chars} characters; the limit is {MAX_NOTE_CHARS}"
        )));
    }
    Ok(trimmed.to_owned())
}

/// The window a capture is about.
///
/// # Errors
/// Returns [`WorkshopError::UnknownWindow`] when `window_id` names no window.
pub fn target_window(
    snapshot: &StateSnapshot,
    window_id: Option<u64>,
) -> Result<Option<&WindowSummary>, WorkshopError> {
    window_id.map_or_else(
        || Ok(trellis_client::focused_window(snapshot)),
        |id| {
            snapshot
                .wm
                .windows
                .iter()
                .find(|w| w.id == id)
                .map(Some)
                .ok_or(WorkshopError::UnknownWindow(id))
        },
    )
}

/// Resolves an explicit `--project` path to its repository root (or the directory itself, for
/// projects that are not git repositories).
///
/// # Errors
/// Returns [`WorkshopError::NotADirectory`] if the path is not a directory.
pub fn explicit_root(path: &Path, home: Option<&Path>) -> Result<PathBuf, WorkshopError> {
    let canonical = std::fs::canonicalize(path)
        .map_err(|_| WorkshopError::NotADirectory(path.to_path_buf()))?;
    if !canonical.is_dir() {
        return Err(WorkshopError::NotADirectory(canonical));
    }
    Ok(discover::repo_root(&canonical, home).unwrap_or(canonical))
}

/// Picks the project: explicit, then the process tree, then remembered answers.
///
/// `find_by_process` is [`discover::project_of_process`] in production.
///
/// # Errors
/// Returns [`WorkshopError::NoProject`] when nothing identifies one.
pub fn choose_project<F>(
    explicit: Option<PathBuf>,
    window: Option<&WindowSummary>,
    learned: &std::collections::BTreeMap<String, PathBuf>,
    find_by_process: F,
) -> Result<ProjectMatch, WorkshopError>
where
    F: Fn(u32) -> Option<ProjectMatch>,
{
    if let Some(root) = explicit {
        return Ok(ProjectMatch {
            root,
            evidence: Evidence::Explicit,
            pid: None,
        });
    }
    if let Some(found) = window.and_then(|w| w.pid).and_then(&find_by_process) {
        return Ok(found);
    }
    if let Some(root) = window.and_then(|w| learned.get(&w.app_id)) {
        return Ok(ProjectMatch {
            root: root.clone(),
            evidence: Evidence::Learned,
            pid: None,
        });
    }
    Err(WorkshopError::NoProject {
        window: window.map_or_else(
            || "this note (no window is focused)".to_owned(),
            |w| format!("{} ({})", w.title, w.app_id),
        ),
    })
}

/// Where a captured remark went.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Captured {
    /// Queued for its project.
    Queued(Note),
    /// No project could be found; kept until `trellis-workshop assign` files it.
    Unsorted {
        /// The remark.
        note: LooseNote,
        /// A description of the window it was about.
        window: String,
    },
}

/// Captures a remark: asks the supervisor (refusing during Privacy Blackout), resolves the
/// window and project, queues the note, and remembers an explicit project for the window's
/// application.
///
/// # Errors
/// Returns [`WorkshopError::PrivacyBlackout`], [`WorkshopError::Privacy`] (fail closed),
/// [`WorkshopError::BadNote`], [`WorkshopError::UnknownWindow`],
/// [`WorkshopError::NotADirectory`], or a store error. A remark no project can be found for is
/// not an error: it is kept as [`Captured::Unsorted`].
pub async fn capture(
    store: &Store,
    socket: &Path,
    request: CaptureRequest,
    home: Option<&Path>,
) -> Result<Captured, WorkshopError> {
    let text = clean_text(&request.text)?;
    let answer = trellis_client::query(socket).await?;
    trellis_client::require_clear(&answer)?;
    let snapshot = match answer {
        Answer::Snapshot(snapshot) => Some(snapshot),
        Answer::NoSession | Answer::Blackout => None,
    };
    let window = match &snapshot {
        Some(snapshot) => target_window(snapshot, request.window_id)?,
        None if request.window_id.is_some() => {
            return Err(WorkshopError::UnknownWindow(
                request.window_id.unwrap_or_default(),
            ));
        }
        None => None,
    };
    let explicit = request
        .project
        .as_deref()
        .map(|p| explicit_root(p, home))
        .transpose()?;
    let created = Utc::now();
    let context = window.map(|w| WindowContext {
        app_id: w.app_id.clone(),
        title: w.title.clone(),
        pid: w.pid,
    });
    let project = match choose_project(explicit, window, &store.learned(), |pid| {
        discover::project_of_process(pid, home)
    }) {
        Ok(project) => project,
        Err(WorkshopError::NoProject { window }) => {
            let note = LooseNote {
                id: note_id(created),
                created,
                text,
                kind: NoteKind::Remark,
                window: context,
            };
            store.add_unsorted(&note)?;
            return Ok(Captured::Unsorted { note, window });
        }
        Err(other) => return Err(other),
    };
    if project.evidence == Evidence::Explicit
        && let Some(window) = window
        && !window.app_id.is_empty()
    {
        store.learn(&window.app_id, &project.root)?;
    }
    let note = Note {
        id: note_id(created),
        created,
        text,
        kind: NoteKind::Remark,
        window: context,
        project,
    };
    store.add(&note)?;
    Ok(Captured::Queued(note))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use trellis_proto::state::Rect;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn window(id: u64, app_id: &str, pid: Option<u32>) -> WindowSummary {
        WindowSummary {
            id,
            app_id: app_id.into(),
            title: format!("{app_id} window"),
            output: "HEADLESS-0".into(),
            tag_mask: 1,
            floating: false,
            fullscreen: false,
            urgent: false,
            geometry: Rect::default(),
            pid,
        }
    }

    fn by_process(pid: u32) -> Option<ProjectMatch> {
        (pid == 42).then(|| ProjectMatch {
            root: "/work/game".into(),
            evidence: Evidence::Executable,
            pid: Some(42),
        })
    }

    #[test]
    fn notes_are_trimmed_and_bounded() -> TestResult {
        assert_eq!(clean_text("  floaty jump \n")?, "floaty jump");
        assert!(clean_text(" \n\t").is_err());
        assert!(clean_text(&"é".repeat(MAX_NOTE_CHARS)).is_ok());
        assert!(clean_text(&"é".repeat(MAX_NOTE_CHARS + 1)).is_err());
        Ok(())
    }

    #[test]
    fn project_precedence() -> TestResult {
        let mut learned = BTreeMap::new();
        learned.insert("daw".to_owned(), PathBuf::from("/work/song"));
        let game = window(1, "game", Some(42));
        let daw = window(2, "daw", Some(7));
        let stranger = window(3, "stranger", None);

        let explicit = choose_project(Some("/work/x".into()), Some(&game), &learned, by_process)?;
        assert_eq!(
            (explicit.root, explicit.evidence),
            (PathBuf::from("/work/x"), Evidence::Explicit)
        );
        let found = choose_project(None, Some(&game), &learned, by_process)?;
        assert_eq!(
            (found.root, found.evidence),
            (PathBuf::from("/work/game"), Evidence::Executable)
        );
        let remembered = choose_project(None, Some(&daw), &learned, by_process)?;
        assert_eq!(
            (remembered.root, remembered.evidence),
            (PathBuf::from("/work/song"), Evidence::Learned)
        );
        assert!(matches!(
            choose_project(None, Some(&stranger), &learned, by_process),
            Err(WorkshopError::NoProject { window }) if window.contains("stranger")
        ));
        assert!(matches!(
            choose_project(None, None, &learned, by_process),
            Err(WorkshopError::NoProject { .. })
        ));
        Ok(())
    }

    #[test]
    fn target_window_prefers_the_named_one() -> TestResult {
        let mut snapshot = StateSnapshot::default();
        snapshot.wm.windows = vec![window(1, "a", None), window(2, "b", None)];
        snapshot.wm.focused_window_id = Some(2);
        assert_eq!(target_window(&snapshot, None)?.map(|w| w.id), Some(2));
        assert_eq!(target_window(&snapshot, Some(1))?.map(|w| w.id), Some(1));
        assert!(matches!(
            target_window(&snapshot, Some(9)),
            Err(WorkshopError::UnknownWindow(9))
        ));
        snapshot.wm.focused_window_id = None;
        assert_eq!(target_window(&snapshot, None)?, None);
        Ok(())
    }

    #[test]
    fn explicit_roots_resolve_to_the_repository() -> TestResult {
        let base =
            std::env::temp_dir().join(format!("trellis-workshop-explicit-{}", std::process::id()));
        let repo = base.join("proj");
        std::fs::create_dir_all(repo.join(".git"))?;
        std::fs::create_dir_all(repo.join("src"))?;
        let plain = base.join("plain");
        std::fs::create_dir_all(&plain)?;
        let canonical_repo = std::fs::canonicalize(&repo)?;
        assert_eq!(explicit_root(&repo.join("src"), None)?, canonical_repo);
        assert_eq!(explicit_root(&plain, None)?, std::fs::canonicalize(&plain)?);
        std::fs::write(base.join("file"), "")?;
        assert!(explicit_root(&base.join("file"), None).is_err());
        assert!(explicit_root(&base.join("absent"), None).is_err());
        std::fs::remove_dir_all(&base)?;
        Ok(())
    }
}
