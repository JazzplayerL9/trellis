//! Which files the AI wrote, so that a card about printing one can say so.
//!
//! The checksum of everything written with `write_file` or exported is noted in
//! `~/.local/state/trellis/workshop-written/<project id>`, which the AI cannot reach. A checksum,
//! because a file can be renamed and is copied to the printer, where only its content is the
//! same. A file the user changed afterwards is another file.
//!
//! That a file is not in the notes proves nothing: the printer's Moonraker can rewrite what it is
//! given (`enable_object_processing`), the notes are about one project, and files from before the
//! notes are in none. So nothing ever says "not written by the AI".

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
        if let Some(Err(error)) = noted {
            tracing::warn!(%error, "cannot note what the AI wrote");
        }
        self.known.insert(sha256);
    }

    /// Whether there is a record that the AI wrote the file with this SHA-256.
    #[must_use]
    pub fn has(&self, sha256: &str) -> bool {
        self.known.contains(sha256)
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
        assert!(!notes.has("a"));
        notes.add("a".to_owned());
        assert!(notes.has("a"));
        let next = Written::open(&root, &project);
        assert_eq!((next.has("a"), next.has("b")), (true, false));

        // Without notes only what it saw itself is known.
        let mut none = Written::default();
        none.add("a".to_owned());
        assert_eq!((none.has("a"), none.has("b")), (true, false));
        Ok(())
    }
}
