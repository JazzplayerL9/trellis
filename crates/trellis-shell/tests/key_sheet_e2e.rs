//! End-to-end tests of the list of shortcuts: the real `trellis-shell --keys`, started by an
//! in-process headless compositor ([`power_support`]).

mod power_support;

use std::thread;
use std::time::{Duration, Instant};

use smithay::backend::input::AxisSource;
use trellis_comp::headless_render::Framebuffer;
use trellis_comp::scroll::{Scroll, ScrollStep};
use trellis_comp::{ActionOutcome, KeyModifiers, KeySymbol};
use trellis_proto::TrellisConfig;
use trellis_proto::key_sheet::decode;
use trellis_proto::layout_request::{LayoutChange, LayoutRequest, layout_request_path};
use trellis_proto::runtime_paths::write_private_atomic;

use power_support::{ESCAPE, Harness, KEY_A, TestResult, wait_until};

const BACKSPACE: u32 = 14;
const HOME: u32 = 102;
const PAGE_UP: u32 = 104;
const END: u32 = 107;
const PAGE_DOWN: u32 = 109;
const S: KeySymbol = KeySymbol::Letter('s');

fn is_open(h: &Harness) -> bool {
    h.srv.lock().is_ok_and(|srv| srv.key_sheet_open())
}

/// What is on screen.
fn picture(h: &Harness) -> Option<Vec<u8>> {
    Some(h.srv.lock().ok()?.key_sheet_buffer()?.rgba.clone())
}

fn press(h: &Harness, key: KeySymbol) -> TestResult {
    let outcome = h.server()?.simulate_key(KeyModifiers::SUPER, key)?;
    assert_eq!(outcome, Some(ActionOutcome::KeySheetRequested));
    Ok(())
}

/// Presses `Super` + `key` and waits for the list. Returns its picture.
fn open(h: &Harness, key: KeySymbol) -> TestResult<Vec<u8>> {
    assert!(wait_until(|| !is_open(h) && picture(h).is_none()));
    press(h, key)?;
    assert!(wait_until(|| picture(h).is_some()), "it never appeared");
    // Let it get the keyboard.
    thread::sleep(Duration::from_millis(100));
    Ok(picture(h).ok_or("no picture")?)
}

fn gone(h: &Harness) -> bool {
    wait_until(|| !is_open(h) && picture(h).is_none())
}

/// Waits until the picture is another one than `before`, and returns it.
fn changed(h: &Harness, before: &[u8]) -> TestResult<Vec<u8>> {
    let other = || picture(h).filter(|now| now != before);
    assert!(wait_until(|| other().is_some()), "nothing changed");
    Ok(other().ok_or("no picture")?)
}

/// The middle of the screen, and a corner.
const INSIDE: (f64, f64) = (640.0, 360.0);
const OUTSIDE: (f64, f64) = (3.0, 717.0);

#[test]
fn both_shortcuts_open_it_and_it_closes_in_every_way() -> TestResult {
    let h = Harness::start("keys")?;
    for (first, second) in [(S, KeySymbol::Function(1)), (KeySymbol::Function(1), S)] {
        let _ = open(&h, first)?;
        press(&h, second)?;
        assert!(gone(&h), "the shortcut again");
    }
    let _ = open(&h, S)?;
    h.tap(ESCAPE)?;
    assert!(gone(&h), "Escape");

    let _ = open(&h, S)?;
    h.server()?.handle_pointer_absolute(INSIDE.0, INSIDE.1)?;
    h.click()?;
    thread::sleep(Duration::from_millis(200));
    assert!(is_open(&h), "a click on it does nothing");
    h.server()?.handle_pointer_absolute(OUTSIDE.0, OUTSIDE.1)?;
    h.click()?;
    assert!(gone(&h), "a click outside");
    Ok(())
}

#[test]
fn the_bar_can_open_it() -> TestResult {
    let h = Harness::start("keys-bar")?;
    let output = h.server()?.wm_state().focused_output.ok_or("no output")?;
    let request = LayoutRequest {
        change: LayoutChange::ShowKeys,
        output,
    };
    let path = layout_request_path(&h.file(""));
    write_private_atomic(&path, request.encode().as_bytes())?;
    assert!(wait_until(|| picture(&h).is_some()), "it never appeared");
    thread::sleep(Duration::from_millis(100));
    h.tap(ESCAPE)?;
    assert!(gone(&h), "Escape");
    Ok(())
}

#[test]
fn typing_filters_at_once_and_deleting_brings_everything_back() -> TestResult {
    let h = Harness::start("filter")?;
    let all = open(&h, S)?;
    h.tap(KEY_A)?;
    // Not only the words typed: the end of the list is gone.
    let end = |picture: &[u8]| picture.get(picture.len() / 2..).map(<[u8]>::to_vec);
    let shorter = || picture(&h).is_some_and(|now| end(&now) != end(&all));
    assert!(wait_until(shorter), "the list is the same");
    let some = picture(&h).ok_or("no picture")?;
    h.tap(BACKSPACE)?;
    let back = changed(&h, &some)?;
    assert!(back == all, "the same picture as before");
    assert!(is_open(&h));
    Ok(())
}

