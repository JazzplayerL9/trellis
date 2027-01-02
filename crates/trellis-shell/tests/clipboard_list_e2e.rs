//! End-to-end tests of the clipboard list: the real `trellis-shell --clipboard`, started by the
//! headless compositor, with the real keeper in a thread and programs that copy and paste.

#[path = "../../trellis-comp/tests/clipboard_support/mod.rs"]
mod clipboard_support;

use std::time::Duration;

use clipboard_support::lock::Lock;
use clipboard_support::{Desktop, HINT, Keeper, Running, TEXT, TestResult, check};
use smithay::backend::input::ButtonState;
use trellis_comp::{CaptureTarget, KeyModifiers, KeySymbol};
use trellis_test_support::install_executable;

type Checked<T> = Result<T, Box<dyn std::error::Error>>;

/// Long enough for a machine that builds something meanwhile.
const WAIT: Duration = Duration::from_secs(30);
const V: KeySymbol = KeySymbol::Letter('v');

/// Evdev codes.
const ESCAPE: u32 = 1;
const ENTER: u32 = 28;
const LEFT_SHIFT: u32 = 42;
const KEY_V: u32 = 47;
const UP: u32 = 103;
const DOWN: u32 = 108;
const DELETE: u32 = 111;
const LEFT_SUPER: u32 = 125;

/// A desktop with the real window, started with the environment that the compositor gives it;
/// only the folders with the user's own settings are replaced.
fn start(name: &str, config: &str) -> Checked<(Desktop, Keeper)> {
    let mut desktop = Desktop::start_with(name, config)?;
    use_the_real_window(&mut desktop)?;
    let keeper = desktop.keeper()?;
    Ok((desktop, keeper))
}

fn use_the_real_window(desktop: &mut Desktop) -> TestResult {
    let real = env!("CARGO_BIN_EXE_trellis-shell");
    let script = format!(
        "#!/bin/sh\nunset XDG_CACHE_HOME XDG_CONFIG_HOME XDG_CONFIG_DIRS XDG_DATA_HOME \
         XDG_DATA_DIRS XDG_STATE_HOME\nHOME=\"$XDG_RUNTIME_DIR\" exec '{real}' \"$@\"\n"
    );
    let program = desktop.dir.join("list");
    install_executable(&program, script.as_bytes())?;
    desktop.server.set_clipboard_list_program(program);
    Ok(())
}

/// Copies each of `texts`, one after another, in a program that stays open.
fn copied(desktop: &mut Desktop, texts: &[&str]) -> Checked<Running> {
    let mut run = desktop.open()?;
    for text in texts {
        desktop.copy_and_wait(&mut run, &[(TEXT, text)], 1)?;
    }
    Ok(run)
}

fn picture(desktop: &Desktop) -> Option<Vec<u8>> {
    let buffer = desktop.server.clipboard_list_buffer()?;
    Some(buffer.rgba.clone())
}

/// `Super+V`, with `Super` staying down until [`let_go`].
fn tap(desktop: &mut Desktop) -> TestResult {
    let _ = desktop.server.simulate_key(KeyModifiers::SUPER, V)?;
    desktop.server.inject_evdev_key(KEY_V, false)?;
    Ok(())
}

fn let_go(desktop: &mut Desktop) -> TestResult {
    desktop.server.inject_evdev_key(LEFT_SUPER, false)?;
    Ok(())
}

/// One tap of `Super+V`; waits until the list is drawn and has the keyboard.
fn open(desktop: &mut Desktop, run: &mut Running) -> Checked<Vec<u8>> {
    tap(desktop)?;
    let_go(desktop)?;
    let shown = desktop.work(run, WAIT, |desktop, _| picture(desktop).is_some())?;
    check(shown, "the list never appeared")?;
    let _ = desktop.work(run, Duration::from_millis(100), |_, _| false)?;
    Ok(picture(desktop).ok_or("no picture")?)
}

