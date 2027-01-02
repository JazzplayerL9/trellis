//! Isolated real-Wayland E2E tests for the `Super+N` quick-note popup.
//!
//! Each test boots an in-process headless `trellis-comp` in a throwaway directory, maps a
//! "game" window, presses `Super+N` through the compositor's real keybind path (which spawns
//! the freshly built `trellis-shell --note` against the private socket), types through the
//! compositor's `wl_keyboard`, and checks what a fake `trellis-workshop` (a temp shell script
//! named by `workshop.note_command`) received. Nothing touches the host session (Rule #7).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use trellis_comp::{
    ActionOutcome, HeadlessWaylandServer, KeyModifiers, KeySymbol, NOTE_POPUP_APP_ID,
    NewWindowSpec, NoteTarget, WindowKind,
};
use trellis_proto::TrellisConfig;

use trellis_test_support::scratch::ScratchDir;

#[path = "../../trellis-comp/tests/clipboard_support/mod.rs"]
mod clipboard_support;

type TestResult = Result<(), Box<dyn std::error::Error>>;
type Shared = Arc<Mutex<HeadlessWaylandServer>>;

const SHIFT: u32 = 42;
const CTRL: u32 = 29;

/// A running headless compositor with a "game" window focused and a fake workshop.
struct Harness {
    dir: PathBuf,
    srv: Shared,
    stop: Arc<AtomicBool>,
    pump: Option<JoinHandle<()>>,
    game_id: u64,
}

impl Harness {
    fn start(label: &str) -> Result<Self, Box<dyn std::error::Error>> {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir = std::env::temp_dir().join(format!(
            "trellis-note-e2e-{label}-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir)?;

        // Records its argv NUL-separated, written atomically so the test never reads half. With
        // `--ask` it does not know the project while there is a file `ask`.
        let script = dir.join("fake-workshop.sh");
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\ncase \"$*\" in *--ask*) if [ -e '{ask}' ]; then\n\
                 printf 'which project?\\n/p/lamp\\n/p/game\\n'; mv '{ask}' '{ask}ed'; exit; fi;; esac\n\
                 printf '%s\\0' \"$@\" > '{out}.tmp' && mv '{out}.tmp' '{out}'\n",
                out = dir.join("argv.bin").display(),
                ask = dir.join("ask").display()
            ),
        )?;
        let mut perms = std::fs::metadata(&script)?.permissions();
        std::os::unix::fs::PermissionsExt::set_mode(&mut perms, 0o755);
        std::fs::set_permissions(&script, perms)?;

        let mut cfg = TrellisConfig::default();
        cfg.workshop.note_command = script.to_string_lossy().into_owned();
        let mut server =
            HeadlessWaylandServer::bind_in_dir(&dir, "wayland-trellis-note-0", cfg, 1280, 720)?;
        server.set_note_popup_program(env!("CARGO_BIN_EXE_trellis-shell"));

        // `editor` maps first so "first tiled window" and "previously focused" differ.
        let core = &mut server.state_mut().core;
        let _editor = core.map_window(spec("editor", "notes.txt"));
        let game_id = core.map_window(spec("game", "Floaty Jumper"));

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
            game_id,
        })
    }

    fn argv_path(&self) -> PathBuf {
        self.dir.join("argv.bin")
    }

    fn press(
        &self,
        mods: KeyModifiers,
        key: KeySymbol,
    ) -> Result<Option<ActionOutcome>, Box<dyn std::error::Error>> {
        let mut guard = self.srv.lock().map_err(|_| "compositor mutex poisoned")?;
        Ok(guard.simulate_key(mods, key)?)
    }

    fn tap(&self, code: u32, shifted: bool) -> TestResult {
        let mut guard = self.srv.lock().map_err(|_| "compositor mutex poisoned")?;
        if shifted {
            guard.inject_evdev_key(SHIFT, true)?;
        }
        guard.inject_evdev_key(code, true)?;
        guard.inject_evdev_key(code, false)?;
        if shifted {
            guard.inject_evdev_key(SHIFT, false)?;
        }
        drop(guard);
        thread::sleep(Duration::from_millis(4));
        Ok(())
    }

    fn type_text(&self, text: &str) -> TestResult {
        for ch in text.chars() {
            let (code, shifted) = us_evdev(ch).ok_or_else(|| format!("no evdev for {ch:?}"))?;
            self.tap(code, shifted)?;
        }
        Ok(())
    }

    fn focused(&self) -> Option<(u64, String)> {
        let wm = self.srv.lock().ok()?.wm_state();
        let id = wm.focused_window_id?;
        let app = wm.windows.iter().find(|w| w.id == id)?.app_id.clone();
        Some((id, app))
    }

    fn popup_count(&self) -> usize {
        self.srv.lock().map_or(usize::MAX, |g| {
            g.wm_state()
                .windows
                .iter()
                .filter(|w| w.app_id == NOTE_POPUP_APP_ID)
                .count()
        })
    }

    /// Presses `Super+N`, checks the captured target, and waits for the popup to take focus.
    fn open_popup(&self) -> TestResult {
        let outcome = self.press(KeyModifiers::SUPER, KeySymbol::Letter('n'))?;
        assert_eq!(
            outcome,
            Some(ActionOutcome::NotePopupRequested(Some(NoteTarget {
                window_id: self.game_id,
                title: "Floaty Jumper".to_owned(),
            }))),
            "the id is captured from the window focused before the popup"
        );
        let up = wait_until(Duration::from_secs(10), || {
            self.focused()
                .is_some_and(|(_, app)| app == NOTE_POPUP_APP_ID)
        });
        assert!(up, "popup never mapped and took focus");
        // Let the first configure/commit round settle before typing.
        thread::sleep(Duration::from_millis(250));
        Ok(())
    }

    fn wait_popup_gone_and_focus_back(&self) -> bool {
        wait_until(Duration::from_secs(5), || {
            self.popup_count() == 0 && self.focused().is_some_and(|(id, _)| id == self.game_id)
        })
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(handle) = self.pump.take() {
            let _ = handle.join();
        }
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn spec(app_id: &str, title: &str) -> NewWindowSpec {
    NewWindowSpec {
        app_id: app_id.to_owned(),
        title: title.to_owned(),
        initial_size: (640, 480),
        kind: WindowKind::Normal,
        parent_terminal_id: None,
    }
}

/// US-QWERTY evdev code (and whether Shift is needed) for the characters the tests type.
const fn us_evdev(ch: char) -> Option<(u32, bool)> {
    let code = match ch {
        'a' | 'A' => 30,
        'b' => 48,
        'c' => 46,
        'e' => 18,
        'f' => 33,
        'j' => 36,
        'l' => 38,
        'm' => 50,
        'o' => 24,
        'p' => 25,
        'r' => 19,
        's' => 31,
        't' => 20,
        'u' => 22,
        'x' => 45,
        'y' => 21,
        ' ' => 57,
        '-' => 12,
        '\'' | '"' => 40,
        '\n' => 28,
        _ => return None,
    };
    Some((code, matches!(ch, '"' | 'A')))
}

fn wait_until<F: FnMut() -> bool>(timeout: Duration, mut pred: F) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if pred() {
            return true;
        }
        thread::sleep(Duration::from_millis(15));
    }
    pred()
}

