//! Isolated end-to-end tests of the `Super+Space` chat panel.
//!
//! Each boots an in-process headless `trellis-comp` in a throwaway directory and presses keys
//! through the compositor's real keybind path, which starts the freshly built `trellis-shell
//! --chat` with a cleared environment. `trellis-ai` is a shell script that records what it was
//! asked and answers with `ask --events` lines (first those in the file `memory-events`, if a
//! test wrote one; a slow question gives those in `early-events` while it waits). The window that had the keyboard before is the
//! real `Super+N` note popup, so "focus goes back" is proved by typing into it. Nothing touches
//! the host session, the network or a real model (Rule #7).
//!
//! What the panel shows is checked by colour: replies contain a code block, whose background
//! no other part of the panel uses.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use smithay::backend::input::ButtonState;
use trellis_comp::headless_render::Framebuffer;
use trellis_comp::{
    ActionOutcome, HeadlessWaylandServer, KeyModifiers, KeySymbol, NOTE_POPUP_APP_ID,
};
use trellis_proto::TrellisConfig;
use trellis_proto::ai_events::{AiEvent, MemoryOp, encode_line};
use trellis_proto::config::AiProvider;
use trellis_shell::pam::Authenticator;
use trellis_shell::text::TextRenderer;
use trellis_shell::{LiveTheme, ResolvedTheme, SessionLockOptions, run_session_locker};
use trellis_test_support::install_executable;

// The stand-in microphone is a variable that release builds do not read.
#[path = "chat_panel/commands.rs"]
mod commands;
#[cfg(debug_assertions)]
#[path = "chat_panel_e2e/listening.rs"]
mod listening;
#[path = "chat_panel/workshop_card.rs"]
mod workshop_card;

type TestResult = Result<(), Box<dyn std::error::Error>>;
type Shared = Arc<Mutex<HeadlessWaylandServer>>;

const ESCAPE: u32 = 1;
const ENTER: u32 = 28;
const BACKSPACE: u32 = 14;
const CTRL: u32 = 29;
const PERIOD: u32 = 52;
const KEY_C: u32 = 46;
const KEY_V: u32 = 47;
const LEFT_SHIFT: u32 = 42;
const GRAVE: u32 = 41;
const WAIT: Duration = Duration::from_secs(30);

/// The reply of the fake `trellis-ai`, and what is spoken of it.
const REPLY: &str = "All **good**.\n\n```\nmake test\n```";
const SPOKEN: &str = "All good.";

/// A reply the built-in voice speaks, the part of it that is streamed first, and its requests.
const LONG_REPLY: &str = "The first part. Then the second.";
const STREAMED: &str = "The first part. Then the";
const FIRST: &str = r#"{"do":"say","text":"The first part."}"#;
const SECOND: &str = r#"{"do":"say","text":"Then the second."}"#;
const SILENCE: &str = r#"{"do":"stop"}"#;
const BUILT_IN: &str = "[ai.voice]\nenabled = true\n";

/// `[ai.voice]` with the fake engine; its "model" only has to exist. The chord opens the panel:
/// what it does without is tested in `chat_panel/quiet.rs`.
const LISTEN: &str = "[ai.workflow]\nprofile = \"standard\"\n[ai.voice]\nengine_command = [\"DIR/engine\"]\nmodel = \"DIR/heard\"\n";

/// A second and a half of something that rises and falls like speech, as raw samples.
fn speech() -> Vec<u8> {
    #[allow(clippy::cast_possible_truncation)]
    (0..24_000_i32)
        .flat_map(|i| {
            let t = f64::from(i) / 16_000.0;
            let sample = (t * 1400.0).sin() * 6000.0 * 0.45_f64.mul_add((t * 25.0).sin(), 0.55);
            (sample as i16).to_le_bytes()
        })
        .collect()
}

struct Harness {
    dir: PathBuf,
    srv: Shared,
    stop: Arc<AtomicBool>,
    pump: Option<JoinHandle<()>>,
}

/// Makes `config` the panel's `trellis.toml` in one step, as editors do. `DIR` in it is `dir`.
fn configure(dir: &std::path::Path, config: &str) -> std::io::Result<()> {
    let file = dir.join("config/trellis/trellis.toml");
    let part = dir.join("config/trellis/part");
    std::fs::write(&part, config.replace("DIR", &dir.display().to_string()))?;
    std::fs::rename(part, file)
}