fn press(desktop: &mut Desktop, run: &mut Running, code: u32) -> TestResult {
    desktop.server.inject_evdev_key(code, true)?;
    desktop.server.inject_evdev_key(code, false)?;
    let _ = desktop.work(run, Duration::from_millis(50), |_, _| false)?;
    Ok(())
}

/// Waits until the list is gone.
fn gone(desktop: &mut Desktop, run: &mut Running) -> TestResult {
    let gone = desktop.work(run, WAIT, |desktop, _| {
        !desktop.server.clipboard_list_open() && picture(desktop).is_none()
    })?;
    check(gone, "the list is still there")
}

/// What `run` pastes once the keeper has offered what was chosen.
fn pasted(desktop: &mut Desktop, run: &mut Running) -> Checked<String> {
    gone(desktop, run)?;
    let _ = desktop.work(run, Duration::from_millis(300), |_, _| false)?;
    desktop.paste(run, TEXT)
}

#[test]
fn one_tap_opens_it_on_the_copy_before_and_enter_takes_that() -> TestResult {
    let (mut desktop, _keeper) = start("l1", "")?;
    let mut run = copied(&mut desktop, &["one", "two", "three"])?;
    let _ = open(&mut desktop, &mut run)?;
    press(&mut desktop, &mut run, ENTER)?;
    let text = pasted(&mut desktop, &mut run)?;
    check(text == "two", &format!("took {text:?}"))?;

    // Now that is on top, and the one before it is what was current until now.
    let _ = open(&mut desktop, &mut run)?;
    press(&mut desktop, &mut run, DOWN)?;
    press(&mut desktop, &mut run, DOWN)?;
    press(&mut desktop, &mut run, UP)?;
    press(&mut desktop, &mut run, ENTER)?;
    let text = pasted(&mut desktop, &mut run)?;
    check(text == "three", &format!("took {text:?}"))?;

    // Escape changes nothing.
    let _ = open(&mut desktop, &mut run)?;
    press(&mut desktop, &mut run, DOWN)?;
    press(&mut desktop, &mut run, ESCAPE)?;
    let text = pasted(&mut desktop, &mut run)?;
    check(text == "three", "Escape took an entry")
}

#[test]
fn held_and_tapped_on_it_walks_and_letting_go_takes_at_once() -> TestResult {
    let (mut desktop, _keeper) = start("l2", "")?;
    let mut run = copied(&mut desktop, &["one", "two", "three"])?;
    // Over before the window can be there.
    tap(&mut desktop)?;
    tap(&mut desktop)?;
    let_go(&mut desktop)?;
    let text = pasted(&mut desktop, &mut run)?;
    check(text == "one", &format!("took {text:?}"))?;

    // With the window on screen, and one step too many taken back.
    tap(&mut desktop)?;
    let shown = desktop.work(&mut run, WAIT, |desktop, _| picture(desktop).is_some())?;
    check(shown, "the list never appeared")?;
    tap(&mut desktop)?;
    let _ = desktop
        .server
        .simulate_key(KeyModifiers::SUPER_SHIFT, KeySymbol::Letter('V'))?;
    let _ = desktop.work(&mut run, Duration::from_millis(200), |_, _| false)?;
    check(desktop.server.clipboard_list_open(), "closed while held")?;
    let_go(&mut desktop)?;
    let text = pasted(&mut desktop, &mut run)?;
    check(text == "three", &format!("took {text:?}"))
}

#[test]
fn enter_right_after_the_shortcut_is_the_lists_and_not_the_programs() -> TestResult {
    let (mut desktop, _keeper) = start("l3", "")?;
    let mut run = copied(&mut desktop, &["one", "two"])?;
    run.app.key = None;
    tap(&mut desktop)?;
    let_go(&mut desktop)?;
    let taken = desktop
        .server
        .simulate_key(KeyModifiers::NONE, KeySymbol::Return)?;
    check(taken.is_some(), "Enter went to the program")?;
    let text = pasted(&mut desktop, &mut run)?;
    check(text == "one", &format!("took {text:?}"))?;
    // And the next Enter is the program's again.
    let taken = desktop
        .server
        .simulate_key(KeyModifiers::NONE, KeySymbol::Return)?;
    check(taken.is_none(), "Enter is still kept back")
}

