//! `Super+Ctrl+Space` with the panel closed: the microphone, the answer, the marks for the bar
//! and everything that protects the user, with a real supervisor and no window.

use trellis_proto::VoiceState;
use trellis_proto::chat_presence::{ChatActivity, ChatPresence};

use super::*;

const SPACE: u32 = 57;
/// How long is talked: longer than a tap.
const HOLD: Duration = Duration::from_millis(700);
const ASKED: &str = "ask --events --continue --origin panel-pasted|";

/// What the panel says of its own.
const APPROVE: &str = "This needs your approval. Open the chat to see it.";
const KEPT: &str = "I wrote it down but didn't send it. It's in the chat.";

impl Desk {
    /// Nothing asked, no panel yet, and the note popup has the keyboard. `more` is added to the
    /// panel's settings.
    fn quiet(label: &str, more: &str) -> Result<Self, Box<dyn std::error::Error>> {
        let desk = Self::running(
            label,
            &format!("{CONFIG}{more}"),
            vec![ActionGroup::Terminal],
        )?;
        desk.h.press(KeyModifiers::SUPER, KeySymbol::Letter('n'))?;
        assert!(wait_until(|| desk.h.note_focused()));
        thread::sleep(Duration::from_millis(250));
        Ok(desk)
    }

    /// Says `words` with the chord, as recording number `n`.
    fn say(&self, n: usize, words: &str) -> TestResult {
        std::fs::write(self.h.dir.join("heard"), words)?;
        self.h.talk_chord()?;
        let _ = self.h.recording(n);
        thread::sleep(HOLD);
        self.h.evdev(SPACE, false)
    }

    /// Presses the chord and lets go at once.
    fn tap(&self) -> TestResult {
        self.h.talk_chord()?;
        self.h.evdev(SPACE, false)
    }

    fn chat(&self) -> ChatPresence {
        self.runtime.block_on(self.broker.snapshot()).ai.chat
    }

    /// Waits until the bar can show what `is` looks for.
    fn shows(&self, what: &str, is: impl Fn(&ChatPresence) -> bool) {
        assert!(wait_until(|| is(&self.chat())), "{what}: {:?}", self.chat());
    }

    /// What was heard before does not come back. The panel tries again after two seconds if the
    /// supervisor did not know yet that it may show something.
    fn stays_wordless(&self) {
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            assert_eq!(self.chat().caption, None, "it does not come back");
            thread::sleep(Duration::from_millis(20));
        }
    }

    /// No window appeared and the keyboard is where it was.
    fn assert_out_of_the_way(&self, when: &str) {
        assert!(!self.h.is_open(), "{when}: no window");
        assert!(self.h.note_focused(), "{when}: the focus stays");
    }
}

#[test]
fn it_listens_and_answers_without_a_window() -> TestResult {
    let desk = Desk::quiet("quiet", "")?;
    let h = &desk.h;
    let layout = || h.srv.lock().map(|srv| srv.wm_state().windows).ok();
    let before = layout();
    h.type_text("be")?;
    h.talk_chord()?;
    let mic = h.recording(1);
    let voice = || desk.runtime.block_on(desk.broker.snapshot()).ai.voice_state;
    assert_eq!(voice(), VoiceState::Listening, "the bar shows it");
    desk.assert_out_of_the_way("while it listens");
    thread::sleep(HOLD);
    assert!(running(&mic) && h.lines("asked").is_empty(), "still held");
    std::fs::write(h.dir.join("heard"), " slow test\n")?;
    h.evdev(SPACE, false)?;
    desk.shows("what was understood", |c| {
        c.caption.as_deref() == Some("\u{201c}slow test\u{201d}")
    });
    assert!(!running(&mic));
    desk.shows("it thinks", |c| c.activity == ChatActivity::Thinking);
    assert!(wait_until(
        || h.lines("asked") == [format!("{ASKED}slow test")]
    ));
    assert!(wait_until(|| voice() == VoiceState::Off));
    desk.assert_out_of_the_way("while it thinks");
    // The keys went to the window all the time.
    h.type_text("fore")?;

    std::fs::write(h.dir.join("go"), "")?;
    assert!(wait_until(|| h.lines("said") == [SPOKEN]), "it is spoken");
    desk.shows("an answer", |c| c.unseen && !c.needs_you);
    desk.assert_out_of_the_way("after the answer");
    assert_eq!(layout(), before, "no window moved");

    // It is all there when the panel is opened, and seen then.
    h.open()?;
    assert!(wait_until(|| h.shows_reply()));
    desk.shows("seen", |c| *c == ChatPresence::default());
    assert!(
        h.note_focused(),
        "the note is there while the panel is open"
    );
    h.close()?;
    assert!(h.note_focused(), "and afterwards");
    // The marks are hidden while the panel is open; now they would be back.
    thread::sleep(HOLD);
    assert_eq!(desk.chat(), ChatPresence::default(), "it was seen");
    h.key(ENTER)?;
    assert!(wait_until(|| h.dir.join("note").exists()), "it is sent");
    let note = h.lines("note").concat();
    assert!(note.ends_with("-- before"), "{note}");
    h.assert_clean();
    Ok(())
}

