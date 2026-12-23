//! Where remarks wait and where results land: `$XDG_STATE_HOME/trellis/workshop/`.
//!
//! ```text
//! workshop/
//!   learned.json                      app_id -> project root, from explicit answers
//!   projects/<slug>/project.json      { "root": "/home/u/Projects/game" }
//!   projects/<slug>/inbox/<id>.json   remarks not yet worked on
//!   projects/<slug>/done/<id>.json    remarks with their outcome
//!   projects/<slug>/session.json      the Claude Code session and branch in use
//!   projects/<slug>/worktree/         the git worktree the worker edits
//! ```
//!
//! Every file is written to a temporary name and renamed into place, so a crash never leaves a
//! half-written note for the worker to choke on.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::WorkshopError;
use crate::discover::{Evidence, ProjectMatch};

/// What kind of remark this is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NoteKind {
    /// Something to act on ("the jump feels floaty").
    Remark,
}

/// The window the user was looking at.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowContext {
    /// Its `app_id` or X11 class.
    pub app_id: String,
    /// Its title at the time.
    pub title: String,
    /// Its client process, if known.
    pub pid: Option<u32>,
}

/// One remark.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Note {
    /// Unique, time-ordered id.
    pub id: String,
    /// When it was made.
    pub created: DateTime<Utc>,
    /// What the user said.
    pub text: String,
    /// Its kind.
    pub kind: NoteKind,
    /// The focused window, if a desktop was running.
    pub window: Option<WindowContext>,
    /// The project it belongs to, and why.
    pub project: ProjectMatch,
}

/// A remark no project could be found for. It waits in the store's `unsorted/` folder until
/// [`Store::assign`] files it, so a remark is never lost and never guessed into a project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LooseNote {
    /// Unique, time-ordered id.
    pub id: String,
    /// When it was made.
    pub created: DateTime<Utc>,
    /// What the user said.
    pub text: String,
    /// Its kind.
    pub kind: NoteKind,
    /// The focused window, if a desktop was running.
    pub window: Option<WindowContext>,
}

impl LooseNote {
    /// The note filed under `root` because the user said so.
    #[must_use]
    pub fn into_note(self, root: PathBuf) -> Note {
        let pid = self.window.as_ref().and_then(|w| w.pid);
        Note {
            id: self.id,
            created: self.created,
            text: self.text,
            kind: self.kind,
            window: self.window,
            project: ProjectMatch {
                root,
                evidence: Evidence::Explicit,
                pid,
            },
        }
    }
}

/// How working on a batch of remarks ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutcomeStatus {
    /// Changes were made and committed on the workshop branch.
    Fixed,
    /// Looked into; nothing needed changing (or it was a question, answered).
    NoChange,
    /// Needs the user (a decision, missing information, a failing check it could not fix).
    Blocked,
    /// The worker itself failed (crash, timeout, unparseable output).
    Failed,
}

/// The result recorded next to a finished remark.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Outcome {
    /// How it ended.
    pub status: OutcomeStatus,
    /// One-line summary for notifications.
    pub summary: String,
    /// The worker's full final message.
    pub detail: String,
    /// The branch holding any changes.
    pub branch: Option<String>,
    /// When it finished.
    pub finished: DateTime<Utc>,
}

/// A finished remark.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DoneNote {
    /// The remark.
    pub note: Note,
    /// What happened.
    pub outcome: Outcome,
}

/// The Claude Code session and branch a project's worker is using.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Session {
    /// Claude Code session id (resumed for every batch, so context carries across remarks).
    pub session_id: String,
    /// Whether the session exists yet (its first run creates it).
    pub started: bool,
    /// The workshop branch.
    pub branch: String,
}

/// The state directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Store {
    root: PathBuf,
}

impl Store {
    /// A store rooted at `root`.
    #[must_use]
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// `$XDG_STATE_HOME/trellis/workshop`, else `$HOME/.local/state/trellis/workshop`.
    ///
    /// # Errors
    /// Returns [`WorkshopError::Store`] when neither variable is set.
    pub fn from_env() -> Result<Self, WorkshopError> {
        trellis_proto::xdg::trellis_path(trellis_proto::xdg::BaseDir::State, "workshop")
            .map(Self::new)
            .ok_or_else(|| {
                WorkshopError::Store("neither $XDG_STATE_HOME nor $HOME is set and absolute".into())
            })
    }

