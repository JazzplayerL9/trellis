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
//!
//! ## The picture
//! When the user turned pictures on for the project (`[worker] picture_projects`, see
//! [`Pictures`]), the note also carries a PNG of that window, captured with the `trellis-shot` library through the
//! compositor's trusted capture socket. Capture is best-effort and bounded by
//! [`PICTURE_TIMEOUT`]: a missing socket, a refusal (Privacy Blackout or a locked session), a
//! slow compositor or an oversized picture ([`crate::store::MAX_IMAGE_BYTES`]) means the note
//! is filed without one, and [`Picture::Missing`] says why. Privacy is checked three times:
//! the supervisor must say blackout is off before anything happens, the compositor refuses
//! capture by itself during blackout or lock, and the supervisor is asked again *after* the
//! capture, so a picture taken as blackout began is thrown away rather than kept. (A blackout
//! that begins in the instant between that last answer and the file write is not caught.)
//! Pictures are sent to the model with the brief; see [`crate::config`].
//!
//! Research (AGENTS.md Rule #5): none of the surveyed desktops attaches pictures to feedback.
//! The "ask again after the capture" step follows GNOME Shell, which stops running screencasts
//! when the lock screen comes up instead of trusting a check made at the start.

use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::Utc;
use trellis_client::Answer;
use trellis_proto::StateSnapshot;
use trellis_proto::state::WindowSummary;

use crate::WorkshopError;
use crate::config::WorkerConfig;
use crate::discover::{self, Evidence, ProjectMatch};
use crate::notes_file;
use crate::store::{LooseNote, Note, NoteKind, Store, WindowContext, note_id};

/// Longest remark accepted, in characters.
pub const MAX_NOTE_CHARS: usize = 2000;

/// The longest a note waits for its picture. The note popup waits up to five seconds for the
/// whole `note` command, so this stays well below that.
pub const PICTURE_TIMEOUT: Duration = Duration::from_secs(2);

/// Whether, and from where, a note takes a picture of its window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PictureSource {
    /// Pictures are not turned on for this project.
    Off,
    /// Capture through the trusted capture socket at this path.
    Socket(PathBuf),
    /// Pictures cannot be taken, for this reason (for example an unreadable `workshop.toml`,
    /// so it is not known whether the user turned them off).
    Unavailable(String),
}

/// Which notes get a picture.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pictures {
    /// Where pictures come from.
    pub source: PictureSource,
    /// The worker's settings, which say for which projects; `None` when they can't be read, so
    /// that every note says why it has no picture.
    pub config: Option<WorkerConfig>,
}

impl Pictures {
    /// The source for a note of the project at `root`. A remark without a project yet gets a
    /// picture if any project has them: it stays on this machine, and the worker checks again
    /// before it sends one.
    fn source_for(&self, root: Option<&Path>) -> PictureSource {
        let wanted = self.config.as_ref().is_none_or(|config| {
            root.map_or(!config.picture_projects.is_empty(), |root| {
                config.pictures_for(root)
            })
        });
        if wanted {
            self.source.clone()
        } else {
            PictureSource::Off
        }
    }
}

/// What became of a note's picture.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Picture {
    /// Taken and kept at this absolute path.
    Attached(PathBuf),
    /// Not taken or not kept, for this short reason.
    Missing(String),
    /// Not attempted: pictures are off, or the note is about no window.
    NotTaken,
}

impl Picture {
    /// The one line `trellis-workshop note` prints about the picture, if any.
    #[must_use]
    pub fn line(&self) -> Option<String> {
        match self {
            Self::Attached(_) => Some("picture attached".to_owned()),
            Self::Missing(why) => Some(format!("no picture: {why}")),
            Self::NotTaken => None,
        }
    }
}

/// What the user asked to capture.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptureRequest {
    /// The remark.
    pub text: String,
    /// A specific window, else the focused one.
    pub window_id: Option<u64>,
    /// A project named explicitly.
    pub project: Option<PathBuf>,
    /// What it is: for the worker, or only a note.
    pub kind: NoteKind,
    /// Keep nothing if no project can be found, and name some instead ([`Captured::Asked`]).
    pub ask: bool,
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
                .chain(&snapshot.wm.hidden_tabs)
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

