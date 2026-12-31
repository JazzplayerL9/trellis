//! The project the user is working on: that of the scene they started last.
//!
//! The compositor notes it in `$XDG_RUNTIME_DIR/trellis/project`. The chat panel takes it for
//! `/workshop` without a folder, and `Super+N` offers it first when the window does not tell the
//! project. It only spares the user a choice: whoever reads it still checks what a folder may be
//! used for, as if its name had been typed.
//!
//! Only a scene the user started counts, not one the AI did, so that a model cannot choose what
//! `/workshop` means. It lasts until another scene is started or the session ends.
//!
//! # Research (Rule #0; behaviour only)
//! **KDE** Activities have a current activity that programs can ask for. Here only Trellis's own
//! parts know it, and the user sees the folder before anything uses it.

use std::io;
use std::path::{Path, PathBuf};

use crate::runtime_paths::{read_capped, verify_private_dir, write_private_atomic};

const MAX_BYTES: u64 = 4096;

fn file(runtime: &Path) -> PathBuf {
    runtime.join("trellis").join("project")
}

/// Notes the project; `None` if there is none now.
///
/// # Errors
/// The I/O error if it cannot be written, or removed. A name that is no text in one line cannot.
pub fn set(runtime: &Path, project: Option<&Path>) -> io::Result<()> {
    let path = file(runtime);
    let Some(project) = project else {
        return match std::fs::remove_file(path) {
            Err(err) if err.kind() != io::ErrorKind::NotFound => Err(err),
            _ => Ok(()),
        };
    };
    let text = project
        .to_str()
        .filter(|text| !text.contains(char::is_control))
        .ok_or_else(|| io::Error::other("the project's path is no plain text"))?;
    write_private_atomic(&path, text.as_bytes())
}

/// The project, if there is one and its folder is there.
#[must_use]
pub fn get(runtime: &Path) -> Option<PathBuf> {
    let path = file(runtime);
    verify_private_dir(path.parent()?).ok()?;
    let text = read_capped(&path, MAX_BYTES).ok()?;
    let plain = !text.contains(char::is_control);
    let project = PathBuf::from(text);
    (plain && project.is_absolute() && project.is_dir()).then_some(project)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_is_there_until_it_is_taken_back() -> io::Result<()> {
        let dir = std::env::temp_dir().join(format!("trellis-project-{}", std::process::id()));
        let lamp = dir.join("the lamp");
        std::fs::create_dir_all(&lamp)?;
        assert_eq!(get(&dir), None);
        set(&dir, Some(&lamp))?;
        assert_eq!(get(&dir), Some(lamp.clone()));
        assert!(set(&dir, Some(Path::new("/a\nb"))).is_err());
        std::fs::remove_dir(&lamp)?;
        assert_eq!(get(&dir), None, "the folder is gone");
        for odd in ["lamp", "/tmp\n", ""] {
            write_private_atomic(&file(&dir), odd.as_bytes())?;
            assert_eq!(get(&dir), None, "{odd:?}");
        }
        set(&dir, None)?;
        set(&dir, None)?;
        std::fs::remove_dir_all(dir)
    }
}