fn read_argv(path: &Path) -> Option<Vec<String>> {
    let raw = std::fs::read(path).ok()?;
    let text = String::from_utf8(raw).ok()?;
    let body = text.strip_suffix('\0')?;
    Some(body.split('\0').map(str::to_owned).collect())
}

#[test]
fn super_n_note_reaches_the_workshop_with_the_previous_window_id() -> TestResult {
    let h = Harness::start("submit")?;
    h.open_popup()?;

    let remark = "-x \"jump\" feels floaty";
    h.type_text(remark)?;
    h.type_text("\n")?;

    let got = wait_until(Duration::from_secs(5), || h.argv_path().exists());
    assert!(got, "fake trellis-workshop was never run");
    assert_eq!(
        read_argv(&h.argv_path()),
        Some(vec![
            "note".to_owned(),
            "--keep".to_owned(),
            "--ask".to_owned(),
            "--window-id".to_owned(),
            h.game_id.to_string(),
            "--".to_owned(),
            remark.to_owned(),
        ])
    );
    assert!(
        h.wait_popup_gone_and_focus_back(),
        "popup must close and hand focus back to the game, got {:?}",
        h.focused()
    );
    Ok(())
}

#[test]
fn a_note_without_a_project_asks_for_one() -> TestResult {
    let h = Harness::start("ask")?;
    std::fs::write(h.dir.join("ask"), "")?;
    h.open_popup()?;
    h.type_text("jump\n")?;
    let asked = wait_until(Duration::from_secs(5), || h.dir.join("asked").exists());
    assert!(asked, "the workshop was not asked");
    thread::sleep(Duration::from_millis(400));
    assert_eq!(h.popup_count(), 1, "the popup asks");
    assert!(!h.argv_path().exists(), "nothing is filed yet");
    h.tap(108, false)?; // Down
    h.type_text("\n")?;
    let got = wait_until(Duration::from_secs(5), || h.argv_path().exists());
    assert!(got, "the answer was not used");
    let id = h.game_id.to_string();
    let expected = [
        "note",
        "--keep",
        "--project",
        "/p/game",
        "--window-id",
        &id,
        "--",
        "jump",
    ];
    assert_eq!(
        read_argv(&h.argv_path()),
        Some(expected.map(str::to_owned).to_vec())
    );
    assert!(h.wait_popup_gone_and_focus_back(), "{:?}", h.focused());
    Ok(())
}

