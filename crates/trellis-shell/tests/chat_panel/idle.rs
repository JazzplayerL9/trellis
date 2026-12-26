//! A conversation that was idle for long: the panel says that the next question starts a new
//! one, Ctrl+O or a click goes on with the old one, and nothing on show or under way is lost.
//!
//! The fake `trellis-ai` moves no files (its own tests do that), so a test writes when the
//! conversation was last used. The bar is found by the frame around its button.

use trellis_proto::ai_conversation::{LAST_USED_FILE, PREVIOUS_DIR, stamp};

use super::commands::{Desk, SETTLED};
use super::*;

const KEY_N: u32 = 49;
const KEY_O: u32 = 24;
const SAME: &str = "ask --events --continue --origin panel-typed|";
const FRESH: &str = "ask --events --fresh --origin panel-typed|";
const PREVIOUS: &str = "ask --events --previous --origin panel-typed|";

impl Harness {
    /// A conversation in the folder `sub`, last used `minutes` ago.
    pub(super) fn used(&self, sub: &str, minutes: u64) -> TestResult {
        let dir = self.dir.join(".local/state/trellis/ai").join(sub);
        std::fs::create_dir_all(&dir)?;
        std::fs::write(dir.join("session"), "c-1\n")?;
        let then = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs() - minutes * 60;
        std::fs::write(dir.join("part"), format!("{then}\n"))?;
        std::fs::rename(dir.join("part"), dir.join(LAST_USED_FILE))?;
        Ok(())
    }

    /// The middle of the button in the bar, if the panel shows it.
    fn bar(&self) -> Option<(f64, f64)> {
        let muted = rgb(theme().muted);
        let guard = self.srv.lock().ok()?;
        let buffer = guard.chat_panel_buffer()?.clone();
        drop(guard);
        let width = usize::try_from(buffer.width).ok()?;
        for (y, row) in buffer.rgba.as_chunks::<4>().0.chunks(width).enumerate() {
            let mut x = 0;
            for run in row.chunk_by(|a, b| a == b) {
                if (120..320).contains(&run.len())
                    && run.first().is_some_and(|p| p.starts_with(&muted))
                {
                    let x = u32::try_from(1_280 - width + x + run.len() / 2).ok()?;
                    return Some((f64::from(x), f64::from(u32::try_from(y).ok()?) + 8.0));
                }
                x += run.len();
            }
        }
        None
    }

    fn says_so(&self) -> bool {
        wait_until(|| self.bar().is_some())
    }

    /// Asks `text` as question number `n` and returns how `trellis-ai` was started for it.
    fn asks(&self, text: &str, n: usize) -> Result<String, Box<dyn std::error::Error>> {
        self.type_text(text)?;
        self.key(ENTER)?;
        assert!(
            wait_until(|| self.lines("asked").len() == n),
            "question {n}"
        );
        assert!(wait_until(|| self.bar().is_none()), "said and done");
        // The reply ends right after it, and a test then changes the notes.
        thread::sleep(Duration::from_secs(1));
        Ok(self.lines("asked").last().cloned().unwrap_or_default())
    }

    /// Ctrl+O, and a moment to draw.
    fn switch(&self) -> TestResult {
        self.chord(Some(CTRL), KEY_O)?;
        thread::sleep(Duration::from_millis(200));
        Ok(())
    }
}

#[test]
fn an_old_conversation_is_left_unless_the_user_goes_on_with_it() -> TestResult {
    let h = Harness::start("idle", "", REPLY)?;
    h.used("", 29)?;
    h.open()?;
    thread::sleep(Duration::from_millis(300));
    assert_eq!(h.bar(), None);
    h.close()?;
    // The panel was closed, or the machine asleep, meanwhile.
    h.used("", 31)?;
    h.open()?;
    assert!(h.says_so());
    assert_eq!(h.asks("no", 1)?, format!("{FRESH}no"));

    // An answer here counts even without a note of it; the next goes on.
    assert_eq!(h.asks("a", 2)?, format!("{SAME}a"));
    Ok(())
}