#[test]
fn typing_searches_and_delete_drops_one_or_all() -> TestResult {
    let (mut desktop, _keeper) = start("l4", "")?;
    let mut run = copied(&mut desktop, &["git status", "cargo test", "ls"])?;
    let all = open(&mut desktop, &mut run)?;
    // "gi"
    press(&mut desktop, &mut run, 34)?;
    press(&mut desktop, &mut run, 23)?;
    let changed = desktop.work(&mut run, WAIT, |desktop, _| {
        picture(desktop).is_some_and(|now| now != all)
    })?;
    check(changed, "typing changed nothing")?;
    press(&mut desktop, &mut run, ENTER)?;
    let text = pasted(&mut desktop, &mut run)?;
    check(text == "git status", &format!("took {text:?}"))?;

    // Drops "ls", the copy before; what is current stays.
    let _ = open(&mut desktop, &mut run)?;
    press(&mut desktop, &mut run, DELETE)?;
    press(&mut desktop, &mut run, ENTER)?;
    let text = pasted(&mut desktop, &mut run)?;
    check(text == "cargo test", &format!("took {text:?}"))?;

    // Dropping the current copy empties the clipboard; the list stays open.
    let _ = open(&mut desktop, &mut run)?;
    press(&mut desktop, &mut run, UP)?;
    press(&mut desktop, &mut run, DELETE)?;
    let _ = desktop.work(&mut run, Duration::from_millis(200), |_, _| false)?;
    check(desktop.server.clipboard_list_open(), "it closed")?;
    press(&mut desktop, &mut run, ESCAPE)?;
    gone(&mut desktop, &mut run)?;
    check(run.app.offered.is_none(), "the dropped copy is still there")?;

    desktop.copy_and_wait(&mut run, &[(TEXT, "last")], 1)?;
    let _ = open(&mut desktop, &mut run)?;
    desktop.server.inject_evdev_key(LEFT_SHIFT, true)?;
    press(&mut desktop, &mut run, DELETE)?;
    desktop.server.inject_evdev_key(LEFT_SHIFT, false)?;
    gone(&mut desktop, &mut run)?;
    let _ = desktop.work(&mut run, Duration::from_millis(200), |_, _| false)?;
    check(run.app.offered.is_none(), "the clipboard was not emptied")?;
    // Nothing comes back when its program closes, and the list has nothing to take.
    drop(run);
    let mut run = desktop.open()?;
    let _ = open(&mut desktop, &mut run)?;
    press(&mut desktop, &mut run, ENTER)?;
    press(&mut desktop, &mut run, ESCAPE)?;
    gone(&mut desktop, &mut run)?;
    check(!desktop.is_offered(&mut run)?, "something came back")
}

/// A PNG picture of `side` by `side` pixels in this color.
fn png(side: u32, rgb: [u8; 3]) -> Checked<Vec<u8>> {
    let mut file = Vec::new();
    let mut encoder = png::Encoder::new(&mut file, side, side);
    encoder.set_color(png::ColorType::Rgb);
    let mut writer = encoder.write_header()?;
    writer.write_image_data(&rgb.repeat(usize::try_from(side * side)?))?;
    writer.finish()?;
    Ok(file)
}