#[test]
fn empty_enter_does_nothing_and_escape_cancels_without_running_the_workshop() -> TestResult {
    let h = Harness::start("cancel")?;
    h.open_popup()?;

    h.type_text("   \n")?;
    thread::sleep(Duration::from_millis(400));
    assert_eq!(h.popup_count(), 1, "blank Enter keeps the popup open");
    assert!(
        !h.argv_path().exists(),
        "blank Enter must not run the workshop"
    );

    h.type_text("abc")?;
    h.tap(1, false)?; // Escape
    assert!(
        h.wait_popup_gone_and_focus_back(),
        "Escape closes the popup"
    );
    thread::sleep(Duration::from_millis(300));
    assert!(!h.argv_path().exists(), "Escape must not run the workshop");
    Ok(())
}

#[test]
fn privacy_blackout_refuses_super_n_and_closes_an_open_popup() -> TestResult {
    let h = Harness::start("blackout")?;

    // A popup already open when blackout starts is closed without submitting.
    h.open_popup()?;
    h.type_text("secret")?;
    let on = h.press(KeyModifiers::SUPER_SHIFT, KeySymbol::Letter('p'))?;
    assert!(matches!(on, Some(ActionOutcome::PrivacyChanged(p)) if p.active));
    assert!(
        h.wait_popup_gone_and_focus_back(),
        "blackout must close the open popup"
    );

    // While blacked out, Super+N does nothing at all.
    let refused = h.press(KeyModifiers::SUPER, KeySymbol::Letter('n'))?;
    assert_eq!(refused, Some(ActionOutcome::NoOp));
    thread::sleep(Duration::from_millis(600));
    assert_eq!(h.popup_count(), 0, "no popup may appear during blackout");
    assert!(!h.argv_path().exists(), "nothing reaches the workshop");
    Ok(())
}

#[test]
fn a_key_that_is_held_repeats() -> TestResult {
    let h = Harness::start("repeat")?;
    h.open_popup()?;
    let key = |code, down| -> TestResult {
        let mut guard = h.srv.lock().map_err(|_| "compositor mutex poisoned")?;
        Ok(guard.inject_evdev_key(code, down)?)
    };
    key(30, true)?;
    thread::sleep(Duration::from_millis(900));
    key(30, false)?;
    thread::sleep(Duration::from_millis(150));
    h.type_text("x\n")?;
    assert!(wait_until(Duration::from_secs(5), || h
        .argv_path()
        .exists()));
    let argv = read_argv(&h.argv_path()).ok_or("no arguments")?;
    let note = argv.last().ok_or("no note")?;
    let held = note.strip_suffix('x').ok_or("no x at the end")?;
    // 400 ms until the first repeat, then 25 a second.
    assert!(held.len() > 4 && held.chars().all(|c| c == 'a'), "{note}");
    Ok(())
}

/// What a note is when `copied` is on the clipboard and Ctrl+V and Enter are pressed.
fn note_from_clipboard(
    name: &str,
    copied: &[(&str, &str)],
) -> Result<Option<String>, Box<dyn std::error::Error>> {
    let dir = ScratchDir::new(name)?;
    let (script, out) = (dir.join("workshop"), dir.join("argv"));
    let show = format!(
        "#!/bin/sh\nprintf '%s\\0' \"$@\" > '{0}.tmp'\nmv '{0}.tmp' '{0}'\n",
        out.display()
    );
    trellis_test_support::install_executable(&script, show.as_bytes())?;
    let config = format!("[workshop]\nnote_command = \"{}\"\n", script.display());
    let mut desktop = clipboard_support::Desktop::start_with(name, &config)?;
    desktop
        .server
        .set_note_popup_program(env!("CARGO_BIN_EXE_trellis-shell"));
    let mut editor = desktop.open()?;
    desktop.copy(&mut editor, copied)?;
    let _ = desktop
        .server
        .simulate_key(KeyModifiers::SUPER, KeySymbol::Letter('n'))?;
    let _ = desktop.work(&mut editor, Duration::from_secs(10), |desktop, _| {
        let wm = desktop.server.wm_state();
        let popup = wm.windows.iter().find(|w| w.app_id == NOTE_POPUP_APP_ID);
        popup.is_some_and(|popup| Some(popup.id) == wm.focused_window_id)
    })?;
    for (codes, wait) in [(&[CTRL, 47][..], 400), (&[28][..], 700)] {
        for code in codes {
            desktop.server.inject_evdev_key(*code, true)?;
        }
        for code in codes.iter().rev() {
            desktop.server.inject_evdev_key(*code, false)?;
        }
        let _ = desktop.work(&mut editor, Duration::from_millis(wait), |_, _| false)?;
    }
    Ok(read_argv(&out).and_then(|argv| argv.last().cloned()))
}

#[test]
fn ctrl_v_pastes_the_clipboard_as_one_line() -> TestResult {
    use clipboard_support::{HINT, TEXT};
    let note = note_from_clipboard("note-paste", &[(TEXT, "it says:\n\tno such file\n")])?;
    assert_eq!(note.as_deref(), Some("it says: no such file"));
    let secret = note_from_clipboard("note-secret", &[(TEXT, "hunter2"), (HINT, "secret")])?;
    assert_eq!(secret, None, "a password was pasted");
    Ok(())
}