#[test]
fn one_key_or_a_click_goes_on_and_back() -> TestResult {
    for click in [false, true] {
        let h = Harness::start("idle-key", "", REPLY)?;
        h.used("", 31)?;
        h.open()?;
        assert!(h.says_so());
        // The draft is still there afterwards.
        h.type_text("no")?;
        let other = || {
            if click {
                let at = h.bar().ok_or("no button")?;
                h.click(at)?;
                thread::sleep(Duration::from_millis(200));
                Ok(())
            } else {
                h.switch()
            }
        };
        other()?;
        assert!(h.says_so(), "it says what was chosen");
        assert_eq!(h.lines("asked"), Vec::<String>::new());
        assert_eq!(h.asks("", 1)?, format!("{SAME}no"), "click: {click}");

        h.used("", 31)?;
        h.close()?;
        h.open()?;
        // Answered here a moment ago, so it is not idle whatever the note says.
        thread::sleep(Duration::from_millis(300));
        assert_eq!(h.bar(), None);
        // The one before can be gone back to at any time.
        h.switch()?;
        assert_eq!(h.bar(), None, "there is none");
        h.used(PREVIOUS_DIR, 60)?;
        h.switch()?;
        assert!(h.says_so());
        h.switch()?;
        assert!(wait_until(|| h.bar().is_none()));
        h.switch()?;
        assert_eq!(h.asks("a", 2)?, format!("{PREVIOUS}a"));
    }
    Ok(())
}

/// A terminal or the drawer started another conversation than the one on show.
#[test]
fn a_conversation_started_elsewhere_is_announced() -> TestResult {
    let h = Harness::start("idle-newer", "", REPLY)?;
    let number = |sub: &str, id: u64| {
        let dir = h.dir.join(".local/state/trellis/ai").join(sub);
        std::fs::write(dir.join(LAST_USED_FILE), stamp(SystemTime::now(), id))
    };
    h.used("", 0)?;
    number("", 1)?;
    h.open()?;
    assert_eq!(h.asks("no", 1)?, format!("{SAME}no"));
    h.used(PREVIOUS_DIR, 0)?;
    number(PREVIOUS_DIR, 1)?;
    number("", 2)?;
    h.type_text("a")?;
    h.key(ENTER)?;
    assert!(h.says_so());
    assert_eq!(h.lines("asked").len(), 1);
    h.switch()?;
    assert_eq!(h.asks("", 2)?, format!("{PREVIOUS}a"));
    Ok(())
}

/// A terminal starts another one while the answer comes: the panel knows its own by the number
/// `trellis-ai` said, not by what is in the folder when the answer is over.
#[test]
fn a_conversation_started_during_the_answer_is_not_taken_for_its_own() -> TestResult {
    let h = Harness::start("idle-during", "", REPLY)?;
    let dir = h.dir.join(".local/state/trellis/ai");
    h.used("", 0)?;
    std::fs::write(dir.join(LAST_USED_FILE), stamp(SystemTime::now(), 1))?;
    h.open()?;
    h.type_text("slow")?;
    h.key(ENTER)?;
    assert!(wait_until(|| h.dir.join("provider").exists()));
    // For the panel to read the number.
    thread::sleep(Duration::from_secs(1));
    // A terminal puts it away and starts another one.
    h.used(PREVIOUS_DIR, 0)?;
    let away = dir.join(PREVIOUS_DIR).join(LAST_USED_FILE);
    std::fs::write(away, stamp(SystemTime::now(), 1))?;
    std::fs::write(dir.join(LAST_USED_FILE), stamp(SystemTime::now(), 2))?;
    std::fs::write(h.dir.join("go"), "")?;
    assert!(h.says_so(), "a newer one");
    Ok(())
}

/// A workshop chat is one conversation per folder, however long ago it was used.
#[test]
fn a_workshop_chat_does_not_end_by_itself() -> TestResult {
    let h = Harness::start("idle-shop", "", REPLY)?;
    std::fs::create_dir(h.dir.join("lamp"))?;
    h.used("", 45)?;
    h.used(PREVIOUS_DIR, 60)?;
    h.open()?;
    assert!(h.says_so());
    h.type_text("/workshop ")?;
    h.chord(Some(LEFT_SHIFT), GRAVE)?;
    h.type_text("/lamp")?;
    h.key(ENTER)?;
    assert!(wait_until(|| h.bar().is_none()));
    h.switch()?;
    assert_eq!(h.bar(), None, "it has no other");
    let asked = h.asks("a", 1)?;
    assert!(asked.starts_with("ask --events --workshop "), "{asked}");
    // Its answer was not one in the normal conversation.
    h.type_text("/chat")?;
    h.key(ENTER)?;
    assert!(h.says_so());
    assert_eq!(h.asks("no", 2)?, format!("{FRESH}no"));
    Ok(())
}