/// The most projects [`Captured::Asked`] names: one for each digit key.
pub const MAX_ASKED: usize = 9;

/// Where a captured remark went.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Captured {
    /// Queued for its project.
    Queued(Note),
    /// Written into this file in its project's folder.
    Kept(PathBuf),
    /// Nothing was kept: the user has to say which project, perhaps one of these.
    Asked(Vec<PathBuf>),
    /// No project could be found; kept until `trellis-workshop assign` files it.
    Unsorted {
        /// The remark.
        note: LooseNote,
        /// A description of the window it was about.
        window: String,
    },
}

/// Captures `window_id` as PNG through the capture socket at `socket`, giving up after
/// `timeout`. The capture runs on its own thread, so a stuck compositor costs at most `timeout`.
///
/// # Errors
/// Returns a short reason: no socket, refused, timed out, failed, or too large.
pub async fn take_picture(
    socket: &Path,
    window_id: u64,
    timeout: Duration,
) -> Result<Vec<u8>, String> {
    let (send, receive) = std::sync::mpsc::channel();
    let socket = socket.to_path_buf();
    std::thread::Builder::new()
        .name("trellis-workshop-picture".into())
        .spawn(move || {
            let options = trellis_shot::CaptureOptions {
                paint_cursor: false,
                timeout,
            };
            let shot =
                trellis_shot::capture(&socket, &trellis_shot::Target::Window(window_id), options)
                    .and_then(|image| {
                        let mut png = Vec::new();
                        trellis_shot::write_png(&image, &mut png).map(|()| png)
                    });
            let _ = send.send(shot);
        })
        .map_err(|e| format!("cannot start the capture: {e}"))?;
    let waited = tokio::task::spawn_blocking(move || receive.recv_timeout(timeout))
        .await
        .map_err(|e| format!("capture: {e}"))?;
    match waited {
        Ok(Ok(png)) if png.len() > crate::store::MAX_IMAGE_BYTES => Err(format!(
            "the picture is over {} MB",
            crate::store::MAX_IMAGE_BYTES / (1024 * 1024)
        )),
        Ok(Ok(png)) => Ok(png),
        Ok(Err(error)) => Err(shot_reason(&error)),
        Err(_) => Err(format!(
            "the compositor did not answer within {} s",
            timeout.as_secs()
        )),
    }
}

/// A short reason for a failed capture.
fn shot_reason(error: &trellis_shot::ShotError) -> String {
    use trellis_shot::ShotError;
    match error {
        ShotError::NoCaptureSocket(_) => "no capture socket (is this a Trellis session?)".into(),
        ShotError::Refused => "capture refused (Privacy Blackout or a locked session)".into(),
        ShotError::Timeout(_) => "the compositor did not answer in time".into(),
        ShotError::NoSuchWindow(id) => format!("window {id} is gone"),
        other => other.to_string(),
    }
}

/// Takes and stores the picture for note `id` at store-relative `rel`, re-checking Privacy
/// Blackout at the supervisor `socket` once it is taken.
async fn attach_picture(
    store: &Store,
    socket: &Path,
    source: &PictureSource,
    window_id: Option<u64>,
    rel: &Path,
) -> Picture {
    let (capture_socket, id) = match (source, window_id) {
        (PictureSource::Off, _) | (_, None) => return Picture::NotTaken,
        (PictureSource::Unavailable(why), Some(_)) => return Picture::Missing(why.clone()),
        (PictureSource::Socket(path), Some(id)) => (path, id),
    };
    let png = match take_picture(capture_socket, id, PICTURE_TIMEOUT).await {
        Ok(png) => png,
        Err(why) => return Picture::Missing(why),
    };
    let still_clear = matches!(
        trellis_client::query(socket).await,
        Ok(answer) if trellis_client::require_clear(&answer).is_ok()
    );
    if !still_clear {
        // Dropped unseen: the bytes never reach the disk.
        return Picture::Missing("Privacy Blackout began; the picture was discarded".into());
    }
    match store.save_image(rel, &png) {
        Ok(path) => Picture::Attached(path),
        Err(error) => Picture::Missing(error.to_string()),
    }
}