/// Where the chosen row and the end of the panel are, for a panel whose left edge is at `x`:
/// top and height of the row, and right and bottom edge of the panel.
fn places(desktop: &Desktop, x: u32) -> Checked<(u32, u32, u32, u32)> {
    let shown = desktop.server.clipboard_list_buffer().ok_or("no list")?;
    let pixel = |x: u32, y: u32| {
        let at = usize::try_from((y * shown.width + x) * 4).ok()?;
        shown.rgba.get(at..at + 4)
    };
    let edge: Vec<u32> = (0..shown.height)
        .filter(|y| pixel(x, *y).is_some_and(|p| p.get(3) != Some(&0)))
        .collect();
    let (top, bottom) = (
        *edge.first().ok_or("no panel")?,
        *edge.last().ok_or("no panel")?,
    );
    let accent = pixel(x, top);
    let right = (x..shown.width)
        .take_while(|x| pixel(*x, top) == accent)
        .last()
        .ok_or("no edge")?;
    let row: Vec<u32> = (top + 4..bottom - 4)
        .filter(|y| pixel(x + 5, *y) == accent)
        .collect();
    let first = *row.first().ok_or("no row is chosen")?;
    Ok((first, u32::try_from(row.len())?, right, bottom))
}

fn click(desktop: &mut Desktop, run: &mut Running, x: u32, y: u32) -> TestResult {
    desktop
        .server
        .handle_pointer_absolute(f64::from(x), f64::from(y))?;
    desktop.settle(run)?;
    for state in [ButtonState::Pressed, ButtonState::Released] {
        desktop.server.handle_pointer_button(0x110, state)?;
    }
    desktop.settle(run)
}

#[test]
fn clicks_take_an_entry_clear_all_or_close() -> TestResult {
    let (mut desktop, _keeper) = start("l9", "")?;
    desktop.server.handle_pointer_absolute(100.0, 100.0)?;
    let mut run = copied(&mut desktop, &["one", "two", "three"])?;
    let _ = open(&mut desktop, &mut run)?;
    let (y, height, right, _) = places(&desktop, 100)?;
    // The row below the chosen one.
    click(&mut desktop, &mut run, right - 20, y + height + height / 2)?;
    let text = pasted(&mut desktop, &mut run)?;
    check(text == "one", &format!("took {text:?}"))?;

    desktop.server.handle_pointer_absolute(100.0, 100.0)?;
    let _ = open(&mut desktop, &mut run)?;
    click(&mut desktop, &mut run, 50, 50)?;
    let text = pasted(&mut desktop, &mut run)?;
    check(text == "one", "a click outside took an entry")?;

    desktop.server.handle_pointer_absolute(100.0, 100.0)?;
    let _ = open(&mut desktop, &mut run)?;
    let (_, height, right, bottom) = places(&desktop, 100)?;
    click(&mut desktop, &mut run, right - height, bottom - height - 2)?;
    gone(&mut desktop, &mut run)?;
    let _ = desktop.work(&mut run, Duration::from_millis(200), |_, _| false)?;
    check(run.app.offered.is_none(), "the button cleared nothing")
}

#[test]
fn a_copied_picture_is_shown_small() -> TestResult {
    let (mut desktop, _keeper) = start("l10", "")?;
    let mut run = desktop.open()?;
    let picture_file = png(400, [250, 0, 250])?;
    desktop.copy_and_wait(&mut run, &[("image/png", picture_file)], 1)?;
    desktop.copy_and_wait(&mut run, &[(TEXT, "one")], 1)?;
    let _ = open(&mut desktop, &mut run)?;
    let count = |desktop: &Desktop| {
        let shown = picture(desktop).unwrap_or_default();
        let color = [250, 0, 250, 255];
        shown
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|p| **p == color)
            .count()
    };
    let shown = desktop.work(&mut run, WAIT, |desktop, _| count(desktop) > 200)?;
    check(shown, "there is no picture")?;
    check(count(&desktop) < 160 * 160, "it is not small")
}

#[test]
fn another_shortcut_closes_it_and_runs_and_takes_nothing() -> TestResult {
    let (mut desktop, _keeper) = start("l11", "")?;
    let mut run = copied(&mut desktop, &["one", "two"])?;
    let _ = open(&mut desktop, &mut run)?;
    let tags = |desktop: &Desktop| {
        desktop
            .server
            .wm_state()
            .outputs
            .first()
            .map(|output| output.selected_tags)
    };
    let before = tags(&desktop);
    for tag in [2, 1] {
        let _ = desktop
            .server
            .simulate_key(KeyModifiers::SUPER, KeySymbol::Digit(tag))?;
        gone(&mut desktop, &mut run)?;
        check((tags(&desktop) == before) == (tag == 1), "it did not run")?;
    }
    let text = pasted(&mut desktop, &mut run)?;
    check(text == "two", &format!("took {text:?}"))
}

