//! Reading the audit log of the AI's desktop actions, for `trellis-ai log`.
//!
//! The supervisor writes it (`trellis-supervisor`'s `actions` module: format, bounds and what
//! is left out); this only reads. Lines this build does not understand are skipped, so a log
//! from a newer version still shows what it can.

use std::io::{self, Read as _};
use std::path::Path;

use serde::de::DeserializeOwned;
use trellis_proto::ActionLogEntry;
use trellis_proto::ai_actions::{
    ACTION_LOG_FILE, ACTION_LOG_OLD_FILE, LoggedResult, REFUSAL_LOG_FILE, REFUSAL_LOG_OLD_FILE,
};

use trellis_proto::confirm::{
    APPROVAL_LOG_FILE, APPROVAL_LOG_OLD_FILE, ConfirmEvent, ConfirmLogEntry, Proposal,
};
use trellis_proto::documents::OpenAs;

/// Most bytes read from one log file: well above what the supervisor lets it grow to.
const MAX_READ_BYTES: u64 = 4 * 1024 * 1024;

/// The last `count` entries in `dir`, oldest first, refusals included.
///
/// # Errors
/// Any I/O error other than a missing file.
pub fn last_entries(dir: &Path, count: usize) -> io::Result<Vec<ActionLogEntry>> {
    let mut entries: Vec<ActionLogEntry> = read_all(
        dir,
        &[
            ACTION_LOG_OLD_FILE,
            ACTION_LOG_FILE,
            REFUSAL_LOG_OLD_FILE,
            REFUSAL_LOG_FILE,
        ],
    )?;
    entries.sort_by_key(|entry| entry.time);
    let skip = entries.len().saturating_sub(count);
    Ok(entries.split_off(skip))
}

/// The last `count` lines for the terminal, oldest first: the AI's actions and the commands
/// the user approved.
///
/// # Errors
/// As for [`last_entries`].
pub fn last_lines(dir: &Path, count: usize) -> io::Result<Vec<String>> {
    let decisions: Vec<ConfirmLogEntry> =
        read_all(dir, &[APPROVAL_LOG_OLD_FILE, APPROVAL_LOG_FILE])?;
    let mut lines: Vec<_> = last_entries(dir, count)?
        .iter()
        .map(|entry| (entry.time, render(entry)))
        .chain(decisions.iter().map(|d| (d.time, render_decision(d))))
        .collect();
    lines.sort_by_key(|(time, _)| *time);
    let skip = lines.len().saturating_sub(count);
    Ok(lines.split_off(skip).into_iter().map(|(_, l)| l).collect())
}