/// Nothing is sent to another conversation than the panel said, not even just after waking up.
#[test]
fn what_was_not_said_does_not_happen() -> TestResult {
    let h = Harness::start("idle-told", "", REPLY)?;
    h.used("", 1)?;
    h.open()?;
    h.type_text("no")?;
    thread::sleep(Duration::from_millis(300));
    h.used("", 45)?;
    h.key(ENTER)?;
    assert!(h.says_so());
    thread::sleep(Duration::from_millis(300));
    assert_eq!(h.lines("asked"), Vec::<String>::new());
    // The message is still in the box.
    assert_eq!(h.asks("", 1)?, format!("{FRESH}no"));
    Ok(())
}

#[test]
fn the_setting_counts_as_it_is_in_the_file() -> TestResult {
    let h = Harness::start("idle-live", "", REPLY)?;
    h.used("", 10)?;
    h.open()?;
    thread::sleep(Duration::from_millis(300));
    assert_eq!(h.bar(), None);
    // An open panel looks every ten seconds.
    configure(&h.dir, "[ai]\nidle_minutes = 5\n")?;
    let deadline = Instant::now() + Duration::from_secs(14);
    while h.bar().is_none() {
        assert!(
            Instant::now() < deadline,
            "the open panel says so by itself"
        );
        thread::sleep(Duration::from_millis(50));
    }
    configure(&h.dir, "[ai]\nidle_minutes = 0\n")?;
    h.close()?;
    h.used("", 60 * 24 * 9)?;
    h.open()?;
    thread::sleep(Duration::from_millis(300));
    assert_eq!(h.bar(), None, "never");
    assert_eq!(h.asks("no", 1)?, format!("{SAME}no"));
    Ok(())
}

#[test]
fn blackout_hides_it_and_a_new_conversation_ends_it() -> TestResult {
    let h = Harness::start("idle-hide", "", REPLY)?;
    h.used("", 31)?;
    h.used(PREVIOUS_DIR, 60)?;
    h.open()?;
    assert!(h.says_so());
    let button = h.bar().ok_or("no button")?;
    let blackout = || h.press(KeyModifiers::SUPER_SHIFT, KeySymbol::Letter('p'));
    blackout()?;
    assert!(wait_until(|| h.count(blackout_stripe()) > 1_000));
    assert_eq!(h.bar(), None);
    h.switch()?;
    h.click(button)?;
    blackout()?;
    assert!(wait_until(|| h.count(blackout_stripe()) == 0));
    assert!(h.says_so());
    // Nothing was chosen in the dark, so this is the first time.
    h.chord(Some(CTRL), KEY_N)?;
    assert!(wait_until(|| h.bar().is_none()));
    h.switch()?;
    assert_eq!(h.bar(), None, "Ctrl+N forgets the others");
    assert_eq!(
        h.asks("no", 1)?,
        "ask --events --new --origin panel-typed|no"
    );
    Ok(())
}

/// What is too old to go back to is deleted when the panel opens.
#[test]
fn a_conversation_from_the_day_before_is_deleted() -> TestResult {
    let h = Harness::start("idle-old", "", REPLY)?;
    let there = |sub: &str| {
        let dir = h.dir.join(".local/state/trellis/ai").join(sub);
        dir.join("session").exists()
    };
    h.used("", 25 * 60)?;
    h.used(PREVIOUS_DIR, 60)?;
    h.open()?;
    assert!(wait_until(|| !there("")));
    assert!(there(PREVIOUS_DIR));
    assert_eq!(h.asks("no", 1)?, format!("{SAME}no"), "a new one, silently");
    Ok(())
}

#[test]
fn a_reply_and_a_waiting_command_keep_their_conversation() -> TestResult {
    let desk = Desk::start("idle-card")?;
    let h = &desk.h;
    // The file says that hours have passed; the question is still being answered.
    h.used("", 300)?;
    h.used(PREVIOUS_DIR, 60)?;
    h.switch()?;
    assert_eq!(h.bar(), None, "still answering");
    desk.propose();
    let before = desk.buttons()?;
    h.type_text("a")?;
    for _ in 0..2 {
        h.switch()?;
        assert_eq!(h.bar(), None);
    }
    std::fs::write(h.dir.join("go"), "")?;
    thread::sleep(SETTLED);
    h.switch()?;
    assert_eq!(h.bar(), None, "a command waits");
    assert_eq!(desk.buttons()?, before, "its buttons are where they were");
    assert!(!desk.ran());
    assert_eq!(desk.proposals(), [ConfirmEvent::Proposed]);
    // The key counts as one, so an Enter that follows at once approves nothing.
    h.key(BACKSPACE)?;
    thread::sleep(SETTLED);
    h.switch()?;
    h.switch()?;
    desk.approve()?;
    assert!(!desk.ran());
    thread::sleep(SETTLED);
    assert!(press_until(
        || desk.approve(),
        || h.dir.join("ran").exists()
    ));
    // Pressed three times beside the command, it has chosen nothing for afterwards either.
    assert!(wait_until(|| !desk.shows_card() || h.shows_reply()));
    thread::sleep(SETTLED);
    assert_eq!(h.bar(), None);
    Ok(())
}

