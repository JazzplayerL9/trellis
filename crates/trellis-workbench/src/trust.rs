//! Whether a workshop chat may start in a folder right away, or the user has to agree first.
//!
//! Folders in `~/Projects` and `~/TrellisWorkspace` ([`TRUSTED_FOLDERS`]) are there to be worked
//! in. Any other folder that can be a project at all ([`Project::at`]) needs a yes, and so does
//! one in the two that looks synced: what the AI writes there also goes somewhere else.
//!
//! # What "looks synced" means
//! There is no way to ask the system: [`trellis_proto::synced_folders`] goes by names, by files
//! the sync programs leave behind and by the kind of file system. It is a hint for the card, and
//! it misses a folder that was renamed and has no such file. Outside the two trusted
//! folders that costs only the hint: the question comes anyway.

use std::path::{Path, PathBuf};

use trellis_proto::synced_folders::{by_mark, by_mount, by_name, mounts};
use trellis_proto::trusted_folders::TRUSTED_FOLDERS;
use trellis_proto::workshop_call::Synced;

use crate::project::{Project, Surroundings};

/// Whether the user has to agree to a folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trust {
    /// No.
    Trusted,
    /// Yes, and this is known about who else gets what is written there.
    Ask(Option<Synced>),
}

/// Whether the user has to agree to `project`.
#[must_use]
pub fn judge(project: &Project, around: &Surroundings) -> Trust {
    judge_with(project.path(), &around.home, &mounts())
}

fn judge_with(path: &Path, home: &Path, mounts: &str) -> Trust {
    let real = |path: PathBuf| std::fs::canonicalize(&path).unwrap_or(path);
    let trusted = TRUSTED_FOLDERS
        .iter()
        .map(|name| real(home.join(name)))
        .find(|folder| path.starts_with(folder) && path != folder);
    let home = real(home.to_owned());
    // The name of the user's home folder says nothing.
    let looked_at = |folder: &&Path| !home.starts_with(folder);
    // The user chose the trusted folder's own place; only what is below it can surprise.
    let named = |folder: &&Path| {
        trusted
            .as_ref()
            .is_none_or(|trusted| *folder != trusted && folder.starts_with(trusted))
    };
    let folders = || path.ancestors().filter(looked_at);
    let marked = || folders().chain(path.starts_with(&home).then_some(home.as_path()));
    let name = |folder: &Path| {
        folder
            .file_name()
            .and_then(|n| n.to_str())
            .and_then(by_name)
    };
    let synced = folders()
        .filter(named)
        .find_map(name)
        .or_else(|| marked().find_map(|folder| by_mark(folder, &home)))
        .or_else(|| by_mount(path, mounts));
    if trusted.is_some() && synced.is_none() {
        Trust::Trusted
    } else {
        Trust::Ask(synced)
    }
}

#[cfg(test)]
mod tests {
    use trellis_test_support::scratch::ScratchDir;

    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn only_the_two_folders_are_trusted_and_only_unless_synced() -> TestResult {
        let base = ScratchDir::new("trust")?;
        let home = base.join("home");
        for dir in [
            "Projects/lamp/src",
            "Projects/shared/.stfolder",
            "Projects/shared/deep",
            "Projects/Dropbox/a",
            "Projects/Tresorit/a",
            "Projects/drive/.insync-trash",
            "TrellisWorkspace/a",
            "Projects2/a",
            "work/a",
            "Google Drive/a",
            ".dropbox",
        ] {
            std::fs::create_dir_all(home.join(dir))?;
        }
        let google = Trust::Ask(Some(Synced::GoogleDrive));
        let elsewhere = Trust::Ask(Some(Synced::Elsewhere));
        for (path, trust) in [
            ("Projects/lamp", Trust::Trusted),
            ("Projects/lamp/src", Trust::Trusted),
            ("TrellisWorkspace/a", Trust::Trusted),
            ("Projects2/a", Trust::Ask(None)),
            ("work/a", Trust::Ask(None)),
            ("Projects", Trust::Ask(None)),
            ("Google Drive/a", google),
            ("Projects/shared", elsewhere),
            ("Projects/shared/deep", elsewhere),
            ("Projects/Dropbox/a", elsewhere),
            ("Projects/Tresorit/a", elsewhere),
            ("Projects/drive", google),
        ] {
            assert_eq!(judge_with(&home.join(path), &home, ""), trust, "{path}");
        }
        // The folder may be a link; what counts is where it leads.
        let moved = base.join("moved");
        std::fs::create_dir_all(moved.join("a"))?;
        std::fs::remove_dir_all(home.join("TrellisWorkspace"))?;
        std::os::unix::fs::symlink(&moved, home.join("TrellisWorkspace"))?;
        assert_eq!(judge_with(&moved.join("a"), &home, ""), Trust::Trusted);
        Ok(())
    }

    #[test]
    fn a_mount_in_a_trusted_folder_is_asked_about() {
        let mounts = "22 1 0:20 / / rw - ext4 /dev/sda1 rw\n\
            31 22 0:31 / /home/me/Projects/nas rw - nfs4 nas:/x rw\n";
        let on = |path: &str| judge_with(Path::new(path), Path::new("/home/me"), mounts);
        assert_eq!(on("/home/me/Projects/a"), Trust::Trusted);
        assert_eq!(
            on("/home/me/Projects/nas/a"),
            Trust::Ask(Some(Synced::Elsewhere))
        );
    }

    #[test]
    fn a_home_folder_that_is_synced_itself_is_noticed() -> TestResult {
        let home = ScratchDir::new("trust-home")?;
        std::fs::create_dir_all(home.join("Projects/lamp"))?;
        let judged = || judge_with(&home.join("Projects/lamp"), &home, "");
        std::fs::create_dir(home.join(".dropbox"))?;
        assert_eq!(judged(), Trust::Trusted, "only settings");
        std::fs::create_dir(home.join(".stfolder"))?;
        assert_eq!(judged(), Trust::Ask(Some(Synced::Elsewhere)));
        Ok(())
    }
}