#[test]
fn a_password_is_not_in_it_and_one_tap_leads_to_the_copy_before() -> TestResult {
    let (mut desktop, _keeper) = start("l5", "")?;
    let mut run = copied(&mut desktop, &["one", "two"])?;
    desktop.copy_and_wait(&mut run, &[(TEXT, "hunter2"), (HINT, "secret")], 1)?;
    check(run.app.asked == [HINT], "the password was read")?;
    let _ = open(&mut desktop, &mut run)?;
    press(&mut desktop, &mut run, ENTER)?;
    let text = pasted(&mut desktop, &mut run)?;
    check(text == "two", &format!("took {text:?}"))
}

#[test]
fn it_survives_the_lock_and_is_never_there_while_locked_or_in_blackout() -> TestResult {
    let (mut desktop, _keeper) = start("l6", "")?;
    let mut run = copied(&mut desktop, &["one", "two"])?;
    // Locking closes it, also in the middle of a walk, and takes nothing.
    tap(&mut desktop)?;
    tap(&mut desktop)?;
    tap(&mut desktop)?;
    let lock = Lock::close(&mut desktop.server)?;
    gone(&mut desktop, &mut run)?;
    tap(&mut desktop)?;
    check(!desktop.server.clipboard_list_open(), "it opened locked")?;
    lock.open(&mut desktop.server)?;
    let text = pasted(&mut desktop, &mut run)?;
    check(text == "two", "locking took an entry")?;

    let blackout = |desktop: &mut Desktop| {
        desktop
            .server
            .simulate_key(KeyModifiers::SUPER_SHIFT, KeySymbol::Letter('p'))
    };
    let _ = open(&mut desktop, &mut run)?;
    let _ = blackout(&mut desktop)?;
    gone(&mut desktop, &mut run)?;
    tap(&mut desktop)?;
    let_go(&mut desktop)?;
    check(
        !desktop.server.clipboard_list_open(),
        "it opened in blackout",
    )?;
    let _ = blackout(&mut desktop)?;

    let _ = open(&mut desktop, &mut run)?;
    press(&mut desktop, &mut run, ENTER)?;
    let text = pasted(&mut desktop, &mut run)?;
    check(text == "one", "the list did not survive the lock")
}

#[test]
fn screenshots_show_the_desktop_without_it() -> TestResult {
    let (mut desktop, _keeper) = start("l7", "")?;
    let mut run = copied(&mut desktop, &["one", "two"])?;
    let shot = |desktop: &Desktop| {
        let state = desktop.server.state();
        let image = state.render_capture_cpu(CaptureTarget::Output, false);
        image.map(|image| image.rgba().to_vec())
    };
    let before = shot(&desktop).map_err(|err| format!("{err:?}"))?;
    let _ = open(&mut desktop, &mut run)?;
    let during = shot(&desktop).map_err(|err| format!("{err:?}"))?;
    check(before == during, "the list is in the screenshot")
}

#[test]
fn switched_off_it_says_so_and_keeps_nothing() -> TestResult {
    let (mut desktop, _keeper) = start("l8", "[clipboard]\nenabled = false\n")?;
    let mut run = desktop.open()?;
    desktop.copy(&mut run, &[(TEXT, "one")])?;
    let _ = desktop.work(&mut run, Duration::from_millis(300), |_, _| false)?;
    check(run.app.asked.is_empty(), "it was read")?;
    let _ = open(&mut desktop, &mut run)?;
    press(&mut desktop, &mut run, ENTER)?;
    gone(&mut desktop, &mut run)?;
    check(run.app.offered.is_some(), "the program's own copy is gone")
}

