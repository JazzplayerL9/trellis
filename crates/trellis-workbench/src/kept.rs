//! Copies of what a workshop chat replaced or deleted.
//!
//! The user approves each such step, but may see only later that it was a mistake. So the old
//! version is copied first, to a folder of the project's own in Trellis's state folder
//! (`~/.local/state/trellis/workshop-kept/<name>-<id>`, for the user alone). The AI cannot reach
//! it. The card names the folder and the answer names the file. If the copy cannot be made,
//! nothing is replaced or deleted.
//!
//! Copies go after [`KEPT_DAYS`] days, whenever any workshop chat starts, and earlier if a
//! project has more than [`MAX_COPIES`] or [`MAX_KEPT_BYTES`]: the oldest first.
//!
//! # What is not copied
//! * A file larger than [`crate::files::MAX_MODEL_FILE`].
//! * A file with a private key in it. Files with secret names cannot be written or deleted here
//!   at all ([`crate::names`]); this is one under an ordinary name. Someone who deletes or
//!   replaces a key wants it gone, and a second copy in a place they may not think of would
//!   outlive that.
//!
//! The card says so, before the user decides.

use std::cmp::Reverse;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use trellis_proto::runtime_paths::ensure_private_dir;
use trellis_proto::workshop_call::KEPT_DAYS;

use crate::confined::{Confined, EntryKind, FolderError, RelPath};
use crate::project::Project;

/// The folder below Trellis's state folder.
pub const KEPT_DIR: &str = "workshop-kept";

/// Most copies kept for a project.
pub const MAX_COPIES: usize = 200;

/// Most bytes kept for a project.
pub const MAX_KEPT_BYTES: u64 = 256 * 1024 * 1024;

/// Longest part of a file's or a project's name used in a copy's, in bytes.
const MAX_NAME: usize = 60;

/// How often another name is tried if one is taken.
const NAME_TRIES: u32 = 1000;

/// Where copies for one project go.
#[derive(Debug)]
pub struct Kept {
    folder: Confined,
    path: PathBuf,
}

/// `name` in plain letters, short enough to be part of a file name.
fn plain(name: &str) -> String {
    name.chars()
        .map(|c| match c {
            'a'..='z' | 'A'..='Z' | '0'..='9' | '.' | '_' | '-' => c,
            _ => '_',
        })
        .take(MAX_NAME)
        .collect()
}

impl Kept {
    /// The folder for `project` below `root`, made if need be. Clears old copies of every
    /// project.
    ///
    /// # Errors
    /// A sentence if it cannot be used.
    pub fn open(root: &Path, project: &Project) -> Result<Self, String> {
        let say = |e: std::io::Error| format!("{}: {e}", root.display());
        let path = root.join(format!("{}-{}", plain(&project.name()), project.id()));
        for dir in [root, &path] {
            ensure_private_dir(dir).map_err(say)?;
        }
        let root = std::fs::canonicalize(root).map_err(say)?;
        clear_old(&root, SystemTime::now()).map_err(|e| e.to_string())?;
        let path = std::fs::canonicalize(&path).map_err(say)?;
        let folder = Confined::open(&path).map_err(say)?;
        Ok(Self { folder, path })
    }

    /// Its path, for the card.
    #[must_use]
    pub fn path(&self) -> String {
        self.path.display().to_string()
    }

    /// Keeps `bytes`, which were the file `name`, and returns the path of the copy.
    ///
    /// # Errors
    /// [`FolderError`] if it cannot be written.
    pub fn put(&self, name: &str, bytes: &[u8]) -> Result<String, FolderError> {
        let time = chrono::Local::now().format("%Y-%m-%d_%H-%M-%S");
        for attempt in 1..=NAME_TRIES {
            let file = format!("{time}_{attempt}_{}", plain(name));
            match self.folder.create_private(&RelPath::parse(&file)?, bytes) {
                Err(FolderError::Exists) => {}
                Err(other) => return Err(other),
                Ok(()) => {
                    clear(&self.folder, SystemTime::now(), Some(&file));
                    return Ok(self.path.join(file).display().to_string());
                }
            }
        }
        Err(FolderError::Exists)
    }
}

/// Clears old copies in every folder below `root`.
fn clear_old(root: &Path, now: SystemTime) -> Result<(), FolderError> {
    let (projects, _) = Confined::open(root)?.list(&RelPath::ROOT, usize::MAX)?;
    for project in projects {
        if project.kind == EntryKind::Folder
            && let Ok(folder) = Confined::open(&root.join(project.name))
        {
            clear(&folder, now, None);
        }
    }
    Ok(())
}

