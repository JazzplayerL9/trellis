//! Tests of `trellis-ai memory`.

use std::cell::RefCell;

use clap::Parser;

use super::*;
use crate::memory::file::tests::{Temp, TestResult};
use crate::memory::store::Limits;
use crate::watch::POLL;
use crate::watch::tests::clear;

#[derive(Debug, Parser)]
struct Cli {
    #[command(subcommand)]
    command: MemoryCommand,
}

fn now() -> DateTime<Utc> {
    DateTime::from_timestamp(1_798_000_000, 0).unwrap_or_default()
}

/// A terminal with scripted answers and a scripted editor.
struct Desk {
    store: Store,
    /// What `confirm` answers; `None` is "not a terminal".
    answer: Option<bool>,
    /// What the "editor" writes into the file.
    typed: Option<String>,
    asked: RefCell<Vec<String>>,
    /// Whether the local model is on this machine.
    local_here: bool,
    /// The text the chat panel showed; `None` when the panel did not start the command.
    panel_shown: Option<String>,
}

impl Desk {
    fn new(temp: &Temp) -> Self {
        let limits = Limits {
            max_entries: 10,
            max_entry_chars: 80,
        };
        Self {
            store: Store::new(temp.0.join("memory"), limits),
            answer: None,
            typed: None,
            asked: RefCell::default(),
            local_here: true,
            panel_shown: None,
        }
    }

    /// Runs `trellis-ai memory ARGS` under `watch` and returns what it printed.
    fn run_under(&self, watch: &Watch, args: &[&str]) -> Result<String, CliError> {
        let cli = Cli::try_parse_from(std::iter::once("memory").chain(args.iter().copied()))
            .map_err(|e| CliError::Failed(e.to_string()))?;
        let mut out = Vec::new();
        let mut confirm = |question: &str| {
            self.asked.borrow_mut().push(question.to_owned());
            self.answer
        };
        let mut edit = |path: &Path| {
            self.typed.as_ref().map_or(Ok(()), |text| {
                std::fs::write(path, text).map_err(|e| e.to_string())
            })
        };
        let mut term = Terminal {
            columns: None,
            out: &mut out,
            confirm: &mut confirm,
            edit: &mut edit,
            local_here: self.local_here,
            panel_shown: self.panel_shown.clone(),
        };
        run(cli.command, &self.store, watch, &mut term, now())?;
        Ok(String::from_utf8_lossy(&out).into_owned())
    }

    fn run(&self, args: &[&str]) -> Result<String, CliError> {
        self.run_under(&clear(), args)
    }
}

fn failed(result: Result<String, CliError>) -> String {
    match result {
        Err(CliError::Failed(why)) => why,
        other => format!("unexpected: {other:?}"),
    }
}

/// Part of the test below: entry 2 is local only and in use when this begins.
fn sharing_asks_and_new_text_waits(desk: &mut Desk) -> TestResult {
    // Letting a local-only entry travel is asked on the terminal; a script cannot.
    assert!(failed(desk.run(&["edit", "2", "--shared"])).contains("needs a terminal"));
    desk.answer = Some(false);
    assert_eq!(failed(desk.run(&["edit", "2", "--shared"])), "not shared");
    assert!(desk.store.load()?.get(2).is_some_and(|e| e.local_only));
    desk.answer = Some(true);
    // New text makes the entry wait again.
    assert_eq!(
        desk.run(&[
            "edit",
            "2",
            "--shared",
            "--text",
            "I see Dr. Imani on Tuesdays"
        ])?,
        "Entry 2 now: [to review, not used] I see Dr. Imani on Tuesdays\n"
    );
    desk.answer = None;
    assert_eq!(
        desk.run(&["edit", "2", "--local-only"])?,
        "Entry 2 now: [to review, not used] [local only] I see Dr. Imani on Tuesdays\n"
    );
    Ok(())
}