#[test]
fn without_a_keeper_it_says_so() -> TestResult {
    let (mut desktop, mut keeper) = start("l12", "")?;
    let mut run = desktop.open()?;
    keeper.stop();
    let away = desktop.work(&mut run, WAIT, |desktop, _| {
        !desktop.server.clipboard_keeper_connected()
    })?;
    check(away, "the keeper is still there")?;
    let _ = open(&mut desktop, &mut run)?;
    press(&mut desktop, &mut run, ESCAPE)?;
    gone(&mut desktop, &mut run)
}

/// Any program of the user can put its own socket in the place of the compositor's. The window
/// must not talk to it: it would hand over the list and take keys from it.
#[test]
fn another_socket_in_the_place_of_the_compositors_gets_nothing() -> TestResult {
    let (mut desktop, _keeper) = start("l13", "")?;
    let mut run = copied(&mut desktop, &["one", "two"])?;
    let path = desktop.server.socket_path().to_owned();
    std::fs::rename(&path, desktop.dir.join("moved"))?;
    let impostor = std::os::unix::net::UnixListener::bind(&path)?;
    impostor.set_nonblocking(true)?;
    tap(&mut desktop)?;
    let_go(&mut desktop)?;
    let shown = desktop.work(&mut run, WAIT, |desktop, _| picture(desktop).is_some())?;
    check(
        impostor.accept().is_err(),
        "the window went to the impostor",
    )?;
    check(shown, "the list never appeared")?;
    press(&mut desktop, &mut run, ENTER)?;
    let text = pasted(&mut desktop, &mut run)?;
    check(text == "one", &format!("took {text:?}"))?;
    check(
        impostor.accept().is_err(),
        "the window went to the impostor",
    )
}

/// The environment and the descriptors that the compositor gives the window.
#[test]
fn the_window_is_started_with_what_it_needs_and_nothing_else() -> TestResult {
    let mut desktop = Desktop::start("l14")?;
    let _keeper = desktop.keeper()?;
    let mut run = desktop.open()?;
    let out = desktop.dir.join("out");
    let script = format!(
        "#!/bin/sh\n{{ /usr/bin/env -0 | /usr/bin/tr '\\n\\0' ' \\n'; \
         for f in /proc/$$/fd/*; do echo \"fd ${{f##*/}} $(readlink $f)\"; done; \
         echo end; }} > '{}'\nexec sleep 20\n",
        out.display()
    );
    let program = desktop.dir.join("list");
    install_executable(&program, script.as_bytes())?;
    desktop.server.set_clipboard_list_program(program);
    tap(&mut desktop)?;
    let whole = |_: &Desktop, _: &Running| {
        std::fs::read_to_string(&out).is_ok_and(|text| text.ends_with("end\n"))
    };
    check(desktop.work(&mut run, WAIT, whole)?, "it wrote nothing")?;
    let text = std::fs::read_to_string(&out)?;
    // The user's own of these are passed on; the shell makes PWD, SHLVL and _ itself.
    let passed_on = [
        "HOME",
        "LANG",
        "LANGUAGE",
        "LC_ALL",
        "LC_CTYPE",
        "LC_MESSAGES",
        "XDG_CACHE_HOME",
        "XDG_CONFIG_HOME",
        "XDG_CONFIG_DIRS",
        "XDG_DATA_HOME",
        "XDG_DATA_DIRS",
        "XDG_STATE_HOME",
    ];
    let set = [
        format!("XDG_RUNTIME_DIR={}", desktop.dir.display()),
        "XDG_SESSION_TYPE=wayland".to_owned(),
        "PATH=/usr/bin:/bin".to_owned(),
        "WAYLAND_SOCKET=1".to_owned(),
    ];
    for line in &set {
        check(
            text.lines().any(|l| l == line),
            &format!("{line} is missing"),
        )?;
    }
    for name in passed_on {
        let given = text
            .lines()
            .find_map(|line| line.strip_prefix(name)?.strip_prefix('='));
        let ours = std::env::var(name)
            .ok()
            .map(|value| value.replace('\n', " "));
        check(
            given == ours.as_deref(),
            &format!("{name} is not passed on"),
        )?;
    }
    for line in text
        .lines()
        .filter(|line| !line.starts_with("fd ") && *line != "end")
    {
        let name = line.split('=').next().unwrap_or_default();
        let known = passed_on.contains(&name)
            || ["PWD", "OLDPWD", "SHLVL", "_"].contains(&name)
            || set.iter().any(|set| set == line);
        check(known, &format!("{name} is in the environment"))?;
    }
    // Its two sockets, and none of anybody else's. The script's own output has replaced 1 for
    // the part in braces, and the shell keeps the socket elsewhere meanwhile.
    let sockets = text.lines().filter(|line| line.contains("socket:")).count();
    check(sockets == 2, &format!("{sockets} sockets"))
}

