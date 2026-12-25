//! Which files the AI wrote, so that a card about printing one can say so.
//!
//! The checksum of everything written with `write_file` or exported is noted in
//! `~/.local/state/trellis/workshop-written/<project id>`, which the AI cannot reach. A checksum,
//! because a file can be renamed and is copied to the printer, where only its content is the
//! same. A file the user changed afterwards is another file.
//!
//! If the notes cannot be read or are full, a file that is not in them is "not known", never
//! "not written by the AI".

use std::collections::BTreeSet;
use std::io::{self, Read as _, Write as _};
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};

use trellis_proto::runtime_paths::ensure_private_dir;

use crate::project::Project;

/// The folder below Trellis's state folder.
pub const WRITTEN_DIR: &str = "workshop-written";

/// Longest list, in bytes: about 16000 files.
const MAX_NOTES: u64 = 1024 * 1024;

/// The checksums of what the AI wrote in one project.
#[derive(Debug, Default)]
pub struct Written {
    known: BTreeSet<String>,
    file: Option<PathBuf>,
    /// Whether every file it wrote is in `known`.
    complete: bool,
}

impl Written {
    /// The notes about `project` below `root`.
    #[must_use]
    pub fn open(root: &Path, project: &Project) -> Self {
        let file = root.join(project.id());
        let read = || -> io::Result<String> {
            ensure_private_dir(root)?;
            let mut text = String::new();
            match std::fs::File::open(&file) {
                Ok(notes) => notes.take(MAX_NOTES).read_to_string(&mut text)?,
                Err(error) if error.kind() == io::ErrorKind::NotFound => 0,
                Err(error) => return Err(error),
            };
            Ok(text)
        };
        match read() {
            Ok(text) => Self {
                complete: u64::try_from(text.len()).is_ok_and(|size| size < MAX_NOTES),
                known: text.lines().map(str::to_owned).collect(),
                file: Some(file),
            },
            Err(error) => {
                tracing::warn!(%error, "no notes about what the AI wrote");
                Self::default()
            }
        }
    }

    /// Notes that the AI wrote a file with this SHA-256.
    pub fn add(&mut self, sha256: String) {
        if self.known.contains(&sha256) {
            return;
        }
        let noted = self.file.as_ref().map(|file| {
            let mut options = std::fs::OpenOptions::new();
            let options = options.append(true).create(true).mode(0o600);
            options
                .open(file)
                .and_then(|mut notes| notes.write_all(format!("{sha256}\n").as_bytes()))
        });
        if !matches!(noted, Some(Ok(()))) {
            self.complete = false;
        }
        self.known.insert(sha256);
    }

    /// Whether the AI wrote the file with this SHA-256, if that is known.
    #[must_use]
    pub fn has(&self, sha256: &str) -> Option<bool> {
        let found = self.known.contains(sha256);
        (found || self.complete).then_some(found)
    }
}

#[cfg(test)]
mod tests {
    use trellis_test_support::scratch::ScratchDir;

    use super::*;
    use crate::project::Surroundings;

    #[test]
    fn what_was_written_is_known_in_the_next_chat() -> Result<(), Box<dyn std::error::Error>> {
        let base = ScratchDir::new("written")?;
        let (home, root) = (base.join("home"), base.join("state/written"));
        let lamp = home.join("lamp");
        std::fs::create_dir_all(&lamp)?;
        let around = Surroundings {
            home,
            private: Vec::new(),
        };
        let project = Project::at(&lamp, &around)?;
        let mut notes = Written::open(&root, &project);
        assert_eq!(notes.has("a"), Some(false));
        notes.add("a".to_owned());
        assert_eq!(notes.has("a"), Some(true));
        let next = Written::open(&root, &project);
        assert_eq!((next.has("a"), next.has("b")), (Some(true), Some(false)));

        // Without notes only what it saw itself is known.
        let mut none = Written::default();
        none.add("a".to_owned());
        assert_eq!((none.has("a"), none.has("b")), (Some(true), None));
        let file = root.join(project.id());
        std::fs::write(&file, "x".repeat(usize::try_from(MAX_NOTES)?))?;
        assert_eq!(Written::open(&root, &project).has("b"), None);
        Ok(())
    }
}