/// The entries in those of the files `names` that exist.
fn read_all<T: DeserializeOwned>(dir: &Path, names: &[&str]) -> io::Result<Vec<T>> {
    let mut entries = Vec::new();
    for name in names {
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
    Ok(entries)
}

fn local_time(time: chrono::DateTime<chrono::Utc>) -> impl std::fmt::Display {
    time.with_timezone(&chrono::Local)
        .format("%Y-%m-%d %H:%M:%S")
}

fn printable(line: &str) -> String {
    line.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

/// Something the user decided about, as one line.
fn render_decision(entry: &ConfirmLogEntry) -> String {
    let time = local_time(entry.time);
    let what = match (&entry.confirm_event, &entry.approved) {
        (_, Some(Proposal::TerminalCommand(ran))) => format!(
            "run_in_terminal  approved by the user, in {}: {}",
            ran.dir, ran.command
        ),
        (_, Some(Proposal::WorkshopCall(call))) => {
            let card = call.card_text();
            format!(
                "workshop chat  approved by the user, in {}: {} {}",
                call.project, card.title, call.path
            )
        }
        (event, Some(Proposal::OpenDocument(offer))) => format!(
            "{}  approved by the user{}, with {}: {}",
            if offer.document.how == OpenAs::Default {
                "open_document"
            } else {
                "open_with"
            },
            match (offer.standing, event) {
                (true, _) => ", and later ones without asking",
                (false, ConfirmEvent::ApprovedForChat) => ", for the rest of the chat",
                (false, _) => ", once",
            },
            std::iter::once(&offer.document.app)
                .chain(&offer.document.options)
                .cloned()
                .collect::<Vec<_>>()
                .join(" "),
            offer.document.path
        ),
        (event, Some(Proposal::SystemReport(report))) => format!(
            "system_report  approved by the user{}: {:?}",
            if *event == ConfirmEvent::ApprovedForChat {
                ", for the rest of the chat"
            } else {
                ", once"
            },
            report.kind
        ),
        (_, Some(Proposal::EndProgram(offer))) => format!(
            "end_program  approved by the user, {}: {} ({}), {}",
            if offer.force { "by force" } else { "once" },
            offer.name,
            offer.process,
            offer.file.as_deref().unwrap_or("?")
        ),
        (_, Some(Proposal::StartScene(offer))) => format!(
            "start_scene  approved by the user{}: {} ({})",
            if offer.standing {
                ", and later without asking if it started"
            } else {
                ", once"
            },
            offer.plan.scene,
            offer.plan.places.join("; ")
        ),
        (_, Some(Proposal::SaveScene(save))) => format!(
            "save_scene  approved by the user: {} ({})",
            save.plan.scene,
            save.plan.places.join("; ")
        ),
        (ConfirmEvent::Failed(code), None) => format!("approved, but failed: {}", code.describe()),
        (event, None) => format!("{event:?}"),
    };
    printable(&format!("{time}  {what}"))
}

/// `entry` as one line for the terminal.
#[must_use]
pub fn render(entry: &ActionLogEntry) -> String {
    let time = local_time(entry.time);
    let call = serde_json::to_value(&entry.action).unwrap_or_default();
    let tool = call.get("tool").and_then(|t| t.as_str()).unwrap_or("?");
    let args = call.get("args").map(ToString::to_string);
    let undo = if entry.undo { "undo: " } else { "" };
    let (mark, text) = match &entry.result {
        LoggedResult::Done(summary) => ("ok", summary.as_str()),
        LoggedResult::Refused(code) if code.is_refusal() => ("refused", code.describe()),
        LoggedResult::Refused(code) => ("failed", code.describe()),
    };
    printable(&format!(
        "{time}  {undo}{tool} {}  {mark}: {text}",
        args.unwrap_or_default()
    ))
}

#[cfg(test)]
mod tests {
    use trellis_proto::workshop_call::{OldFile, WorkshopCall, WorkshopStep};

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
        let ran = ConfirmLogEntry {
            time: entry(9).time,
            confirm_event: ConfirmEvent::Approved,
            approved: Some(Proposal::TerminalCommand(
                trellis_proto::terminal_command::TerminalCommand {
                    command: "ls > \"x\"".to_owned(),
                    dir: "/home/me".to_owned(),
                },
            )),
        };
        let opened = ConfirmLogEntry {
            time: entry(8).time,
            confirm_event: ConfirmEvent::Approved,
            approved: Some(Proposal::OpenDocument(
                trellis_proto::documents::DocumentOffer {
                    after_web: false,
                    document: trellis_proto::documents::Document {
                        path: "/home/me/Projects/a.docx".to_owned(),
                        app: "writer".to_owned(),
                        app_name: "Writer".to_owned(),
                        risk: trellis_proto::documents::DocumentRisk::Office,
                        place: trellis_proto::documents::DocumentPlace::Trusted,
                        how: OpenAs::Default,
                        options: Vec::new(),
                        stamp: String::new(),
                        folder_stamp: "4:5".to_owned(),
                    },
                    standing: false,
                },
            )),
        };
        assert!(
            render_decision(&opened)
                .ends_with("by the user, once, with writer: /home/me/Projects/a.docx")
        );
        let mut folder = opened;
        folder.confirm_event = ConfirmEvent::ApprovedForChat;
        if let Some(Proposal::OpenDocument(offer)) = &mut folder.approved {
            offer.document.how = OpenAs::Shell;
            offer.document.app = "foot".to_owned();
            offer.document.options = vec!["--maximized".to_owned()];
        }
        let line = render_decision(&folder);
        assert!(
            line.contains("open_with") && line.contains("rest of the chat, with foot --maximized:"),
            "{line}"
        );
        std::fs::write(dir.join(APPROVAL_LOG_FILE), serde_json::to_string(&ran)?)?;
        let lines = last_lines(&dir, 2)?;
        assert_eq!(lines.len(), 2);
        assert!(lines.first().is_some_and(|l| l.contains("focus_window")));
        assert!(
            lines
                .last()
                .is_some_and(|l| l.ends_with("by the user, in /home/me: ls > \"x\"")),
            "{lines:?}"
        );
        let deleted = ConfirmLogEntry {
            approved: Some(Proposal::WorkshopCall(WorkshopCall {
                project: "/home/me/lamp".to_owned(),
                path: "old.stl".to_owned(),
                step: WorkshopStep::Delete {
                    old: OldFile {
                        size: 3,
                        kept: None,
                    },
                },
                digest: "0".repeat(64),
            })),
            ..ran
        };
        assert!(
            render_decision(&deleted)
                .ends_with("by the user, in /home/me/lamp: Delete this file? old.stl")
        );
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