/// Removes what is too old or too much, never `newest`. What cannot be removed stays.
fn clear(folder: &Confined, now: SystemTime, newest: Option<&str>) {
    let limit = Duration::from_secs(KEPT_DAYS.saturating_mul(24 * 60 * 60));
    let now = now.duration_since(UNIX_EPOCH).unwrap_or_default();
    let Ok((entries, _)) = folder.list(&RelPath::ROOT, usize::MAX) else {
        return;
    };
    let mut copies: Vec<_> = entries
        .into_iter()
        .filter(|entry| newest != Some(entry.name.as_str()))
        .filter_map(|entry| {
            let path = RelPath::parse(&entry.name).ok()?;
            let id = folder.identify(&path).ok()??;
            Some((id.modified(), id.size, path))
        })
        .collect();
    // The newest first, so that they get the room there is.
    copies.sort_by_key(|(modified, _, path)| Reverse((*modified, path.to_string())));
    let (mut count, mut bytes) = (0_usize, 0_u64);
    if let Some(id) = newest
        .and_then(|name| RelPath::parse(name).ok())
        .and_then(|path| folder.identify(&path).ok().flatten())
    {
        (count, bytes) = (1, id.size);
    }
    for (modified, size, path) in copies {
        count = count.saturating_add(1);
        bytes = bytes.saturating_add(size);
        let old = now.saturating_sub(modified) > limit;
        if (old || count > MAX_COPIES || bytes > MAX_KEPT_BYTES)
            && let Err(error) = folder.discard(&path)
        {
            tracing::warn!(%error, "cannot remove an old copy");
        }
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt as _;

    use trellis_test_support::scratch::ScratchDir;

    use super::*;
    use crate::project::Surroundings;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn copies_are_private_and_leave_when_old_or_too_many() -> TestResult {
        let base = ScratchDir::new("kept")?;
        let around = Surroundings {
            home: base.join("home"),
            private: Vec::new(),
        };
        let (mine, other) = (base.join("home/my lamp"), base.join("home/other"));
        std::fs::create_dir_all(&mine)?;
        std::fs::create_dir_all(&other)?;
        let root = base.join("state/kept");
        let kept = Kept::open(&root, &Project::at(&mine, &around)?)?;
        assert!(kept.path().contains("/my_lamp-"), "{}", kept.path());

        let first = kept.put("a/../\u{e4}.md", b"one")?;
        let second = kept.put("a.md", b"two")?;
        assert_ne!(first, second);
        assert_eq!(std::fs::read(&first)?, b"one");
        for path in [&first, &second] {
            assert!(Path::new(path).starts_with(kept.path()), "{path}");
            assert_eq!(std::fs::metadata(path)?.permissions().mode() & 0o777, 0o600);
        }
        let folder = std::fs::metadata(kept.path())?.permissions().mode();
        assert_eq!(folder & 0o777, 0o700);

        // Starting any project's chat clears what is too old, and nothing else.
        let days = |days: u64| SystemTime::now() - Duration::from_secs(days * 24 * 60 * 60);
        let date = |path: &str, when| {
            std::fs::File::options()
                .write(true)
                .open(path)?
                .set_modified(when)
        };
        date(&first, days(KEPT_DAYS + 1))?;
        date(&second, days(KEPT_DAYS - 1))?;
        Kept::open(&root, &Project::at(&other, &around)?)?;
        assert!(!Path::new(&first).exists() && Path::new(&second).exists());

        // The oldest makes room, the newest never does.
        for _ in 0..MAX_COPIES {
            kept.put("b", b"x")?;
        }
        assert!(!Path::new(&second).exists());
        assert_eq!(std::fs::read_dir(kept.path())?.count(), MAX_COPIES);
        Ok(())
    }

    #[test]
    fn a_large_copy_makes_room_for_the_newest() -> TestResult {
        let base = ScratchDir::new("kept")?;
        let around = Surroundings {
            home: base.join("home"),
            private: Vec::new(),
        };
        let lamp = base.join("home/lamp");
        std::fs::create_dir_all(&lamp)?;
        let kept = Kept::open(&base.join("kept"), &Project::at(&lamp, &around)?)?;
        let huge = kept.put("huge", b"")?;
        std::fs::File::options()
            .write(true)
            .open(&huge)?
            .set_len(MAX_KEPT_BYTES - 1)?;
        let last = kept.put("last", b"x")?;
        assert!(Path::new(&last).exists() && Path::new(&huge).exists());
        let last = kept.put("one byte too many", b"x")?;
        assert!(Path::new(&last).exists() && !Path::new(&huge).exists());
        Ok(())
    }
}