    /// The store's root.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The directory for the project at `project_root`.
    #[must_use]
    pub fn project_dir(&self, project_root: &Path) -> PathBuf {
        self.root.join("projects").join(project_slug(project_root))
    }

    /// Queues `note` in its project's inbox.
    ///
    /// # Errors
    /// Returns [`WorkshopError::Store`] if the files cannot be written.
    pub fn add(&self, note: &Note) -> Result<PathBuf, WorkshopError> {
        let dir = self.project_dir(&note.project.root);
        write_json(
            &dir.join("project.json"),
            &serde_json::json!({"root": note.project.root}),
        )?;
        let path = dir.join("inbox").join(format!("{}.json", note.id));
        write_json(&path, note)?;
        Ok(path)
    }

    /// Keeps `note` in `unsorted/` until it is assigned to a project.
    ///
    /// # Errors
    /// Returns [`WorkshopError::Store`] if the file cannot be written.
    pub fn add_unsorted(&self, note: &LooseNote) -> Result<PathBuf, WorkshopError> {
        let path = self.root.join("unsorted").join(format!("{}.json", note.id));
        write_json(&path, note)?;
        Ok(path)
    }

    /// Remarks waiting for a project, oldest first.
    ///
    /// # Errors
    /// Returns [`WorkshopError::Store`] if the directory exists but cannot be listed.
    pub fn unsorted(&self) -> Result<Vec<LooseNote>, WorkshopError> {
        list_json(&self.root.join("unsorted"))
    }

    /// Files the unsorted remarks with the given ids (all of them when `ids` is empty) under
    /// the project at `root`, and returns them as queued. Each note is queued before its
    /// unsorted copy is removed, so a crash can duplicate a remark but never lose one.
    ///
    /// # Errors
    /// Returns [`WorkshopError::BadNote`] if an id is not an unsorted remark, or
    /// [`WorkshopError::Store`] if the files cannot be written or removed.
    pub fn assign(&self, ids: &[String], root: &Path) -> Result<Vec<Note>, WorkshopError> {
        let loose = self.unsorted()?;
        if let Some(missing) = ids.iter().find(|id| !loose.iter().any(|n| &n.id == *id)) {
            return Err(WorkshopError::BadNote(format!(
                "no unsorted remark with id {missing}"
            )));
        }
        let mut assigned = Vec::new();
        for note in loose
            .into_iter()
            .filter(|n| ids.is_empty() || ids.contains(&n.id))
        {
            let file = self.root.join("unsorted").join(format!("{}.json", note.id));
            let note = note.into_note(root.to_path_buf());
            self.add(&note)?;
            std::fs::remove_file(&file).map_err(|e| store_err(&file, &e))?;
            assigned.push(note);
        }
        Ok(assigned)
    }

    /// Every project the store knows, by root.
    ///
    /// # Errors
    /// Returns [`WorkshopError::Store`] if the directory cannot be read.
    pub fn projects(&self) -> Result<Vec<PathBuf>, WorkshopError> {
        let dir = self.root.join("projects");
        let Ok(entries) = std::fs::read_dir(&dir) else {
            return Ok(Vec::new());
        };
        let mut roots: Vec<PathBuf> = entries
            .filter_map(Result::ok)
            .filter_map(|e| read_json::<serde_json::Value>(&e.path().join("project.json")).ok())
            .filter_map(|v| v.get("root")?.as_str().map(PathBuf::from))
            .collect();
        roots.sort();
        Ok(roots)
    }

    /// Remarks waiting for the project at `project_root`, oldest first. Unreadable files are
    /// skipped (and logged), so one bad file cannot stall a project.
    ///
    /// # Errors
    /// Returns [`WorkshopError::Store`] if the inbox exists but cannot be listed.
    pub fn pending(&self, project_root: &Path) -> Result<Vec<Note>, WorkshopError> {
        list_json(&self.project_dir(project_root).join("inbox"))
    }

    /// Finished remarks for the project, oldest first.
    ///
    /// # Errors
    /// Returns [`WorkshopError::Store`] if the directory exists but cannot be listed.
    pub fn done(&self, project_root: &Path) -> Result<Vec<DoneNote>, WorkshopError> {
        list_json(&self.project_dir(project_root).join("done"))
    }

