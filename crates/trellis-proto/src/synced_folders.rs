//! Whether a folder looks synced with a cloud service or another computer.
//!
//! What is written there also goes somewhere else. This is the one list for everybody who asks
//! the user about it: the compositor before it opens a document, and the workshop chats before
//! they work in a folder.
//!
//! Nothing common records it. There are three hints, and a folder without any of them is taken
//! for an ordinary one:
//!
//! * its name, or that of a folder it is in ([`by_name`]);
//! * a file a sync program leaves in what it syncs ([`by_mark`]);
//! * the kind of file system it is on ([`by_mount`]).
//!
//! The lists err towards "synced", which costs the user a question.
//!
//! # Research
//! - **Insync**, **Google Drive for desktop**, **Dropbox**, **Nextcloud**, **ownCloud**,
//!   **Syncthing** and **Seafile**: the names of their folders, and of the files they keep in
//!   them (`.insync-trash`, `.tmp.drivedownload`, `.dropbox`, `.sync_*.db`, `.stfolder` ...).
//! - **`proc_pid_mountinfo(5)`**: fields and the escaping of spaces.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use crate::workshop_call::Synced;

/// What names contain as whole words, one or several: a project called `mydriver` is not in a
/// drive.
const WORDS: [(&str, Synced); 14] = [
    ("googledrive", Synced::GoogleDrive),
    ("insync", Synced::GoogleDrive),
    ("dropbox", Synced::Elsewhere),
    ("onedrive", Synced::Elsewhere),
    ("nextcloud", Synced::Elsewhere),
    ("owncloud", Synced::Elsewhere),
    ("syncthing", Synced::Elsewhere),
    ("megasync", Synced::Elsewhere),
    ("pcloud", Synced::Elsewhere),
    ("icloud", Synced::Elsewhere),
    ("protondrive", Synced::Elsewhere),
    ("seafile", Synced::Elsewhere),
    ("tresorit", Synced::Elsewhere),
    ("yandexdisk", Synced::Elsewhere),
];

/// How names begin, as whole words again.
const BEGINNINGS: [&str; 2] = ["gdrive", "mydrive"];

/// Whole names: too common to look for within one.
const NAMES: [&str; 3] = ["sync", "mega", "box"];

/// Files and folders that sync programs leave in what they sync, by their whole name.
const MARKS: [(&str, Synced); 10] = [
    (".insync-trash", Synced::GoogleDrive),
    (".tmp.drivedownload", Synced::GoogleDrive),
    (".tmp.driveupload", Synced::GoogleDrive),
    (".stfolder", Synced::Elsewhere),
    (".stignore", Synced::Elsewhere),
    (".dropbox.cache", Synced::Elsewhere),
    (".nextcloudsync.log", Synced::Elsewhere),
    (".owncloudsync.log", Synced::Elsewhere),
    (".seafile-data", Synced::Elsewhere),
    (DROPBOX, Synced::Elsewhere),
];

/// A mark in a synced folder, and the name of the program's settings in the home folder.
const DROPBOX: &str = ".dropbox";

/// How others begin.
const MARK_BEGINNINGS: [(&str, Synced); 8] = [
    (".insync", Synced::GoogleDrive),
    (".tmp.drivedownload", Synced::GoogleDrive),
    (".tmp.driveupload", Synced::GoogleDrive),
    (".stfolder", Synced::Elsewhere),
    (DROPBOX, Synced::Elsewhere),
    (".nextcloudsync", Synced::Elsewhere),
    (".owncloudsync", Synced::Elsewhere),
    (".sync_", Synced::Elsewhere),
];

/// Most entries of one folder looked at for [`MARK_BEGINNINGS`]. [`MARKS`] are found in any.
const MAX_LOOKED_AT: usize = 5_000;

/// File systems that are on another computer.
const NETWORK: [&str; 8] = ["nfs", "nfs4", "cifs", "smb3", "smbfs", "9p", "ceph", "afs"];

/// The words of `name` in lower case: runs of letters or of digits, with a new one at a capital
/// after a small letter (`MyDrive`).
fn words(name: &str) -> Vec<String> {
    let mut words: Vec<String> = Vec::new();
    let mut before: Option<char> = None;
    for c in name.chars() {
        if c.is_alphanumeric() {
            let goes_on = before.is_some_and(|b| {
                b.is_alphanumeric()
                    && b.is_numeric() == c.is_numeric()
                    && !(b.is_lowercase() && c.is_uppercase())
            });
            match words.last_mut() {
                Some(word) if goes_on => word.extend(c.to_lowercase()),
                _ => words.push(c.to_lowercase().collect()),
            }
        }
        before = Some(c);
    }
    words
}

/// Whether `words` begin with `known`, written as one word or as several.
fn begin_with(words: &[String], known: &str) -> bool {
    let mut rest = known;
    for word in words {
        match rest.strip_prefix(word.as_str()) {
            Some("") => return true,
            Some(more) => rest = more,
            None => return false,
        }
    }
    false
}

/// What the name of one folder says.
#[must_use]
pub fn by_name(name: &str) -> Option<Synced> {
    // Insync names the folder of an account after it.
    if name.to_lowercase().ends_with("@gmail.com") {
        return Some(Synced::GoogleDrive);
    }
    let words = words(name);
    if BEGINNINGS.iter().any(|known| begin_with(&words, known)) {
        return Some(Synced::GoogleDrive);
    }
    WORDS
        .iter()
        .find(|(known, _)| {
            (0..words.len()).any(|at| begin_with(words.get(at..).unwrap_or_default(), known))
        })
        .map(|(_, synced)| *synced)
        .or_else(|| {
            NAMES
                .contains(&&*words.concat())
                .then_some(Synced::Elsewhere)
        })
}

