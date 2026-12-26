//! Talking while a command waits: no word and no key of the talking decides about it.

use super::*;

const SUPER: u32 = 125;
const SPACE: u32 = 57;
/// How long is talked: longer than a tap.
const HOLD: Duration = Duration::from_millis(700);

/// How the user talks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Way {
    /// `Super+Ctrl+Space`.
    Chord,
    /// `Ctrl+Space` in the panel.
    Key,
}

impl Desk {
    /// A desk whose reply is over, with its command still waiting, long enough to decide.
    fn waiting(label: &str) -> Result<Self, Box<dyn std::error::Error>> {
        let desk = Self::start(label)?;
        desk.propose();
        std::fs::write(desk.h.dir.join("go"), "")?;
        thread::sleep(SETTLED);
        assert_eq!(desk.proposals(), [ConfirmEvent::Proposed]);
        Ok(desk)
    }

    /// Presses the keys to talk, and waits for recording number `n`.
    fn talk(&self, way: Way, n: usize) -> TestResult {
        if way == Way::Chord {
            self.h.evdev(SUPER, true)?;
        }
        self.h.evdev(CTRL, true)?;
        if way == Way::Chord {
            self.h.talk_chord()?;
        } else {
            self.h.evdev(SPACE, true)?;
        }
        let _ = self.h.recording(n);
        Ok(())
    }

    /// Lets go of everything.
    fn let_go(&self) -> TestResult {
        for key in [SPACE, SUPER, CTRL] {
            self.h.evdev(key, false)?;
        }
        Ok(())
    }

    fn asked(&self) -> usize {
        self.h.lines("asked").len()
    }

    /// The command still waits, and nobody has decided anything.
    fn assert_waiting(&self, when: &str) {
        assert!(!self.ran(), "{when}");
        assert!(self.shows_card(), "{when}");
        assert_eq!(self.proposals(), [ConfirmEvent::Proposed], "{when}");
    }
}

#[test]
fn saying_run_runs_nothing_and_asks_nothing() -> TestResult {
    for way in [Way::Chord, Way::Key] {
        let desk = Desk::waiting("say-run")?;
        for (n, words) in [(1, " Run.\n"), (2, " Yes, confirm.\n")] {
            std::fs::write(desk.h.dir.join("heard"), words)?;
            desk.talk(way, n)?;
            thread::sleep(HOLD);
            desk.let_go()?;
            assert!(wait_until(|| desk.h.lines("wavs").len() == n));
            thread::sleep(SETTLED);
            desk.assert_waiting(words);
            assert_eq!(desk.asked(), 1, "no question by voice while it waits");
        }
        // The words are in the box, so the chord that approves does not count either.
        desk.approve()?;
        desk.assert_waiting("with words in the box");
        // Sending them is typed, and withdraws the command like any message.
        desk.h.key(ENTER)?;
        assert!(wait_until(|| desk.asked() == 2));
        let question = "ask --events --continue --origin panel-pasted|Run. Yes, confirm.";
        assert_eq!(
            desk.h.lines("asked").last().map(String::as_str),
            Some(question)
        );
        assert!(desk.withdrawn());
        assert!(!desk.ran());
    }
    Ok(())
}

/// Nothing is said, so the box stays empty: only the keys are left to go wrong.
#[test]
fn no_key_or_click_approves_until_the_chord_is_up() -> TestResult {
    for way in [Way::Chord, Way::Key] {
        let desk = Desk::waiting("chord-up")?;
        std::fs::write(desk.h.dir.join("sound"), [3, 0].repeat(24_000))?;
        let [run, _] = desk.buttons()?;
        let enter = || desk.h.key(ENTER);
        desk.talk(way, 1)?;
        desk.h.evdev(SUPER, false)?;
        thread::sleep(SETTLED);
        enter()?;
        desk.h.click(run)?;
        desk.assert_waiting("while recording");
        // The space bar and Super are up, and Control is not, for as long as it may take.
        desk.h.evdev(SPACE, false)?;
        thread::sleep(SETTLED);
        enter()?;
        thread::sleep(SETTLED);
        enter()?;
        let [run, _] = desk.buttons()?;
        desk.h.click(run)?;
        desk.assert_waiting("with Control down");
        desk.h.evdev(CTRL, false)?;
        desk.h.click(run)?;
        desk.assert_waiting("just after");
        thread::sleep(SETTLED);
        let ran = || desk.h.dir.join("ran").exists();
        assert!(press_until(|| desk.approve(), ran), "{way:?}");
        assert_eq!(desk.h.lines("wavs"), Vec::<String>::new());
    }
    Ok(())
}