/// Captures a remark and files it.
///
/// It asks the supervisor (refusing during Privacy Blackout), resolves the window and project,
/// takes the window's picture (see the module docs), queues the note, and remembers an explicit
/// project for the window's application.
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
    pictures: &Pictures,
) -> Result<(Captured, Picture), WorkshopError> {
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
    let id = note_id(created);
    let window_id = window.map(|w| w.id);
    let context = window.map(|w| WindowContext {
        app_id: w.app_id.clone(),
        title: w.title.clone(),
        pid: w.pid,
    });
    // An answer for one terminal says nothing about the next; it is still offered.
    let learned = if window
        .and_then(|w| w.pid)
        .is_some_and(discover::is_terminal)
    {
        std::collections::BTreeMap::new()
    } else {
        store.learned()
    };
    let project = match choose_project(explicit, window, &learned, |pid| {
        discover::project_of_process(pid, home)
    }) {
        Ok(project) => project,
        Err(WorkshopError::NoProject { .. }) if request.ask => {
            let likely = store.likely_projects(home, MAX_ASKED);
            return Ok((Captured::Asked(likely), Picture::NotTaken));
        }
        Err(WorkshopError::NoProject { window }) => {
            let rel = store.unsorted_image_rel(&id);
            let source = pictures.source_for(None);
            let picture = attach_picture(store, socket, &source, window_id, &rel).await;
            let note = LooseNote {
                id,
                created,
                text,
                kind: request.kind,
                window: context,
                image: matches!(picture, Picture::Attached(_)).then_some(rel),
            };
            store.add_unsorted(&note)?;
            return Ok((Captured::Unsorted { note, window }, picture));
        }
        Err(other) => return Err(other),
    };
    if project.evidence == Evidence::Explicit
        && let Some(window) = window
        && !window.app_id.is_empty()
    {
        store.learn(&window.app_id, &project.root)?;
    }
    if request.kind == NoteKind::Keep {
        let path = notes_file::append(&project.root, &text, created)
            .map_err(|e| WorkshopError::Store(format!("{}: {e}", project.root.display())))?;
        return Ok((Captured::Kept(path), Picture::NotTaken));
    }
    let rel = store.project_image_rel(&project.root, &id);
    let source = pictures.source_for(Some(&project.root));
    let picture = attach_picture(store, socket, &source, window_id, &rel).await;
    let note = Note {
        id,
        created,
        text,
        kind: request.kind,
        window: context,
        project,
        image: matches!(picture, Picture::Attached(_)).then_some(rel),
    };
    store.add(&note)?;
    Ok((Captured::Queued(note), picture))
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

    #[tokio::test]
    async fn pictures_give_up_quickly_and_say_why() -> TestResult {
        let dir = std::env::temp_dir().join(format!("twp-{}", std::process::id()));
        std::fs::create_dir_all(&dir)?;
        let missing = take_picture(&dir.join("absent.sock"), 1, PICTURE_TIMEOUT).await;
        assert!(
            missing
                .as_ref()
                .is_err_and(|why| why.starts_with("no capture socket")),
            "{missing:?}"
        );
        // A socket that accepts but never answers: the wait is bounded.
        let socket = dir.join("silent.sock");
        let _listener = std::os::unix::net::UnixListener::bind(&socket)?;
        let started = std::time::Instant::now();
        let silent = take_picture(&socket, 1, Duration::from_millis(300)).await;
        assert!(
            silent
                .as_ref()
                .is_err_and(|why| why.contains("did not answer")),
            "{silent:?}"
        );
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "{:?}",
            started.elapsed()
        );
        std::fs::remove_dir_all(&dir)?;
        Ok(())
    }

    #[test]
    fn picture_lines_are_short_and_optional() {
        assert_eq!(
            Picture::Attached("/x.png".into()).line().as_deref(),
            Some("picture attached")
        );
        assert_eq!(
            Picture::Missing("refused".into()).line().as_deref(),
            Some("no picture: refused")
        );
        assert_eq!(Picture::NotTaken.line(), None);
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