/// A share takes Ctrl+Enter twice; Ctrl+O in between calls it off, and never confirms.
#[test]
fn the_key_confirms_no_memory_entry() -> TestResult {
    let desk = Desk::start("idle-memory")?;
    let h = &desk.h;
    let shared = || h.lines("asked").iter().any(|l| l.contains("memory"));
    desk.offer_memory(true)?;
    std::fs::write(h.dir.join("go"), "")?;
    h.used(PREVIOUS_DIR, 60)?;
    thread::sleep(SETTLED);
    h.switch()?;
    h.switch()?;
    desk.approve()?;
    thread::sleep(SETTLED);
    // This would be the second press.
    h.switch()?;
    thread::sleep(SETTLED);
    desk.approve()?;
    thread::sleep(SETTLED);
    assert!(!shared(), "{:?}", h.lines("asked"));
    desk.approve()?;
    assert!(wait_until(shared));
    Ok(())
}

/// Spoken words go where the panel says, too, and wait if it has not said it yet.
#[cfg(debug_assertions)]
#[test]
fn spoken_words_are_not_sent_unannounced() -> TestResult {
    let desk = Desk::start("idle-talk")?;
    let h = &desk.h;
    std::fs::write(h.dir.join("go"), "")?;
    thread::sleep(SETTLED);
    h.chord(Some(CTRL), KEY_N)?;
    h.used("", 45)?;
    h.close()?;
    // Ctrl+N asks for a new one whatever the time is.
    h.open()?;
    thread::sleep(Duration::from_millis(300));
    assert_eq!(h.bar(), None);
    assert_eq!(
        h.asks("no", 2)?,
        "ask --events --new --origin panel-typed|no"
    );
    // While the user talks nothing changes; Ctrl+O then says where the words go.
    h.used(PREVIOUS_DIR, 60)?;
    h.evdev(CTRL, true)?;
    h.evdev(57, true)?;
    let _ = h.recording(1);
    thread::sleep(Duration::from_millis(700));
    h.evdev(KEY_O, true)?;
    h.evdev(KEY_O, false)?;
    assert!(h.says_so());
    assert_eq!(h.lines("asked").len(), 2);
    h.evdev(57, false)?;
    h.evdev(CTRL, false)?;
    assert!(wait_until(|| h.lines("asked").len() == 3));
    assert_eq!(
        h.lines("asked").last().map(String::as_str),
        Some("ask --events --previous --origin panel-pasted|A test.")
    );
    Ok(())
}

/// Going back to the conversation before ends what the user allowed "for this chat", over the
/// real supervisor; so does every other change of conversation, which has the same way out.
#[test]
fn another_conversation_ends_what_was_allowed_for_this_one() -> TestResult {
    let desk = Desk::start_allowing("idle-allowed", false, ActionGroup::Open)?;
    desk.with_notes("Documents", &["a.md", "b.md"])?;
    assert!(wait_until(|| is_question_token(&desk.token())));
    desk.open_with_card("~/Documents/a.md");
    thread::sleep(SETTLED);
    let [for_chat, _, _] = desk.boxes(true, 3)?[..] else {
        return Err("three buttons".into());
    };
    desk.h.click(for_chat)?;
    let times = || desk.h.lines("viewed").len();
    assert!(wait_until(|| times() == 1), "it opens");
    desk.open("~/Documents/b.md")??;
    assert!(wait_until(|| times() == 2), "without asking");

    let (first, pid) = (desk.token(), desk.h.lines("provider").concat());
    desk.h.chord(Some(CTRL), PERIOD)?;
    assert!(wait_until(|| !running(&pid)), "Stop ends the reply");
    desk.h.used(PREVIOUS_DIR, 60)?;
    // Refused as long as the panel has not noticed that the reply ended.
    assert!(press_until(|| desk.h.switch(), || desk.h.bar().is_some()));
    desk.h.type_text("slow")?;
    desk.h.key(ENTER)?;
    assert!(wait_until(
        || is_question_token(&desk.token()) && desk.token() != first
    ));
    assert_eq!(
        desk.h.lines("asked").last().cloned(),
        Some(format!("{PREVIOUS}slow"))
    );
    desk.open_with_card("~/Documents/b.md");
    thread::sleep(Duration::from_millis(300));
    assert_eq!(times(), 2, "asked again");
    Ok(())
}