    /// Records `outcome` for `notes` and removes them from the inbox.
    ///
    /// # Errors
    /// Returns [`WorkshopError::Store`] if a file cannot be written or removed.
    pub fn complete(&self, notes: &[Note], outcome: &Outcome) -> Result<(), WorkshopError> {
        for note in notes {
            let dir = self.project_dir(&note.project.root);
            write_json(
                &dir.join("done").join(format!("{}.json", note.id)),
                &DoneNote {
                    note: note.clone(),
                    outcome: outcome.clone(),
                },
            )?;
            let inbox = dir.join("inbox").join(format!("{}.json", note.id));
            std::fs::remove_file(&inbox).map_err(|e| store_err(&inbox, &e))?;
        }
        Ok(())
    }

    /// The project's session, if one was started.
    #[must_use]
    pub fn session(&self, project_root: &Path) -> Option<Session> {
        read_json(&self.project_dir(project_root).join("session.json")).ok()
    }

    /// Saves the project's session.
    ///
    /// # Errors
    /// Returns [`WorkshopError::Store`] if it cannot be written.
    pub fn save_session(
        &self,
        project_root: &Path,
        session: &Session,
    ) -> Result<(), WorkshopError> {
        write_json(
            &self.project_dir(project_root).join("session.json"),
            session,
        )
    }

    /// Forgets the project's session, so the next batch starts fresh.
    ///
    /// # Errors
    /// Returns [`WorkshopError::Store`] if the file exists but cannot be removed.
    pub fn end_session(&self, project_root: &Path) -> Result<(), WorkshopError> {
        let path = self.project_dir(project_root).join("session.json");
        match std::fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(store_err(&path, &e)),
        }
    }

    /// Remembered `app_id` → project answers.
    #[must_use]
    pub fn learned(&self) -> BTreeMap<String, PathBuf> {
        read_json(&self.root.join("learned.json")).unwrap_or_default()
    }

    /// Remembers that `app_id` belongs to `project_root`.
    ///
    /// # Errors
    /// Returns [`WorkshopError::Store`] if it cannot be written.
    pub fn learn(&self, app_id: &str, project_root: &Path) -> Result<(), WorkshopError> {
        let mut learned = self.learned();
        learned.insert(app_id.to_owned(), project_root.to_path_buf());
        write_json(&self.root.join("learned.json"), &learned)
    }
}

/// A directory name for a project: its folder name plus a hash of its full path, so two
/// projects with the same folder name never collide.
#[must_use]
pub fn project_slug(root: &Path) -> String {
    let name: String = root
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("project")
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .take(40)
        .collect();
    format!("{name}-{:08x}", fnv1a(root.as_os_str().as_encoded_bytes()))
}

/// 32-bit FNV-1a: a stable, dependency-free hash for directory names (not for security).
#[must_use]
pub fn fnv1a(bytes: &[u8]) -> u32 {
    bytes.iter().fold(0x811c_9dc5_u32, |hash, byte| {
        (hash ^ u32::from(*byte)).wrapping_mul(0x0100_0193)
    })
}

/// A new note id: creation time to the millisecond, then the process id and a counter, so ids
/// sort by time and never collide between two captures in the same millisecond.
#[must_use]
pub fn note_id(created: DateTime<Utc>) -> String {
    use std::sync::atomic::{AtomicU32, Ordering};
    static COUNTER: AtomicU32 = AtomicU32::new(0);
    // Fixed-width fields, so ids sort as text in creation order.
    format!(
        "{}-{:010}-{:010}",
        created.format("%Y%m%dT%H%M%S%3fZ"),
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    )
}

fn store_err(path: &Path, e: &dyn std::fmt::Display) -> WorkshopError {
    WorkshopError::Store(format!("{}: {e}", path.display()))
}

fn write_json<T: Serialize + ?Sized>(path: &Path, value: &T) -> Result<(), WorkshopError> {
    let dir = path
        .parent()
        .ok_or_else(|| store_err(path, &"no parent directory"))?;
    std::fs::create_dir_all(dir).map_err(|e| store_err(dir, &e))?;
    let text = serde_json::to_string_pretty(value).map_err(|e| store_err(path, &e))?;
    let tmp = path.with_extension(format!("tmp-{}", std::process::id()));
    std::fs::write(&tmp, text).map_err(|e| store_err(&tmp, &e))?;
    std::fs::rename(&tmp, path).map_err(|e| store_err(path, &e))
}

fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T, WorkshopError> {
    let text = std::fs::read_to_string(path).map_err(|e| store_err(path, &e))?;
    serde_json::from_str(&text).map_err(|e| store_err(path, &e))
}

