//! Bounded post-crash forensic collection from Linux `pstore` / `ramoops`.
//!
//! When a candidate kernel panics or hangs before userspace logging starts, Linux
//! writes oops/panic buffers to `/sys/fs/pstore/` (which `systemd-pstore` archives
//! into timestamped subdirectories under `/var/lib/pstore/`).
//!
//! [`collect_pstore_artifacts`] scans any list of injectable directories with strict
//! per-file, total-byte, and file-count budgets—and refuses to follow symlinks—so
//! corrupt or huge dumps can never OOM `trellis-supervisor` or `trellis-rescue-tui`.

use std::fs::{self, File};
use std::io::Read as _;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Default byte cap per individual `pstore` artifact (64 KiB).
pub const DEFAULT_MAX_BYTES_PER_ARTIFACT: usize = 64 * 1024;
/// Default aggregate byte cap across all collected artifacts (256 KiB).
pub const DEFAULT_MAX_TOTAL_BYTES: usize = 256 * 1024;
/// Default maximum number of artifacts collected in one report.
pub const DEFAULT_MAX_ARTIFACTS: usize = 32;

/// A single bounded crash-log excerpt extracted from `pstore`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ForensicArtifact {
    /// Full path of the artifact file.
    pub path: PathBuf,
    /// Basename of the artifact file (e.g. `dmesg-ramoops-0`).
    pub filename: String,
    /// Original file size in bytes as reported by filesystem metadata.
    pub original_bytes: u64,
    /// `true` if the excerpt was truncated due to per-file or total byte budgets.
    pub truncated: bool,
    /// Lossy UTF-8 excerpt of the captured bytes.
    pub excerpt: String,
}

/// A path that could not be read during collection (recorded instead of aborting).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ForensicReadError {
    /// Directory or file that failed.
    pub path: PathBuf,
    /// Human-readable I/O error (e.g. `Permission denied (os error 13)`).
    pub error: String,
}

/// Aggregated forensic report produced after scanning `pstore` directories.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ForensicReport {
    /// Collected crash-log excerpts, sorted deterministically by path.
    pub artifacts: Vec<ForensicArtifact>,
    /// Existing directories that were scanned.
    pub scanned_dirs: Vec<PathBuf>,
    /// Count of regular files skipped because artifact or byte budgets were reached.
    pub skipped_files: usize,
    /// Per-path I/O failures (unreadable entries, files vanishing between listing and
    /// opening). One bad entry never discards the rest of the evidence.
    #[serde(default)]
    pub errors: Vec<ForensicReadError>,
}

impl ForensicReport {
    /// Returns `true` if at least one crash artifact was collected.
    #[must_use]
    pub const fn has_artifacts(&self) -> bool {
        !self.artifacts.is_empty()
    }

    fn record_error(&mut self, path: &Path, err: &std::io::Error) {
        self.errors.push(ForensicReadError {
            path: path.to_path_buf(),
            error: err.to_string(),
        });
    }
}

/// Scans `dirs` for `pstore`/`ramoops` crash artifacts within strict memory bounds.
///
/// - Missing directories are silently ignored (a clean system often has no `/var/lib/pstore`).
/// - Recurses at most one level into timestamped subdirectories (matching `systemd-pstore`).
/// - Never follows symlinks (`symlink_metadata`).
/// - Stops reading once `max_artifacts` or `max_total_bytes` is exhausted, recording the
///   number of skipped regular files in [`ForensicReport::skipped_files`].
/// - Never fails as a whole: any directory or file that cannot be read (e.g. `EACCES`, or a
///   file removed between listing and opening) is recorded in [`ForensicReport::errors`]
///   and collection continues, so one bad entry cannot abort a boot assessment.
#[must_use]
pub fn collect_pstore_artifacts(
    dirs: &[&Path],
    max_bytes_per_file: usize,
    max_total_bytes: usize,
    max_artifacts: usize,
) -> ForensicReport {
    let mut report = ForensicReport::default();
    let mut candidate_files: Vec<PathBuf> = Vec::new();

    for dir in dirs {
        let meta = match fs::symlink_metadata(dir) {
            Ok(m) => m,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
            Err(err) => {
                report.record_error(dir, &err);
                continue;
            }
        };
        if !meta.file_type().is_dir() {
            continue;
        }
        report.scanned_dirs.push((*dir).to_path_buf());
        gather_files_shallow(dir, 1, &mut candidate_files, &mut report);
    }

    candidate_files.sort();

    let mut remaining_total = max_total_bytes;
    for path in candidate_files {
        if report.artifacts.len() >= max_artifacts || remaining_total == 0 {
            report.skipped_files = report.skipped_files.saturating_add(1);
            continue;
        }

        let meta = match fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            Err(err) => {
                report.record_error(&path, &err);
                continue;
            }
        };
        if !meta.file_type().is_file() {
            continue;
        }

        let budget = max_bytes_per_file.min(remaining_total);
        let mut buf = Vec::new();
        let read =
            File::open(&path).and_then(|file| file.take(budget as u64).read_to_end(&mut buf));
        if let Err(err) = read {
            report.record_error(&path, &err);
            continue;
        }

        let original_bytes = meta.len();
        let truncated = (buf.len() as u64) < original_bytes;
        remaining_total = remaining_total.saturating_sub(buf.len());

        let filename = path
            .file_name()
            .map_or_else(String::new, |name| name.to_string_lossy().into_owned());

        report.artifacts.push(ForensicArtifact {
            path,
            filename,
            original_bytes,
            truncated,
            excerpt: String::from_utf8_lossy(&buf).into_owned(),
        });
    }

    report
}

fn gather_files_shallow(
    dir: &Path,
    depth_remaining: usize,
    out: &mut Vec<PathBuf>,
    report: &mut ForensicReport,
) {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(err) => {
            report.record_error(dir, &err);
            return;
        }
    };

    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(err) => {
                report.record_error(dir, &err);
                continue;
            }
        };
        let path = entry.path();
        let meta = match fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            Err(err) => {
                report.record_error(&path, &err);
                continue;
            }
        };
        let ft = meta.file_type();
        if ft.is_symlink() {
            continue;
        }
        if ft.is_file() {
            out.push(path);
        } else if ft.is_dir() && depth_remaining > 0 {
            gather_files_shallow(&path, depth_remaining - 1, out, report);
        }
    }
}
