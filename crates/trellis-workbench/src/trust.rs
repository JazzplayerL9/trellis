//! Whether a workshop chat may start in a folder right away, or the user has to agree first.
//!
//! Folders in `~/Projects` and `~/TrellisWorkspace` ([`TRUSTED_FOLDERS`]) are there to be worked
//! in. Any other folder that can be a project at all ([`Project::at`]) needs a yes, and so does
//! one in the two that looks synced: what the AI writes there also goes somewhere else.
//!
//! # What "looks synced" means
//! There is no way to ask the system. This goes by the usual names of such folders, by files
//! the sync programs leave in them, and by the kind of file system. It is a hint for the card,
//! and it misses a folder that was renamed and has no such file. Outside the two trusted
//! folders that costs only the hint: the question comes anyway.

use std::path::{Path, PathBuf};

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

/// Files and folders sync programs leave at the top of what they sync, by how they begin.
const MARKS: &[(&str, Synced)] = &[
    (".tmp.drivedownload", Synced::GoogleDrive),
    (".tmp.driveupload", Synced::GoogleDrive),
    (".insync", Synced::GoogleDrive),
    (".stfolder", Synced::Elsewhere),
    (".dropbox", Synced::Elsewhere),
    (".nextcloudsync", Synced::Elsewhere),
    (".owncloudsync", Synced::Elsewhere),
    (".sync_", Synced::Elsewhere),
];

/// Most entries of a folder looked at for [`MARKS`].
const MAX_LOOKED_AT: usize = 5_000;

/// What the name of a folder says.
fn by_name(name: &str) -> Option<Synced> {
    let lower: String = name
        .to_lowercase()
        .chars()
        .filter(|c| !matches!(c, ' ' | '-' | '_'))
        .collect();
    let google = ["googledrive", "gdrive", "mydrive", "insync"];
    let others = [
        "dropbox",
        "onedrive",
        "nextcloud",
        "owncloud",
        "megasync",
        "pcloud",
        "syncthing",
        "icloud",
        "seafile",
        "protondrive",
    ];
    if google.iter().any(|known| lower.starts_with(known))
        || lower.contains("googledrive")
        || lower.ends_with("@gmail.com")
    {
        Some(Synced::GoogleDrive)
    } else {
        others
            .iter()
            .any(|known| lower.starts_with(known))
            .then_some(Synced::Elsewhere)
    }
}

/// What the files at the top of `folder` say.
fn by_mark(folder: &Path) -> Option<Synced> {
    let entries = std::fs::read_dir(folder).ok()?;
    entries.take(MAX_LOOKED_AT).flatten().find_map(|entry| {
        let name = entry.file_name();
        let name = name.to_str()?;
        MARKS
            .iter()
            .find(|(mark, _)| name.starts_with(mark))
            .map(|(_, synced)| *synced)
    })
}

/// A path as `/proc/self/mountinfo` writes it, with `\040` for a space.
fn unescaped(field: &str) -> PathBuf {
    let mut path = field.to_owned();
    for (code, meant) in [
        ("\\040", " "),
        ("\\011", "\t"),
        ("\\012", "\n"),
        ("\\134", "\\"),
    ] {
        path = path.replace(code, meant);
    }
    path.into()
}

/// What the kind of file system `path` is on says, from the text of `/proc/self/mountinfo`.
fn by_mount(path: &Path, mounts: &str) -> Option<Synced> {
    let (_, kind, source) = mounts
        .lines()
        .filter_map(|line| {
            let (before, after) = line.split_once(" - ")?;
            let at = unescaped(before.split(' ').nth(4)?);
            let mut after = after.split(' ');
            let kind = after.next()?.to_lowercase();
            let source = after.next().unwrap_or_default().to_lowercase();
            path.starts_with(&at)
                .then(|| (at.components().count(), kind, source))
        })
        // The last of several mounts on one folder is the one seen.
        .max_by_key(|(depth, ..)| *depth)?;
    let network = ["nfs", "nfs4", "cifs", "smb3", "smbfs", "9p", "ceph", "afs"];
    if !kind.starts_with("fuse.") && !network.contains(&kind.as_str()) {
        return None;
    }
    let google = format!("{kind} {source}");
    Some(if google.contains("google") || google.contains("gdrive") {
        Synced::GoogleDrive
    } else {
        Synced::Elsewhere
    })
}

/// Whether the user has to agree to `project`.
#[must_use]
pub fn judge(project: &Project, around: &Surroundings) -> Trust {
    let mounts = std::fs::read_to_string("/proc/self/mountinfo").unwrap_or_default();
    judge_with(project.path(), &around.home, &mounts)
}

fn judge_with(path: &Path, home: &Path, mounts: &str) -> Trust {
    let real = |path: PathBuf| std::fs::canonicalize(&path).unwrap_or(path);
    let trusted = TRUSTED_FOLDERS
        .iter()
        .map(|name| real(home.join(name)))
        .find(|folder| path.starts_with(folder) && path != folder);
    let home = real(home.to_owned());
    // A sync program's settings in the home folder itself say nothing about what is in it.
    let looked_at = |folder: &&Path| !home.starts_with(folder);
    // The user chose the trusted folder's own place; only what is below it can surprise.
    let named = |folder: &&Path| {
        trusted
            .as_ref()
            .is_none_or(|trusted| *folder != trusted && folder.starts_with(trusted))
    };
    let folders = || path.ancestors().filter(looked_at);
    let name = |folder: &Path| {
        folder
            .file_name()
            .and_then(|n| n.to_str())
            .and_then(by_name)
    };
    let synced = folders()
        .filter(named)
        .find_map(name)
        .or_else(|| folders().find_map(by_mark))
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
    fn network_and_cloud_mounts_are_told_from_disks() {
        let mounts = "22 1 0:20 / / rw,relatime shared:1 - ext4 /dev/sda1 rw\n\
            30 22 0:30 / /home/me/My\\040Files rw - fuse.google-drive-ocamlfuse google rw\n\
            31 22 0:31 / /home/me/nas rw - nfs4 nas:/x rw\n\
            32 22 0:32 / /home/me/usb rw - fuseblk /dev/sdb1 rw\n\
            33 22 0:33 / /home/me/rc rw - fuse.rclone gdrive: rw\n";
        let on = |path: &str| by_mount(Path::new(path), mounts);
        assert_eq!(on("/home/me/a"), None);
        assert_eq!(on("/home/me/usb/a"), None);
        assert_eq!(on("/home/me/nas/a"), Some(Synced::Elsewhere));
        assert_eq!(on("/home/me/nasty"), None);
        assert_eq!(on("/home/me/My Files/a"), Some(Synced::GoogleDrive));
        assert_eq!(on("/home/me/rc"), Some(Synced::GoogleDrive));
        let trusted = judge_with(Path::new("/home/me/nas/a"), Path::new("/home/me"), mounts);
        assert_eq!(trusted, Trust::Ask(Some(Synced::Elsewhere)));
    }
}