/// What the entries of `folder` say. In `home` itself some of them are only a program's
/// settings and say nothing about what else is there.
#[must_use]
pub fn by_mark(folder: &Path, home: &Path) -> Option<Synced> {
    let at_home = folder == home;
    MARKS
        .iter()
        .filter(|(mark, _)| !(at_home && *mark == DROPBOX))
        .find(|(mark, _)| may_exist(&folder.join(mark)))
        .map(|(_, synced)| *synced)
        .or_else(|| (!at_home).then(|| by_beginning(folder)).flatten())
}

fn by_beginning(folder: &Path) -> Option<Synced> {
    let entries = std::fs::read_dir(folder).ok()?;
    entries.take(MAX_LOOKED_AT).flatten().find_map(|entry| {
        let name = entry.file_name();
        let name = name.to_str()?;
        MARK_BEGINNINGS
            .iter()
            .find(|(mark, _)| name.starts_with(mark))
            .map(|(_, synced)| *synced)
    })
}

/// Whether something is at `path`. Whatever keeps the answer back is taken for a yes.
fn may_exist(path: &Path) -> bool {
    std::fs::symlink_metadata(path).map_or_else(
        |err| !matches!(err.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory),
        |_| true,
    )
}

/// The mounts of this process, for [`by_mount`]; empty if they cannot be read.
#[must_use]
pub fn mounts() -> String {
    std::fs::read_to_string("/proc/self/mountinfo").unwrap_or_default()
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

/// What the kind of file system `path` is on says, from the text of [`mounts`]. `path` has no
/// symbolic links in it.
#[must_use]
pub fn by_mount(path: &Path, mounts: &str) -> Option<Synced> {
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
    if !kind.starts_with("fuse.") && !NETWORK.contains(&kind.as_str()) {
        return None;
    }
    let google = format!("{kind} {source}");
    Some(if google.contains("google") || google.contains("gdrive") {
        Synced::GoogleDrive
    } else {
        Synced::Elsewhere
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const GOOGLE: Option<Synced> = Some(Synced::GoogleDrive);
    const ELSEWHERE: Option<Synced> = Some(Synced::Elsewhere);

    #[test]
    fn names_of_known_services() {
        for (name, want) in [
            ("Google Drive", GOOGLE),
            ("Work (Google-Drive)", GOOGLE),
            ("Insync", GOOGLE),
            ("My Drive", GOOGLE),
            ("gdrive-work", GOOGLE),
            ("Someone@Gmail.com", GOOGLE),
            ("Dropbox (Old)", ELSEWHERE),
            ("Cloud Nextcloud", ELSEWHERE),
            ("Tresorit", ELSEWHERE),
            ("Yandex.Disk", ELSEWHERE),
            ("Sync", ELSEWHERE),
            ("MEGA", ELSEWHERE),
            ("Box", ELSEWHERE),
            ("MyDrive", GOOGLE),
            ("mydrive", GOOGLE),
            ("mydrive_2", GOOGLE),
            ("OneDrive - Personal", ELSEWHERE),
            ("Dropbox2", ELSEWHERE),
            ("MEGAsync", ELSEWHERE),
            ("mydriver", None),
            ("My Driver", None),
            ("mydriveshaft", None),
            ("gdriver-test", None),
            ("insyncopated", None),
            ("Not my drive", None),
            ("async", None),
            ("omega", None),
            ("toolbox", None),
            ("Projects", None),
            ("gmail.com", None),
            ("", None),
        ] {
            assert_eq!(by_name(name), want, "{name}");
        }
    }

    #[test]
    fn marks_count_in_a_folder_and_settings_not_in_the_home_folder() -> std::io::Result<()> {
        let base = std::env::temp_dir().join(format!("trellis-marks-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        for (at, (mark, want, home)) in [
            (".insync-trash", GOOGLE, GOOGLE),
            (".insync", GOOGLE, None),
            (".insync.db", GOOGLE, None),
            (".tmp.drivedownload", GOOGLE, GOOGLE),
            (".tmp.driveupload", GOOGLE, GOOGLE),
            (".stfolder", ELSEWHERE, ELSEWHERE),
            (".stignore", ELSEWHERE, ELSEWHERE),
            (".dropbox", ELSEWHERE, None),
            (".dropbox.cache", ELSEWHERE, ELSEWHERE),
            (".dropbox-dist", ELSEWHERE, None),
            (".nextcloudsync.log", ELSEWHERE, ELSEWHERE),
            (".owncloudsync.log", ELSEWHERE, ELSEWHERE),
            (".sync_0a1b.db", ELSEWHERE, None),
            (".seafile-data", ELSEWHERE, ELSEWHERE),
            (".synced", None, None),
            ("insync", None, None),
        ]
        .into_iter()
        .enumerate()
        {
            let folder = base.join(at.to_string());
            std::fs::create_dir_all(folder.join(mark))?;
            assert_eq!(by_mark(&folder, &base), want, "{mark}");
            assert_eq!(by_mark(&folder, &folder), home, "{mark} at home");
        }
        assert_eq!(by_mark(&base.join("absent"), &base), None);
        std::fs::write(base.join("file"), "")?;
        assert_eq!(by_mark(&base.join("file"), &base), None);
        std::fs::remove_dir_all(base)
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
        assert_eq!(on("/home/me/nas/a"), ELSEWHERE);
        assert_eq!(on("/home/me/nasty"), None);
        assert_eq!(on("/home/me/My Files/a"), GOOGLE);
        assert_eq!(on("/home/me/rc"), GOOGLE);
        assert!(!mounts.is_empty() && by_mount(Path::new("/a"), "").is_none());
    }
}