impl Harness {
    /// `config` is the panel's `trellis.toml`; `DIR` in it is the test's folder.
    fn start(label: &str, config: &str, reply: &str) -> Result<Self, Box<dyn std::error::Error>> {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir = std::env::temp_dir().join(format!(
            "trellis-chat-{label}-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(dir.join("config/trellis"))?;
        let at = dir.display().to_string();
        configure(&dir, config)?;

        let script = |name: &str, body: &str| {
            install_executable(&dir.join(name), format!("#!/bin/sh\n{body}\n").as_bytes())
        };
        // `asked` gets one line per question. A question with "slow" in it waits for `go`.
        let text = encode_line(&AiEvent::Text { text: reply.into() });
        // "stream" shows the start of the reply at once and the rest after `go`.
        let delta = encode_line(&AiEvent::Delta {
            text: STREAMED.into(),
        });
        let done = encode_line(&AiEvent::Done {
            provider: Some(AiProvider::Local),
            result: reply.into(),
            cost_usd: None,
        });
        script(
            "trellis-ai",
            &format!(
                "cd '{at}'\nq=$(cat)\nprintf '%s|%s\\n' \"$*\" \"$(printf %s \"$q\" | tr '\\n' '/')\" >> asked\nprintf %s \"$TRELLIS_QUESTION\" > token\n\
                 n=$(sed -n 2p .local/state/trellis/ai/last-used 2>/dev/null); [ -z \"$n\" ] || echo '{{\"v\":1,\"event\":\"conversation\",\"id\":'$n'}}'\n\
                 case \"$q\" in *slow*) sleep 60 & echo $! > provider\n\
                 while [ ! -e go ]; do cat early-events 2>/dev/null && rm early-events; sleep 0.02; done; kill $!;; \
                 stream*) printf '%s' '{delta}'; while [ ! -e go ]; do sleep 0.02; done;; esac\n\
                 cat memory-events 2>/dev/null\ncat <<'E'\n{text}{done}E"
            ),
        )?;
        // The built-in voice: notes what it is asked, in order.
        script(
            "speak",
            &format!("echo $$ > '{at}/speaker'; exec 3>&1; exec cat >> '{at}/spoken'"),
        )?;
        // The microphone: plays `sound` (after a second if `slow-mic` exists) and stays open. The engine: says what `heard` holds.
        script(
            "record",
            &format!(
                "echo $$ >> '{at}/mic'; [ -e '{at}/slow-mic' ] && sleep 1; cat '{at}/sound'; exec sleep 60"
            ),
        )?;
        script(
            "engine",
            &format!(
                "echo $$ >> '{at}/engines'; wc -c >> '{at}/wavs'; [ -e '{at}/busy' ] && echo $$ > '{at}/engine-pid' && exec sleep 60\ncat '{at}/heard'"
            ),
        )?;
        script("unmute", &format!("echo yes > '{at}/unmuted'"))?;
        std::fs::write(dir.join("sound"), speech())?;
        std::fs::write(dir.join("heard"), " A test.\n")?;
        script("say", &format!("printf '%s\\n' \"$1\" >> '{at}/said'"))?;
        script(
            "workshop",
            &format!("printf '%s\\n' \"$*\" > '{at}/note.t'; mv '{at}/note.t' '{at}/note'"),
        )?;
        script(
            "panel",
            &format!(
                "[ -e '{at}/slow-start' ] && sleep 1\necho $$ > '{at}/panel.pid'\nexec env -i PATH=/usr/bin:/bin HOME='{at}' XDG_CONFIG_HOME='{at}/config' \
                 TRELLIS_AI_CMD='{at}/trellis-ai' TRELLIS_SPEAK_CMD='{at}/speak' \
                 TRELLIS_RECORD_CMD='{at}/record' TRELLIS_UNMUTE_CMD='{at}/unmute' XDG_RUNTIME_DIR=\"$XDG_RUNTIME_DIR\" \
                 WAYLAND_DISPLAY=\"$WAYLAND_DISPLAY\" '{}' \"$@\"",
                env!("CARGO_BIN_EXE_trellis-shell")
            ),
        )?;

        let mut cfg = TrellisConfig::default();
        cfg.workshop.note_command = format!("{at}/workshop");
        let mut server =
            HeadlessWaylandServer::bind_in_dir(&dir, "wayland-trellis-chat-0", cfg, 1280, 720)?;
        server.set_note_popup_program(env!("CARGO_BIN_EXE_trellis-shell"));
        server.set_chat_panel_program(dir.join("panel"));

        let srv = Arc::new(Mutex::new(server));
        let stop = Arc::new(AtomicBool::new(false));
        let (pump_srv, pump_stop) = (Arc::clone(&srv), Arc::clone(&stop));
        let pump = thread::spawn(move || {
            while !pump_stop.load(Ordering::Acquire) {
                if let Ok(mut guard) = pump_srv.lock() {
                    let _ = guard.pump_once();
                    let _ = guard.send_frame_callbacks();
                }
                thread::sleep(Duration::from_millis(2));
            }
        });
        Ok(Self {
            dir,
            srv,
            stop,
            pump: Some(pump),
        })
    }

    fn press(&self, mods: KeyModifiers, key: KeySymbol) -> Result<Option<ActionOutcome>, String> {
        let mut guard = self.srv.lock().map_err(|e| e.to_string())?;
        guard.simulate_key(mods, key).map_err(|e| e.to_string())
    }

    fn toggle(&self) -> TestResult {
        let outcome = self.press(KeyModifiers::SUPER, KeySymbol::Space)?;
        assert!(
            matches!(outcome, Some(ActionOutcome::ShellSignal(_))),
            "{outcome:?}"
        );
        Ok(())
    }

    fn open(&self) -> TestResult {
        self.toggle()?;
        assert!(wait_until(|| self.is_open()), "the panel opens");
        Ok(())
    }

    fn close(&self) -> TestResult {
        self.key(ESCAPE)?;
        assert!(wait_until(|| !self.is_open()), "Escape closes it");
        Ok(())
    }

    fn chord(&self, held: Option<u32>, code: u32) -> TestResult {
        let mut guard = self.srv.lock().map_err(|_| "compositor mutex poisoned")?;
        if let Some(held) = held {
            guard.inject_evdev_key(held, true)?;
        }
        guard.inject_evdev_key(code, true)?;
        guard.inject_evdev_key(code, false)?;
        if let Some(held) = held {
            guard.inject_evdev_key(held, false)?;
        }
        drop(guard);
        thread::sleep(Duration::from_millis(4));
        Ok(())
    }

    fn key(&self, code: u32) -> TestResult {
        self.chord(None, code)
    }

    fn type_text(&self, text: &str) -> TestResult {
        for ch in text.chars() {
            self.key(evdev(ch).ok_or_else(|| format!("no key for {ch:?}"))?)?;
        }
        Ok(())
    }

    /// Presses the left button at `(x, y)`.
    fn click(&self, (x, y): (f64, f64)) -> TestResult {
        let mut guard = self.srv.lock().map_err(|_| "compositor mutex poisoned")?;
        guard.handle_pointer_absolute(x, y)?;
        guard.handle_pointer_button(0x110, ButtonState::Pressed)?;
        guard.handle_pointer_button(0x110, ButtonState::Released)?;
        drop(guard);
        thread::sleep(Duration::from_millis(50));
        Ok(())
    }

    /// The middle of the note popup, left of the panel.
    fn note_middle(&self) -> Result<(f64, f64), Box<dyn std::error::Error>> {
        let guard = self.srv.lock().map_err(|_| "compositor mutex poisoned")?;
        let wm = guard.wm_state();
        drop(guard);
        let note = wm
            .windows
            .iter()
            .find(|w| w.app_id == NOTE_POPUP_APP_ID)
            .ok_or("no note popup")?;
        let g = note.geometry;
        assert!(g.x + 20 < 800, "it is under the panel: {g:?}");
        let y = f64::from(g.y) + f64::from(g.height) / 2.0;
        Ok((f64::from(g.x) + 20.0, y))
    }

    /// Whether the panel is drawn as the one that has the keyboard.
    fn is_lit(&self) -> bool {
        let accent = theme().accent;
        self.count([accent.r(), accent.g(), accent.b()]) > 1_000
    }

    /// Whether the note popup is the focused window.
    fn note_focused(&self) -> bool {
        self.srv.lock().is_ok_and(|g| {
            let wm = g.wm_state();
            wm.windows
                .iter()
                .any(|w| Some(w.id) == wm.focused_window_id && w.app_id == NOTE_POPUP_APP_ID)
        })
    }

    fn is_open(&self) -> bool {
        self.srv
            .lock()
            .is_ok_and(|g| g.chat_panel_buffer().is_some())
    }

    /// Pixels of `color` in what the panel shows.
    fn count(&self, color: [u8; 3]) -> usize {
        self.srv.lock().map_or(0, |g| {
            g.chat_panel_buffer().map_or(0, |b| {
                b.rgba
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .filter(|p| p.starts_with(&color))
                    .count()
            })
        })
    }

    fn shows_reply(&self) -> bool {
        self.count(code_background()) > 1_000
    }

    fn lines(&self, file: &str) -> Vec<String> {
        std::fs::read_to_string(self.dir.join(file))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    /// Asks a question that waits for `go`, and returns the pid of its "provider".
    fn ask_slowly(&self) -> Result<String, Box<dyn std::error::Error>> {
        self.type_text("slow")?;
        self.key(ENTER)?;
        assert!(wait_until(|| self.lines("provider").len() == 1), "asked");
        let pid = self.lines("provider").concat();
        assert!(running(&pid));
        Ok(pid)
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(handle) = self.pump.take() {
            let _ = handle.join();
        }
        let _ = std::fs::write(self.dir.join("go"), "");
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn theme() -> ResolvedTheme {
    ResolvedTheme::from_config(&TrellisConfig::default().theme)
}

/// The colour behind code blocks: the background, 10 darker.
fn code_background() -> [u8; 3] {
    let bg = theme().background;
    [bg.r(), bg.g(), bg.b()].map(|c| c.saturating_sub(10))
}

/// The colour of the stripe the panel shows during blackout.
fn blackout_stripe() -> [u8; 3] {
    rgb(theme().privacy_indicator)
}

const fn rgb(c: egui::Color32) -> [u8; 3] {
    [c.r(), c.g(), c.b()]
}

fn running(pid: &str) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| {
        stat.rsplit_once(')')
            .is_some_and(|(_, rest)| !rest.trim_start().starts_with(['Z', 'X']))
    })
}

fn wait_until(mut pred: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + WAIT;
    while Instant::now() < deadline {
        if pred() {
            return true;
        }
        thread::sleep(Duration::from_millis(10));
    }
    pred()
}

/// Repeats a press that is meant to count until `done`. One that comes before a busy panel has
/// caught up does nothing; the pauses are longer than the quiet that Ctrl+Enter needs.
/// Whatever must *not* count is pressed once, never with this.
fn press_until(mut press: impl FnMut() -> TestResult, done: impl Fn() -> bool) -> bool {
    wait_until(|| {
        let pressed = press().is_ok();
        let look_until = Instant::now() + Duration::from_millis(1_300);
        while pressed && !done() && Instant::now() < look_until {
            thread::sleep(Duration::from_millis(10));
        }
        pressed && done()
    })
}

/// US-QWERTY evdev codes of the characters the tests type.
const fn evdev(ch: char) -> Option<u32> {
    Some(match ch {
        'a' => 30,
        'b' => 48,
        'c' => 46,
        'e' => 18,
        'f' => 33,
        'h' => 35,
        'i' => 23,
        'l' => 38,
        'm' => 50,
        'n' => 49,
        'o' => 24,
        'r' => 19,
        's' => 31,
        't' => 20,
        'w' => 17,
        'k' => 37,
        'p' => 25,
        '/' => 53,
        'x' => 45,
        ' ' => 57,
        _ => return None,
    })
}

/// `/workshop FOLDER` and `/chat` switch the conversation, and neither reaches the AI.
#[test]
fn typing_workshop_binds_the_panel_to_a_folder() -> TestResult {
    let h = Harness::start("workshop", "", REPLY)?;
    let folder = h.dir.join("lamp");
    std::fs::create_dir(&folder)?;
    h.open()?;
    // Without a folder it is refused, not sent, and can be completed.
    h.type_text("/workshop")?;
    h.key(ENTER)?;
    h.type_text(" ")?;
    h.chord(Some(LEFT_SHIFT), GRAVE)?;
    h.type_text("/lamp")?;
    h.key(ENTER)?;
    h.type_text("a")?;
    h.key(ENTER)?;
    assert!(wait_until(|| h.shows_reply()));
    h.type_text("/chat")?;
    h.key(ENTER)?;
    assert!(
        wait_until(|| !h.shows_reply()),
        "the workshop's conversation is put away"
    );
    h.type_text("b")?;
    h.key(ENTER)?;
    assert!(wait_until(|| h.lines("asked").len() == 2));
    let in_workshop = format!(
        "ask --events --workshop {} --origin panel-typed|a",
        folder.display()
    );
    assert_eq!(
        h.lines("asked"),
        [
            in_workshop.as_str(),
            "ask --events --continue --origin panel-typed|b"
        ]
    );
    Ok(())
}

#[test]
fn chord_type_reply_escape_and_the_keyboard_goes_back() -> TestResult {
    let h = Harness::start("main", "", REPLY)?;
    // The window in use before: the note popup, a real client with the keyboard.
    h.press(KeyModifiers::SUPER, KeySymbol::Letter('n'))?;
    assert!(wait_until(|| h.note_focused()));
    thread::sleep(Duration::from_millis(250));
    h.type_text("be")?;

    h.open()?;
    assert!(!h.shows_reply());
    h.type_text("a test")?;
    h.key(ENTER)?;
    assert!(wait_until(|| h.shows_reply()), "the reply is drawn");
    assert_eq!(
        h.lines("asked"),
        ["ask --events --continue --origin panel-typed|a test"]
    );

    h.close()?;
    h.type_text("fore")?;
    h.key(ENTER)?;
    assert!(wait_until(|| h.dir.join("note").exists()));
    assert_eq!(
        h.lines("note").first().map(|l| l.ends_with("-- before")),
        Some(true),
        "the note got what was typed before and after, and nothing else: {:?}",
        h.lines("note")
    );

    // The same process, with its conversation, comes back; the chord closes it too.
    h.open()?;
    assert!(wait_until(|| h.shows_reply()), "the conversation is kept");
    h.toggle()?;
    assert!(wait_until(|| !h.is_open()));
    Ok(())
}

#[test]
fn a_click_moves_the_keyboard_between_a_window_and_the_open_panel() -> TestResult {
    let h = Harness::start("share", "", REPLY)?;
    h.press(KeyModifiers::SUPER, KeySymbol::Letter('n'))?;
    assert!(wait_until(|| h.note_focused()));
    thread::sleep(Duration::from_millis(250));
    h.open()?;
    assert!(wait_until(|| h.is_lit()));
    let provider = h.ask_slowly()?;
    h.type_text("a ")?;

    // To the window: the panel stays, dimmed, and gets nothing.
    let note = h.note_middle()?;
    h.click(note)?;
    assert!(
        wait_until(|| !h.is_lit()),
        "it shows that it is not focused"
    );
    h.type_text("be")?;
    assert!(h.is_open());

    // And back by click; the draft is where it was.
    h.click((1_100.0, 300.0))?;
    assert!(wait_until(|| h.is_lit()));
    h.type_text("te")?;

    // A focus chord does it too, also to the only window.
    h.press(KeyModifiers::SUPER, KeySymbol::Letter('j'))?;
    assert!(wait_until(|| !h.is_lit()));
    h.type_text("fo")?;

    // The panel's chord focuses it while it is open, and only then closes it.
    h.toggle()?;
    assert!(wait_until(|| h.is_lit()));
    assert!(h.is_open());
    h.type_text("st")?;
    h.click(note)?;
    h.type_text("re")?;
    assert!(running(&provider), "none of this stops the reply");
    h.key(ENTER)?;
    assert!(wait_until(|| h.dir.join("note").exists()));
    assert_eq!(
        h.lines("note").first().map(|l| l.ends_with("-- before")),
        Some(true),
        "the window got its keys and nothing else: {:?}",
        h.lines("note")
    );

    h.click((1_100.0, 300.0))?;
    std::fs::write(h.dir.join("go"), "")?;
    assert!(wait_until(|| h.shows_reply()));
    thread::sleep(Duration::from_millis(200));
    h.key(ENTER)?;
    assert!(wait_until(|| h.lines("asked").len() == 2));
    assert_eq!(
        h.lines("asked").last().map(String::as_str),
        Some("ask --events --continue --origin panel-typed|a test"),
        "the panel got its own"
    );
    h.toggle()?;
    assert!(wait_until(|| !h.is_open()), "focused, the chord closes it");
    Ok(())
}

/// Stops a process like a hang does, and lets it go on when dropped, whatever the test does.
struct Hang(String);

impl Hang {
    fn signal(&self, name: &str) -> bool {
        std::process::Command::new("kill")
            .args([name, &self.0])
            .status()
            .is_ok_and(|s| s.success())
    }
}

impl Drop for Hang {
    fn drop(&mut self) {
        self.signal("-CONT");
    }
}

#[test]
fn a_hung_panel_loses_the_keyboard() -> TestResult {
    let h = Harness::start("hung", "", REPLY)?;
    h.press(KeyModifiers::SUPER, KeySymbol::Letter('n'))?;
    assert!(wait_until(|| h.note_focused()));
    thread::sleep(Duration::from_millis(250));
    h.type_text("be")?;
    h.open()?;
    thread::sleep(Duration::from_millis(250));
    let hang = Hang(h.lines("panel.pid").concat());
    assert!(hang.signal("-STOP"));
    h.toggle()?;
    thread::sleep(Duration::from_millis(300));
    // Asking again does not give it more time.
    h.toggle()?;
    thread::sleep(Duration::from_millis(400));
    assert!(h.is_open(), "it did not close");
    h.type_text("fore")?;
    h.key(ENTER)?;
    assert!(wait_until(|| h.dir.join("note").exists()));
    assert_eq!(
        h.lines("note").first().map(|l| l.ends_with("-- before")),
        Some(true),
        "{:?}",
        h.lines("note")
    );
    // Awake again, it closes and reopens as it was told, and the new window works.
    drop(hang);
    // Nobody can see from outside which of its two windows this is, so keys are pressed until
    // the new one has the keyboard. The old one never gets it back, and Enter alone sends nothing.
    assert!(wait_until(|| {
        let pressed = h.type_text("a").and_then(|()| h.key(ENTER));
        thread::sleep(Duration::from_millis(100));
        pressed.is_ok() && !h.lines("asked").is_empty()
    }));
    // More than one if the last presses came before the first was noted.
    let asked = h.lines("asked");
    assert!(
        asked.iter().all(|l| l.contains("panel-typed|a")),
        "{asked:?}"
    );
    Ok(())
}

#[test]
fn the_panel_closes_when_nothing_may_start() -> TestResult {
    let h = Harness::start("frozen", "", REPLY)?;
    let freeze = |on: bool| -> TestResult {
        let mut server = h.srv.lock().map_err(|_| "compositor mutex poisoned")?;
        if on {
            server.freeze_spawns();
        } else {
            server.unfreeze_spawns();
        }
        drop(server);
        Ok(())
    };
    h.open()?;
    freeze(true)?;
    h.toggle()?;
    assert!(wait_until(|| !h.is_open()), "the chord closes it");

    // Asking for the lock screen closes it at once, before there is a lock: the first
    // letters of the password must not end up in the message box. (Frozen, so that no real
    // locker starts.)
    freeze(false)?;
    h.open()?;
    freeze(true)?;
    let outcome = h.press(KeyModifiers::SUPER_SHIFT, KeySymbol::Letter('l'))?;
    assert_eq!(outcome, Some(ActionOutcome::LockSessionRequested));
    assert!(wait_until(|| !h.is_open()), "the lock request closes it");
    Ok(())
}

#[test]
fn a_reply_goes_on_while_the_panel_is_closed() -> TestResult {
    let voice = "[ai.voice]\nenabled = true\ncommand = [\"DIR/say\", \"{text}\"]\n";
    let h = Harness::start("closed", voice, REPLY)?;
    h.open()?;
    let provider = h.ask_slowly()?;
    h.close()?;
    thread::sleep(Duration::from_millis(200));
    assert!(running(&provider), "closing does not stop it");
    std::fs::write(h.dir.join("go"), "")?;
    assert!(wait_until(|| !running(&provider)));
    thread::sleep(Duration::from_millis(300));
    h.open()?;
    assert!(wait_until(|| h.shows_reply()));
    assert!(h.lines("said").is_empty(), "a closed panel does not speak");

    h.type_text("a")?;
    h.key(ENTER)?;
    assert!(
        wait_until(|| h.lines("said") == [SPOKEN]),
        "an open one does"
    );
    Ok(())
}

#[test]
fn the_built_in_voice_speaks_while_the_reply_is_written() -> TestResult {
    let h = Harness::start("speak", BUILT_IN, LONG_REPLY)?;
    h.open()?;
    assert!(
        wait_until(|| h.lines("speaker").len() == 1),
        "loading begins when the panel opens"
    );
    let voice = h.lines("speaker").concat();
    h.type_text("stream")?;
    h.key(ENTER)?;
    assert!(wait_until(|| h.lines("spoken") == [FIRST]));
    std::fs::write(h.dir.join("go"), "")?;
    assert!(wait_until(|| h.lines("spoken") == [FIRST, SECOND]));

    h.type_text("a")?;
    h.key(ENTER)?;
    let again = [FIRST, SECOND, SILENCE, FIRST, SECOND];
    assert!(
        wait_until(|| h.lines("spoken") == again),
        "a new question ends the old answer: {:?}",
        h.lines("spoken")
    );
    h.close()?;
    assert!(wait_until(|| h.lines("spoken").len() == 6));
    assert_eq!(h.lines("spoken").last().map(String::as_str), Some(SILENCE));
    assert!(running(&voice), "ready for the next time");
    drop(h);
    assert!(wait_until(|| !running(&voice)), "it goes with the panel");
    Ok(())
}

#[test]
fn blackout_and_closing_silence_the_built_in_voice() -> TestResult {
    let h = Harness::start("hush", BUILT_IN, LONG_REPLY)?;
    h.open()?;
    h.type_text("stream")?;
    h.key(ENTER)?;
    assert!(wait_until(|| h.lines("spoken") == [FIRST]));
    h.press(KeyModifiers::SUPER_SHIFT, KeySymbol::Letter('p'))?;
    assert!(wait_until(|| h.lines("spoken") == [FIRST, SILENCE]));
    std::fs::write(h.dir.join("go"), "")?;
    thread::sleep(Duration::from_millis(300));
    assert_eq!(h.lines("spoken").len(), 2, "nothing more is said");
    std::fs::remove_file(h.dir.join("go"))?;
    h.press(KeyModifiers::SUPER_SHIFT, KeySymbol::Letter('p'))?;
    assert!(wait_until(|| h.count(blackout_stripe()) == 0));

    h.type_text("stream")?;
    assert!(press_until(
        || h.key(ENTER),
        || h.lines("spoken").len() == 3
    ));
    h.close()?;
    assert!(wait_until(|| h.lines("spoken").len() == 4));
    std::fs::write(h.dir.join("go"), "")?;
    thread::sleep(Duration::from_millis(300));
    assert_eq!(
        h.lines("spoken"),
        [FIRST, SILENCE, FIRST, SILENCE],
        "a closed panel does not speak"
    );
    Ok(())
}

#[test]
fn blackout_stops_the_reply_and_refuses_new_ones() -> TestResult {
    let h = Harness::start("blackout", "", REPLY)?;
    h.open()?;
    let provider = h.ask_slowly()?;
    let blackout = || h.press(KeyModifiers::SUPER_SHIFT, KeySymbol::Letter('p'));
    assert!(matches!(blackout()?, Some(ActionOutcome::PrivacyChanged(p)) if p.active));
    assert!(wait_until(|| !running(&provider)), "no orphan");
    assert!(
        wait_until(|| h.count(blackout_stripe()) > 1_000),
        "it says so"
    );
    h.type_text("secret")?;
    h.key(ENTER)?;
    thread::sleep(Duration::from_millis(300));
    assert_eq!(h.lines("asked").len(), 1, "nothing was sent");

    h.close()?;
    h.open()?;
    assert!(wait_until(|| h.count(blackout_stripe()) > 1_000));
    assert!(matches!(blackout()?, Some(ActionOutcome::PrivacyChanged(p)) if !p.active));
    assert!(wait_until(|| h.count(blackout_stripe()) == 0));
    h.type_text("a")?;
    h.key(ENTER)?;
    assert!(wait_until(|| h.lines("asked").len() == 2));
    assert_eq!(
        h.lines("asked").last().map(String::as_str),
        Some("ask --events --continue --origin panel-typed|a"),
        "what was typed during blackout is gone"
    );
    Ok(())
}

#[test]
fn a_panel_first_opened_during_blackout_says_so() -> TestResult {
    let h = Harness::start("dark", "", REPLY)?;
    h.press(KeyModifiers::SUPER_SHIFT, KeySymbol::Letter('p'))?;
    h.open()?;
    assert!(wait_until(|| h.count(blackout_stripe()) > 1_000));
    h.type_text("a")?;
    h.key(ENTER)?;
    thread::sleep(Duration::from_millis(300));
    assert_eq!(h.lines("asked"), Vec::<String>::new());
    Ok(())
}

#[test]
fn a_copied_reply_can_be_pasted() -> TestResult {
    let h = Harness::start("copy", "", REPLY)?;
    h.open()?;
    h.type_text("a")?;
    h.key(ENTER)?;
    assert!(wait_until(|| h.shows_reply()));
    h.chord(Some(CTRL), KEY_C)?;
    thread::sleep(Duration::from_millis(200));
    h.chord(Some(CTRL), KEY_V)?;
    // Enter does nothing until the text has arrived, and nothing more once it is sent.
    assert!(wait_until(
        || h.key(ENTER).is_ok() && h.lines("asked").len() == 2
    ));
    let pasted = format!(
        "ask --events --continue --origin panel-pasted|{}",
        REPLY.replace('\n', "/")
    );
    let asked = h.lines("asked");
    assert_eq!(asked.last().map(String::as_str), Some(pasted.as_str()));
    Ok(())
}

#[test]
fn nothing_keeps_running_when_the_compositor_goes() -> TestResult {
    let h = Harness::start("gone", "", REPLY)?;
    h.open()?;
    let provider = h.ask_slowly()?;
    drop(h);
    assert!(wait_until(|| !running(&provider)));
    Ok(())
}

/// Accepts "a".
struct OneLetter;

impl Authenticator for OneLetter {
    fn authenticate(&self, _: &str, password: &str) -> Result<(), String> {
        if password == "a" {
            Ok(())
        } else {
            Err("no".into())
        }
    }
}

/// Ctrl+Enter on the real keyboard path, from the compositor to `trellis-ai memory`: it
/// reaches memory only with an empty message box, only for an offer that still stands,
/// and for a share only on a second, separate press.
#[test]
fn ctrl_enter_changes_memory_only_when_it_is_meant() -> TestResult {
    let h = Harness::start("confirm", "", REPLY)?;
    let offer = |op, id, text: &str, local_only| {
        let event = AiEvent::Memory {
            op,
            id: Some(id),
            text: text.into(),
            local_only,
            undo: false,
        };
        std::fs::write(h.dir.join("memory-events"), encode_line(&event))
    };
    let asked = || h.lines("asked");
    // Long enough for the panel to act on a key, had it meant to.
    let settle = || thread::sleep(Duration::from_millis(400));
    let ctrl_enter = || h.chord(Some(CTRL), ENTER);
    let ask = |calls: usize| -> TestResult {
        h.type_text("more tea")?;
        h.key(ENTER)?;
        assert!(wait_until(|| asked().len() == calls), "{:?}", asked());
        assert!(wait_until(|| h.shows_reply()));
        settle();
        Ok(())
    };

    // Long enough for a note that was just painted to count as read.
    let read = || thread::sleep(Duration::from_millis(900));

    // A window to turn to, and a local-only entry that was just saved: Ctrl+Enter is
    // offered for sharing it.
    h.press(KeyModifiers::SUPER, KeySymbol::Letter('n'))?;
    assert!(wait_until(|| h.note_focused()));
    thread::sleep(Duration::from_millis(250));
    offer(MemoryOp::Saved, 5, "tea", true)?;
    h.open()?;
    ask(1)?;
    read();
    // With a draft in the box it does nothing, however often: no share, and no send.
    h.type_text("a")?;
    ctrl_enter()?;
    ctrl_enter()?;
    settle();
    assert_eq!(asked().len(), 1, "{:?}", asked());
    h.key(BACKSPACE)?;
    // One press only asks, and a second one before the warning could be read is not one.
    ctrl_enter()?;
    ctrl_enter()?;
    settle();
    assert_eq!(asked().len(), 1, "too quick to have been read");
    // Another key in between starts over.
    h.type_text("a")?;
    h.key(BACKSPACE)?;
    read();
    ctrl_enter()?;
    settle();
    assert_eq!(asked().len(), 1, "two first presses share nothing");
    // So does a click in the panel.
    read();
    h.click((1_100.0, 300.0))?;
    read();
    ctrl_enter()?;
    settle();
    assert_eq!(asked().len(), 1, "the click called it off");
    // And so does the keyboard going to a window and coming back.
    read();
    h.press(KeyModifiers::SUPER, KeySymbol::Letter('j'))?;
    assert!(wait_until(|| !h.is_lit()));
    h.toggle()?;
    assert!(wait_until(|| h.is_lit()));
    read();
    ctrl_enter()?;
    settle();
    assert_eq!(asked().len(), 1, "losing the keyboard called it off");
    // The second press, after the warning stood a moment, shares; the text that was
    // shown goes along.
    read();
    ctrl_enter()?;
    assert!(wait_until(|| asked().len() == 2), "{:?}", asked());
    assert_eq!(
        asked().last().map(String::as_str),
        Some("memory share 5|tea")
    );
    ctrl_enter()?;
    ctrl_enter()?;
    settle();
    assert_eq!(asked().len(), 2, "a used offer is gone");

    // A waiting entry: closing the panel ends the offer.
    offer(MemoryOp::Pending, 4, "pasted words", false)?;
    ask(3)?;
    h.close()?;
    h.open()?;
    read();
    ctrl_enter()?;
    settle();
    assert_eq!(asked().len(), 3, "{:?}", asked());
    // While it stands and the box is empty, one press accepts it.
    ask(4)?;
    read();
    assert!(
        press_until(ctrl_enter, || asked().len() == 5),
        "{:?}",
        asked()
    );
    assert_eq!(
        asked().last().map(String::as_str),
        Some("memory accept 4|pasted words")
    );
    Ok(())
}

/// An entry that was put on the review list while the panel was closed is shown when it
/// opens again, but nobody saw the note appear: Ctrl+Enter is not offered for it.
#[test]
fn ctrl_enter_is_not_offered_for_what_arrived_while_the_panel_was_closed() -> TestResult {
    let h = Harness::start("confirm-closed", "", REPLY)?;
    let event = AiEvent::Memory {
        op: MemoryOp::Pending,
        id: Some(4),
        text: "pasted words".into(),
        local_only: false,
        undo: false,
    };
    std::fs::write(h.dir.join("memory-events"), encode_line(&event))?;
    h.open()?;
    let provider = h.ask_slowly()?;
    h.close()?;
    std::fs::write(h.dir.join("go"), "")?;
    assert!(wait_until(|| !running(&provider)));
    thread::sleep(Duration::from_millis(300));
    h.open()?;
    assert!(wait_until(|| h.shows_reply()));
    thread::sleep(Duration::from_millis(900));
    h.chord(Some(CTRL), ENTER)?;
    thread::sleep(Duration::from_millis(400));
    assert_eq!(h.lines("asked").len(), 1, "{:?}", h.lines("asked"));
    Ok(())
}

fn test_font() -> Result<Arc<TextRenderer>, Box<dyn std::error::Error>> {
    let font = std::fs::read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fonts/NotoSans-TestSubset.ttf"
    ))?;
    let face = (Arc::from(font), 0, "test subset".to_owned());
    Ok(Arc::new(TextRenderer::from_font_data(vec![face])?))
}

/// Locks the session; "a" unlocks it.
fn lock(h: &Harness) -> Result<JoinHandle<Result<(), String>>, Box<dyn std::error::Error>> {
    let socket = h
        .srv
        .lock()
        .map_err(|_| "compositor mutex poisoned")?
        .socket_path()
        .to_string_lossy()
        .into_owned();
    let (ready_tx, ready_rx) = mpsc::channel();
    let text = test_font()?;
    let locker = thread::spawn(move || {
        run_session_locker(SessionLockOptions {
            wayland_socket: Some(socket),
            username: "tester".into(),
            theme: LiveTheme::new(TrellisConfig::default().theme),
            text,
            font_loader: None,
            authenticator: Arc::new(OneLetter),
            enable_fprintd: false,
            fingerprint_finger: None,
            ready_tx: Some(ready_tx),
            status_tx: None,
        })
        .map_err(|e| e.to_string())
    });
    ready_rx.recv_timeout(WAIT)?;
    Ok(locker)
}

#[test]
fn locking_closes_the_panel_and_stops_the_reply() -> TestResult {
    let h = Harness::start("lock", "", REPLY)?;
    h.open()?;
    let provider = h.ask_slowly()?;
    let locker = lock(&h)?;
    assert!(wait_until(|| !h.is_open()), "hidden while locked");
    assert!(wait_until(|| !running(&provider)), "the reply is stopped");
    h.press(KeyModifiers::SUPER, KeySymbol::Space)?;
    thread::sleep(Duration::from_millis(300));
    assert!(!h.is_open(), "and it cannot be opened");

    h.type_text("a")?;
    h.key(ENTER)?;
    locker.join().map_err(|_| "the locker panicked")??;
    h.open()?;
    assert!(!h.shows_reply());
    h.type_text("a")?;
    h.key(ENTER)?;
    assert!(wait_until(|| h.shows_reply()), "it works again");
    Ok(())
}

/// Writes `docs/screenshots/trellis-chat-panel.png`:
/// `cargo test -p trellis-shell --test chat_panel_e2e -- --ignored screenshot`.
#[test]
#[ignore = "writes the documentation screenshot, using this machine's fonts"]
fn screenshot() -> TestResult {
    let reply = "Three things changed since the last tag:\n\n\
        - The parser accepts **trailing commas**\n\
        - `--quiet` also hides warnings\n\
        - Start-up is about twice as fast\n\n\
        To compare it yourself:\n\n\
        ```\ngit log --oneline v1.2..HEAD\nmake bench\n```\n\n\
        Want me to draft the release notes?";
    let h = Harness::start("shot", "", reply)?;
    let resized = h
        .srv
        .lock()
        .is_ok_and(|mut g| g.state_mut().resize_output_scaled(1280, 1360, 2));
    assert!(resized);
    h.open()?;
    h.type_text("what is new")?;
    h.key(ENTER)?;
    assert!(wait_until(|| h.shows_reply()));
    thread::sleep(Duration::from_millis(500));
    let guard = h.srv.lock().map_err(|_| "compositor mutex poisoned")?;
    let shot = guard.chat_panel_buffer().ok_or("the panel is open")?;
    let clear = shot.get_pixel(0, 0).ok_or("an empty panel")?;
    let mut image = Framebuffer::new(shot.width, shot.height, clear);
    image.blit_rgba(0, 0, shot.width, shot.height, &shot.rgba);
    drop(guard);
    image.write_png(std::path::Path::new(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../docs/screenshots/trellis-chat-panel.png"
    )))?;
    Ok(())
}