fn list_json<T: serde::de::DeserializeOwned>(dir: &Path) -> Result<Vec<T>, WorkshopError> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(store_err(dir, &e)),
    };
    let mut paths: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "json"))
        .collect();
    paths.sort();
    Ok(paths
        .iter()
        .filter_map(|p| match read_json(p) {
            Ok(value) => Some(value),
            Err(e) => {
                tracing::warn!("skipping unreadable workshop file: {e}");
                None
            }
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::discover::Evidence;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn temp_store(tag: &str) -> Store {
        Store::new(std::env::temp_dir().join(format!(
            "trellis-workshop-store-{tag}-{}",
            std::process::id()
        )))
    }

    fn note(root: &str, text: &str) -> Note {
        let created = Utc::now();
        Note {
            id: note_id(created),
            created,
            text: text.into(),
            kind: NoteKind::Remark,
            window: None,
            project: ProjectMatch {
                root: root.into(),
                evidence: Evidence::Explicit,
                pid: None,
            },
        }
    }

    #[test]
    fn notes_flow_from_inbox_to_done() -> TestResult {
        let store = temp_store("flow");
        let a = note("/work/game", "jump is floaty");
        let b = note("/work/game", "music too loud");
        let c = note("/work/song", "bass is muddy");
        for n in [&a, &b, &c] {
            store.add(n)?;
        }
        assert_eq!(
            store.projects()?,
            [PathBuf::from("/work/game"), PathBuf::from("/work/song")]
        );
        assert_eq!(
            store.pending(Path::new("/work/game"))?,
            [a.clone(), b.clone()]
        );
        let outcome = Outcome {
            status: OutcomeStatus::Fixed,
            summary: "tuned".into(),
            detail: "...".into(),
            branch: Some("workshop/x".into()),
            finished: Utc::now(),
        };
        store.complete(std::slice::from_ref(&a), &outcome)?;
        assert_eq!(store.pending(Path::new("/work/game"))?, [b]);
        let done = store.done(Path::new("/work/game"))?;
        assert_eq!(done.first().map(|d| &d.note), Some(&a));
        assert_eq!(
            done.first().map(|d| d.outcome.status),
            Some(OutcomeStatus::Fixed)
        );
        // A corrupt inbox file is skipped, not fatal.
        std::fs::write(
            store
                .project_dir(Path::new("/work/song"))
                .join("inbox/zzz.json"),
            "{",
        )?;
        assert_eq!(store.pending(Path::new("/work/song"))?, [c]);
        std::fs::remove_dir_all(store.root())?;
        Ok(())
    }

    #[test]
    fn sessions_and_learned_answers_persist() -> TestResult {
        let store = temp_store("session");
        let root = Path::new("/work/game");
        assert_eq!(store.session(root), None);
        let session = Session {
            session_id: "abc".into(),
            started: false,
            branch: "workshop/2026-12-23".into(),
        };
        store.save_session(root, &session)?;
        assert_eq!(store.session(root), Some(session));
        store.end_session(root)?;
        store.end_session(root)?;
        assert_eq!(store.session(root), None);
        store.learn("reaper", Path::new("/work/song"))?;
        assert_eq!(
            store.learned().get("reaper"),
            Some(&PathBuf::from("/work/song"))
        );
        std::fs::remove_dir_all(store.root())?;
        Ok(())
    }

    #[test]
    fn slugs_are_readable_safe_and_distinct() {
        let a = project_slug(Path::new("/home/u/Projects/tsiar-nomara"));
        assert!(a.starts_with("tsiar-nomara-"), "{a}");
        assert_ne!(a, project_slug(Path::new("/other/tsiar-nomara")));
        let weird = project_slug(Path::new("/x/../we ird/name"));
        assert!(
            weird
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "-_".contains(c)),
            "{weird}"
        );
        assert_eq!(fnv1a(b""), 0x811c_9dc5);
        assert_eq!(fnv1a(b"a"), 0xe40c_292c);
    }

    #[test]
    fn note_ids_sort_by_time_and_never_repeat() {
        let t = Utc::now();
        let ids: Vec<String> = (0..50).map(|_| note_id(t)).collect();
        let unique: std::collections::BTreeSet<&String> = ids.iter().collect();
        assert_eq!(unique.len(), ids.len());
        let later = note_id(t + chrono::Duration::seconds(1));
        assert!(ids.iter().all(|id| id < &later));
    }
}
