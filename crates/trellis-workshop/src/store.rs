//! Where remarks wait and where results land: `$XDG_STATE_HOME/trellis/workshop/`.
//!
//! ```text
//! workshop/
//!   learned.json                      app_id -> project root, from explicit answers
//!   projects/<slug>/project.json      { "root": "/home/u/Projects/game" }
//!   projects/<slug>/inbox/<id>.json   remarks not yet worked on
//!   projects/<slug>/done/<id>.json    remarks with their outcome
//!   projects/<slug>/images/<id>.png   what the window showed when a remark was made
//!   projects/<slug>/session.json      the Claude Code session and branch in use
//!   projects/<slug>/checkouts/<name>/ the clone a session's worker edits (see `checkout`)
//!   unsorted/<id>.json                remarks no project was found for
//!   unsorted/images/<id>.png          their pictures
//! ```
//!
//! Every file is written to a temporary name and renamed into place, so a crash never leaves a
//! half-written note for the worker to choke on.
//!
//! ## Pictures and how long they are kept
//! A note may carry a PNG of the window it is about ([`Note::image`], a path relative to the
//! store root). A picture is never larger than [`MAX_IMAGE_BYTES`]. It lives exactly as long as
//! its note does, and no longer:
//! * a queued or unsorted note keeps its picture until it is worked on;
//! * a finished (done or failed) note keeps it only while it is among the newest
//!   [`KEEP_DONE_IMAGES`] finished notes of its project; older finished notes lose the picture
//!   (the note itself stays, with `image` cleared);
//! * a picture that no note refers to (for example after a crash between writing the picture
//!   and writing its note) is deleted once it is older than [`ORPHAN_GRACE`].
//!
//! [`Store::prune_images`] applies these rules; it runs after every finished batch and every
//! `assign`. So a project's `images/` folder holds at most the queued notes' pictures plus
//! [`KEEP_DONE_IMAGES`] more.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::WorkshopError;
use crate::discover::{Evidence, ProjectMatch};

/// The largest picture kept with a note, in bytes (20 MiB). A larger capture is dropped and the
/// note is filed without it.
pub const MAX_IMAGE_BYTES: usize = 20 * 1024 * 1024;

/// How many of a project's finished notes keep their pictures (the newest ones).
pub const KEEP_DONE_IMAGES: usize = 20;

/// How old a picture no note refers to must be before [`Store::prune_images`] deletes it.
///
/// A `note` writes its picture a moment before its note, so a fresh unreferenced picture is
/// probably about to be referenced.
pub const ORPHAN_GRACE: Duration = Duration::from_mins(10);

/// What kind of remark this is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NoteKind {
    /// Something to act on ("the jump feels floaty").
    Remark,
    /// Only a note: it is kept in the project's folder ([`crate::notes_file`]), and no worker
    /// gets it.
    Keep,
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
    /// A PNG of the window when the remark was made, relative to the store root (see
    /// [`Store::image_path`]). `None` when no picture was taken or it has been pruned.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<PathBuf>,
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
    /// A PNG of the window, relative to the store root (under `unsorted/images/`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<PathBuf>,
}

