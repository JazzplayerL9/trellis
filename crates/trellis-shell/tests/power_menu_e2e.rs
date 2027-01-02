//! End-to-end tests of the power menu: the real `trellis-shell --power-menu` against an
//! in-process headless compositor, with a stand-in logind on a private D-Bus
//! ([`power_support`]).

mod power_support;

use std::thread;
use std::time::{Duration, Instant};

use trellis_comp::headless_render::Framebuffer;
use trellis_comp::{ActionOutcome, KeyModifiers, KeySymbol};
use trellis_proto::power_menu::PowerAction;

use power_support::{DOWN, ENTER, ESCAPE, Editor, Harness, SCREEN_H, TestResult, wait_until};

#[test]
fn escape_cancels_and_enter_by_accident_only_locks() -> TestResult {
    let h = Harness::start("first")?;
    // A pointer resting where "Shut down" will appear selects nothing.
    h.server()?.handle_pointer_absolute(640.0, 400.0)?;
    h.open()?;
    h.tap(ESCAPE)?;
    assert!(wait_until(|| !h.is_open()), "Escape closes it");
    assert!(!h.lock_was_asked());

    // Privacy Blackout does not take the power menu away.
    let toggled = h
        .server()?
        .simulate_key(KeyModifiers::SUPER_SHIFT, KeySymbol::Letter('p'))?;
    assert!(matches!(toggled, Some(ActionOutcome::PrivacyChanged(p)) if p.active));
    h.open()?;
    // The menu hears of the resting pointer now; that alone is no choice.
    h.server()?.handle_pointer_absolute(640.0, 400.0)?;
    thread::sleep(Duration::from_millis(50));
    h.tap(ENTER)?;
    assert!(wait_until(|| h.lock_was_asked()), "Lock is selected first");
    assert!(wait_until(|| !h.is_open()));
    assert!(h.no_calls_for(Duration::from_millis(200)));
    Ok(())
}

#[test]
fn closing_programs_takes_a_second_answer() -> TestResult {
    let h = Harness::start("ask")?;
    let mut editor = Editor::open(&h)?;
    for (action, call) in [
        (PowerAction::Restart, "Reboot"),
        (PowerAction::ShutDown, "PowerOff"),
    ] {
        let before = h.logind.power_calls().len();
        h.open()?;
        h.pick_and_be_asked(action)?;
        // Enter again, by accident: that is Cancel.
        h.tap(ENTER)?;
        assert!(wait_until(|| !h.is_open()));
        thread::sleep(Duration::from_millis(200));
        assert_eq!(h.logind.power_calls().len(), before, "nothing ran");

        h.open()?;
        h.pick_and_be_asked(action)?;
        h.tap(DOWN)?;
        h.tap(ENTER)?;
        assert!(wait_until(|| h.logind.power_calls().len() > before));
        assert_eq!(
            h.logind.power_calls().get(before..),
            Some(&[call.to_owned()][..])
        );
        assert!(wait_until(|| !h.is_open()));
    }
    editor.stays()?;
    Ok(())
}

#[test]
fn log_out_is_left_to_the_session_and_asks_too() -> TestResult {
    let h = Harness::start("logout")?;
    let mut editor = Editor::open(&h)?;
    h.open()?;
    h.pick_and_be_asked(PowerAction::LogOut)?;
    assert!(!h.server()?.take_log_out_request(), "not before the answer");
    h.tap(DOWN)?;
    h.tap(ENTER)?;
    assert!(wait_until(|| h
        .srv
        .lock()
        .is_ok_and(|mut srv| srv.take_log_out_request())));
    assert!(!h.server()?.take_log_out_request(), "only once");
    assert_eq!(h.logind.power_calls(), Vec::<String>::new());
    editor.stays()?;
    Ok(())
}

fn press_log_out(h: &Harness) -> TestResult {
    let outcome = h
        .server()?
        .simulate_key(KeyModifiers::SUPER_SHIFT, KeySymbol::Letter('e'))?;
    assert_eq!(outcome, Some(ActionOutcome::ExitRequested));
    Ok(())
}

fn logs_out(h: &Harness) -> bool {
    h.srv.lock().is_ok_and(|mut srv| srv.take_log_out_request())
}

