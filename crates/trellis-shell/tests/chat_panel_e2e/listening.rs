//! Push to talk, end to end: the real chord and keys through the compositor, a fake microphone
//! and a fake recogniser.

use std::fmt::Write as _;
use std::io::{BufRead as _, BufReader, Write as _};
use std::os::unix::fs::PermissionsExt as _;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;

use trellis_proto::ipc::{decode_frame, encode_frame};
use trellis_proto::{IpcRequest, IpcResponse, SupervisorEvent, VoiceState};

use super::*;
use trellis_comp::PointerLoss;

/// How long the chord or key is held in these tests: longer than a tap.
const HOLD: Duration = Duration::from_millis(700);

/// How long something slow takes: longer than [`HOLD`].
const SLOW: Duration = Duration::from_secs(1);

/// Pixels of the accent colour that the offer to unmute has and the text cursor has not.
const OFFER: usize = 100;

fn theme_background() -> [u8; 3] {
    rgb(theme().background)
}

/// Starts a compositor, and a supervisor that agrees to everything.
fn start(label: &str, config: &str) -> Result<Harness, Box<dyn std::error::Error>> {
    let h = Harness::start(label, config, REPLY)?;
    supervise(&h)?;
    Ok(h)
}

/// A stand-in for the supervisor: notes in `told` what it is asked and when a connection ends,
/// each line behind the number of its connection, and refuses to publish while the file `refuse`
/// exists. With the file `slow-tell` it takes a second to answer. Its threads end with the test.
fn supervise(h: &Harness) -> TestResult {
    let private = || std::fs::Permissions::from_mode(0o700);
    std::fs::set_permissions(&h.dir, private())?;
    let folder = h.dir.join("trellis");
    std::fs::create_dir(&folder)?;
    std::fs::set_permissions(&folder, private())?;
    let listener = UnixListener::bind(folder.join("supervisor.sock"))?;
    let dir = h.dir.clone();
    thread::spawn(move || {
        for (number, peer) in (1..).zip(listener.incoming().flatten()) {
            let dir = dir.clone();
            thread::spawn(move || answer(&peer, number, &dir));
        }
    });
    Ok(())
}

fn answer(mut peer: &UnixStream, number: usize, dir: &Path) -> std::io::Result<()> {
    let note = |line: &str| {
        let mut told = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(dir.join("told"))?;
        // In one piece: other connections write there, too.
        told.write_all(format!("{number} {line}\n").as_bytes())
    };
    for line in BufReader::new(peer).lines() {
        let line = match line {
            Ok(line) => line,
            // Also an end, and one that a test must not wait for in vain.
            Err(e) => return note(&format!("closed: {e}")),
        };
        let publish = line.contains("publish_voice_state");
        note(line.trim())?;
        if publish && dir.join("slow-tell").exists() {
            thread::sleep(SLOW);
        }
        let response = if publish && dir.join("refuse").exists() {
            IpcResponse::Error {
                code: "session_locked".to_owned(),
                message: String::new(),
            }
        } else {
            IpcResponse::Ok
        };
        let frame =
            encode_frame(&SupervisorEvent::Response(response)).map_err(std::io::Error::other)?;
        if let Err(e) = peer.write_all(frame.as_bytes()) {
            return note(&format!("closed: {e}"));
        }
    }
    note("closed")
}

impl Harness {
    pub(super) fn evdev(&self, code: u32, down: bool) -> TestResult {
        self.srv
            .lock()
            .map_err(|_| "compositor mutex poisoned")?
            .inject_evdev_key(code, down)?;
        Ok(())
    }

    /// `Super+Ctrl+Space` goes down.
    pub(super) fn talk_chord(&self) -> TestResult {
        self.press(KeyModifiers::SUPER_CTRL, KeySymbol::Space)?;
        Ok(())
    }

    /// What the supervisor was told on each connection about the microphone. A question the AI
    /// is asked has a connection of its own, for what it may propose.
    fn voice(&self) -> Vec<Vec<String>> {
        let told = self.lines("told");
        let lines: Vec<_> = told.iter().filter_map(|l| l.split_once(' ')).collect();
        lines
            .iter()
            .filter(|(_, line)| line.contains("publish_voice_state"))
            .map(|(number, _)| {
                let same = lines.iter().filter(|(n, _)| n == number);
                same.map(|(_, line)| (*line).to_owned()).collect()
            })
            .collect()
    }

    /// Whether the desktop was told that every recording is over.
    fn told_it_is_over(&self) -> bool {
        self.voice()
            .iter()
            .all(|told| told.last().is_some_and(|last| last.starts_with("closed")))
    }

    /// What there is to know when the end of a recording is missed.
    fn listening_now(&self) -> String {
        let mics = self.lines("mic");
        let mics: Vec<_> = mics.iter().map(|pid| (pid, running(pid))).collect();
        format!("recorders {mics:?}, told {:#?}", self.lines("told"))
    }

    /// Waits for recording number `n` and returns the "microphone"'s pid.
    pub(super) fn recording(&self, n: usize) -> String {
        assert!(wait_until(|| self.lines("mic").len() == n), "recording {n}");
        self.lines("mic").last().cloned().unwrap_or_default()
    }