#[test]
fn a_draft_stays_a_draft() -> TestResult {
    let desk = Desk::quiet("quiet-draft", "")?;
    let h = &desk.h;
    h.open()?;
    h.type_text("a ")?;
    h.close()?;
    desk.say(1, " A test.\n")?;
    assert!(wait_until(|| h.lines("asked").len() == 1));
    assert_eq!(h.lines("asked"), [format!("{ASKED}A test.")]);
    desk.shows("answered", |c| c.unseen);
    h.open()?;
    h.type_text("be")?;
    h.key(ENTER)?;
    assert!(wait_until(|| h.lines("asked").len() == 2));
    let typed = "ask --events --continue --origin panel-typed|a be";
    assert_eq!(h.lines("asked").last().map(String::as_str), Some(typed));
    Ok(())
}

#[test]
fn a_tap_stops_the_answer_and_says_how_to_talk_otherwise() -> TestResult {
    let desk = Desk::quiet("quiet-tap", "")?;
    let h = &desk.h;
    desk.say(1, " slow\n")?;
    assert!(wait_until(|| h.lines("provider").len() == 1));
    let provider = h.lines("provider").concat();
    desk.tap()?;
    assert!(wait_until(|| !running(&provider)), "the run is stopped");
    desk.shows("it stopped", |c| c.activity == ChatActivity::Idle);
    assert!(!desk.chat().unseen, "the user knows of it");
    assert_eq!(h.lines("said"), Vec::<String>::new());
    // With nothing to stop, it helps.
    desk.tap()?;
    let hold = "Keep the keys down while you speak.";
    assert!(wait_until(|| h.lines("said") == [hold]));
    desk.shows("also in the bar", |c| c.caption.as_deref() == Some(hold));
    assert_eq!(h.lines("asked").len(), 1);
    desk.assert_out_of_the_way("after taps");
    h.assert_clean();
    Ok(())
}

#[test]
fn an_approval_waits_to_be_seen_and_clicked() -> TestResult {
    let desk = Desk::quiet("quiet-card", "")?;
    let h = &desk.h;
    desk.say(1, " slow\n")?;
    assert!(wait_until(|| is_question_token(&desk.token())));
    let token = desk.token();
    assert!(wait_until(|| matches!(
        desk.propose_for(&token, COMMAND),
        Ok(Ok(_))
    )));
    desk.shows("it calls", |c| c.needs_you);
    assert!(wait_until(|| h.lines("said") == [APPROVE]));
    desk.assert_out_of_the_way("with a card");
    // No voice and no key approves what nobody has seen.
    desk.say(2, " Yes, run it.\n")?;
    assert!(wait_until(|| h.lines("wavs").len() == 2));
    h.chord(Some(CTRL), ENTER)?;
    thread::sleep(SETTLED);
    assert_eq!(desk.proposals(), [ConfirmEvent::Proposed]);
    assert_eq!(h.lines("asked").len(), 1, "the words are kept");
    assert!(wait_until(|| h.lines("said").contains(&KEPT.to_owned())));

    // The time to read it begins now, however long it has waited.
    h.open()?;
    assert!(wait_until(|| desk.shows_card()));
    let [run, _] = desk.buttons()?;
    h.click(run)?;
    thread::sleep(Duration::from_millis(200));
    assert!(!desk.ran(), "a click from before it was read");
    assert_eq!(desk.proposals(), [ConfirmEvent::Proposed]);
    let clicked = press_until(|| h.click(run), || desk.ran());
    assert!(clicked, "seen and clicked");
    Ok(())
}