#[test]
fn the_log_out_keys_ask_first_and_pressed_again_say_yes() -> TestResult {
    let h = Harness::start("keys")?;
    // Nothing to lose, nothing to ask.
    press_log_out(&h)?;
    assert!(wait_until(|| logs_out(&h)));
    assert!(!h.is_open());

    let mut editor = Editor::open(&h)?;
    thread::sleep(Duration::from_secs(1));
    let ask = || -> TestResult {
        assert!(wait_until(|| !h.is_open() && !h.on_screen()));
        press_log_out(&h)?;
        // A key that bounces is no answer.
        press_log_out(&h)?;
        assert!(wait_until(
            || h.asks() == Some(PowerAction::LogOut) && h.on_screen()
        ));
        assert!(!logs_out(&h));
        // Let it get the keyboard.
        thread::sleep(Duration::from_millis(800));
        Ok(())
    };
    ask()?;
    h.tap(ENTER)?;
    assert!(wait_until(|| !h.is_open()), "Cancel is selected first");
    assert!(!logs_out(&h));
    // After a no they ask again.
    ask()?;
    press_log_out(&h)?;
    assert!(wait_until(|| logs_out(&h)));
    assert!(wait_until(|| !h.is_open()));
    editor.stays()?;
    Ok(())
}

#[test]
fn the_log_out_keys_work_without_a_menu() -> TestResult {
    let h = Harness::with_menu("keys-broken", "exit 1")?;
    let mut editor = Editor::open(&h)?;
    press_log_out(&h)?;
    thread::sleep(Duration::from_secs(1));
    assert!(!logs_out(&h), "nobody was asked");
    press_log_out(&h)?;
    assert!(wait_until(|| logs_out(&h)));
    editor.stays()?;
    Ok(())
}

#[test]
fn with_nothing_to_lose_there_is_no_question() -> TestResult {
    let h = Harness::start("empty")?;
    h.open()?;
    h.pick(PowerAction::ShutDown)?;
    assert!(wait_until(|| h.logind.power_calls() == ["PowerOff"]));
    Ok(())
}

#[test]
fn a_program_that_blocks_shutdown_is_respected() -> TestResult {
    let h = Harness::start("blocked")?;
    h.logind
        .add_inhibitor("shutdown", "Pacman", "Installing packages", "block");
    h.open()?;
    h.pick(PowerAction::Restart)?;
    assert!(h.no_calls_for(Duration::from_millis(500)));
    assert!(h.is_open() && h.on_screen(), "the menu stays and says why");
    assert_eq!(h.asks(), None);
    h.tap(ENTER)?;
    assert!(wait_until(|| !h.is_open()), "Enter closes the message");

    // logind has the last word, also when it gave no warning.
    h.logind.refuse_everything();
    h.open()?;
    h.pick(PowerAction::Sleep)?;
    let locker = h.lock()?;
    let told = || {
        h.srv
            .lock()
            .is_ok_and(|srv| srv.power_menu_notice().is_some())
    };
    assert!(wait_until(told), "a late refusal is reported");
    assert_eq!(h.logind.power_calls(), Vec::<String>::new());
    h.unlock(locker)
}

#[test]
fn sleep_waits_for_the_lock_screen() -> TestResult {
    let h = Harness::start("sleep")?;
    h.open()?;
    h.pick(PowerAction::Sleep)?;
    assert!(wait_until(|| h.lock_was_asked()), "it asks for the lock");
    assert!(
        h.no_calls_for(Duration::from_secs(1)),
        "never before the session is locked"
    );
    let locker = h.lock()?;
    assert!(wait_until(|| h.logind.power_calls() == ["Sleep"]));
    h.unlock(locker)?;
    thread::sleep(Duration::from_millis(300));
    assert_eq!(h.logind.power_calls(), ["Sleep"], "once");

    // No lock, no sleep, and the user hears about it.
    h.open()?;
    h.pick(PowerAction::Sleep)?;
    let told = || {
        h.srv
            .lock()
            .is_ok_and(|srv| srv.power_menu_notice().is_some())
    };
    // The compositor's own limit is as long as one wait.
    assert!(wait_until(told) || wait_until(told));
    assert_eq!(h.logind.power_calls(), ["Sleep"]);
    Ok(())
}

#[test]
fn pressing_again_runs_nothing() -> TestResult {
    let h = Harness::start("again")?;
    h.open()?;
    for _ in 0..3 {
        h.server()?.open_power_menu();
        thread::sleep(Duration::from_millis(500));
    }
    assert!(h.is_open() && h.on_screen(), "it answers, so it stays");
    assert!(!h.lock_was_asked());
    assert!(h.no_calls_for(Duration::from_millis(700)));
    assert!(h.is_open());
    Ok(())
}