#[test]
fn a_list_that_was_open_at_a_reload_is_forgotten() -> TestResult {
    let (mut desktop, _keeper) = start("l15", "")?;
    let mut run = copied(&mut desktop, &["one", "two", "three"])?;
    let _ = open(&mut desktop, &mut run)?;
    drop(run);
    let mut desktop = desktop.reload(Duration::from_millis(100))?;
    use_the_real_window(&mut desktop)?;
    let mut run = desktop.open_and_wait_for_offer()?;
    let _ = open(&mut desktop, &mut run)?;
    press(&mut desktop, &mut run, ENTER)?;
    let text = pasted(&mut desktop, &mut run)?;
    check(text == "two", &format!("took {text:?}"))
}

/// Writes the window as it looks with this machine's fonts to `$CLIPBOARD_LIST_PNG`-`NAME`.png:
/// `cargo test -p trellis-shell --test clipboard_list_e2e -- --ignored pictures`.
#[test]
#[ignore = "writes pictures, using this machine's fonts"]
fn pictures() -> TestResult {
    let target = std::env::var("CLIPBOARD_LIST_PNG")?;
    for (name, scale, typed) in [
        ("full", 1, &[][..]),
        ("double", 2, &[]),
        ("search", 1, &[34, 23]),
    ] {
        let (mut desktop, _keeper) = start(name, "")?;
        let state = desktop.server.state_mut();
        let _ = state.resize_output_scaled(1280 * scale, 800 * scale, scale);
        let mut run = desktop.open()?;
        desktop.server.handle_pointer_absolute(300.0, 120.0)?;
        for (kind, content) in [
            (TEXT, "sudo pacman -Syu\n"),
            (TEXT, "git log --oneline  -20 "),
            (
                "text/uri-list",
                "file:///tmp/My%20Report.pdf\r\nfile:///tmp/b.txt\r\n",
            ),
            (TEXT, "for f in *.rs; do\n\twc -l \"$f\"\ndone\n"),
            (
                TEXT,
                "cargo test -p trellis-shell --test clipboard_list_e2e -- --ignored pictures --nocapture",
            ),
            (TEXT, "    indented"),
            (TEXT, "git status"),
        ] {
            desktop.copy_and_wait(&mut run, &[(kind, content)], 1)?;
            if content.contains("Report") {
                let image = png(300, [90, 140, 220])?;
                desktop.copy_and_wait(&mut run, &[("image/png", image)], 1)?;
            }
        }
        let _ = open(&mut desktop, &mut run)?;
        for code in typed {
            press(&mut desktop, &mut run, *code)?;
        }
        let _ = desktop.work(&mut run, Duration::from_millis(300), |_, _| false)?;
        let shown = desktop.server.clipboard_list_buffer().ok_or("no list")?;
        let grey = trellis_proto::config::RgbaColor::parse_hex("grey", "#404850")?;
        let mut image =
            trellis_comp::headless_render::Framebuffer::new(shown.width, shown.height, grey);
        image.blit_rgba(0, 0, shown.width, shown.height, &shown.rgba);
        image.write_png(std::path::Path::new(&format!("{target}-{name}.png")))?;
    }
    Ok(())
}
