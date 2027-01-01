//! What each piece of a program took, and how often it was late.
//!
//! A program keeps one [`Record`] and writes it into a file of its own now and then, so that it
//! can be looked at from outside, even while the program hangs. Nothing is asked, sent or woken
//! for it: an idle program stays idle. `trellis-pieces` shows the files of all programs.

use std::collections::BTreeMap;
use std::io::{self, Write as _};
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

/// The record is written at most this often. One more second of work is not news.
const WRITE_EVERY: Duration = Duration::from_secs(10);

/// At most this many pieces are told apart. The names of widgets are not ours, and nothing here
/// may grow without end.
pub const MAX_PIECES: usize = 64;

/// A longer name is cut.
const MAX_NAME: usize = 60;

/// A file longer than this is not one of ours.
const MAX_FILE: u64 = 64 * 1024;

/// What one piece did since its program started.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Piece {
    /// How often it ran.
    pub runs: u64,
    /// How often it took longer than it may.
    pub late: u64,
    /// What it may take, in microseconds.
    pub limit_us: u64,
    /// All its runs together, in microseconds.
    pub total_us: u64,
    /// Its longest run, in microseconds.
    pub worst_us: u64,
    /// When it was late last, in seconds since 1970.
    pub late_at: Option<u64>,
}

impl Piece {
    /// An average run, in microseconds.
    #[must_use]
    pub const fn average_us(&self) -> u64 {
        match self.total_us.checked_div(self.runs) {
            Some(average) => average,
            None => 0,
        }
    }
}

/// The file of one program.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Report {
    /// Its process, to tell a program that is gone from one that is quiet.
    pub pid: u32,
    /// When it started counting, in seconds since 1970.
    pub since: u64,
    /// When this was written.
    pub written: u64,
    /// The pieces by name.
    pub pieces: BTreeMap<String, Piece>,
}

/// Counts for one program.
#[derive(Debug)]
pub struct Record {
    file: Option<PathBuf>,
    report: Report,
    news: bool,
    written: Option<Instant>,
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

fn micros(duration: Duration) -> u64 {
    u64::try_from(duration.as_micros()).unwrap_or(u64::MAX)
}

/// Counts and writes nowhere.
impl Default for Record {
    fn default() -> Self {
        Self::new(None)
    }
}

impl Record {
    /// Counts, and writes into `file` if there is one. Its folder has to exist.
    #[must_use]
    pub fn new(file: Option<PathBuf>) -> Self {
        let report = Report {
            pid: std::process::id(),
            since: unix_now(),
            ..Report::default()
        };
        Self {
            file,
            report,
            news: false,
            written: None,
        }
    }

    /// One run of `piece` took `took`, and may take `limit`.
    pub fn note(&mut self, piece: &str, took: Duration, limit: Duration) {
        let pieces = &mut self.report.pieces;
        let name = &piece[..piece.floor_char_boundary(MAX_NAME)];
        if !pieces.contains_key(name) {
            if pieces.len() >= MAX_PIECES {
                return;
            }
            pieces.insert(name.to_owned(), Piece::default());
        }
        let Some(entry) = pieces.get_mut(name) else {
            return;
        };
        let took_us = micros(took);
        entry.runs = entry.runs.saturating_add(1);
        entry.limit_us = micros(limit);
        entry.total_us = entry.total_us.saturating_add(took_us);
        entry.worst_us = entry.worst_us.max(took_us);
        if took > limit {
            entry.late = entry.late.saturating_add(1);
            entry.late_at = Some(unix_now());
        }
        self.news = true;
    }

    /// Counts the last run of `piece` as late although it kept its own limit: of several pieces
    /// that took too long together it was the slowest.
    pub fn blame(&mut self, piece: &str) {
        let name = &piece[..piece.floor_char_boundary(MAX_NAME)];
        if let Some(entry) = self.report.pieces.get_mut(name) {
            entry.late = entry.late.saturating_add(1);
            entry.late_at = Some(unix_now());
            self.news = true;
        }
    }

    /// Forgets the pieces that `keep` does not want, such as widgets that are gone.
    pub fn retain(&mut self, keep: impl Fn(&str) -> bool) {
        let before = self.report.pieces.len();
        self.report.pieces.retain(|name, _| keep(name));
        self.news |= self.report.pieces.len() != before;
    }

    /// What was counted so far.
    #[must_use]
    pub const fn report(&self) -> &Report {
        &self.report
    }

