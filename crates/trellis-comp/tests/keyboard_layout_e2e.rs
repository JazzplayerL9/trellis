//! Keyboard layouts from the settings: which key a shortcut is on, and switching between two.

use smithay::backend::input::KeyState;
use trellis_comp::{HeadlessWaylandServer, KeySymbol, evdev_to_key_symbol};
use trellis_proto::TrellisConfig;
use trellis_test_support::scratch::ScratchDir;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const SUPER: u32 = 125;
const ALT: u32 = 56;
const SHIFT: u32 = 42;
const CAPS_LOCK: u32 = 58;

fn config(layouts: &str, options: &str) -> Result<TrellisConfig, trellis_proto::ProtoError> {
    TrellisConfig::parse_and_validate(&format!(
        "[input]\nxkb_layout = \"{layouts}\"\nxkb_options = \"{options}\"\n"
    ))
}

fn letter(server: &mut HeadlessWaylandServer, evdev: u32) -> Option<KeySymbol> {
    evdev_to_key_symbol(server.us_key_of(evdev))
}

#[test]
fn shortcuts_follow_the_letters_and_digits_their_place() -> TestResult {
    let dir = ScratchDir::new("keyboard-layout")?;
    // At the start, and then changed while it runs.
    let mut server =
        HeadlessWaylandServer::bind_in_dir(&dir, "keys-0", config("us(dvorak)", "")?, 640, 480)?;
    let is = |c| Some(KeySymbol::Letter(c));
    for (key, meant) in [
        (39, is('s')),
        (45, is('q')),
        (16, None),
        (12, Some(KeySymbol::BracketLeft)),
        (26, None),
        (2, Some(KeySymbol::Digit(1))),
        (28, Some(KeySymbol::Return)),
        (105, Some(KeySymbol::Left)),
        (59, Some(KeySymbol::Function(1))),
    ] {
        assert_eq!(letter(&mut server, key), meant, "Dvorak, key {key}");
    }
    for (layouts, key, meant) in [
        ("us", 16, is('q')),
        ("de", 21, is('z')),
        ("de", 26, Some(KeySymbol::BracketLeft)),
        ("fr", 16, is('a')),
        ("fr", 2, Some(KeySymbol::Digit(1))),
        // Letters that are not Latin: those of their place, or of the other layout.
        ("ru", 33, is('f')),
        ("ru, us(dvorak)", 39, is('s')),
    ] {
        server.state_mut().apply_config(config(layouts, "")?)?;
        assert_eq!(letter(&mut server, key), meant, "{layouts}, key {key}");
        assert_eq!(server.us_key_of(SUPER), SUPER, "{layouts}");
    }
    Ok(())
}

#[test]
fn an_option_makes_another_key_control_and_one_switches_the_layout() -> TestResult {
    let dir = ScratchDir::new("keyboard-options")?;
    let options = "ctrl:nocaps,grp:alt_shift_toggle";
    let mut server = HeadlessWaylandServer::bind_in_dir(
        &dir,
        "keys-1",
        config("us, us(dvorak)", options)?,
        640,
        480,
    )?;
    assert_eq!(server.us_key_of(CAPS_LOCK), 29);
    // The key with O on it types R in Dvorak.
    for meant in ['o', 'r', 'o'] {
        assert_eq!(letter(&mut server, 24), Some(KeySymbol::Letter(meant)));
        for (key, state) in [
            (ALT, KeyState::Pressed),
            (SHIFT, KeyState::Pressed),
            (SHIFT, KeyState::Released),
            (ALT, KeyState::Released),
        ] {
            server.forward_key_event(key + 8, state)?;
        }
    }
    Ok(())
}

#[test]
fn a_layout_that_does_not_exist_changes_nothing() -> TestResult {
    let dir = ScratchDir::new("keyboard-unknown")?;
    let mut server =
        HeadlessWaylandServer::bind_in_dir(&dir, "keys-2", config("de", "")?, 640, 480)?;
    server
        .state_mut()
        .apply_config(config("nosuchlayout", "")?)?;
    assert_eq!(letter(&mut server, 21), Some(KeySymbol::Letter('z')));
    assert!(config("../etc", "").is_err());
    Ok(())
}