#[test]
fn what_needs_a_look_waits_in_the_box() -> TestResult {
    let desk = Desk::quiet("quiet-review", "review = true\n")?;
    let h = &desk.h;
    desk.say(1, " A test.\n")?;
    desk.shows("it waits", |c| c.needs_you && !c.unseen);
    assert!(wait_until(|| h.lines("said") == [KEPT]));
    assert_eq!(h.lines("asked"), Vec::<String>::new());
    h.open()?;
    let sent = press_until(|| h.key(ENTER), || !h.lines("asked").is_empty());
    assert!(sent);
    assert_eq!(h.lines("asked"), [format!("{ASKED}A test.")]);
    Ok(())
}

#[test]
fn what_went_wrong_is_said_and_nothing_is_said_in_silence() -> TestResult {
    for (profile, speaks) in [("quiet", true), ("silent", false)] {
        let more = format!("[ai.workflow]\nprofile = \"{profile}\"\n");
        let desk = Desk::quiet("quiet-errors", &more)?;
        let h = &desk.h;
        let mut said = Vec::new();
        let mut check = |text: &'static str| {
            desk.shows(text, |c| c.caption.as_deref() == Some(text));
            if speaks {
                said.push(text.to_owned());
            }
            assert!(wait_until(|| h.lines("said") == said), "{text}");
        };
        // A muted microphone sends zeros, and silence is not quite that.
        std::fs::write(h.dir.join("sound"), vec![0; 96_000])?;
        h.talk_chord()?;
        let _ = h.recording(1);
        check("The microphone is muted.");
        h.evdev(SPACE, false)?;
        std::fs::write(h.dir.join("sound"), [3, 0].repeat(24_000))?;
        desk.say(2, "")?;
        check("I didn't hear anything.");
        assert_eq!(h.lines("asked"), Vec::<String>::new());
        std::fs::write(h.dir.join("sound"), speech())?;
        desk.say(3, " A test.\n")?;
        desk.shows("the answer is marked", |c| c.unseen);
        let spoken = || h.lines("said").contains(&SPOKEN.to_owned());
        if speaks {
            assert!(wait_until(spoken));
        } else {
            thread::sleep(HOLD);
            assert!(!spoken());
        }
        desk.assert_out_of_the_way(profile);
    }
    Ok(())
}

#[test]
fn a_new_conversation_is_announced_first() -> TestResult {
    let desk = Desk::quiet("quiet-idle", "")?;
    let h = &desk.h;
    h.used("", 31)?;
    desk.say(1, " A test.\n")?;
    assert!(wait_until(|| h.lines("said").len() == 2));
    assert_eq!(h.lines("said"), ["This starts a new conversation.", SPOKEN]);
    let fresh = "ask --events --fresh --origin panel-pasted|A test.";
    assert_eq!(h.lines("asked"), [fresh]);
    Ok(())
}

#[test]
fn the_lock_and_blackout_end_it_and_leave_no_word_in_the_bar() -> TestResult {
    let desk = Desk::quiet("quiet-lock", "")?;
    let h = &desk.h;
    let blackout = || h.press(KeyModifiers::SUPER_SHIFT, KeySymbol::Letter('p'));
    let mut locker = None;
    for n in 1..=2 {
        let _ = std::fs::remove_file(h.dir.join("provider"));
        desk.say(n, " slow\n")?;
        assert!(wait_until(|| h.lines("provider").len() == 1));
        let provider = h.lines("provider").concat();
        desk.shows("the words", |c| c.caption.is_some());
        if n == 1 {
            blackout()?;
        } else {
            locker = Some(lock(h)?);
        }
        assert!(wait_until(|| !running(&provider)), "the run ends: {n}");
        desk.shows("nothing", |c| *c == ChatPresence::default());
        h.talk_chord()?;
        thread::sleep(HOLD);
        h.evdev(SPACE, false)?;
        assert_eq!(h.lines("mic").len(), n, "no recording meanwhile");
        if n == 1 {
            blackout()?;
            desk.stays_wordless();
        }
    }
    h.type_text("a")?;
    h.key(ENTER)?;
    if let Some(locker) = locker {
        locker.join().map_err(|_| "the locker panicked")??;
    }
    desk.stays_wordless();
    assert_eq!(h.lines("said"), Vec::<String>::new());
    h.assert_clean();
    Ok(())
}
