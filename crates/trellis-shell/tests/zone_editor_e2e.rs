//! End-to-end tests of the editor for zones: the real `trellis-shell --zones`, started by an
//! in-process headless compositor ([`power_support`]).

mod power_support;

use std::thread;
use std::time::Duration;

use smithay::backend::input::ButtonState;
use trellis_comp::headless_render::Framebuffer;
use trellis_comp::{ActionOutcome, HeadlessWaylandServer, KeyModifiers, KeySymbol};
use trellis_proto::LayoutId;
use trellis_proto::layout_request::{LayoutChange, LayoutRequest, layout_request_path};
use trellis_proto::runtime_paths::write_private_atomic;

use power_support::{BTN_LEFT, ENTER, ESCAPE, Harness, SCREEN_W, TestResult, wait_until};

const KEY_H: u32 = 35;

fn picture(h: &Harness) -> Option<Vec<u8>> {
    Some(h.srv.lock().ok()?.zone_editor_buffer()?.rgba.clone())
}

fn is_open(h: &Harness) -> bool {
    h.srv.lock().is_ok_and(|srv| srv.zone_editor_open())
}

fn gone(h: &Harness) -> bool {
    wait_until(|| !is_open(h) && picture(h).is_none())
}

fn press(h: &Harness) -> TestResult {
    let key = KeySymbol::Letter('z');
    let outcome = h.server()?.simulate_key(KeyModifiers::SUPER_SHIFT, key)?;
    assert_eq!(outcome, Some(ActionOutcome::ZoneEditorRequested));
    Ok(())
}

fn appeared(h: &Harness) -> TestResult<Vec<u8>> {
    assert!(wait_until(|| picture(h).is_some()), "it never appeared");
    // Let it get the keyboard.
    thread::sleep(Duration::from_millis(100));
    Ok(picture(h).ok_or("no picture")?)
}

/// Waits until the picture is another one than `before`.
fn changed(h: &Harness, before: &[u8]) -> TestResult<Vec<u8>> {
    let other = || picture(h).filter(|now| now != before);
    assert!(wait_until(|| other().is_some()), "nothing changed");
    Ok(other().ok_or("no picture")?)
}

fn layout(h: &Harness) -> Option<LayoutId> {
    let wm = h.srv.lock().ok()?.wm_state();
    Some(wm.outputs.first()?.layout)
}

#[test]
fn zones_are_cut_dragged_saved_and_used() -> TestResult {
    let h = Harness::start("zones")?;
    let layouts = h.file("trellis/layouts");
    h.server()?.enable_layout_folder(layouts.clone());
    press(&h)?;
    let first = appeared(&h)?;
    h.tap(KEY_H)?;
    let cut = changed(&h, &first)?;
    // The border between the first and the second column, to the middle of the screen's left half.
    let at = |percent: u32| (f64::from(SCREEN_W * percent / 100), 300.0);
    let (from, to) = (at(25), at(40));
    h.server()?.handle_pointer_absolute(from.0, from.1)?;
    h.server()?
        .handle_pointer_button(BTN_LEFT, ButtonState::Pressed)?;
    h.server()?.handle_pointer_absolute(to.0, to.1)?;
    h.server()?
        .handle_pointer_button(BTN_LEFT, ButtonState::Released)?;
    let _ = changed(&h, &cut)?;
    thread::sleep(Duration::from_millis(100));
    assert!(!layouts.exists(), "nothing is written before");
    h.tap(ENTER)?;
    assert!(gone(&h), "saved");
    let text = std::fs::read_to_string(layouts.join("my_zones.toml"))?;
    assert_eq!(text.matches("[[zone]]").count(), 4);
    assert_eq!(text.matches("w = 40").count(), 2, "both halves: {text}");
    assert!(text.contains("h = 50"), "{text}");
    let own = LayoutId::literal("my_zones");
    assert!(wait_until(|| layout(&h) == Some(own)), "it is used");
    Ok(())
}

#[test]
fn it_closes_in_every_way_and_the_bar_can_open_it() -> TestResult {
    let h = Harness::start("zones-close")?;
    press(&h)?;
    let _ = appeared(&h)?;
    press(&h)?;
    assert!(gone(&h), "the shortcut again");

    let output = h.server()?.wm_state().focused_output.ok_or("no output")?;
    let request = LayoutRequest {
        change: LayoutChange::EditZones,
        output,
    };
    let path = layout_request_path(&h.file(""));
    write_private_atomic(&path, request.encode().as_bytes())?;
    let _ = appeared(&h)?;
    h.tap(ESCAPE)?;
    assert!(gone(&h), "Escape");

    press(&h)?;
    let _ = appeared(&h)?;
    h.server()?
        .simulate_key(KeyModifiers::SUPER, KeySymbol::Digit(2))?;
    assert!(gone(&h), "another shortcut");

    press(&h)?;
    let _ = appeared(&h)?;
    let locker = h.lock()?;
    assert!(gone(&h), "the lock screen");
    let key = KeySymbol::Letter('z');
    let _ = h.server()?.simulate_key(KeyModifiers::SUPER_SHIFT, key)?;
    assert!(!is_open(&h), "not over it");
    h.tap(power_support::KEY_A)?;
    h.tap(ENTER)?;
    let _ = locker.join();
    assert!(!h.file("trellis/layouts").exists());
    Ok(())
}

/// `ZONES_PNG=PREFIX`: pictures to look at.
#[test]
#[ignore = "writes pictures, using this machine's fonts"]
fn pictures() -> TestResult {
    let target = std::env::var("ZONES_PNG")?;
    for (name, size) in [
        ("full", (1920, 1200, 1)),
        ("double", (3000, 2000, 2)),
        ("small", (800, 600, 1)),
    ] {
        let h = Harness::start(name)?;
        let resized = |srv: &mut HeadlessWaylandServer| {
            srv.state_mut().resize_output_scaled(size.0, size.1, size.2)
        };
        let _ = resized(&mut *h.server()?);
        press(&h)?;
        let first = appeared(&h)?;
        h.tap(KEY_H)?;
        let _ = changed(&h, &first)?;
        let wide = f64::from(size.0 / size.2);
        h.server()?.handle_pointer_absolute(wide * 0.75, 200.0)?;
        thread::sleep(Duration::from_millis(400));
        let shown = h.server()?.zone_editor_buffer().cloned().ok_or("none")?;
        let blue = trellis_proto::config::RgbaColor::parse_hex("blue", "#5080c0")?;
        let mut image = Framebuffer::new(shown.width, shown.height, blue);
        image.blit_rgba(0, 0, shown.width, shown.height, &shown.rgba);
        image.write_png(std::path::Path::new(&format!("{target}-{name}.png")))?;
    }
    Ok(())
}
