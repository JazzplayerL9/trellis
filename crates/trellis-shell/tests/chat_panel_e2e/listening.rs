//! Push to talk, end to end: the real chord and keys through the compositor, a fake microphone
//! and a fake recogniser.

use std::fmt::Write as _;
use std::io::{BufRead as _, BufReader};
use std::os::unix::fs::PermissionsExt as _;
use std::os::unix::net::UnixListener;

use trellis_proto::ipc::decode_frame;
use trellis_proto::{IpcRequest, VoiceState};

use super::*;

/// How long the chord or key is held in these tests: longer than a tap.
const HOLD: Duration = Duration::from_millis(700);

/// Pixels of the accent colour that the offer to unmute has and the text cursor has not.
const OFFER: usize = 100;

impl Harness {
    fn evdev(&self, code: u32, down: bool) -> TestResult {
        self.srv
            .lock()
            .map_err(|_| "compositor mutex poisoned")?
            .inject_evdev_key(code, down)?;
        Ok(())
    }

    /// `Super+Ctrl+Space` goes down.
    fn talk_chord(&self) -> TestResult {
        self.press(KeyModifiers::SUPER_CTRL, KeySymbol::Space)?;
        Ok(())
    }

    /// Waits for recording number `n` and returns the "microphone"'s pid.
    fn recording(&self, n: usize) -> String {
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

    /// The panel must have nothing left over from listening: no process, no file with sound.
    fn assert_clean(&self) {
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

const SPACE: u32 = 57;

#[test]
fn the_chord_opens_the_panel_listening_and_letting_go_sends() -> TestResult {
    let h = Harness::start("talk", LISTEN, REPLY)?;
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
        || h.lines("asked") == ["ask --events --origin panel-pasted|A test."]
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
    let h = Harness::start("told", LISTEN, REPLY)?;
    let private = std::fs::Permissions::from_mode(0o700);
    std::fs::set_permissions(&h.dir, private.clone())?;
    std::fs::create_dir(h.dir.join("trellis"))?;
    std::fs::set_permissions(h.dir.join("trellis"), private)?;
    let supervisor = UnixListener::bind(h.dir.join("trellis/supervisor.sock"))?;
    supervisor.set_nonblocking(true)?;

    h.talk_chord()?;
    let mic = h.recording(1);
    let mut peer = None;
    assert!(
        wait_until(|| {
            peer = supervisor.accept().ok();
            peer.is_some()
        }),
        "nobody was told"
    );
    let (peer, _) = peer.ok_or("nobody was told")?;
    peer.set_nonblocking(false)?;
    peer.set_read_timeout(Some(WAIT))?;
    let mut lines = BufReader::new(peer).lines();
    let hello = lines.next().ok_or("no greeting")??;
    assert!(hello.contains("\"shell\""), "{hello}");
    let told = lines.next().ok_or("no voice state")??;
    assert_eq!(
        decode_frame::<IpcRequest>(&told)?,
        IpcRequest::PublishVoiceState(VoiceState::Listening)
    );
    thread::sleep(HOLD);
    assert!(running(&mic));
    h.evdev(SPACE, false)?;
    assert!(lines.next().is_none(), "the connection ends with it");
    assert!(!running(&mic), "and not before it");
    Ok(())
}

#[test]
fn ctrl_space_talks_after_a_draft_and_escape_takes_it_back() -> TestResult {
    let h = Harness::start("held", LISTEN, REPLY)?;
    h.open()?;
    h.type_text("so ")?;
    h.evdev(CTRL, true)?;
    h.evdev(SPACE, true)?;
    let mic = h.recording(1);
    thread::sleep(HOLD);
    h.key(ESCAPE)?;
    assert!(wait_until(|| !running(&mic)));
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

    h.hold_ctrl_space(3)?;
    assert!(wait_until(
        || h.lines("asked") == ["ask --events --origin panel-pasted|so A test."]
    ));
    h.close()?;
    h.assert_clean();
    Ok(())
}

#[test]
fn a_tap_never_leaves_the_microphone_open() -> TestResult {
    let h = Harness::start("tapped", LISTEN, REPLY)?;
    // The panel's process is only starting when the chord is let go again.
    h.talk_chord()?;
    h.evdev(SPACE, false)?;
    assert!(wait_until(|| h.is_open()));
    thread::sleep(HOLD);
    assert_eq!(h.lines("mic").len(), 0, "it was over before it began");

    h.talk_chord()?;
    let mic = h.recording(1);
    h.evdev(SPACE, false)?;
    assert!(wait_until(|| !running(&mic)));
    h.chord(Some(CTRL), SPACE)?;
    thread::sleep(HOLD);
    assert!(h.lines("mic").iter().all(|mic| !running(mic)));
    assert!(h.lines("wavs").is_empty() && h.lines("asked").is_empty());

    // Switching to another terminal ends it without the key going up.
    h.talk_chord()?;
    assert!(wait_until(|| h
        .lines("mic")
        .last()
        .is_some_and(|m| running(m))));
    thread::sleep(HOLD);
    h.srv
        .lock()
        .map_err(|_| "compositor mutex poisoned")?
        .end_talk();
    h.assert_clean();
    Ok(())
}

#[test]
fn the_chord_outlives_the_focus_and_a_held_key_does_not() -> TestResult {
    let h = Harness::start("focus", LISTEN, REPLY)?;
    h.press(KeyModifiers::SUPER, KeySymbol::Letter('n'))?;
    assert!(wait_until(|| h.note_focused()));
    thread::sleep(Duration::from_millis(250));
    h.open()?;
    assert!(wait_until(|| h.is_lit()));
    let note = h.note_middle()?;

    // The key's release would go to the window, so the recording ends with the focus.
    h.evdev(CTRL, true)?;
    h.evdev(SPACE, true)?;
    let mic = h.recording(1);
    thread::sleep(HOLD);
    h.click(note)?;
    assert!(wait_until(|| !running(&mic)));
    h.evdev(SPACE, false)?;
    h.evdev(CTRL, false)?;
    assert!(wait_until(|| !h.is_lit()));

    // The chord brings the keyboard back, and is heard to its end without it.
    h.talk_chord()?;
    let mic = h.recording(2);
    assert!(wait_until(|| h.is_lit()));
    h.click(note)?;
    thread::sleep(HOLD);
    assert!(running(&mic));
    h.evdev(SPACE, false)?;
    assert!(wait_until(
        || h.lines("asked") == ["ask --events --origin panel-pasted|A test."]
    ));
    h.assert_clean();
    Ok(())
}

#[test]
fn the_button_listens_while_it_is_pressed() -> TestResult {
    let h = Harness::start("button", LISTEN, REPLY)?;
    h.open()?;
    // In an empty conversation it is the only button, at the right end of the header.
    let button = (1_240.0, 18.0);
    h.button(button, ButtonState::Pressed)?;
    let mic = h.recording(1);
    thread::sleep(HOLD);
    assert!(running(&mic));
    h.button((600.0, 500.0), ButtonState::Released)?;
    assert!(wait_until(
        || h.lines("asked") == ["ask --events --origin panel-pasted|A test."]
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

#[test]
fn the_power_menu_ends_every_recording() -> TestResult {
    let h = Harness::start("menu", LISTEN, REPLY)?;
    use_real_menu(&h)?;

    // The chord stays down all the while: what was said until then counts as said.
    h.talk_chord()?;
    let mic = h.recording(1);
    thread::sleep(HOLD);
    assert!(running(&mic));
    h.press(KeyModifiers::SUPER, KeySymbol::Escape)?;
    assert!(wait_until(|| !running(&mic)));
    assert!(wait_until(|| menu_shows(&h)));
    assert!(wait_until(|| h.lines("asked").len() == 1));
    h.talk_chord()?;
    thread::sleep(Duration::from_millis(300));
    assert_eq!(h.lines("mic").len(), 1, "not while the menu is open");
    h.evdev(SPACE, false)?;
    h.key(ESCAPE)?;
    assert!(wait_until(|| !menu_shows(&h)));
    assert!(
        wait_until(|| h.is_lit()),
        "the panel has the keyboard again"
    );

    // The panel's own key: its release goes to the menu.
    h.evdev(CTRL, true)?;
    h.evdev(SPACE, true)?;
    let mic = h.recording(2);
    thread::sleep(HOLD);
    h.press(KeyModifiers::SUPER, KeySymbol::Escape)?;
    assert!(wait_until(|| !running(&mic)));
    assert!(wait_until(|| menu_shows(&h)));
    h.evdev(SPACE, false)?;
    h.evdev(CTRL, false)?;
    h.key(ESCAPE)?;
    assert!(wait_until(|| !menu_shows(&h) && h.is_lit()));
    assert_eq!(h.lines("asked").len(), 1, "taken back, not sent");
    h.assert_clean();
    Ok(())
}

/// The panel's button, still held when the power menu takes the keyboard.
#[test]
fn the_power_menu_ends_a_recording_by_the_button() -> TestResult {
    let h = Harness::start("menubutton", LISTEN, REPLY)?;
    use_real_menu(&h)?;
    h.open()?;
    h.button((1_240.0, 18.0), ButtonState::Pressed)?;
    let mic = h.recording(1);
    thread::sleep(HOLD);
    assert!(running(&mic));
    h.press(KeyModifiers::SUPER, KeySymbol::Escape)?;
    assert!(wait_until(|| !running(&mic)));
    assert!(wait_until(|| menu_shows(&h)));
    h.button((1_240.0, 18.0), ButtonState::Released)?;
    thread::sleep(Duration::from_millis(300));
    assert_eq!(h.lines("asked").len(), 0, "taken back, not sent");
    h.assert_clean();
    Ok(())
}

#[test]
fn review_shows_the_text_and_enter_sends_it() -> TestResult {
    let h = Harness::start("review", &format!("{LISTEN}review = true\n"), REPLY)?;
    h.talk_chord()?;
    let _ = h.recording(1);
    thread::sleep(HOLD);
    h.evdev(SPACE, false)?;
    assert!(wait_until(|| h.lines("wavs").len() == 1));
    thread::sleep(Duration::from_millis(400));
    assert_eq!(h.lines("asked").len(), 0);
    h.type_text(" ")?;
    h.type_text("no")?;
    h.key(ENTER)?;
    assert!(wait_until(
        || h.lines("asked") == ["ask --events --origin panel-pasted|A test. no"]
    ));
    Ok(())
}

#[test]
fn silence_and_what_whisper_makes_of_it_are_not_sent() -> TestResult {
    let h = Harness::start("silence", LISTEN, REPLY)?;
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
    assert!(wait_until(|| !running(&mic)));
    thread::sleep(Duration::from_millis(300));
    assert_eq!(h.lines("wavs").len(), 1);
    assert_eq!(h.lines("asked").len(), 0);
    Ok(())
}

#[test]
fn blackout_and_lock_cut_a_recording_off() -> TestResult {
    let h = Harness::start("cut", LISTEN, REPLY)?;
    h.talk_chord()?;
    let mic = h.recording(1);
    thread::sleep(HOLD);
    h.press(KeyModifiers::SUPER_SHIFT, KeySymbol::Letter('p'))?;
    assert!(
        wait_until(|| !running(&mic)),
        "blackout closes the microphone"
    );
    h.evdev(SPACE, false)?;
    h.talk_chord()?;
    h.chord(Some(CTRL), SPACE)?;
    thread::sleep(HOLD);
    assert_eq!(h.lines("mic").len(), 1, "refused during blackout");
    assert!(h.is_open() && h.count(blackout_stripe()) > 0);
    h.press(KeyModifiers::SUPER_SHIFT, KeySymbol::Letter('p'))?;
    assert!(wait_until(|| h.count(blackout_stripe()) == 0));

    h.talk_chord()?;
    let mic = h.recording(2);
    let locker = lock(&h)?;
    assert!(
        wait_until(|| !running(&mic)),
        "the lock closes the microphone"
    );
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
    let h = Harness::start("mute", LISTEN, REPLY)?;
    std::fs::write(h.dir.join("sound"), vec![0; 48_000])?;
    h.talk_chord()?;
    let mic = h.recording(1);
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
    let h = Harness::start(
        "bench",
        &format!("[ai.voice]\nmodel = \"{model}\"\n"),
        REPLY,
    )?;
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