#[test]
fn on_a_small_screen_it_scrolls_with_wheel_and_keys() -> TestResult {
    let h = Harness::start("small")?;
    assert!(h.server()?.state_mut().resize_output_scaled(640, 400, 1));
    let top = open(&h, S)?;
    h.tap(PAGE_DOWN)?;
    let paged = changed(&h, &top)?;
    h.tap(END)?;
    let end = changed(&h, &paged)?;
    h.tap(PAGE_UP)?;
    let _ = changed(&h, &end)?;
    h.tap(HOME)?;
    assert!(wait_until(|| picture(&h).as_ref() == Some(&top)), "the top");

    h.server()?.handle_pointer_absolute(320.0, 200.0)?;
    let click = Scroll {
        source: AxisSource::Wheel,
        horizontal: ScrollStep::default(),
        vertical: ScrollStep {
            pixels: Some(15.0),
            v120: Some(120.0),
        },
    };
    h.server()?.handle_pointer_axis(&click)?;
    let _ = changed(&h, &top)?;
    Ok(())
}

#[test]
fn never_on_the_lock_screen_nor_over_the_power_menu_but_in_blackout() -> TestResult {
    let h = Harness::start("where")?;
    let _ = h
        .server()?
        .simulate_key(KeyModifiers::SUPER_SHIFT, KeySymbol::Letter('p'))?;
    assert!(h.server()?.state().core.privacy_gate().state().active);
    let _ = open(&h, S)?;

    let locker = h.lock()?;
    assert!(gone(&h), "locking closes it");
    let chord = h.server()?.simulate_key(KeyModifiers::SUPER, S)?;
    assert_eq!(chord, None);
    assert!(!is_open(&h));
    h.unlock(locker)?;

    let _ = open(&h, S)?;
    h.open()?;
    assert!(gone(&h), "the power menu takes its place");
    press(&h, S)?;
    assert!(!is_open(&h));
    assert!(h.is_open(), "and stays");
    Ok(())
}

#[test]
fn another_shortcut_closes_it_and_runs() -> TestResult {
    let h = Harness::start("other")?;
    let _ = open(&h, S)?;
    let _ = h
        .server()?
        .simulate_key(KeyModifiers::SUPER, KeySymbol::Digit(3))?;
    assert!(gone(&h));
    let tags = h.server()?.state().core.primary_output_view().0;
    assert_eq!(tags, 1 << 2, "tag 3 is shown");
    Ok(())
}

#[test]
fn it_is_given_the_table_in_effect_and_closes_when_that_changes() -> TestResult {
    let h = Harness::with_menu("given", "cat > \"$XDG_RUNTIME_DIR/given\"\nexec sleep 60")?;
    press(&h, S)?;
    let given = || decode(&std::fs::read_to_string(h.file("given")).ok()?);
    assert!(wait_until(|| given().is_some()), "it got no list");
    let before = h.server()?.key_sheet();
    assert_eq!(given(), Some(before.clone()));

    // Settings that change no shortcut leave it alone.
    let mut config = TrellisConfig::default();
    config.theme.border_px += 1;
    h.server()?.state_mut().apply_config(config.clone())?;
    thread::sleep(Duration::from_millis(100));
    assert!(is_open(&h));
    config.launcher.command = Some(vec!["/usr/bin/fuzzel".to_owned()]);
    h.server()?.state_mut().apply_config(config)?;
    let applied = Instant::now();
    assert!(wait_until(|| !is_open(&h)), "what it shows is out of date");
    // Not because it never appeared, which ends it as well, but later.
    assert!(applied.elapsed() < Duration::from_secs(3));

    let _ = std::fs::remove_file(h.file("given"));
    press(&h, S)?;
    assert!(wait_until(|| given().is_some()));
    let after = given().ok_or("no list")?;
    assert_ne!(after, before);
    let lines = || after.groups.iter().flat_map(|group| &group.lines);
    assert!(lines().any(|line| line.text == "Launcher (fuzzel)"));
    // It hangs and shows nothing; the shortcut still ends it.
    press(&h, S)?;
    assert!(!is_open(&h));
    Ok(())
}

/// Writes the window as it looks with this machine's fonts to `$KEY_SHEET_PNG`-`NAME`.png:
/// `cargo test -p trellis-shell --test key_sheet_e2e -- --ignored pictures`.
#[test]
#[ignore = "writes pictures, using this machine's fonts"]
fn pictures() -> TestResult {
    let target = std::env::var("KEY_SHEET_PNG")?;
    for (name, size, typed) in [
        ("full", (1920, 1200, 1), &[][..]),
        ("double", (2880, 1800, 2), &[]),
        ("small", (800, 600, 1), &[]),
        ("filter", (1280, 720, 1), &[20, 30, 34]),
    ] {
        let h = Harness::start(name)?;
        let resized = |srv: &mut trellis_comp::HeadlessWaylandServer| {
            srv.state_mut().resize_output_scaled(size.0, size.1, size.2)
        };
        let _ = resized(&mut *h.server()?);
        let _ = open(&h, S)?;
        for code in typed {
            h.tap(*code)?;
        }
        thread::sleep(Duration::from_millis(300));
        let shown = h.server()?.key_sheet_buffer().cloned().ok_or("no list")?;
        let grey = trellis_proto::config::RgbaColor::parse_hex("grey", "#404850")?;
        let mut image = Framebuffer::new(shown.width, shown.height, grey);
        image.blit_rgba(0, 0, shown.width, shown.height, &shown.rgba);
        image.write_png(std::path::Path::new(&format!("{target}-{name}.png")))?;
    }
    Ok(())
}