    /// Where the topmost pixel of `color` in the panel is on the screen, once there are more
    /// than `least`.
    fn find(&self, color: [u8; 3], least: usize) -> Result<(f64, f64), Box<dyn std::error::Error>> {
        let guard = self.srv.lock().map_err(|_| "compositor mutex poisoned")?;
        let panel = guard.chat_panel_buffer().ok_or("the panel is closed")?;
        let (pixels, _) = panel.rgba.as_chunks::<4>();
        // The edge at the left is lit in the accent colour.
        let inside = |at: usize| u32::try_from(at).is_ok_and(|at| at % panel.width > 8);
        let mut found = (0_usize..)
            .zip(pixels)
            .filter(|(at, p)| inside(*at) && p.starts_with(&color))
            .map(|(at, _)| at);
        let first = found.next().ok_or("no such colour")?;
        if found.count() < least {
            return Err("too little of that colour".into());
        }
        let at = u32::try_from(first)?;
        let (x, y) = (at % panel.width, at / panel.width);
        let left = 1280 - panel.width;
        drop(guard);
        Ok((f64::from(left + x), f64::from(y)))
    }

    fn lose_pointer(&self, how: PointerLoss) -> TestResult {
        self.srv
            .lock()
            .map_err(|_| "compositor mutex poisoned")?
            .lose_pointer(how);
        Ok(())
    }

    /// Moves the pointer and presses or releases its left button.
    fn button(&self, (x, y): (f64, f64), state: ButtonState) -> TestResult {
        let mut guard = self.srv.lock().map_err(|_| "compositor mutex poisoned")?;
        guard.handle_pointer_absolute(x, y)?;
        guard.handle_pointer_button(0x110, state)?;
        drop(guard);
        Ok(())
    }

    /// Holds `Ctrl+Space` for recording number `n`, long enough to say something.
    fn hold_ctrl_space(&self, n: usize) -> TestResult {
        self.evdev(CTRL, true)?;
        self.evdev(SPACE, true)?;
        let _ = self.recording(n);
        thread::sleep(HOLD);
        self.evdev(SPACE, false)?;
        self.evdev(CTRL, false)
    }

    /// Waits until the engine is done with recording number `n`. Before that the panel ignores
    /// Enter and does not record again.
    fn heard(&self, n: usize) {
        assert!(wait_until(|| self.lines("wavs").len() == n), "message {n}");
        let working = || self.lines("engines").iter().any(|pid| running(pid));
        assert!(wait_until(|| !working()), "the engine ends");
    }

    /// Waits for the engine to have heard recording number `n`; nothing may be sent then.
    fn added_but_not_sent(&self, n: usize) {
        self.heard(n);
        // For the panel to take the text; also long enough to see that it does not send it.
        thread::sleep(Duration::from_secs(1));
        assert_eq!(self.lines("asked"), Vec::<String>::new());
    }

    /// Enter sends what is in the message box, as `question`.
    fn enter_sends(&self, question: &str) {
        let sent = press_until(|| self.key(ENTER), || !self.lines("asked").is_empty());
        assert!(sent, "nothing was sent");
        assert_eq!(self.lines("asked"), [question]);
    }

    /// Holds `Ctrl+Space` where no recording may begin.
    fn hold_ctrl_space_in_vain(&self) -> TestResult {
        self.evdev(CTRL, true)?;
        self.evdev(SPACE, true)?;
        thread::sleep(HOLD);
        self.evdev(SPACE, false)?;
        self.evdev(CTRL, false)
    }