#[test]
fn the_lock_screen_never_has_a_menu() -> TestResult {
    let h = Harness::start("locked")?;
    h.open()?;
    let locker = h.lock()?;
    assert!(wait_until(|| !h.is_open()), "locking closes it");
    h.server()?.open_power_menu();
    let chord = h
        .server()?
        .simulate_key(KeyModifiers::SUPER, KeySymbol::Escape)?;
    assert_eq!(chord, None);
    assert!(!h.is_open());
    h.unlock(locker)?;

    // Nor does a dark screen.
    h.server()?.state_mut().blank_screens();
    h.server()?.open_power_menu();
    assert!(!h.is_open());
    Ok(())
}

#[test]
fn a_menu_that_hangs_is_ended() -> TestResult {
    let h = Harness::with_menu("hang", "exec sleep 60")?;
    h.server()?.open_power_menu();
    assert!(h.is_open());
    let asked = Instant::now();
    h.server()?.open_power_menu();
    assert!(wait_until(|| !h.is_open()));
    assert!(asked.elapsed() < Duration::from_secs(4), "by the ping");
    Ok(())
}

#[test]
fn a_confirmation_nobody_asked_for_does_nothing() -> TestResult {
    let confirm = r#"{"type":"confirm","action":"restart"}"#;
    let choose = r#"{"type":"choose","action":"shut_down"}"#;
    // Confirms out of the blue, then confirms something else than it was asked about.
    let script =
        format!("echo '{confirm}'\necho '{choose}'\nread -r question\necho '{confirm}'\nsleep 1");
    let h = Harness::with_menu("forged", &script)?;
    let mut editor = Editor::open(&h)?;
    h.server()?.open_power_menu();
    assert!(wait_until(|| !h.is_open()));
    assert_eq!(h.logind.power_calls(), Vec::<String>::new());
    editor.stays()?;
    Ok(())
}

#[test]
fn the_pointer_works_and_a_double_click_picks_once() -> TestResult {
    let h = Harness::start("pointer")?;
    let mut editor = Editor::open(&h)?;
    h.open()?;
    let height = {
        let srv = h.server()?;
        srv.power_menu_buffer().ok_or("no menu")?.height
    };
    // Six rows, title first, centered on the screen; "Restart" is the fourth.
    let menu = f64::from(height);
    let y = (menu * 3.5).mul_add(1.0 / 6.0, (f64::from(SCREEN_H) - menu) / 2.0);
    h.server()?.handle_pointer_absolute(600.0, y)?;
    thread::sleep(Duration::from_millis(600));
    h.server()?.handle_pointer_absolute(640.0, y)?;
    h.click()?;
    assert!(wait_until(|| h.asks() == Some(PowerAction::Restart)));
    // The rest of the double click, wherever the answers appeared.
    thread::sleep(Duration::from_millis(60));
    for step in 0..12 {
        let y = f64::from(SCREEN_H) * f64::from(9 + step) / 30.0;
        h.server()?.handle_pointer_absolute(640.0, y)?;
        h.click()?;
    }
    assert!(h.no_calls_for(Duration::from_millis(200)));
    assert_eq!(h.asks(), Some(PowerAction::Restart), "still asking");
    editor.stays()?;
    Ok(())
}

/// Writes `docs/screenshots/trellis-power-menu.png`:
/// `cargo test -p trellis-shell --test power_menu_e2e -- --ignored screenshot`.
#[test]
#[ignore = "writes the documentation screenshot, using this machine's fonts"]
fn screenshot() -> TestResult {
    let h = Harness::start("shot")?;
    let resized = h.server()?.state_mut().resize_output_scaled(2560, 1440, 2);
    assert!(resized);
    let mut editor = Editor::open(&h)?;
    h.open()?;
    let list = h.server()?.power_menu_buffer().cloned().ok_or("no menu")?;
    h.pick_and_be_asked(PowerAction::Restart)?;
    thread::sleep(Duration::from_millis(300));
    let question = h.server()?.power_menu_buffer().cloned().ok_or("no menu")?;
    let clear = list.get_pixel(0, 0).ok_or("an empty menu")?;
    let gap = 24;
    let mut image = Framebuffer::new(
        list.width + gap + question.width,
        list.height.max(question.height),
        clear,
    );
    image.blit_rgba(0, 0, list.width, list.height, &list.rgba);
    let right = i32::try_from(list.width + gap)?;
    image.blit_rgba(right, 0, question.width, question.height, &question.rgba);
    image.write_png(std::path::Path::new(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../docs/screenshots/trellis-power-menu.png"
    )))?;
    editor.stays()?;
    Ok(())
}