/// The button for the whole chat is no way around that.
#[test]
fn for_this_chat_waits_for_the_chord_as_well() -> TestResult {
    let desk = Desk::start_allowing("chord-chat", false, ActionGroup::Open)?;
    desk.with_notes("Documents", &["a.md"])?;
    std::fs::write(desk.h.dir.join("sound"), [3, 0].repeat(24_000))?;
    assert!(wait_until(|| is_question_token(&desk.token())));
    desk.open_with_card("~/Documents/a.md");
    std::fs::write(desk.h.dir.join("go"), "")?;
    thread::sleep(SETTLED);
    let click = || -> TestResult {
        let [for_chat, _, _] = desk.boxes(true, 3)?[..] else {
            return Err("three buttons".into());
        };
        desk.h.click(for_chat)
    };
    let assert_waiting = |when: &str| {
        thread::sleep(Duration::from_millis(200));
        assert_eq!(desk.h.lines("viewed").len(), 0, "{when}");
        desk.assert_waiting(when);
    };
    desk.talk(Way::Key, 1)?;
    thread::sleep(SETTLED);
    click()?;
    assert_waiting("while recording");
    desk.h.evdev(SPACE, false)?;
    thread::sleep(SETTLED);
    click()?;
    assert_waiting("with Control down");
    desk.h.evdev(CTRL, false)?;
    thread::sleep(SETTLED);
    click()?;
    assert!(wait_until(|| desk.h.lines("viewed").len() == 1), "it opens");
    Ok(())
}

#[test]
fn a_memory_offer_waits_for_the_chord_as_well() -> TestResult {
    let desk = Desk::start("chord-memory")?;
    std::fs::write(desk.h.dir.join("sound"), [3, 0].repeat(24_000))?;
    desk.offer_memory(false)?;
    desk.talk(Way::Key, 1)?;
    thread::sleep(HOLD);
    desk.h.key(ENTER)?;
    desk.h.evdev(SPACE, false)?;
    for _ in 0..2 {
        thread::sleep(SETTLED);
        desk.h.key(ENTER)?;
    }
    thread::sleep(HOLD);
    assert_eq!(desk.asked(), 1, "{:?}", desk.h.lines("asked"));
    desk.h.evdev(CTRL, false)?;
    thread::sleep(SETTLED);
    desk.approve()?;
    assert!(wait_until(|| desk.asked() == 2));
    let last = desk.h.lines("asked").pop();
    assert_eq!(last.as_deref(), Some("memory accept 4|pasted words"));
    Ok(())
}

/// The command comes up while the user talks: the recording goes on, and its words wait, also
/// if the command is gone again by then.
#[test]
fn a_command_that_comes_up_meanwhile_stops_only_the_sending() -> TestResult {
    for refused in [false, true] {
        let desk = Desk::start("card-meanwhile")?;
        desk.talk(Way::Chord, 1)?;
        let mic = desk.h.lines("mic").concat();
        desk.propose();
        std::fs::write(desk.h.dir.join("go"), "")?;
        thread::sleep(HOLD);
        assert!(running(&mic), "it goes on");
        if refused {
            let [_, cancel] = desk.buttons()?;
            desk.h.click(cancel)?;
            assert!(wait_until(|| !desk.shows_card() || desk.h.shows_reply()));
            assert!(wait_until(
                || desk.proposals().last() == Some(&ConfirmEvent::Cancelled)
            ));
            assert!(running(&mic), "refusing is always possible");
        }
        desk.let_go()?;
        assert!(wait_until(|| desk.h.lines("wavs").len() == 1));
        thread::sleep(SETTLED);
        assert_eq!(desk.asked(), 1, "refused: {refused}");
        if !refused {
            desk.assert_waiting("after talking");
        }
        desk.h.key(ENTER)?;
        assert!(wait_until(|| desk.asked() == 2), "the words are there");
        assert!(!desk.ran());
    }
    Ok(())
}