    /// The panel must have nothing left over from listening: no process, no file with sound.
    pub(super) fn assert_clean(&self) {
        for pid in self.lines("mic").iter().chain(&self.lines("engine-pid")) {
            assert!(wait_until(|| !running(pid)), "{pid} still runs");
        }
        let mut names: Vec<String> = std::fs::read_dir(&self.dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        names.retain(|n| n.contains("wav") && n != "wavs");
        assert_eq!(names, Vec::<String>::new());
    }
}

/// Whether the microphone `pid` closes soon: before a recording that nobody watches would end by
/// itself (3 s), which must not pass for what the test is about.
fn ends_soon(pid: &str) -> bool {
    let deadline = Instant::now() + Duration::from_millis(1_500);
    while running(pid) {
        if Instant::now() > deadline {
            return false;
        }
        thread::sleep(Duration::from_millis(5));
    }
    true
}

const SPACE: u32 = 57;

/// "Hold to talk": in an empty conversation the only button, at the right end of the header.
const TALK_BUTTON: (f64, f64) = (1_240.0, 18.0);

#[test]
fn the_chord_opens_the_panel_listening_and_letting_go_sends() -> TestResult {
    let h = start("talk", LISTEN)?;
    // The first press starts the panel's process, too.
    h.talk_chord()?;
    let mic = h.recording(1);
    assert!(wait_until(|| h.is_open()));
    let red = || h.count(rgb(theme().urgent));
    assert!(wait_until(|| red() > 200), "the meter shows: {}", red());
    thread::sleep(HOLD);
    assert!(running(&mic) && h.lines("asked").is_empty(), "still held");
    h.evdev(SPACE, false)?;
    assert!(wait_until(
        || h.lines("asked") == ["ask --events --continue --origin panel-pasted|A test."]
    ));
    assert!(!running(&mic), "the microphone is closed");
    assert!(wait_until(|| h.shows_reply()));

    // Again with the panel open; a key repeat of the chord changes nothing.
    h.talk_chord()?;
    let _ = h.recording(2);
    h.talk_chord()?;
    thread::sleep(HOLD);
    h.talk_chord()?;
    h.evdev(SPACE, false)?;
    assert!(wait_until(|| h.lines("asked").len() == 2));
    assert_eq!(h.lines("mic").len(), 2);
    assert!(
        h.lines("wavs")
            .iter()
            .all(|n| n.trim().parse::<usize>().is_ok_and(|n| n > 40_000)),
        "the engine got the sound: {:?}",
        h.lines("wavs")
    );
    h.assert_clean();
    Ok(())
}

/// The bar shows what the supervisor is told, so it must hear of it for exactly as long.
#[test]
fn the_desktop_is_told_while_the_microphone_is_open() -> TestResult {
    let h = start("told", LISTEN)?;
    h.talk_chord()?;
    let mic = h.recording(1);
    let told = h.voice().concat();
    let [hello, publish] = told.as_slice() else {
        return Err(h.listening_now().into());
    };
    assert!(hello.contains("\"shell\""), "{hello}");
    assert_eq!(
        decode_frame::<IpcRequest>(publish)?,
        IpcRequest::PublishVoiceState(VoiceState::Listening)
    );
    // It holds the user's voice: no core dump, and no reading of its memory.
    let panel = h.lines("panel.pid").concat();
    let exe = || std::fs::read_link(format!("/proc/{panel}/exe"));
    assert!(exe().is_err(), "not while it records");
    thread::sleep(HOLD);
    assert!(running(&mic));
    h.evdev(SPACE, false)?;
    let over = wait_until(|| h.told_it_is_over());
    let recording = running(&mic);
    assert!(over, "it is over: {}", h.listening_now());
    assert!(!recording, "and was not before the microphone closed");
    assert_eq!(h.voice().concat().len(), 3, "{}", h.listening_now());
    assert!(wait_until(|| h.lines("asked").len() == 1));
    assert!(
        wait_until(|| exe().is_ok()),
        "the supervisor can check it again"
    );
    // Also after one that came to nothing.
    h.talk_chord()?;
    let _ = h.recording(2);
    assert!(exe().is_err());
    h.key(ESCAPE)?;
    assert!(wait_until(|| exe().is_ok()), "after Escape");
    h.evdev(SPACE, false)?;
    Ok(())
}

#[test]
fn a_microphone_nobody_could_see_stays_closed() -> TestResult {
    let h = start("unseen", LISTEN)?;
    let trouble = |h: &Harness| h.count(rgb(theme().panel_surface()));
    h.open()?;
    let before = trouble(&h);
    // Refused.
    std::fs::write(h.dir.join("refuse"), "")?;
    h.talk_chord()?;
    assert!(wait_until(|| trouble(&h) > before + 1_000), "it says why");
    h.evdev(SPACE, false)?;
    std::fs::remove_file(h.dir.join("refuse"))?;
    // Nobody there at all.
    std::fs::remove_file(h.dir.join("trellis/supervisor.sock"))?;
    h.talk_chord()?;
    thread::sleep(HOLD);
    assert!(wait_until(|| trouble(&h) > before + 1_000));
    h.evdev(SPACE, false)?;
    h.hold_ctrl_space_in_vain()?;
    assert_eq!(h.lines("mic"), Vec::<String>::new());
    Ok(())
}

/// Switching to another terminal, with the chord, the panel's key and its button held.
#[test]
fn what_another_terminal_cuts_off_is_forgotten() -> TestResult {
    let h = start("vt", LISTEN)?;
    h.open()?;
    for n in 1..=3 {
        match n {
            1 => h.talk_chord()?,
            2 => {
                h.evdev(CTRL, true)?;
                h.evdev(SPACE, true)?;
            }
            _ => h.button(TALK_BUTTON, ButtonState::Pressed)?,
        }
        let mic = h.recording(n);
        thread::sleep(HOLD);
        assert!(running(&mic));
        {
            // As the session's pause does it; the releases must not look like the user's.
            let mut srv = h.srv.lock().map_err(|_| "compositor mutex poisoned")?;
            srv.talk_loses_input();
            srv.state_mut().release_all_pressed_keys();
        }
        assert!(ends_soon(&mic), "way {n}");
        thread::sleep(Duration::from_millis(500));
        h.evdev(SPACE, false)?;
        h.evdev(CTRL, false)?;
        h.button(TALK_BUTTON, ButtonState::Released)?;
        assert_eq!(h.lines("wavs"), Vec::<String>::new(), "way {n}");
    }
    h.key(ENTER)?;
    thread::sleep(Duration::from_millis(300));
    assert_eq!(h.lines("asked"), Vec::<String>::new(), "nothing is left");
    h.assert_clean();
    Ok(())
}

#[test]
fn ctrl_space_talks_after_a_draft_and_escape_takes_it_back() -> TestResult {
    let h = start("held", LISTEN)?;
    h.open()?;
    h.type_text("so ")?;
    h.evdev(CTRL, true)?;
    h.evdev(SPACE, true)?;
    let mic = h.recording(1);
    thread::sleep(HOLD);
    h.key(ESCAPE)?;
    assert!(ends_soon(&mic));
    h.evdev(SPACE, false)?;
    h.evdev(CTRL, false)?;
    thread::sleep(Duration::from_millis(300));
    assert!(h.is_open(), "Escape only took back the recording");
    assert!(h.lines("asked").is_empty() && h.lines("wavs").is_empty());

    // While the engine works, Escape stops that, too.
    std::fs::write(h.dir.join("busy"), "")?;
    h.hold_ctrl_space(2)?;
    assert!(wait_until(|| h.lines("engine-pid").len() == 1));
    // Enter does not send the draft without the words that are still to come.
    h.key(ENTER)?;
    thread::sleep(Duration::from_millis(200));
    assert_eq!(h.lines("asked"), Vec::<String>::new());
    h.key(ESCAPE)?;
    h.assert_clean();
    std::fs::remove_file(h.dir.join("busy"))?;
    assert!(h.is_open() && h.lines("asked").is_empty());

    // What was typed is not sent by talking: the words are added, and Enter sends it all.
    h.hold_ctrl_space(3)?;
    h.added_but_not_sent(1);
    h.enter_sends("ask --events --continue --origin panel-pasted|so A test.");
    h.close()?;
    h.assert_clean();
    Ok(())
}

#[test]
fn a_tap_never_leaves_the_microphone_open() -> TestResult {
    let h = start("tapped", LISTEN)?;
    // The panel's process is only starting when the chord is let go again.
    h.talk_chord()?;
    h.evdev(SPACE, false)?;
    assert!(wait_until(|| h.is_open()));
    thread::sleep(HOLD);
    assert_eq!(h.lines("mic").len(), 0, "it was over before it began");

    let pressed = Instant::now();
    h.talk_chord()?;
    let mic = h.recording(1);
    h.evdev(SPACE, false)?;
    // On a busy machine the recorder starts so late that this was no tap (300 ms) any more.
    let tapped = pressed.elapsed() < Duration::from_millis(150);
    assert!(ends_soon(&mic));
    h.chord(Some(CTRL), SPACE)?;
    thread::sleep(HOLD);
    assert!(wait_until(|| h.lines("mic").iter().all(|m| !running(m))));
    if tapped {
        assert!(h.lines("wavs").is_empty() && h.lines("asked").is_empty());
    }

    h.assert_clean();
    Ok(())
}

/// The panel hangs from before the release until long after it. How long the key was down is told
/// by the events, so a tap is not sent. By the chord, the panel's key and its button.
#[test]
fn a_tap_is_a_tap_for_a_panel_that_hears_of_it_late() -> TestResult {
    for way in 0..3 {
        // A busy machine may take longer than a tap to open the microphone.
        let mut tries = 0;
        while !late_tap(way)? {
            tries += 1;
            assert!(tries < 20, "way {way}: never quick enough");
        }
    }
    Ok(())
}

/// Taps while the panel hangs, and checks that nothing comes of it. `false` if it took too long
/// for a tap, so that nothing was checked.
fn late_tap(way: usize) -> Result<bool, Box<dyn std::error::Error>> {
    let h = start("latetap", LISTEN)?;
    h.open()?;
    thread::sleep(HOLD);
    let hang = Hang(h.lines("panel.pid").concat());
    let pressed = Instant::now();
    match way {
        0 => h.talk_chord()?,
        1 => {
            h.evdev(CTRL, true)?;
            h.evdev(SPACE, true)?;
        }
        _ => h.button(TALK_BUTTON, ButtonState::Pressed)?,
    }
    let _ = h.recording(1);
    assert!(hang.signal("-STOP"));
    if way == 2 {
        h.button(TALK_BUTTON, ButtonState::Released)?;
    } else {
        h.evdev(SPACE, false)?;
        h.evdev(CTRL, false)?;
    }
    let tapped = pressed.elapsed() < Duration::from_millis(280);
    thread::sleep(HOLD);
    drop(hang);
    thread::sleep(Duration::from_secs(1));
    h.assert_clean();
    let nothing = h.lines("wavs").is_empty() && h.lines("asked").is_empty();
    assert!(nothing || !tapped, "way {way}");
    Ok(tapped)
}

/// However slow the start is, letting go ends it: before the panel runs, while the desktop is
/// being told, and before the recorder has sent anything. Whether the panel has the keyboard
/// does not matter; the compositor watches the key.
#[test]
fn letting_go_during_a_slow_start_is_never_lost() -> TestResult {
    for slow in ["slow-start", "slow-tell", "slow-mic"] {
        for held in [Duration::from_millis(100), HOLD, SLOW + HOLD] {
            let h = start("slow", LISTEN)?;
            std::fs::write(h.dir.join(slow), "")?;
            h.talk_chord()?;
            if held > HOLD {
                // Let go while it records, however long the start took.
                let _ = h.recording(1);
            }
            thread::sleep(held);
            h.evdev(SPACE, false)?;
            // Less than what would end a recording that nobody watches (3 s).
            thread::sleep(SLOW + HOLD);
            let mics = h.lines("mic");
            let now = h.listening_now();
            assert!(
                !mics.iter().any(|mic| running(mic)),
                "{slow} {held:?}: {now}"
            );
            assert!(
                wait_until(|| h.told_it_is_over()),
                "{slow} {held:?}: {}",
                h.listening_now()
            );
            assert!(
                held > HOLD || slow == "slow-mic" || mics.is_empty(),
                "{slow}: {now}"
            );
        }
    }
    Ok(())
}

#[test]
fn the_chord_outlives_the_focus_and_a_held_key_does_not() -> TestResult {
    let h = start("focus", LISTEN)?;
    h.press(KeyModifiers::SUPER, KeySymbol::Letter('n'))?;
    assert!(wait_until(|| h.note_focused()));
    thread::sleep(Duration::from_millis(250));
    h.open()?;
    assert!(wait_until(|| h.is_lit()));
    let note = h.note_middle()?;

    // The key's release would go to the window, so the recording ends with the focus. What was
    // said waits for the user.
    h.evdev(CTRL, true)?;
    h.evdev(SPACE, true)?;
    let mic = h.recording(1);
    thread::sleep(HOLD);
    h.click(note)?;
    assert!(ends_soon(&mic));
    h.evdev(SPACE, false)?;
    h.evdev(CTRL, false)?;
    assert!(wait_until(|| !h.is_lit()));
    h.added_but_not_sent(1);

    // The chord brings the keyboard back, and is heard to its end without it.
    h.talk_chord()?;
    let mic = h.recording(2);
    assert!(wait_until(|| h.is_lit()));
    h.click(note)?;
    thread::sleep(HOLD);
    assert!(running(&mic));
    h.evdev(SPACE, false)?;
    // What was cut off before is still in the box, so this is not sent either.
    h.added_but_not_sent(2);
    h.toggle()?;
    assert!(wait_until(|| h.is_lit()));
    h.enter_sends("ask --events --continue --origin panel-pasted|A test. A test.");
    h.assert_clean();
    Ok(())
}

/// The button is still down when a window takes the keyboard, and later when the panel closes.
#[test]
fn a_held_button_ends_with_the_focus_and_with_the_panel() -> TestResult {
    let h = start("buttonfocus", LISTEN)?;
    h.press(KeyModifiers::SUPER, KeySymbol::Letter('n'))?;
    assert!(wait_until(|| h.note_focused()));
    thread::sleep(Duration::from_millis(250));
    h.open()?;
    assert!(wait_until(|| h.is_lit()));
    h.button(TALK_BUTTON, ButtonState::Pressed)?;
    let mic = h.recording(1);
    thread::sleep(HOLD);
    h.press(KeyModifiers::SUPER, KeySymbol::Letter('j'))?;
    assert!(ends_soon(&mic), "the window has the keyboard");
    h.button(TALK_BUTTON, ButtonState::Released)?;
    // Nothing new is recorded until the text of this one has arrived.
    h.added_but_not_sent(1);

    h.button(TALK_BUTTON, ButtonState::Pressed)?;
    let mic = h.recording(2);
    assert!(wait_until(|| h.is_lit()));
    thread::sleep(HOLD);
    h.toggle()?;
    assert!(ends_soon(&mic), "the panel closed");
    h.button(TALK_BUTTON, ButtonState::Released)?;
    thread::sleep(Duration::from_millis(400));
    assert_eq!(h.lines("wavs").len(), 1, "what was said is forgotten");
    assert_eq!(h.lines("asked"), Vec::<String>::new());
    h.assert_clean();
    Ok(())
}

/// The pointer is gone while the button is down, in each way it can go: what was said stays.
#[test]
fn a_held_button_ends_with_the_pointer_and_the_seat() -> TestResult {
    let h = start("pointerloss", LISTEN)?;
    h.open()?;
    for (n, how) in [(1, PointerLoss::Leave), (2, PointerLoss::Unplugged)] {
        h.button(TALK_BUTTON, ButtonState::Pressed)?;
        let mic = h.recording(n);
        thread::sleep(HOLD);
        assert!(running(&mic));
        h.lose_pointer(how)?;
        assert!(ends_soon(&mic), "{how:?}");
        if how == PointerLoss::Leave {
            h.button(TALK_BUTTON, ButtonState::Released)?;
        }
        h.added_but_not_sent(n);
    }
    h.assert_clean();
    drop(h);

    // The whole seat, with the button and then with the panel's key.
    for key in [false, true] {
        let h = start("seatloss", LISTEN)?;
        h.open()?;
        if key {
            h.evdev(CTRL, true)?;
            h.evdev(SPACE, true)?;
        } else {
            h.button(TALK_BUTTON, ButtonState::Pressed)?;
        }
        let mic = h.recording(1);
        thread::sleep(HOLD);
        assert!(running(&mic));
        h.lose_pointer(PointerLoss::Seat)?;
        assert!(ends_soon(&mic), "key {key}");
        h.added_but_not_sent(1);
        h.assert_clean();
    }
    Ok(())
}

/// The compositor did not start this panel, so it is not believed when it says that the lock or
/// Privacy Blackout is over; but it must be when they begin.
#[test]
fn a_panel_started_by_hand_obeys_blackout_and_lock() -> TestResult {
    let h = start("byhand", LISTEN)?;
    // A shell in between: the compositor is this very process.
    let mut shell = std::process::Command::new("/bin/sh")
        .args(["-c", "\"$0\" --chat; exit 0"])
        .arg(h.dir.join("panel"))
        .env("XDG_RUNTIME_DIR", &h.dir)
        .env("WAYLAND_DISPLAY", "wayland-trellis-chat-0")
        .spawn()?;
    assert!(wait_until(|| h.is_open()));
    let hold = |n| -> Result<String, Box<dyn std::error::Error>> {
        h.evdev(CTRL, true)?;
        h.evdev(SPACE, true)?;
        let mic = h.recording(n);
        thread::sleep(HOLD);
        assert!(running(&mic));
        Ok(mic)
    };
    let let_go = || h.evdev(SPACE, false).and_then(|()| h.evdev(CTRL, false));

    let mic = hold(1)?;
    h.press(KeyModifiers::SUPER_SHIFT, KeySymbol::Letter('p'))?;
    assert!(ends_soon(&mic), "blackout closes the microphone");
    let_go()?;
    assert!(wait_until(|| h.count(blackout_stripe()) > 0));
    h.press(KeyModifiers::SUPER_SHIFT, KeySymbol::Letter('p'))?;
    thread::sleep(Duration::from_millis(300));
    assert!(h.count(blackout_stripe()) > 0, "anybody could say so");
    h.close()?;
    h.open()?;
    assert!(wait_until(|| h.count(theme_background()) > 1_000));
    assert_eq!(h.count(blackout_stripe()), 0, "the user knows better");

    let mic = hold(2)?;
    let locker = lock(&h)?;
    assert!(ends_soon(&mic), "the lock closes the microphone");
    assert!(wait_until(|| !h.is_open()), "and the panel");
    let_go()?;
    h.type_text("a")?;
    h.key(ENTER)?;
    locker.join().map_err(|_| "the locker panicked")??;
    h.open()?;
    h.hold_ctrl_space_in_vain()?;
    assert_eq!(h.lines("mic").len(), 2, "it still counts as locked");
    h.close()?;
    h.open()?;
    h.hold_ctrl_space(3)?;
    let question = "ask --events --continue --origin panel-pasted|A test.";
    assert!(wait_until(|| h.lines("asked") == [question]));
    h.assert_clean();
    drop(h);
    shell.wait()?;
    Ok(())
}

/// Another program can say that Privacy Blackout is on; the compositor's next word ends it.
#[test]
fn a_false_blackout_lasts_until_the_compositor_speaks() -> TestResult {
    let h = start("falseblackout", LISTEN)?;
    h.open()?;
    let false_alarm = || -> TestResult {
        // Hands "toggle, and it is blackout" to the panel that runs, and ends.
        let status = std::process::Command::new(env!("CARGO_BIN_EXE_trellis-shell"))
            .args(["--chat", "--blackout"])
            .env_clear()
            .env("XDG_RUNTIME_DIR", &h.dir)
            .env("WAYLAND_DISPLAY", "wayland-trellis-chat-0")
            .status()?;
        assert!(status.success());
        Ok(())
    };
    false_alarm()?;
    assert!(wait_until(|| !h.is_open()));
    false_alarm()?;
    assert!(wait_until(|| h.count(blackout_stripe()) > 0));
    h.talk_chord()?;
    let _ = h.recording(1);
    assert!(wait_until(|| h.count(blackout_stripe()) == 0));
    h.evdev(SPACE, false)?;
    Ok(())
}

#[test]
fn the_button_listens_while_it_is_pressed() -> TestResult {
    let h = start("button", LISTEN)?;
    h.open()?;
    h.button(TALK_BUTTON, ButtonState::Pressed)?;
    let mic = h.recording(1);
    // Longer than a recording lasts that nobody watches (`Limits::unattended`).
    thread::sleep(Duration::from_millis(3_600));
    assert!(running(&mic));
    h.button((600.0, 500.0), ButtonState::Released)?;
    assert!(wait_until(
        || h.lines("asked") == ["ask --events --continue --origin panel-pasted|A test."]
    ));
    h.assert_clean();
    Ok(())
}

/// Lets `Super+Escape` start the power menu under test: the panel's program and environment,
/// but it must not pass for the panel.
fn use_real_menu(h: &Harness) -> TestResult {
    let menu = h.dir.join("menu");
    let script = std::fs::read_to_string(h.dir.join("panel"))?.replace("panel.pid", "menu.pid");
    install_executable(&menu, script.as_bytes())?;
    h.srv
        .lock()
        .map_err(|_| "compositor mutex poisoned")?
        .set_power_menu_program(menu);
    Ok(())
}

/// Whether the power menu is on the screen.
fn menu_shows(h: &Harness) -> bool {
    h.srv
        .lock()
        .is_ok_and(|srv| srv.power_menu_buffer().is_some())
}

/// The power menu, with the chord, the panel's key and its button held: the microphone closes,
/// and what was said until then waits for Enter.
#[test]
fn the_power_menu_ends_every_recording_and_sends_none() -> TestResult {
    let h = start("menu", LISTEN)?;
    use_real_menu(&h)?;
    h.open()?;
    // The button first: it is only there, in this place, while nothing was asked yet.
    for n in 1..=3 {
        match n {
            1 => h.button(TALK_BUTTON, ButtonState::Pressed)?,
            2 => {
                h.evdev(CTRL, true)?;
                h.evdev(SPACE, true)?;
            }
            _ => h.talk_chord()?,
        }
        let mic = h.recording(n);
        thread::sleep(HOLD);
        assert!(running(&mic));
        h.press(KeyModifiers::SUPER, KeySymbol::Escape)?;
        assert!(ends_soon(&mic), "way {n}");
        assert!(wait_until(|| menu_shows(&h)));
        h.talk_chord()?;
        thread::sleep(Duration::from_millis(300));
        assert_eq!(h.lines("mic").len(), n, "not while the menu is open");
        h.button(TALK_BUTTON, ButtonState::Released)?;
        h.evdev(SPACE, false)?;
        h.evdev(CTRL, false)?;
        assert!(wait_until(|| h.lines("wavs").len() == n));
        h.key(ESCAPE)?;
        assert!(wait_until(|| !menu_shows(&h) && h.is_lit()), "way {n}");
        thread::sleep(Duration::from_millis(400));
        assert_eq!(h.lines("asked").len(), n - 1, "way {n} does not send");
        h.key(ENTER)?;
        assert!(wait_until(|| h.lines("asked").len() == n), "Enter does");
        let question = "ask --events --continue --origin panel-pasted|A test.";
        assert_eq!(h.lines("asked").last().map(String::as_str), Some(question));
        assert!(wait_until(|| h.shows_reply()));
    }
    h.assert_clean();
    Ok(())
}

#[test]
fn review_shows_the_text_and_enter_sends_it() -> TestResult {
    let h = start("review", &format!("{LISTEN}review = true\n"))?;
    h.talk_chord()?;
    let _ = h.recording(1);
    thread::sleep(HOLD);
    h.evdev(SPACE, false)?;
    h.added_but_not_sent(1);
    h.type_text(" ")?;
    h.type_text("no")?;
    h.enter_sends("ask --events --continue --origin panel-pasted|A test. no");
    Ok(())
}

/// Sharing a remembered entry takes two presses of Ctrl+Enter and an empty message box.
/// Talking in between calls it off, and words that are said or on their way are a draft.
#[test]
fn talking_calls_off_a_share_and_spoken_words_are_a_draft() -> TestResult {
    let h = start("spokendraft", &format!("{LISTEN}review = true\n"))?;
    let event = AiEvent::Memory {
        op: MemoryOp::Saved,
        id: Some(5),
        text: "tea".into(),
        local_only: true,
        undo: false,
    };
    std::fs::write(h.dir.join("memory-events"), encode_line(&event))?;
    // Long enough for a note that was just painted to count as read, and for the end of talking.
    let read = || thread::sleep(Duration::from_millis(1_150));
    let ctrl_enter = || h.chord(Some(CTRL), ENTER);
    h.open()?;
    h.type_text("tea")?;
    h.key(ENTER)?;
    assert!(wait_until(|| h.shows_reply()));
    read();
    ctrl_enter()?;
    read();
    // Armed. The chord is no key of the panel, and still calls it off.
    h.talk_chord()?;
    let mic = h.recording(1);
    // Ended so that no words come of it.
    h.srv
        .lock()
        .map_err(|_| "compositor mutex poisoned")?
        .talk_loses_input();
    assert!(ends_soon(&mic));
    h.evdev(SPACE, false)?;
    read();
    ctrl_enter()?;
    read();
    assert_eq!(h.lines("asked").len(), 1, "that was a first press again");

    // The box is empty while the words are on their way.
    h.talk_chord()?;
    let _ = h.recording(2);
    for _ in 0..2 {
        read();
        ctrl_enter()?;
    }
    h.evdev(SPACE, false)?;
    assert!(wait_until(|| h.lines("wavs").len() == 1));
    // And then it is not.
    for _ in 0..2 {
        read();
        ctrl_enter()?;
    }
    read();
    assert_eq!(h.lines("asked").len(), 1, "{:?}", h.lines("asked"));
    h.key(ENTER)?;
    assert!(wait_until(|| h.lines("asked").len() == 2));
    let question = "ask --events --continue --origin panel-pasted|A test.";
    assert_eq!(h.lines("asked").last().map(String::as_str), Some(question));
    Ok(())
}

#[test]
fn silence_and_what_whisper_makes_of_it_are_not_sent() -> TestResult {
    let h = start("silence", LISTEN)?;
    std::fs::write(h.dir.join("heard"), " Thank you.\n")?;
    h.talk_chord()?;
    let _ = h.recording(1);
    thread::sleep(HOLD);
    h.evdev(SPACE, false)?;
    assert!(wait_until(|| h.lines("wavs").len() == 1));
    // Faint noise is not even given to the engine.
    std::fs::write(h.dir.join("sound"), [3, 0].repeat(24_000))?;
    thread::sleep(Duration::from_millis(300));
    h.talk_chord()?;
    let mic = h.recording(2);
    thread::sleep(HOLD);
    h.evdev(SPACE, false)?;
    assert!(ends_soon(&mic));
    thread::sleep(Duration::from_millis(300));
    assert_eq!(h.lines("wavs").len(), 1);
    assert_eq!(h.lines("asked").len(), 0);
    Ok(())
}

#[test]
fn blackout_and_lock_cut_a_recording_off() -> TestResult {
    let h = start("cut", LISTEN)?;
    h.talk_chord()?;
    let mic = h.recording(1);
    thread::sleep(HOLD);
    h.press(KeyModifiers::SUPER_SHIFT, KeySymbol::Letter('p'))?;
    assert!(ends_soon(&mic), "blackout closes the microphone");
    h.evdev(SPACE, false)?;
    h.talk_chord()?;
    h.chord(Some(CTRL), SPACE)?;
    thread::sleep(HOLD);
    assert_eq!(h.lines("mic").len(), 1, "refused during blackout");
    assert!(
        wait_until(|| h.count(blackout_stripe()) > 0),
        "open: {}",
        h.is_open()
    );
    h.press(KeyModifiers::SUPER_SHIFT, KeySymbol::Letter('p'))?;
    assert!(wait_until(|| h.count(blackout_stripe()) == 0));

    h.talk_chord()?;
    let mic = h.recording(2);
    let locker = lock(&h)?;
    assert!(ends_soon(&mic), "the lock closes the microphone");
    h.evdev(SPACE, false)?;
    h.talk_chord()?;
    thread::sleep(Duration::from_millis(300));
    assert_eq!(h.lines("mic").len(), 2, "no chord works while locked");
    assert!(h.lines("wavs").is_empty() && h.lines("asked").is_empty());
    h.assert_clean();
    h.type_text("a")?;
    h.key(ENTER)?;
    locker.join().map_err(|_| "the locker panicked")??;
    Ok(())
}

#[test]
fn a_muted_microphone_is_named_and_unmuted_only_when_asked() -> TestResult {
    let h = start("mute", LISTEN)?;
    std::fs::write(h.dir.join("sound"), vec![0; 48_000])?;
    h.talk_chord()?;
    let mic = h.recording(1);
    // That it was this, and not the end of a recording nobody watches, shows in the offer.
    assert!(wait_until(|| !running(&mic)), "given up by itself");
    h.evdev(SPACE, false)?;
    assert!(
        wait_until(|| h.find(rgb(theme().accent), OFFER).is_ok()),
        "the offer is shown"
    );
    assert!(!h.dir.join("unmuted").exists());
    assert!(h.lines("wavs").is_empty() && h.lines("asked").is_empty());

    let label = h.find(rgb(theme().accent), OFFER)?;
    h.click(label)?;
    assert!(wait_until(|| h.lines("unmuted") == ["yes"]));
    assert_eq!(h.lines("mic").len(), 1, "it does not listen by itself");
    Ok(())
}

/// Time from letting go of the key to the question reaching the AI, with the real engine and
/// every WAV (16 kHz, mono, 16 bit) in `$TRELLIS_BENCH_WAVS`; written to `$TRELLIS_BENCH_OUT`.
#[test]
#[ignore = "a measurement; needs whisper.cpp, a model and recordings"]
fn time_from_the_key_to_the_question() -> TestResult {
    let model = std::env::var("TRELLIS_BENCH_MODEL")?;
    let h = start("bench", &format!("[ai.voice]\nmodel = \"{model}\"\n"))?;
    let mut files: Vec<PathBuf> = std::fs::read_dir(std::env::var("TRELLIS_BENCH_WAVS")?)?
        .flatten()
        .map(|entry| entry.path())
        .collect();
    files.sort();
    let mut report = String::new();
    for (n, file) in (1..).zip(&files) {
        let wav = std::fs::read(file)?;
        std::fs::write(h.dir.join("sound"), wav.get(44..).ok_or("no samples")?)?;
        h.talk_chord()?;
        let _ = h.recording(n);
        thread::sleep(HOLD);
        let released = Instant::now();
        h.evdev(SPACE, false)?;
        assert!(wait_until(|| h.lines("asked").len() == n), "{file:?}");
        let took = released.elapsed().as_millis();
        let asked = h.lines("asked").pop().unwrap_or_default();
        writeln!(report, "{took} ms  {asked}")?;
        // The reply ends before the next question.
        thread::sleep(Duration::from_millis(500));
    }
    std::fs::write(std::env::var("TRELLIS_BENCH_OUT")?, report)?;
    Ok(())
}

/// `[ai.voice]` changes while the panel stays open: each talk follows the file.
#[test]
fn listening_follows_the_file_in_an_open_panel() -> TestResult {
    let off = format!("{LISTEN}listen = false\n");
    let h = start("listen-live", &off)?;
    h.open()?;
    h.hold_ctrl_space_in_vain()?;
    assert_eq!(h.lines("mic"), Vec::<String>::new(), "it is off");
    configure(&h.dir, &format!("{LISTEN}review = true\n"))?;
    h.hold_ctrl_space(1)?;
    h.added_but_not_sent(1);
    configure(&h.dir, &format!("{LISTEN}listen = \n"))?;
    h.hold_ctrl_space_in_vain()?;
    configure(&h.dir, &off)?;
    h.hold_ctrl_space_in_vain()?;
    assert_eq!(h.lines("mic").len(), 1, "a mistake or `false` in the file");
    h.key(ENTER)?;
    assert!(wait_until(|| h.lines("asked").len() == 1));
    configure(&h.dir, LISTEN)?;
    thread::sleep(Duration::from_millis(500));
    h.hold_ctrl_space(2)?;
    assert!(
        wait_until(|| h.lines("asked").len() == 2),
        "sent by letting go"
    );
    Ok(())
}
