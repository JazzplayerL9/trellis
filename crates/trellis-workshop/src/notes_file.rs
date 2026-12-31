//! Notes that are only notes: a plain text file in the project's own folder.
//!
//! [`FILE_NAME`] is Markdown, one line for each note, the newest last. The user can read and
//! change it with anything, and so can a chat about the project. Nothing works on it by itself.
//!
//! # Private by default
//! A project may be published with everything in it, and a note is nobody else's business. So
//! only the user may read the file, and in a git repository it is named in `.git/info/exclude`,
//! which stays on this computer, when it is made. Whoever wants to share it removes that line.
//!
//! # Research (Rule #0; behaviour only)
//! - **KDE** sticky notes and **GNOME** Notes keep theirs in a store of their own, apart from the
//!   work they are about. **Obsidian** and **Logseq** use plain Markdown files in the user's
//!   folder, which outlive the program. This is the second way.

use std::fs::{File, OpenOptions};
use std::io::{self, Read as _, Write as _};
use std::os::unix::fs::{MetadataExt as _, OpenOptionsExt as _};
use std::path::{Path, PathBuf};

use chrono::{DateTime, Local, Utc};

/// The file's name, in the project's folder.
pub const FILE_NAME: &str = "TRELLIS-NOTES.md";

const HEADING: &str = "# Notes\n\nTaken with Super+N in Trellis. Change this file as you like.\n\n";

/// The most of `.git/info/exclude` that is read.
const MAX_EXCLUDE_BYTES: u64 = 1024 * 1024;

/// Adds `text`, made at `created`, to the notes of the project at `root`, and says where.
///
/// # Errors
/// The file cannot be written, or is a link or no regular file.
pub fn append(root: &Path, text: &str, created: DateTime<Utc>) -> io::Result<PathBuf> {
    let path = root.join(FILE_NAME);
    let mut options = OpenOptions::new();
    options.append(true).mode(0o600);
    let mut file = match options.clone().create_new(true).open(&path) {
        Ok(mut file) => {
            if let Err(err) = keep_out_of_git(root) {
                tracing::warn!(error = %err, "git was not told to leave the notes out");
            }
            file.write_all(HEADING.as_bytes())?;
            file
        }
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
            // The project may be somebody else's: a link here could lead anywhere, and a pipe
            // would never open.
            let seen = std::fs::symlink_metadata(&path)?;
            if !seen.is_file() {
                return Err(io::Error::other(format!("{FILE_NAME} is no plain file")));
            }
            let file = options.open(&path)?;
            let opened = file.metadata()?;
            if (opened.dev(), opened.ino()) != (seen.dev(), seen.ino()) {
                return Err(io::Error::other(format!("{FILE_NAME} was replaced")));
            }
            file
        }
        Err(err) => return Err(err),
    };
    let when = created.with_timezone(&Local).format("%Y-%m-%d %H:%M");
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let newline = if ends_with_newline(&path)? { "" } else { "\n" };
    file.write_all(format!("{newline}- {when}: {text}\n").as_bytes())?;
    Ok(path)
}

/// Whether the file at `path` ends with a line break: an editor may have left the last out.
fn ends_with_newline(path: &Path) -> io::Result<bool> {
    use std::io::{Seek as _, SeekFrom};
    let mut file = File::open(path)?;
    if file.metadata()?.len() == 0 {
        return Ok(true);
    }
    file.seek(SeekFrom::End(-1))?;
    let mut last = [0];
    file.read_exact(&mut last)?;
    Ok(last == *b"\n")
}

/// Names the file in `.git/info/exclude` of the repository at `root`, if it is one.
fn keep_out_of_git(root: &Path) -> io::Result<()> {
    let git = root.join(".git");
    let is_folder = |path: &Path| std::fs::symlink_metadata(path).is_ok_and(|m| m.is_dir());
    if !is_folder(&git) {
        return Ok(());
    }
    let info = git.join("info");
    if !is_folder(&info) {
        std::fs::create_dir(&info)?;
    }
    let path = info.join("exclude");
    let line = format!("/{FILE_NAME}");
    let mut before = String::new();
    match std::fs::symlink_metadata(&path) {
        Ok(meta) if !meta.is_file() => return Err(io::Error::other("exclude is no plain file")),
        Ok(_) => {
            File::open(&path)?
                .take(MAX_EXCLUDE_BYTES)
                .read_to_string(&mut before)?;
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(err) => return Err(err),
    }
    if before.lines().any(|one| one.trim() == line) {
        return Ok(());
    }
    let newline = if before.is_empty() || before.ends_with('\n') {
        ""
    } else {
        "\n"
    };
    OpenOptions::new()
        .append(true)
        .create(true)
        .open(&path)?
        .write_all(format!("{newline}{line}\n").as_bytes())
}

#[cfg(test)]
mod tests {
    use trellis_test_support::scratch::ScratchDir;

    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn notes_are_lines_in_a_private_file_that_git_leaves_out() -> TestResult {
        let dir = ScratchDir::new("notes")?;
        std::fs::create_dir_all(dir.join(".git/info"))?;
        std::fs::write(dir.join(".git/info/exclude"), "*.o")?;
        let created = Utc::now();
        let path = append(&dir, "gears  should\nhurt", created)?;
        append(&dir, "- and more", created)?;
        // As an editor may leave it.
        let text = std::fs::read_to_string(&path)?;
        std::fs::write(&path, text.trim_end())?;
        append(&dir, "last", created)?;

        let when = created.with_timezone(&Local).format("%Y-%m-%d %H:%M");
        let expected =
            format!("{HEADING}- {when}: gears should hurt\n- {when}: - and more\n- {when}: last\n");
        assert_eq!(std::fs::read_to_string(&path)?, expected);
        assert_eq!(std::fs::metadata(&path)?.mode() & 0o777, 0o600);
        let exclude = std::fs::read_to_string(dir.join(".git/info/exclude"))?;
        assert_eq!(exclude, format!("*.o\n/{FILE_NAME}\n"));
        Ok(())
    }

    #[test]
    fn a_link_in_the_project_is_not_followed() -> TestResult {
        let dir = ScratchDir::new("notes-link")?;
        let elsewhere = dir.join("elsewhere");
        std::fs::write(&elsewhere, "mine")?;
        let project = dir.join("project");
        std::fs::create_dir(&project)?;
        std::os::unix::fs::symlink(&elsewhere, project.join(FILE_NAME))?;
        assert!(append(&project, "x", Utc::now()).is_err());
        assert_eq!(std::fs::read_to_string(&elsewhere)?, "mine");
        Ok(())
    }
}