impl LooseNote {
    /// The note filed under `root` because the user said so. Its picture path is carried over
    /// unchanged; [`Store::assign`] moves the picture and updates the path.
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
            image: self.image,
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
    /// unsorted copy is removed, so a crash can duplicate a remark but never lose one. A note's
    /// picture moves with it into the project's `images/` folder: it is linked (or copied)
    /// there first and its unsorted copy removed last, so a crash never leaves a note pointing
    /// at a missing picture. A picture that cannot be moved is dropped (the note is still filed).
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
            let old_image = note.image.as_deref().and_then(|rel| self.image_path(rel));
            let mut note = note.into_note(root.to_path_buf());
            if note.kind == NoteKind::Keep {
                crate::notes_file::append(root, &note.text, note.created)
                    .map_err(|e| store_err(root, &e))?;
                std::fs::remove_file(&file).map_err(|e| store_err(&file, &e))?;
                assigned.push(note);
                continue;
            }
            note.image = old_image
                .as_deref()
                .and_then(|from| self.move_in_image(from, &note));
            self.add(&note)?;
            std::fs::remove_file(&file).map_err(|e| store_err(&file, &e))?;
            if let Some(old) = old_image {
                let _ = std::fs::remove_file(old);
            }
            assigned.push(note);
        }
        self.prune_logged(root);
        Ok(assigned)
    }

    /// Links (or copies) `from` to `note`'s picture path in its project and returns that
    /// relative path, or `None` (logged) if it cannot.
    ///
    /// Until the note itself is filed, nothing refers to the new path, and another process may
    /// be pruning. A link shares the old picture's age, which can be past [`ORPHAN_GRACE`], so
    /// the picture is made young *before* it appears there.
    fn move_in_image(&self, from: &Path, note: &Note) -> Option<PathBuf> {
        let rel = image_rel(&project_dir_rel(&note.project.root), &note.id);
        let to = self.root.join(&rel);
        let now = std::time::SystemTime::now();
        let make_young = |path: &Path| {
            let file = std::fs::File::options().write(true).open(path)?;
            file.set_modified(now)
        };
        if let Err(e) = make_young(from) {
            tracing::warn!("cannot refresh the age of {}: {e}", from.display());
        }
        let linked = to
            .parent()
            .map(std::fs::create_dir_all)
            .transpose()
            .and_then(|_| match std::fs::hard_link(from, &to) {
                Ok(()) => Ok(()),
                // Left by an assign that was interrupted.
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => make_young(&to),
                Err(_) => std::fs::copy(from, &to).map(|_| ()),
            });
        match linked {
            Ok(()) => Some(rel),
            Err(e) => {
                tracing::warn!("dropping the picture of {}: {e}", note.id);
                None
            }
        }
    }

    /// Where a queued note's picture goes, relative to the store root.
    #[must_use]
    pub fn project_image_rel(&self, project_root: &Path, id: &str) -> PathBuf {
        image_rel(&project_dir_rel(project_root), id)
    }

    /// Where an unsorted note's picture goes, relative to the store root.
    #[must_use]
    pub fn unsorted_image_rel(&self, id: &str) -> PathBuf {
        image_rel(Path::new("unsorted"), id)
    }

    /// The project's pictures directory (what the worker is allowed to read besides its
    /// clone).
    #[must_use]
    pub fn images_dir(&self, project_root: &Path) -> PathBuf {
        self.project_dir(project_root).join("images")
    }

    /// The absolute path of a note's picture. `None` unless `rel` is a plain relative path
    /// (no `..`, no root) to a `.png` directly inside an `images` folder, so a tampered note
    /// cannot point the worker (or pruning) at any other file.
    #[must_use]
    pub fn image_path(&self, rel: &Path) -> Option<PathBuf> {
        let plain = rel.components().all(|c| matches!(c, Component::Normal(_)));
        let png = rel.extension().is_some_and(|x| x == "png");
        let in_images = rel
            .parent()
            .and_then(Path::file_name)
            .is_some_and(|d| d == "images");
        (plain && png && in_images).then(|| self.root.join(rel))
    }

    /// Saves `png` as the picture at `rel` (from [`Self::project_image_rel`] or
    /// [`Self::unsorted_image_rel`]) and returns its absolute path.
    ///
    /// # Errors
    /// Returns [`WorkshopError::BadNote`] if `png` is larger than [`MAX_IMAGE_BYTES`] or `rel`
    /// is not a plain relative path, or [`WorkshopError::Store`] if it cannot be written.
    pub fn save_image(&self, rel: &Path, png: &[u8]) -> Result<PathBuf, WorkshopError> {
        if png.len() > MAX_IMAGE_BYTES {
            return Err(WorkshopError::BadNote(format!(
                "the picture is {} bytes; the limit is {MAX_IMAGE_BYTES}",
                png.len()
            )));
        }
        let path = self
            .image_path(rel)
            .ok_or_else(|| WorkshopError::BadNote(format!("bad picture path {}", rel.display())))?;
        write_bytes(&path, png)?;
        Ok(path)
    }

    /// Applies the retention rules in the module docs to the project at `project_root` and to
    /// `unsorted/images`: finished notes beyond the newest [`KEEP_DONE_IMAGES`] lose their
    /// pictures, and pictures no note refers to are deleted once older than [`ORPHAN_GRACE`].
    ///
    /// # Errors
    /// Returns [`WorkshopError::Store`] if a finished note cannot be rewritten.
    pub fn prune_images(&self, project_root: &Path) -> Result<(), WorkshopError> {
        let dir = self.project_dir(project_root);
        let mut keep: BTreeSet<PathBuf> = self
            .pending(project_root)?
            .into_iter()
            .filter_map(|n| n.image)
            .collect();
        let done = self.done(project_root)?;
        let cutoff = done.len().saturating_sub(KEEP_DONE_IMAGES);
        for (index, mut finished) in done.into_iter().enumerate() {
            let Some(image) = finished.note.image.take() else {
                continue;
            };
            if index < cutoff {
                // The note forgets its picture first, so it never points at a deleted file.
                write_json(
                    &dir.join("done").join(format!("{}.json", finished.note.id)),
                    &finished,
                )?;
                if let Some(path) = self.image_path(&image) {
                    let _ = std::fs::remove_file(path);
                }
            } else {
                keep.insert(image);
            }
        }
        self.remove_orphans(&dir.join("images"), &keep);
        let loose: BTreeSet<PathBuf> = self
            .unsorted()?
            .into_iter()
            .filter_map(|n| n.image)
            .collect();
        self.remove_orphans(&self.root.join("unsorted").join("images"), &loose);
        Ok(())
    }

    /// Deletes files in `dir` that no path in `keep` (store-relative) names and that are older
    /// than [`ORPHAN_GRACE`]. Failures are logged, not fatal.
    fn remove_orphans(&self, dir: &Path, keep: &BTreeSet<PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for path in entries.filter_map(Result::ok).map(|e| e.path()) {
            let referenced = path
                .strip_prefix(&self.root)
                .is_ok_and(|rel| keep.contains(rel));
            let old = std::fs::metadata(&path)
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.elapsed().ok())
                .is_some_and(|age| age >= ORPHAN_GRACE);
            if !referenced
                && old
                && let Err(e) = std::fs::remove_file(&path)
            {
                tracing::warn!("cannot remove old picture {}: {e}", path.display());
            }
        }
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

    /// Records `outcome` for `notes`, removes them from the inbox, and prunes their projects'
    /// pictures ([`Self::prune_images`]).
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
        let roots: BTreeSet<&Path> = notes.iter().map(|n| n.project.root.as_path()).collect();
        for root in roots {
            self.prune_logged(root);
        }
        Ok(())
    }

    /// [`Self::prune_images`], logging instead of failing: the notes are already safely
    /// filed, and the next prune tries again.
    fn prune_logged(&self, project_root: &Path) {
        if let Err(e) = self.prune_images(project_root) {
            tracing::warn!("cannot prune pictures of {}: {e}", project_root.display());
        }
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

    /// Projects the user may mean, the likeliest first, at most `limit`: that of the scene they
    /// started ([`trellis_proto::current_project`]), those they named for a
    /// program before, those with remarks, then the folders in `~/Projects` and
    /// `~/TrellisWorkspace`, the last changed first.
    #[must_use]
    pub fn likely_projects(&self, home: Option<&Path>, limit: usize) -> Vec<PathBuf> {
        let runtime = trellis_proto::runtime_paths::runtime_base_dir().ok();
        let current = runtime.and_then(|dir| trellis_proto::current_project::get(&dir));
        let mut found: Vec<PathBuf> = current.into_iter().collect();
        found.extend(self.learned().into_values());
        found.extend(self.projects().unwrap_or_default());
        let mut folders: Vec<_> = home
            .into_iter()
            .flat_map(|home| trellis_proto::trusted_folders::TRUSTED_FOLDERS.map(|f| home.join(f)))
            .filter_map(|folder| std::fs::read_dir(folder).ok())
            .flatten()
            .flatten()
            .filter(|entry| !entry.file_name().as_encoded_bytes().starts_with(b"."))
            .filter_map(|entry| Some((entry.metadata().ok()?, entry.path())))
            .filter(|(meta, _)| meta.is_dir())
            .map(|(meta, path)| (std::cmp::Reverse(meta.modified().ok()), path))
            .collect();
        folders.sort();
        found.extend(folders.into_iter().map(|(_, path)| path));
        let mut seen = BTreeSet::new();
        // One line for each is what the popup reads.
        let fits = |path: &PathBuf| {
            path.to_str()
                .is_some_and(|text| !text.contains(char::is_control))
        };
        found.retain(|path| fits(path) && path.is_dir() && seen.insert(path.clone()));
        found.truncate(limit);
        found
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

/// The store-relative directory of a project (`projects/<slug>`).
fn project_dir_rel(project_root: &Path) -> PathBuf {
    Path::new("projects").join(project_slug(project_root))
}

/// `<dir>/images/<id>.png`.
fn image_rel(dir: &Path, id: &str) -> PathBuf {
    dir.join("images").join(format!("{id}.png"))
}

fn write_json<T: Serialize + ?Sized>(path: &Path, value: &T) -> Result<(), WorkshopError> {
    let text = serde_json::to_string_pretty(value).map_err(|e| store_err(path, &e))?;
    write_bytes(path, text.as_bytes())
}

/// Writes `bytes` to a temporary name next to `path`, then renames it into place.
fn write_bytes(path: &Path, bytes: &[u8]) -> Result<(), WorkshopError> {
    let dir = path
        .parent()
        .ok_or_else(|| store_err(path, &"no parent directory"))?;
    std::fs::create_dir_all(dir).map_err(|e| store_err(dir, &e))?;
    let tmp = path.with_extension(format!("tmp-{}", std::process::id()));
    std::fs::write(&tmp, bytes).map_err(|e| store_err(&tmp, &e))?;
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
            image: None,
        }
    }

    fn outcome() -> Outcome {
        Outcome {
            status: OutcomeStatus::Failed,
            summary: "x".into(),
            detail: String::new(),
            branch: None,
            finished: Utc::now(),
        }
    }

    /// Makes `path` look `age` old.
    fn age_file(path: &Path, age: Duration) -> TestResult {
        let then = std::time::SystemTime::now()
            .checked_sub(age)
            .ok_or("clock too early")?;
        std::fs::File::options()
            .write(true)
            .open(path)?
            .set_modified(then)?;
        Ok(())
    }

    #[test]
    fn pictures_are_bounded_and_confined_to_images_folders() -> TestResult {
        let store = temp_store("pictures");
        let root = Path::new("/work/game");
        let rel = store.project_image_rel(root, "n1");
        assert_eq!(
            rel,
            Path::new("projects")
                .join(project_slug(root))
                .join("images/n1.png")
        );
        assert_eq!(
            store.unsorted_image_rel("n2"),
            Path::new("unsorted/images/n2.png")
        );
        assert_eq!(store.image_path(&rel), Some(store.root().join(&rel)));
        for bad in [
            "../images/x.png",
            "/etc/images/x.png",
            "projects/p/images/../inbox/x.png",
            "projects/p/inbox/x.json",
            "projects/p/images/x.json",
            "x.png",
            "",
        ] {
            assert_eq!(store.image_path(Path::new(bad)), None, "accepted {bad:?}");
        }
        // Exactly the limit is kept; one byte more is refused and nothing is written.
        let big = vec![7_u8; MAX_IMAGE_BYTES];
        let path = store.save_image(&rel, &big)?;
        assert_eq!(
            std::fs::metadata(&path)?.len(),
            u64::try_from(MAX_IMAGE_BYTES)?
        );
        let over = store.project_image_rel(root, "n3");
        let mut bigger = big;
        bigger.push(0);
        assert!(matches!(
            store.save_image(&over, &bigger),
            Err(WorkshopError::BadNote(_))
        ));
        assert!(!store.root().join(&over).exists());
        assert!(store.save_image(Path::new("../x.png"), b"png").is_err());
        // Notes written before pictures existed still load.
        let old = r#"{"id":"1","created":"2026-12-23T00:00:00Z","text":"t","kind":"remark","window":null,"project":{"root":"/work/game","evidence":"explicit","pid":null}}"#;
        assert_eq!(serde_json::from_str::<Note>(old)?.image, None);
        let without = serde_json::to_string(&note("/work/game", "t"))?;
        assert!(!without.contains("image"), "{without}");
        std::fs::remove_dir_all(store.root())?;
        Ok(())
    }

    #[test]
    fn assign_moves_the_picture_with_its_note() -> TestResult {
        let store = temp_store("assign-picture");
        let created = Utc::now();
        let id = note_id(created);
        let rel = store.unsorted_image_rel(&id);
        let old = store.save_image(&rel, b"png bytes")?;
        store.add_unsorted(&LooseNote {
            id: id.clone(),
            created,
            text: "muddy".into(),
            kind: NoteKind::Remark,
            window: None,
            image: Some(rel),
        })?;
        let root = Path::new("/work/song");
        let assigned = store.assign(&[], root)?;
        let moved = store.project_image_rel(root, &id);
        assert_eq!(
            assigned.first().and_then(|n| n.image.clone()),
            Some(moved.clone())
        );
        assert_eq!(std::fs::read(store.root().join(&moved))?, b"png bytes");
        assert!(!old.exists(), "the unsorted copy is removed");
        assert_eq!(
            store.pending(root)?.first().and_then(|n| n.image.clone()),
            Some(moved)
        );
        std::fs::remove_dir_all(store.root())?;
        Ok(())
    }

    #[test]
    fn a_prune_during_assign_keeps_the_picture_being_moved() -> TestResult {
        let store = temp_store("assign-race");
        let root = Path::new("/work/song");
        let mut moving = note("/work/song", "muddy");
        let from = store.save_image(&store.unsorted_image_rel(&moving.id), b"png")?;
        age_file(&from, ORPHAN_GRACE * 2)?;
        // Between these two steps of `assign`, another process prunes.
        moving.image = store.move_in_image(&from, &moving);
        store.prune_images(root)?;
        store.add(&moving)?;
        let rel = moving.image.clone().ok_or("the picture was dropped")?;
        assert!(store.root().join(&rel).is_file(), "pruned while moving");
        // The same when an interrupted assign left an old copy behind.
        store.save_image(&store.unsorted_image_rel(&moving.id), b"png")?;
        std::fs::remove_file(
            store
                .project_dir(root)
                .join("inbox")
                .join(format!("{}.json", moving.id)),
        )?;
        age_file(&store.root().join(&rel), ORPHAN_GRACE * 2)?;
        assert_eq!(store.move_in_image(&from, &moving), Some(rel.clone()));
        store.prune_images(root)?;
        assert!(store.root().join(&rel).is_file(), "old copy pruned");
        std::fs::remove_dir_all(store.root())?;
        Ok(())
    }

    #[test]
    fn finished_notes_keep_pictures_only_while_among_the_newest() -> TestResult {
        let store = temp_store("prune");
        let root = Path::new("/work/game");
        let mut notes = Vec::new();
        for i in 0..KEEP_DONE_IMAGES + 2 {
            let mut n = note("/work/game", &format!("remark {i}"));
            let rel = store.project_image_rel(root, &n.id);
            store.save_image(&rel, b"png")?;
            n.image = Some(rel);
            store.add(&n)?;
            notes.push(n);
        }
        // One still queued: it keeps its picture whatever its age.
        let queued = notes.pop().ok_or("no notes")?;
        let queued_file = store.root().join(queued.image.ok_or("no image")?);
        age_file(&queued_file, ORPHAN_GRACE * 2)?;
        // Orphans: a fresh one survives (its note may be on the way), an old one goes.
        let fresh = store.save_image(&store.project_image_rel(root, "fresh"), b"png")?;
        let stale = store.save_image(&store.project_image_rel(root, "stale"), b"png")?;
        age_file(&stale, ORPHAN_GRACE + Duration::from_secs(5))?;
        let loose_orphan = store.save_image(&store.unsorted_image_rel("gone"), b"png")?;
        age_file(&loose_orphan, ORPHAN_GRACE * 2)?;

        store.complete(&notes, &outcome())?;
        let done = store.done(root)?;
        assert_eq!(done.len(), KEEP_DONE_IMAGES + 1);
        let (old, new) = done.split_at(1);
        for finished in old {
            assert_eq!(finished.note.image, None, "the oldest lost its picture");
        }
        let first = notes
            .first()
            .and_then(|n| n.image.clone())
            .ok_or("no image")?;
        assert!(!store.root().join(first).exists());
        for finished in new {
            let rel = finished
                .note
                .image
                .clone()
                .ok_or("a newest note lost its picture")?;
            assert!(store.root().join(rel).exists());
        }
        assert!(queued_file.exists());
        assert!(fresh.exists());
        assert!(!stale.exists());
        assert!(!loose_orphan.exists());
        std::fs::remove_dir_all(store.root())?;
        Ok(())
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
        let a = project_slug(Path::new("/home/u/Projects/example-game"));
        assert!(a.starts_with("example-game-"), "{a}");
        assert_ne!(a, project_slug(Path::new("/other/example-game")));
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
