//! Reading the audit log of the AI's desktop actions, for `trellis-ai log`.
//!
//! The supervisor writes it (`trellis-supervisor`'s `actions` module: format, bounds and what
//! is left out); this only reads. Lines this build does not understand are skipped, so a log
//! from a newer version still shows what it can.

use std::io::{self, Read as _};
use std::path::Path;

use trellis_proto::ActionLogEntry;
use trellis_proto::ai_actions::{
    ACTION_LOG_FILE, ACTION_LOG_OLD_FILE, LoggedResult, REFUSAL_LOG_FILE, REFUSAL_LOG_OLD_FILE,
};

/// Most bytes read from one log file: well above what the supervisor lets it grow to.
const MAX_READ_BYTES: u64 = 4 * 1024 * 1024;

/// The last `count` entries in `dir`, oldest first, refusals included.
///
/// # Errors
/// Any I/O error other than a missing file.
pub fn last_entries(dir: &Path, count: usize) -> io::Result<Vec<ActionLogEntry>> {
    let mut entries: Vec<ActionLogEntry> = Vec::new();
    for name in [
        ACTION_LOG_OLD_FILE,
        ACTION_LOG_FILE,
        REFUSAL_LOG_OLD_FILE,
        REFUSAL_LOG_FILE,
    ] {
        let mut bytes = Vec::new();
        match std::fs::File::open(dir.join(name)) {
            Ok(file) => file.take(MAX_READ_BYTES).read_to_end(&mut bytes)?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e),
        };
        entries.extend(
            String::from_utf8_lossy(&bytes)
                .lines()
                .filter_map(|line| serde_json::from_str(line).ok()),
        );
    }
    entries.sort_by_key(|entry| entry.time);
    let skip = entries.len().saturating_sub(count);
    Ok(entries.split_off(skip))
}

/// `entry` as one line for the terminal.
#[must_use]
pub fn render(entry: &ActionLogEntry) -> String {
    let time = entry
        .time
        .with_timezone(&chrono::Local)
        .format("%Y-%m-%d %H:%M:%S");
    let call = serde_json::to_value(&entry.action).unwrap_or_default();
    let tool = call.get("tool").and_then(|t| t.as_str()).unwrap_or("?");
    let args = call.get("args").map(ToString::to_string);
    let undo = if entry.undo { "undo: " } else { "" };
    let (mark, text) = match &entry.result {
        LoggedResult::Done(summary) => ("ok", summary.as_str()),
        LoggedResult::Refused(code) if code.is_refusal() => ("refused", code.describe()),
        LoggedResult::Refused(code) => ("failed", code.describe()),
    };
    format!(
        "{time}  {undo}{tool} {}  {mark}: {text}",
        args.unwrap_or_default()
    )
    .chars()
    .map(|c| if c.is_control() { ' ' } else { c })
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use trellis_proto::{ActionErrorCode, DesktopAction};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn entry(window_id: u64) -> ActionLogEntry {
        ActionLogEntry {
            time: (std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(window_id))
                .into(),
            undo: false,
            action: DesktopAction::FocusWindow { window_id },
            result: LoggedResult::Done(format!("Window {window_id} has the focus.")),
        }
    }

    #[test]
    fn the_newest_entries_come_from_all_files_in_order() -> TestResult {
        let dir = std::env::temp_dir().join(format!("trellis-ai-log-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(last_entries(&dir, 5)?, [], "no log yet");
        std::fs::create_dir_all(&dir)?;
        let lines = |ids: std::ops::Range<u64>| -> Result<String, serde_json::Error> {
            ids.map(|id| serde_json::to_string(&entry(id)).map(|l| l + "\n"))
                .collect()
        };
        std::fs::write(dir.join(ACTION_LOG_OLD_FILE), lines(0..3)?)?;
        let newer = format!("{}not json\n{{\"tool\":\"future\"}}\n", lines(3..5)?);
        std::fs::write(dir.join(ACTION_LOG_FILE), newer)?;
        assert_eq!(last_entries(&dir, 3)?, [entry(2), entry(3), entry(4)]);
        assert_eq!(last_entries(&dir, 99)?.len(), 5);
        assert_eq!(last_entries(&dir, 0)?, []);
        let refused = |window_id| ActionLogEntry {
            result: LoggedResult::Refused(ActionErrorCode::NotAllowed),
            ..entry(window_id)
        };
        let line = serde_json::to_string(&refused(3))?;
        std::fs::write(dir.join(REFUSAL_LOG_FILE), line)?;
        assert_eq!(last_entries(&dir, 3)?, [entry(3), refused(3), entry(4)]);
        std::fs::remove_dir_all(&dir)?;
        Ok(())
    }

    #[test]
    fn lines_say_what_happened() {
        let line = render(&entry(4));
        assert!(
            line.ends_with("focus_window {\"window_id\":4}  ok: Window 4 has the focus."),
            "{line}"
        );
        let refused = ActionLogEntry {
            undo: true,
            result: LoggedResult::Refused(ActionErrorCode::Locked),
            ..entry(4)
        };
        let line = render(&refused);
        assert!(line.contains("undo: focus_window"), "{line}");
        assert!(line.ends_with("refused: the session was locked"), "{line}");
        let odd = ActionLogEntry {
            result: LoggedResult::Done("Done.\u{1b}[31m".to_owned()),
            ..entry(4)
        };
        assert!(render(&odd).ends_with("ok: Done. [31m"));
    }
}