#[test]
fn add_list_show_edit_forget_and_undo() -> TestResult {
    let temp = Temp::new("cli-basics")?;
    let mut desk = Desk::new(&temp);
    assert_eq!(desk.run(&["list"])?, "Nothing is remembered.\n");
    // What arrives on the command line waits: a command the model proposed could be the
    // one calling. No model is given it until the user accepts the exact text.
    assert_eq!(
        desk.run(&["add", "I", "prefer", "dark wallpapers"])?,
        "Kept for review as entry 1 (not used until you accept it: `trellis-ai memory approve \
         1`): I prefer dark wallpapers\n"
    );
    assert!(
        desk.run(&["add", "--local-only", "I see Dr. Imani on Mondays"])?
            .starts_with("Kept for review as entry 2 (not used")
    );
    assert_eq!(
        desk.run(&["list"])?,
        "   1  2026-12-23  cli   [to review, not used] I prefer dark wallpapers\n   \
         2  2026-12-23  cli   [to review, not used] [local only] I see Dr. Imani on Mondays\n"
    );
    for entry in desk.store.load()?.entries {
        assert_eq!(held(&entry, desk.store.limits()), Some(Held::Unapproved));
        assert_eq!(entry.source, Source::Cli);
    }
    assert!(failed(desk.run(&["approve", "1"])).contains("needs a terminal"));
    desk.answer = Some(true);
    assert!(
        desk.run(&["approve", "1"])?
            .ends_with("Entry 1 is now in use: I prefer dark wallpapers\n")
    );
    desk.run(&["approve", "2"])?;
    desk.answer = None;
    let shown = desk.run(&["show", "2"])?;
    for line in [
        "entry:    2",
        "text:     I see Dr. Imani on Mondays",
        "saved:    2026-12-23T04:26:40Z",
        "source:   cli",
        "labels:   private",
        "local:    yes",
        "approved: yes",
        "use:      given to the local model only",
    ] {
        assert!(shown.lines().any(|l| l == line), "{line} in {shown}");
    }
    let away = Desk {
        local_here: false,
        ..Desk::new(&temp)
    };
    assert!(
        away.run(&["show", "2"])?
            .contains("use:      given to no model: it is local only, and [ai.local] endpoint is another machine"),
        "a local model on another machine does not get it"
    );
    assert_eq!(failed(desk.run(&["show", "9"])), "there is no entry 9");
    sharing_asks_and_new_text_waits(&mut desk)?;
    assert!(failed(desk.run(&["edit", "2"])).contains("say what to change"));
    assert!(
        desk.run(&["edit", "2", "--shared", "--local-only"])
            .is_err()
    );
    assert_eq!(
        desk.run(&["forget", "1", "2"])?,
        "Forgot entry 1: I prefer dark wallpapers\nForgot entry 2: I see Dr. Imani on Tuesdays\n"
    );
    assert_eq!(
        desk.run(&["undo"])?,
        "Undone: entry 1, 2 is back as it was.\n"
    );
    assert_eq!(
        failed(desk.run(&["undo"])),
        "there is no recent memory change to undo"
    );
    // A save that waits leaves the undo record alone, so there is nothing to undo.
    desk.run(&["add", "likes tea"])?;
    assert_eq!(
        failed(desk.run(&["undo"])),
        "there is no recent memory change to undo"
    );
    assert_eq!(
        failed(desk.run(&["forget", "1", "7"])),
        "there is no entry 7"
    );
    assert!(
        desk.run(&["forget"]).is_err(),
        "forget needs a number or --all"
    );
    assert_eq!(
        desk.run(&["path"])?,
        format!("{}\n", temp.0.join("memory/memory.toml").display())
    );
    Ok(())
}

#[test]
fn secrets_are_refused_here_too() -> TestResult {
    let temp = Temp::new("cli-secret")?;
    let desk = Desk::new(&temp);
    let why = failed(desk.run(&["add", "my wifi password is hunter2"]));
    assert_eq!(
        why,
        "that looks like a password, PIN or key written out, and memory never keeps secrets"
    );
    desk.run(&["add", "likes tea"])?;
    let why = failed(desk.run(&["edit", "1", "--text", "ghp_abcdefghijklmnopqrstuvwxyz0123"]));
    assert!(why.contains("an access token or API key") && !why.contains("ghp_"));
    assert_eq!(
        desk.run(&["list"])?,
        "   1  2026-12-23  cli   [to review, not used] likes tea\n"
    );
    Ok(())
}

#[test]
fn erasing_everything_asks_first() -> TestResult {
    let temp = Temp::new("cli-all")?;
    let mut desk = Desk::new(&temp);
    desk.run(&["add", "likes tea"])?;
    assert!(failed(desk.run(&["forget", "--all"])).contains("needs --yes"));
    desk.answer = Some(false);
    assert_eq!(failed(desk.run(&["forget", "--all"])), "nothing was erased");
    assert_eq!(desk.store.load()?.entries.len(), 1);
    desk.answer = Some(true);
    assert_eq!(
        desk.run(&["forget", "--all"])?,
        "Everything is forgotten.\n"
    );
    assert_eq!(desk.asked.borrow().len(), 3);
    assert!(std::fs::read_dir(temp.0.join("memory"))?.next().is_none());
    assert_eq!(
        failed(desk.run(&["undo"])),
        "there is no recent memory change to undo"
    );
    // With --yes nobody is asked; a file that cannot be read is erased all the same.
    desk.answer = None;
    std::fs::write(desk.store.path(), "not toml [")?;
    assert!(failed(desk.run(&["list"])).contains("has a mistake"));
    assert_eq!(
        desk.run(&["forget", "--all", "--yes"])?,
        "Everything is forgotten.\n"
    );
    assert_eq!(desk.run(&["list"])?, "Nothing is remembered.\n");
    assert!(desk.run(&["forget", "--all", "1"]).is_err());
    assert!(desk.run(&["forget", "1", "--yes"]).is_err());
    Ok(())
}