    /// Call this in every round of the loop: writes the file if there is news and it is time.
    /// Never asks for a round of its own, so the file of an idle program can be a little behind.
    pub fn tend(&mut self, now: Instant) {
        let waited = |at| now.saturating_duration_since(at) >= WRITE_EVERY;
        if !self.news || !self.written.is_none_or(waited) {
            return;
        }
        self.written = Some(now);
        self.news = false;
        self.report.written = unix_now();
        if let Some(file) = &self.file {
            // Only for looking at: a full disk must not trouble the program.
            let _ = write(file, &self.report);
        }
    }
}

/// Replaces `file` in one step, so that nobody reads half of it.
fn write(file: &Path, report: &Report) -> io::Result<()> {
    let fresh = file.with_extension("new");
    let mut out = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&fresh)?;
    out.write_all(&serde_json::to_vec(report)?)?;
    drop(out);
    std::fs::rename(&fresh, file)
}

/// The reports in `folder`, by the name of the program. Files that are none are passed over.
///
/// # Errors
/// Returns an I/O error if the folder cannot be read.
pub fn read_all(folder: &Path) -> io::Result<BTreeMap<String, Report>> {
    let mut reports = BTreeMap::new();
    for entry in std::fs::read_dir(folder)? {
        let path = entry?.path();
        if path.extension().is_none_or(|e| e != "json")
            || !std::fs::symlink_metadata(&path).is_ok_and(|m| m.is_file() && m.len() <= MAX_FILE)
        {
            continue;
        }
        let Some(name) = path.file_stem().and_then(|name| name.to_str()) else {
            continue;
        };
        let report = std::fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok());
        if let Some(report) = report {
            reports.insert(name.to_owned(), report);
        }
    }
    Ok(reports)
}

#[cfg(test)]
mod tests {
    use super::*;
    use trellis_test_support::scratch::ScratchDir;

    type TestResult = Result<(), Box<dyn std::error::Error>>;
    const MS: Duration = Duration::from_millis(1);

    #[test]
    fn a_piece_is_late_when_it_took_longer_than_it_may() {
        let mut record = Record::new(None);
        for took in [2, 5, 9] {
            record.note("layout", took * MS, 5 * MS);
        }
        let piece = record.report().pieces.get("layout").copied();
        let piece = piece.unwrap_or_default();
        assert_eq!((piece.runs, piece.late), (3, 1), "exactly on time is fine");
        assert_eq!(piece.worst_us, 9000);
        assert_eq!(piece.average_us(), 5333);
        assert!(piece.late_at.is_some());
        assert_eq!(Piece::default().average_us(), 0);
    }

    #[test]
    fn the_file_is_written_now_and_then_and_read_back() -> TestResult {
        let dir = ScratchDir::new("watch-record")?;
        let file = dir.join("widgets.json");
        let mut record = Record::new(Some(file.clone()));
        let start = Instant::now();
        record.tend(start);
        assert!(!file.exists(), "nothing to tell");
        record.note("a", MS, MS);
        record.tend(start);
        assert_eq!(read_all(&dir)?.get("widgets"), Some(record.report()));
        let first = record.report().clone();
        record.note("a", MS, MS);
        record.tend(start + Duration::from_secs(3));
        assert_eq!(read_all(&dir)?.get("widgets"), Some(&first));
        record.tend(start + WRITE_EVERY);
        assert_eq!(read_all(&dir)?.get("widgets"), Some(record.report()));
        std::fs::write(dir.join("broken.json"), "{")?;
        std::fs::write(dir.join("notes.txt"), "{}")?;
        assert_eq!(read_all(&dir)?.len(), 1);
        Ok(())
    }

    #[test]
    fn a_folder_that_is_missing_troubles_nobody() {
        let mut record = Record::new(Some(PathBuf::from("/nonexistent/x.json")));
        record.note("a", MS, MS);
        record.tend(Instant::now());
        assert_eq!(record.report().pieces.len(), 1);
    }

    #[test]
    fn names_can_neither_pile_up_nor_grow_long() {
        let mut record = Record::new(None);
        for n in 0..500 {
            record.note(&format!("{n} {}", "ä".repeat(100)), MS, MS);
        }
        let names = || record.report().pieces.keys();
        assert_eq!(names().count(), MAX_PIECES);
        assert!(names().all(|name| name.len() <= MAX_NAME));
        record.retain(|name| name.starts_with("1 "));
        assert_eq!(record.report().pieces.len(), 1);
    }
}
