//! Crash-durable atomic file replacement (temp file + `fsync` + `rename` + directory `fsync`).
//!
//! `write(tmp) + rename(tmp, dst)` alone is atomic with respect to other processes but not
//! durable across power loss: on ext4 (`data=ordered` notwithstanding), XFS, and btrfs the
//! rename can reach disk before the data, leaving a zero-length or torn `dst` after a crash.
//! For boot-critical files (reboot checkpoints, staged boot entries on the ESP) the safe
//! sequence, as used by systemd's `write_string_file_atomic` and `bootctl`, is:
//!
//! 1. write the temp file and `fsync` it,
//! 2. `rename` it over the destination,
//! 3. `fsync` the parent directory so the rename itself is persisted.

use std::fs::{self, File, OpenOptions};
use std::io::Write as _;
use std::path::Path;

use crate::error::{BootGuardError, Result};

/// Which object a durability `fsync` targets (exposed for testing the call order).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncTarget {
    /// The freshly written temporary file (before `rename`).
    TempFile,
    /// The parent directory (after `rename`).
    ParentDir,
}

/// Atomically and durably replaces `dst` with `bytes`, staging through `tmp`.
///
/// `tmp` must live in the same directory as `dst` so `rename` is atomic.
///
/// # Errors
/// Returns [`BootGuardError::Io`] if writing, syncing, or renaming fails. On failure before
/// the rename, `dst` is left untouched and `tmp` is removed on a best-effort basis.
pub fn write_atomic(dst: &Path, tmp: &Path, bytes: &[u8]) -> Result<()> {
    write_atomic_with(dst, tmp, bytes, |_, file| file.sync_all())
}

/// Like [`write_atomic`], with an injectable `sync` hook (production uses `File::sync_all`).
///
/// # Errors
/// Same as [`write_atomic`]; errors returned by `sync` are propagated as
/// [`BootGuardError::Io`].
pub fn write_atomic_with<F>(dst: &Path, tmp: &Path, bytes: &[u8], mut sync: F) -> Result<()>
where
    F: FnMut(SyncTarget, &File) -> std::io::Result<()>,
{
    let io_err = |path: &Path| {
        let path = path.to_path_buf();
        move |source| BootGuardError::Io { path, source }
    };
    let staged = (|| {
        let mut file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(tmp)?;
        file.write_all(bytes)?;
        file.flush()?;
        sync(SyncTarget::TempFile, &file)
    })();
    if let Err(source) = staged {
        let _ = fs::remove_file(tmp);
        return Err(io_err(tmp)(source));
    }
    fs::rename(tmp, dst).map_err(io_err(dst))?;
    sync_parent_dir_with(dst, &mut sync)
}

/// `fsync`s the directory containing `path` so a preceding `rename` is persisted.
///
/// # Errors
/// Returns [`BootGuardError::Io`] if the directory cannot be opened or synced.
pub fn sync_parent_dir(path: &Path) -> Result<()> {
    sync_parent_dir_with(path, &mut |_, file: &File| file.sync_all())
}

fn sync_parent_dir_with<F>(path: &Path, sync: &mut F) -> Result<()>
where
    F: FnMut(SyncTarget, &File) -> std::io::Result<()>,
{
    let parent = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    File::open(parent)
        .and_then(|dir| sync(SyncTarget::ParentDir, &dir))
        .map_err(|source| BootGuardError::Io {
            path: parent.to_path_buf(),
            source,
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(label: &str) -> std::io::Result<std::path::PathBuf> {
        let dir = std::env::temp_dir().join(format!(
            "trellis-durable-{label}-{}-{:?}",
            std::process::id(),
            std::time::SystemTime::now()
        ));
        fs::create_dir_all(&dir)?;
        Ok(dir)
    }

    #[test]
    fn syncs_temp_file_before_rename_then_parent_dir()
    -> std::result::Result<(), Box<dyn std::error::Error>> {
        let dir = temp_dir("order")?;
        let dst = dir.join("state.json");
        let tmp = dir.join("state.json.tmp");
        fs::write(&dst, b"old")?;

        let mut calls: Vec<(SyncTarget, Vec<u8>, Vec<u8>)> = Vec::new();
        write_atomic_with(&dst, &tmp, b"new contents", |target, _file| {
            // Snapshot what is on disk at each sync point.
            calls.push((
                target,
                fs::read(&tmp).unwrap_or_default(),
                fs::read(&dst).unwrap_or_default(),
            ));
            Ok(())
        })?;

        assert_eq!(
            calls,
            vec![
                // Temp file fully written and synced while dst still holds the old data.
                (
                    SyncTarget::TempFile,
                    b"new contents".to_vec(),
                    b"old".to_vec()
                ),
                // Directory synced after the rename landed.
                (SyncTarget::ParentDir, Vec::new(), b"new contents".to_vec()),
            ]
        );
        assert!(!tmp.exists());
        fs::remove_dir_all(&dir)?;
        Ok(())
    }

    #[test]
    fn failed_temp_sync_leaves_destination_untouched()
    -> std::result::Result<(), Box<dyn std::error::Error>> {
        let dir = temp_dir("fail")?;
        let dst = dir.join("state.json");
        let tmp = dir.join("state.json.tmp");
        fs::write(&dst, b"old")?;

        let res = write_atomic_with(&dst, &tmp, b"new", |_, _| {
            Err(std::io::Error::other("simulated EIO"))
        });
        assert!(matches!(res, Err(BootGuardError::Io { ref path, .. }) if *path == tmp));
        assert_eq!(fs::read(&dst)?, b"old");
        assert!(!tmp.exists());

        // The production path really writes and syncs.
        write_atomic(&dst, &tmp, b"durable")?;
        assert_eq!(fs::read(&dst)?, b"durable");
        fs::remove_dir_all(&dir)?;
        Ok(())
    }
}