#[test]
fn the_file_can_be_edited_by_hand_and_is_checked_afterwards() -> TestResult {
    let temp = Temp::new("cli-editor")?;
    let mut desk = Desk::new(&temp);
    // With nothing saved yet there is still a file to open.
    assert_eq!(desk.run(&["edit"])?, "The file is fine: 0 entries.\n");
    assert!(std::fs::read_to_string(desk.store.path())?.contains("version = 1"));
    desk.typed = Some(
        "version = 1\n[[entry]]\ntext = \"mine, written here\"\nlabels = [\"private\"]\n\
         local_only = false\napproved = true\n[[entry]]\ntext = \"from who knows where\"\n\
         [[entry]]\ntext = \"my words, not yet accepted\"\nlabels = [\"private\"]\n"
            .to_owned(),
    );
    assert_eq!(
        desk.run(&["edit"])?,
        "The file is fine: 3 entries.\nWaiting for approval (`trellis-ai memory approve N`): 2, 3\n"
    );
    // What needs the user's eye comes first.
    assert_eq!(
        desk.run(&["list"])?,
        "   2  -           file  [to review, not used] [local only] from who knows where\n   \
         3  -           file  [to review, not used] [local only] my words, not yet accepted\n   \
         1  -           file  mine, written here\n"
    );
    // Accepting shows the exact text and asks. Without a terminal it cannot be done.
    assert!(failed(desk.run(&["approve", "3"])).contains("needs a terminal"));
    desk.answer = Some(false);
    assert_eq!(failed(desk.run(&["approve", "3"])), "not accepted");
    desk.answer = Some(true);
    let said = desk.run(&["approve", "3"])?;
    assert!(said.contains("text:     my words, not yet accepted"));
    assert!(said.ends_with("Entry 3 is now in use: my words, not yet accepted\n"));
    assert_eq!(
        desk.run(&["approve", "3"])?.lines().last(),
        Some("It is already accepted.")
    );
    // Text of unknown origin can be accepted, and is still not used.
    let said = desk.run(&["approve", "2"])?;
    assert!(said.contains("use:      on the review list"));
    assert!(said.contains("still not given to the AI"));
    assert!(
        desk.run(&["show", "2"])?
            .contains("use:      not used: it may not be your words")
    );
    assert!(
        desk.run(&["list"])?
            .contains("[not used: may not be your words] [local only] from who")
    );
    // A mistake is reported with the parser's words, and the file is left alone.
    desk.typed = Some("version = 1\n[[entry]]\ntext = \"oops\n".to_owned());
    let why = failed(desk.run(&["edit"]));
    assert!(why.starts_with("the memory file has a mistake on line 3"));
    assert!(why.lines().count() > 1, "with the detail: {why}");
    assert!(std::fs::read_to_string(desk.store.path())?.ends_with("\"oops\n"));
    Ok(())
}

#[test]
fn nothing_is_shown_or_changed_during_blackout() -> TestResult {
    let temp = Temp::new("cli-blackout")?;
    let mut desk = Desk::new(&temp);
    desk.run(&["add", "likes tea"])?;
    desk.panel_shown = Some("likes tea".to_owned());
    let before = std::fs::read(desk.store.path())?;
    for args in [
        &["list"][..],
        &["show", "1"],
        &["add", "plays guitar"],
        &["edit", "1", "--text", "x"],
        &["edit"],
        &["approve", "1"],
        &["accept", "1"],
        &["share", "1"],
        &["forget", "1"],
        &["forget", "--all", "--yes"],
        &["undo"],
        &["path"],
    ] {
        let dark = Watch::new(POLL, Box::new(|| Some(Paused::Blackout)));
        let result = desk.run_under(&dark, args);
        assert_eq!(result, Err(CliError::Paused(Paused::Blackout)), "{args:?}");
        assert_eq!(std::fs::read(desk.store.path())?, before, "{args:?}");
    }
    assert!(
        CliError::Paused(Paused::Blackout)
            .to_string()
            .ends_with("memory is neither read nor changed")
    );
    Ok(())
}