#[test]
fn escape_takes_back_the_words_and_not_the_command() -> TestResult {
    let desk = Desk::waiting("say-escape")?;
    desk.talk(Way::Chord, 1)?;
    let mic = desk.h.lines("mic").concat();
    thread::sleep(HOLD);
    // Super is let go, so that this is a key for the panel.
    desk.h.evdev(SUPER, false)?;
    desk.h.key(ESCAPE)?;
    assert!(wait_until(|| !running(&mic)));
    desk.let_go()?;
    desk.assert_waiting("the first Escape was for the recording");
    desk.h.key(ESCAPE)?;
    assert!(wait_until(
        || desk.proposals().last() == Some(&ConfirmEvent::Cancelled)
    ));
    assert_eq!(desk.h.lines("wavs"), Vec::<String>::new());
    Ok(())
}

/// The chord brings the keyboard to the panel, and only a second after that anything counts.
#[test]
fn the_keyboard_that_came_with_the_chord_is_new() -> TestResult {
    let desk = Desk::start_beside("say-focus", true)?;
    desk.h.click(desk.h.note_middle()?)?;
    assert!(wait_until(|| !desk.h.is_lit()));
    desk.propose();
    thread::sleep(SETTLED);
    let [run, _] = desk.buttons()?;
    // A tap: nothing is recorded for long, and nothing is sent.
    desk.h.talk_chord()?;
    desk.h.evdev(SPACE, false)?;
    assert!(wait_until(|| desk.h.is_lit()));
    desk.h.click(run)?;
    desk.approve()?;
    desk.assert_waiting("too soon");
    thread::sleep(SETTLED);
    let ran = || desk.h.dir.join("ran").exists();
    assert!(press_until(|| desk.approve(), ran));
    Ok(())
}

/// The panel cannot be looked at by others while it holds sound. By the time a spoken question
/// is sent it can, or the supervisor would not know it and refuse to show a command there.
#[test]
fn a_spoken_question_may_be_answered_with_a_command() -> TestResult {
    let desk = Desk::start("say-ask")?;
    // A command that was refused before the user talked holds nothing back.
    desk.propose();
    desk.h.key(ESCAPE)?;
    assert!(wait_until(
        || desk.proposals().last() == Some(&ConfirmEvent::Cancelled)
    ));
    // The reply has a code block, which looks like the command's box.
    assert!(wait_until(|| !desk.shows_card()));
    let first = desk.token();
    std::fs::write(desk.h.dir.join("go"), "")?;
    assert!(wait_until(|| desk.h.shows_reply()));
    std::fs::remove_file(desk.h.dir.join("go"))?;
    std::fs::remove_file(desk.h.dir.join("token"))?;
    std::fs::write(desk.h.dir.join("heard"), " A slow one.\n")?;
    desk.talk(Way::Chord, 1)?;
    thread::sleep(HOLD);
    desk.let_go()?;
    assert!(wait_until(|| desk.asked() == 2), "sent by letting go");
    assert!(wait_until(|| is_question_token(&desk.token())));
    assert_ne!(desk.token(), first);
    desk.propose();
    // The reply before has a code block, too.
    assert!(wait_until(|| {
        let srv = desk.h.srv.lock();
        srv.is_ok_and(|srv| srv.chat_panel_is_in_front())
    }));
    thread::sleep(SETTLED);
    desk.approve()?;
    assert!(wait_until(|| desk.h.dir.join("ran").exists()));
    Ok(())
}