/// The chat panel's Ctrl+Enter: only the panel, and only for the text it showed.
#[test]
fn the_panel_accepts_and_shares_exactly_what_it_showed() -> TestResult {
    let temp = Temp::new("cli-panel")?;
    let mut desk = Desk::new(&temp);
    let pasted = Origin {
        source: Source::Chat,
        labels: Labels::OUTSIDE,
        conversation: Labels::NONE,
        local_only: true,
        approved: false,
    };
    desk.store.add("the garden gate sticks", pasted, now())?;
    let before = std::fs::read(desk.store.path())?;
    // Not from the panel: refused, whatever it says, and the way for a terminal is named.
    assert!(failed(desk.run(&["accept", "1"])).ends_with("trellis-ai memory approve 1`"));
    assert!(failed(desk.run(&["share", "1"])).ends_with("trellis-ai memory edit 1 --shared`"));
    // From the panel, but the entry is not what the user was shown.
    desk.panel_shown = Some("the garden gate is open".to_owned());
    for command in ["accept", "share"] {
        let why = failed(desk.run(&[command, "1"]));
        assert_eq!(why, StoreError::Changed(1).to_string(), "{command}");
    }
    assert_eq!(std::fs::read(desk.store.path())?, before);
    assert!(failed(desk.run(&["accept", "7"])).contains('7'));
    // Shown and accepted: in use as the user's own words, still on this machine only.
    desk.panel_shown = Some("the garden gate sticks".to_owned());
    assert_eq!(
        desk.run(&["accept", "1"])?,
        "Entry 1 is now in use. Ctrl+Z undoes\n"
    );
    let entry = desk.store.load()?.get(1).cloned().ok_or("entry 1")?;
    assert!(entry.approved && entry.local_only);
    // Where the words came from stays on record; the acceptance is beside it.
    assert!(entry.labels.untrusted && entry.is_accepted());
    assert_eq!(held(&entry, desk.store.limits()), None);
    assert!(
        desk.run(&["list"])?
            .contains("[accepted in the panel, not typed] [local only] the garden gate sticks")
    );
    assert!(
        desk.run(&["show", "1"])?
            .contains("accepted: yes, in the chat panel")
    );
    assert_eq!(desk.run(&["accept", "1"])?, "Entry 1 is already in use.\n");
    assert_eq!(
        desk.run(&["share", "1"])?,
        "Entry 1 may now be given to cloud providers too. Ctrl+Z undoes\n"
    );
    assert!(desk.store.load()?.get(1).is_some_and(|e| !e.local_only));
    assert_eq!(desk.run(&["share", "1"])?, "Entry 1 is already shared.\n");
    // Nobody was asked on a terminal: the panel's chord was the question.
    assert!(desk.asked.borrow().is_empty());
    // The way back is the usual one.
    desk.run(&["undo"])?;
    assert!(desk.store.load()?.get(1).is_some_and(|e| e.local_only));
    // A typed note that says nearly the same is kept apart, not merged into it.
    let typed = Origin {
        labels: Labels::PRIVATE,
        approved: true,
        ..pasted
    };
    let saved = desk.store.add("The garden gate sticks", typed, now())?;
    assert!(!saved.merged && saved.entry.id == 2);
    // Other words in the file end the acceptance: the entry is held back again.
    let file = std::fs::read_to_string(desk.store.path())?;
    assert!(file.contains("accepted = \""), "{file}");
    std::fs::write(
        desk.store.path(),
        file.replace("the garden gate sticks\"", "the garden gate is open\""),
    )?;
    let entry = desk.store.load()?.get(1).cloned().ok_or("entry 1")?;
    assert_eq!(held(&entry, desk.store.limits()), Some(Held::Outside));
    assert!(
        desk.run(&["show", "1"])?
            .contains("accepted: no: the text changed")
    );
    // So does new text through the command, which then waits like any other.
    desk.run(&["edit", "1", "--text", "the gate is fixed"])?;
    let entry = desk.store.load()?.get(1).cloned().ok_or("entry 1")?;
    assert!(entry.accepted.is_none() && !entry.approved);
    Ok(())
}

/// A file from before acceptance was recorded loads as it did.
#[test]
fn a_file_without_the_accepted_field_still_loads() -> TestResult {
    let temp = Temp::new("cli-old-file")?;
    let desk = Desk::new(&temp);
    desk.run(&["add", "likes tea"])?;
    let file = std::fs::read_to_string(desk.store.path())?;
    assert!(
        !file.contains("accepted ="),
        "typed entries carry no such field"
    );
    let old = "version = 1\n[[entry]]\nid = 4\ntext = \"pasted once\"\nlabels = [\"private\", \
               \"untrusted\"]\nlocal_only = false\napproved = true\n";
    std::fs::write(desk.store.path(), old)?;
    let entry = desk.store.load()?.get(4).cloned().ok_or("entry 4")?;
    assert_eq!(held(&entry, desk.store.limits()), Some(Held::Outside));
    Ok(())
}
