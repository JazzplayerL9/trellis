//! The table against the code it replaced, against itself, and against `README.md`.

use std::collections::BTreeSet;

use super::*;
use crate::direction::Direction;
use crate::window_keys::WindowAction;

/// Every key the key table knows.
fn all_keys() -> Vec<KeySymbol> {
    let mut keys: Vec<KeySymbol> = ('a'..='z').map(KeySymbol::Letter).collect();
    keys.extend(('A'..='Z').map(KeySymbol::Letter));
    keys.extend((0..=u8::MAX).map(KeySymbol::Digit));
    keys.extend([
        KeySymbol::Space,
        KeySymbol::Return,
        KeySymbol::Escape,
        KeySymbol::Tab,
        KeySymbol::Left,
        KeySymbol::Right,
        KeySymbol::Up,
        KeySymbol::Down,
        KeySymbol::PageUp,
        KeySymbol::PageDown,
        KeySymbol::BracketLeft,
        KeySymbol::BracketRight,
    ]);
    keys.extend((0..=13).map(KeySymbol::Function));
    keys
}

/// Every set of modifiers.
fn all_mods() -> Vec<KeyModifiers> {
    let mut all = Vec::new();
    for bits in 0_u8..16 {
        let mut mods = KeyModifiers::NONE;
        if bits & 1 != 0 {
            mods = mods.with_super();
        }
        if bits & 2 != 0 {
            mods = mods.with_shift();
        }
        if bits & 4 != 0 {
            mods = mods.with_ctrl();
        }
        if bits & 8 != 0 {
            mods = mods.with_alt();
        }
        all.push(mods);
    }
    all
}

/// The `match` this table replaced, word for word. Every chord must do what it did.
fn old_resolve_keybind(mods: KeyModifiers, key: KeySymbol) -> Option<CompositorAction> {
    if !mods.super_key() || mods.alt() {
        return None;
    }

    // 1. Immutable Escape Hatches (highest priority).
    match (mods.ctrl(), mods.shift(), key) {
        (false, true, KeySymbol::Letter('p' | 'P')) => {
            return Some(CompositorAction::TogglePrivacyBlackout);
        }
        (true, true, KeySymbol::Letter('r' | 'R')) => {
            return Some(CompositorAction::EnterSafeModeRollback);
        }
        (false, false, KeySymbol::Space) => return Some(CompositorAction::ToggleAiConsole),
        (false, true, KeySymbol::Space) => return Some(CompositorAction::ToggleFloating),
        (true, false, KeySymbol::Space) => return Some(CompositorAction::TalkToAi),
        (false, true, KeySymbol::Letter('g' | 'G')) => {
            return Some(CompositorAction::ModifyOrGraftFocusedApp);
        }
        (false, true, KeySymbol::Letter('e' | 'E')) => {
            return Some(CompositorAction::ExitSession);
        }
        (true, false, KeySymbol::Letter('r' | 'R')) => {
            return Some(CompositorAction::ReloadSession);
        }
        (false, true, KeySymbol::Letter('l' | 'L')) => {
            return Some(CompositorAction::LockSession);
        }
        _ => {}
    }

    // 2. Classic `dwl` Window Manager Bindings.
    match (mods.ctrl(), mods.shift(), key) {
        (false, false, KeySymbol::Digit(d @ 1..=9)) => Some(CompositorAction::ViewTag(d)),
        (true, false, KeySymbol::Digit(d @ 1..=9)) => Some(CompositorAction::ToggleViewTag(d)),
        (false, true, KeySymbol::Digit(d @ 1..=9)) => Some(CompositorAction::SendFocusedToTag(d)),
        (false, false, KeySymbol::Letter('j' | 'J')) => Some(CompositorAction::FocusNext),
        (false, false, KeySymbol::Letter('k' | 'K')) => Some(CompositorAction::FocusPrev),
        (false, false, KeySymbol::Letter('h' | 'H')) => Some(CompositorAction::AdjustMfact(-0.05)),
        (false, false, KeySymbol::Letter('l' | 'L')) => Some(CompositorAction::AdjustMfact(0.05)),
        (false, false, KeySymbol::Letter('t' | 'T')) => {
            Some(CompositorAction::SetLayout(LayoutId::TILE))
        }
        (false, false, KeySymbol::Letter('m' | 'M')) => {
            Some(CompositorAction::SetLayout(LayoutId::MONOCLE))
        }
        (false, false, KeySymbol::Letter('f' | 'F')) => {
            Some(CompositorAction::SetLayout(LayoutId::FLOATING))
        }
        (false, true, KeySymbol::Letter('f' | 'F')) => Some(CompositorAction::ToggleFullscreen),
        (false, false | true, KeySymbol::Letter('c' | 'C'))
        | (false, true, KeySymbol::Letter('q' | 'Q')) => Some(CompositorAction::CloseFocused),
        (false, false, KeySymbol::Letter('r' | 'R')) => Some(CompositorAction::SpawnLauncher),
        (false, false, KeySymbol::Letter('n' | 'N')) => Some(CompositorAction::OpenNotePopup),
        (false, true, KeySymbol::Letter('d' | 'D')) => Some(CompositorAction::SpawnDrawer),
        (false, true, KeySymbol::Letter('w' | 'W')) => Some(CompositorAction::ToggleWidgets),
        (true, false, KeySymbol::Letter('d' | 'D')) => Some(CompositorAction::ShowDesktop),
        (false, true, KeySymbol::Letter('a' | 'A')) => {
            Some(CompositorAction::ToggleStayAwake(StayAwakeLevel::Idle))
        }
        (true, false, KeySymbol::Letter('a' | 'A')) => {
            Some(CompositorAction::ToggleStayAwake(StayAwakeLevel::Sleep))
        }
        (false, true, KeySymbol::Letter('b' | 'B')) => Some(CompositorAction::BlankScreens),
        (false, true, KeySymbol::Letter('n' | 'N')) => Some(CompositorAction::ToggleNightLight),
        (false, false, KeySymbol::Escape) => Some(CompositorAction::OpenPowerMenu),
        (false, false, KeySymbol::Return) => Some(CompositorAction::SpawnTerminal),
        (false, true, KeySymbol::Return) => {
            Some(CompositorAction::ToggleScratchpad("terminal".to_owned()))
        }
        // Chords without another meaning: the window keys (`crate::window_keys`).
        _ => old_resolve_window_key(mods, key).map(CompositorAction::Window),
    }
}

/// One line of [`WINDOW_KEYS`].
struct WindowKey {
    /// Its modifiers, exactly.
    mods: KeyModifiers,
    /// Its key.
    key: KeySymbol,
    /// What it does.
    action: WindowAction,
}

const fn line(mods: KeyModifiers, key: KeySymbol, action: WindowAction) -> WindowKey {
    WindowKey { mods, key, action }
}

/// Every window key.
const WINDOW_KEYS: [WindowKey; 16] = {
    use Direction::{Down, Left, Right, Up};
    use WindowAction as A;
    const S: KeyModifiers = KeyModifiers::SUPER;
    const SS: KeyModifiers = KeyModifiers::SUPER_SHIFT;
    const SC: KeyModifiers = KeyModifiers::SUPER_CTRL;
    [
        line(S, KeySymbol::Left, A::Focus(Left)),
        line(S, KeySymbol::Right, A::Focus(Right)),
        line(S, KeySymbol::Up, A::Focus(Up)),
        line(S, KeySymbol::Down, A::Focus(Down)),
        line(SS, KeySymbol::Left, A::Swap(Left)),
        line(SS, KeySymbol::Right, A::Swap(Right)),
        line(SS, KeySymbol::Up, A::Swap(Up)),
        line(SS, KeySymbol::Down, A::Swap(Down)),
        line(SS, KeySymbol::Letter('j'), A::SwapNext),
        line(SS, KeySymbol::Letter('k'), A::SwapPrev),
        line(SC, KeySymbol::Return, A::Promote),
        line(S, KeySymbol::Letter('o'), A::SendToNextOutput),
        line(S, KeySymbol::Tab, A::Switch { backward: false }),
        line(SS, KeySymbol::Tab, A::Switch { backward: true }),
        line(SC, KeySymbol::Tab, A::ViewLastTags),
        line(S, KeySymbol::Letter('u'), A::FocusUrgent),
    ]
};

/// The window action of chord `mods + key`, if it is one of [`WINDOW_KEYS`]. Letters count in
/// either case.
fn old_resolve_window_key(mods: KeyModifiers, key: KeySymbol) -> Option<WindowAction> {
    let key = match key {
        KeySymbol::Letter(letter) => KeySymbol::Letter(letter.to_ascii_lowercase()),
        other => other,
    };
    WINDOW_KEYS
        .iter()
        .find(|line| line.mods == mods && line.key == key)
        .map(|line| line.action)
}

/// The chords added since then, which had no meaning before.
const NEW: [(KeyModifiers, KeySymbol, CompositorAction); 31] = [
    (
        KeyModifiers::SUPER_CTRL,
        KeySymbol::Left,
        CompositorAction::Window(WindowAction::Resize(Direction::Left)),
    ),
    (
        KeyModifiers::SUPER_CTRL,
        KeySymbol::Right,
        CompositorAction::Window(WindowAction::Resize(Direction::Right)),
    ),
    (
        KeyModifiers::SUPER_CTRL,
        KeySymbol::Up,
        CompositorAction::Window(WindowAction::Resize(Direction::Up)),
    ),
    (
        KeyModifiers::SUPER_CTRL,
        KeySymbol::Down,
        CompositorAction::Window(WindowAction::Resize(Direction::Down)),
    ),
    (
        KeyModifiers::SUPER_CTRL,
        KeySymbol::Letter('e'),
        CompositorAction::Window(WindowAction::EvenOut),
    ),
    (
        KeyModifiers::SUPER_CTRL,
        KeySymbol::Letter('E'),
        CompositorAction::Window(WindowAction::EvenOut),
    ),
    (
        KeyModifiers::SUPER,
        KeySymbol::Letter('v'),
        CompositorAction::ClipboardList { older: true },
    ),
    (
        KeyModifiers::SUPER,
        KeySymbol::Letter('V'),
        CompositorAction::ClipboardList { older: true },
    ),
    (
        KeyModifiers::SUPER_SHIFT,
        KeySymbol::Letter('v'),
        CompositorAction::ClipboardList { older: false },
    ),
    (
        KeyModifiers::SUPER_SHIFT,
        KeySymbol::Letter('V'),
        CompositorAction::ClipboardList { older: false },
    ),
    (
        KeyModifiers::SUPER,
        KeySymbol::Letter('s'),
        CompositorAction::ToggleKeySheet,
    ),
    (
        KeyModifiers::SUPER,
        KeySymbol::Letter('S'),
        CompositorAction::ToggleKeySheet,
    ),
    (
        KeyModifiers::SUPER,
        KeySymbol::Function(1),
        CompositorAction::ToggleKeySheet,
    ),
    (
        KeyModifiers::SUPER,
        KeySymbol::BracketRight,
        CompositorAction::NextLayout,
    ),
    (
        KeyModifiers::SUPER,
        KeySymbol::BracketLeft,
        CompositorAction::PrevLayout,
    ),
    (
        KeyModifiers::SUPER,
        KeySymbol::Letter('g'),
        CompositorAction::Window(WindowAction::ToggleGroup),
    ),
    (
        KeyModifiers::SUPER,
        KeySymbol::Letter('G'),
        CompositorAction::Window(WindowAction::ToggleGroup),
    ),
    (
        KeyModifiers::SUPER,
        KeySymbol::PageDown,
        CompositorAction::Window(WindowAction::NextTab),
    ),
    (
        KeyModifiers::SUPER,
        KeySymbol::PageUp,
        CompositorAction::Window(WindowAction::PrevTab),
    ),
    (
        KeyModifiers::SUPER_CTRL_SHIFT,
        KeySymbol::Left,
        CompositorAction::Window(WindowAction::Group(Direction::Left)),
    ),
    (
        KeyModifiers::SUPER_CTRL_SHIFT,
        KeySymbol::Right,
        CompositorAction::Window(WindowAction::Group(Direction::Right)),
    ),
    (
        KeyModifiers::SUPER_CTRL_SHIFT,
        KeySymbol::Up,
        CompositorAction::Window(WindowAction::Group(Direction::Up)),
    ),
    (
        KeyModifiers::SUPER_CTRL_SHIFT,
        KeySymbol::Down,
        CompositorAction::Window(WindowAction::Group(Direction::Down)),
    ),
    (
        KeyModifiers::SUPER.with_alt(),
        KeySymbol::Left,
        CompositorAction::Window(WindowAction::NextOn(Direction::Left)),
    ),
    (
        KeyModifiers::SUPER.with_alt(),
        KeySymbol::Right,
        CompositorAction::Window(WindowAction::NextOn(Direction::Right)),
    ),
    (
        KeyModifiers::SUPER.with_alt(),
        KeySymbol::Up,
        CompositorAction::Window(WindowAction::NextOn(Direction::Up)),
    ),
    (
        KeyModifiers::SUPER.with_alt(),
        KeySymbol::Down,
        CompositorAction::Window(WindowAction::NextOn(Direction::Down)),
    ),
    (
        KeyModifiers::SUPER_CTRL,
        KeySymbol::Letter('t'),
        CompositorAction::Window(WindowAction::Turn),
    ),
    (
        KeyModifiers::SUPER_CTRL,
        KeySymbol::Letter('T'),
        CompositorAction::Window(WindowAction::Turn),
    ),
    (
        KeyModifiers::SUPER_SHIFT,
        KeySymbol::Letter('z'),
        CompositorAction::EditZones,
    ),
    (
        KeyModifiers::SUPER_SHIFT,
        KeySymbol::Letter('Z'),
        CompositorAction::EditZones,
    ),
];

#[test]
fn every_chord_does_what_it_did_before_the_table() {
    let table = KeyTable::built_in();
    let mut bound = 0;
    for mods in all_mods() {
        for key in all_keys() {
            let old = old_resolve_keybind(mods, key);
            let new = NEW.iter().find(|line| (line.0, line.1) == (mods, key));
            if let Some((_, _, action)) = new {
                assert_eq!(old, None, "{mods:?}+{key:?} was free");
                assert_eq!(table.resolve(mods, key).as_ref(), Some(action));
                continue;
            }
            assert_eq!(table.resolve(mods, key), old, "{mods:?}+{key:?}");
            assert_eq!(crate::resolve_keybind(mods, key), old, "{mods:?}+{key:?}");
            bound += usize::from(old.is_some());
        }
    }
    // Letters count twice, in both cases: 30 chords with one, 27 with digits, 18 with others.
    assert_eq!(bound, 30 * 2 + 27 + 18);
}

#[test]
fn no_chord_is_in_the_table_twice() {
    let table = KeyTable::built_in();
    let mut seen = BTreeSet::new();
    for shortcut in table.shortcuts() {
        assert!(seen.insert(shortcut.chord("Super")), "{shortcut:?}");
    }
    for mods in all_mods() {
        for key in all_keys() {
            let key = match key {
                KeySymbol::Letter(letter) => KeySymbol::Letter(letter.to_ascii_lowercase()),
                other => other,
            };
            let lines = table.shortcuts().iter();
            let having = lines.filter(|line| line.action(mods, key).is_some());
            assert!(having.count() <= 1, "{mods:?}+{key:?}");
        }
    }
}

#[test]
fn an_escape_hatch_wins_wherever_the_other_line_is() {
    let mut table = KeyTable::built_in();
    for shortcut in table.shortcuts.clone().iter().filter(|line| line.fixed) {
        let taken = Shortcut {
            keys: match shortcut.keys {
                Keys::One(key, _) => Keys::One(key, CompositorAction::FocusNext),
                ref other => other.clone(),
            },
            fixed: false,
            ..shortcut.clone()
        };
        table.shortcuts.insert(0, taken);
    }
    for mods in all_mods() {
        for key in all_keys() {
            if !NEW.iter().any(|line| (line.0, line.1) == (mods, key)) {
                assert_eq!(table.resolve(mods, key), old_resolve_keybind(mods, key));
            }
        }
    }
    let hatches = table.shortcuts.iter().filter(|line| line.fixed).count();
    assert_eq!(hatches, 9);
}

/// The chords of each group in the README's key table, as they are written there without the
/// backticks.
fn readme_chords(known: &BTreeSet<(KeyGroup, String)>) -> BTreeSet<(KeyGroup, String)> {
    let readme = include_str!("../../../../README.md");
    let mut group = None;
    let mut found = BTreeSet::new();
    for row in readme.lines().filter_map(|line| line.strip_prefix("| ")) {
        let cell = row.split(" | ").next().unwrap_or(row).replace('`', "");
        if let Some(title) = cell.strip_prefix("**") {
            let title = title.trim_end_matches("**");
            group = KeyGroup::ALL
                .into_iter()
                .find(|group| group.title() == title);
            continue;
        }
        let Some(group) = group else { continue };
        for part in cell.split(" / ").flat_map(|part| part.split(" or ")) {
            if known.contains(&(group, part.to_owned())) {
                found.insert((group, part.to_owned()));
                continue;
            }
            for chord in part.split(", ").filter(|word| *word != "held") {
                found.insert((group, chord.to_owned()));
            }
        }
    }
    found
}

#[test]
fn the_readme_lists_exactly_these_shortcuts() {
    let listed: BTreeSet<_> = KeyTable::built_in()
        .shortcuts()
        .iter()
        .filter(|line| !line.text.is_empty())
        .map(|line| (line.group, line.chord("Super")))
        .collect();
    let readme = readme_chords(&listed);
    let missing: Vec<_> = listed.difference(&readme).collect();
    let unknown: Vec<_> = readme.difference(&listed).collect();
    assert!(missing.is_empty(), "not in README.md: {missing:?}");
    assert!(unknown.is_empty(), "only in README.md: {unknown:?}");
}

#[test]
fn a_chord_is_written_with_the_key_that_is_the_main_one() {
    let table = KeyTable::built_in();
    let has = |main: &str, chord: &str| {
        let lines = table.shortcuts().iter();
        lines.filter(|line| line.chord(main) == chord).count() == 1
    };
    for chord in [
        "Super+J",
        "Super+Ctrl+Shift+R",
        "Super+1 … 9",
        "Ctrl+Alt+F1 … F12",
    ] {
        assert!(has("Super", chord), "{chord}");
    }
    for chord in [
        "Alt+J",
        "Alt+Ctrl+Enter",
        "Alt+Shift+←/→/↑/↓",
        "Alt + left drag",
    ] {
        assert!(has("Alt", chord), "{chord}");
    }
}

const NAMES: SheetNames<'_> = SheetNames {
    main_key: "Super",
    whole_machine: true,
    terminal: None,
    launcher: None,
    apps: &std::collections::BTreeMap::new(),
};

/// The chords and texts of `sheet`.
fn entries(sheet: &KeySheet) -> Vec<(String, String)> {
    let lines = sheet.groups.iter().flat_map(|group| &group.lines);
    lines
        .flat_map(|line| {
            line.chords
                .iter()
                .map(|chord| (chord.clone(), line.text.clone()))
        })
        .collect()
}

#[test]
fn the_list_has_every_line_of_the_table_that_has_a_text() -> Result<(), serde_json::Error> {
    let table = KeyTable::built_in();
    let sheet = table.sheet(&NAMES);
    let shown = entries(&sheet);
    let mut expected = 0;
    for shortcut in table
        .shortcuts()
        .iter()
        .filter(|line| !line.text.is_empty())
    {
        let entry = (shortcut.chord("Super"), shortcut.text.to_string());
        assert!(shown.contains(&entry), "{entry:?}");
        expected += 1;
    }
    assert_eq!(shown.len(), expected);
    let close = sheet.groups.iter().flat_map(|group| &group.lines);
    let close: Vec<_> = close
        .filter(|line| line.text == "Close the window")
        .collect();
    assert_eq!(close.len(), 1, "chords that do the same share a line");
    assert_eq!(close.first().map(|line| line.chords.len()), Some(3));
    assert!(!trellis_proto::key_sheet::encode(&sheet)?.contains("Super+Shift+G"));
    Ok(())
}

#[test]
fn a_shortcut_that_changes_or_goes_changes_the_list() {
    let mut table = KeyTable::built_in();
    table.shortcuts.retain(|line| line.text != "Launcher");
    for line in &mut table.shortcuts {
        if line.text == "Terminal" {
            line.keys = Keys::One(KeySymbol::Letter('z'), CompositorAction::SpawnTerminal);
        }
    }
    let shown = entries(&table.sheet(&NAMES));
    assert!(shown.contains(&("Super+Z".to_owned(), "Terminal".to_owned())));
    assert!(
        !shown
            .iter()
            .any(|(chord, _)| chord == "Super+R" || chord == "Super+Enter")
    );
    let enter = table.resolve(KeyModifiers::SUPER, KeySymbol::Return);
    assert_eq!(enter, None);
}

#[test]
fn a_nested_session_names_its_own_key_and_leaves_out_the_hosts() {
    let sheet = KeyTable::built_in().sheet(&SheetNames {
        main_key: "Alt",
        whole_machine: false,
        terminal: Some("/usr/bin/kitty"),
        launcher: Some("fuzzel\n"),
        apps: &std::collections::BTreeMap::new(),
    });
    let shown = entries(&sheet);
    for (chord, text) in [
        ("Alt+Enter", "Terminal (kitty)"),
        ("Alt+R", "Launcher (fuzzel)"),
    ] {
        assert!(
            shown.contains(&(chord.to_owned(), text.to_owned())),
            "{shown:?}"
        );
    }
    assert!(
        shown.iter().all(|(chord, _)| chord.starts_with("Alt")),
        "{shown:?}"
    );
}

/// The table with `text` as the `[keys.layouts]` section.
fn with_keys(text: &str) -> Result<(KeyTable, Vec<String>), trellis_proto::ProtoError> {
    let text = format!("[keys.layouts]\n{text}");
    let config = trellis_proto::TrellisConfig::parse_and_validate(&text)?;
    Ok(KeyTable::with_settings(&config.keys, &Registry::builtin()))
}

fn layout_of(table: &KeyTable, mods: KeyModifiers, letter: char) -> Option<LayoutId> {
    match table.resolve(mods, KeySymbol::Letter(letter)) {
        Some(CompositorAction::SetLayout(id)) => Some(id),
        _ => None,
    }
}

#[test]
fn a_layout_gets_the_shortcut_of_the_settings_and_the_list_shows_it()
-> Result<(), trellis_proto::ProtoError> {
    let super_alt = KeyModifiers::SUPER.with_alt();
    let (table, problems) = with_keys("fair = \"Super+Alt+F\"\nmax = \"Super+Alt+M\"\n")?;
    assert!(problems.is_empty(), "{problems:?}");
    let fair = layout_of(&table, super_alt, 'F');
    assert_eq!(fair.map(|id| id.to_string()).as_deref(), Some("fair"));
    // An alias is understood, and the shortcut the layout came with is gone.
    assert_eq!(layout_of(&table, super_alt, 'm'), Some(LayoutId::MONOCLE));
    assert_eq!(layout_of(&table, KeyModifiers::SUPER, 'm'), None);
    assert_eq!(
        layout_of(&table, KeyModifiers::SUPER, 't'),
        Some(LayoutId::TILE)
    );
    let shown = entries(&table.sheet(&NAMES));
    for (chord, text) in [
        ("Super+Alt+F", "Fair layout: a grid, column after column"),
        ("Super+Alt+M", "One window at a time"),
    ] {
        assert!(
            shown.contains(&(chord.to_owned(), text.to_owned())),
            "{shown:?}"
        );
    }
    let (same, _) = with_keys("")?;
    assert_eq!(
        entries(&same.sheet(&NAMES)),
        entries(&KeyTable::built_in().sheet(&NAMES))
    );
    Ok(())
}

#[test]
fn two_layouts_can_exchange_their_shortcuts() -> Result<(), trellis_proto::ProtoError> {
    let (table, problems) = with_keys("tile = \"Super+F\"\nfloating = \"Super+T\"\n")?;
    assert!(problems.is_empty(), "{problems:?}");
    let on = |letter| layout_of(&table, KeyModifiers::SUPER, letter);
    assert_eq!(
        (on('f'), on('t')),
        (Some(LayoutId::TILE), Some(LayoutId::FLOATING))
    );
    Ok(())
}

#[test]
fn a_shortcut_from_the_settings_wins_over_ordinary_ones_only()
-> Result<(), trellis_proto::ProtoError> {
    // Lock, the digits and the arrows stay; so does the shortcut the layout came with.
    for (chord, says) in [
        ("Super+Shift+L", "Lock"),
        ("Super+3", "Show a tag"),
        ("Super+Left", "Window on that side"),
    ] {
        let (table, problems) = with_keys(&format!("tile = \"{chord}\"\n"))?;
        assert!(
            matches!(problems.as_slice(), [one] if one.contains(says)),
            "{problems:?}"
        );
        assert_eq!(
            layout_of(&table, KeyModifiers::SUPER, 't'),
            Some(LayoutId::TILE)
        );
        assert_eq!(
            entries(&table.sheet(&NAMES)),
            entries(&KeyTable::built_in().sheet(&NAMES))
        );
    }
    let (table, problems) = with_keys("rows = \"Super+R\"\nnonesuch = \"Super+Alt+N\"\n")?;
    assert!(layout_of(&table, KeyModifiers::SUPER, 'r').is_some());
    assert!(
        !entries(&table.sheet(&NAMES))
            .iter()
            .any(|(_, text)| text == "Launcher")
    );
    assert_eq!(problems.len(), 2, "{problems:?}");
    Ok(())
}

/// What the bar's layout menu writes beside each layout is what the table does.
#[test]
fn the_shortcuts_told_to_the_bar_are_the_ones_in_effect() -> Result<(), trellis_proto::ProtoError> {
    let told = |table: &KeyTable, main_key: &str| -> Vec<(String, String)> {
        let chords = table.layout_chords(main_key).into_iter();
        chords.map(|(id, chord)| (id.to_string(), chord)).collect()
    };
    let pairs = |list: &[(&str, &str)]| -> Vec<(String, String)> {
        let list = list.iter();
        list.map(|(id, chord)| ((*id).to_owned(), (*chord).to_owned()))
            .collect()
    };
    assert_eq!(
        told(&KeyTable::built_in(), "Alt"),
        pairs(&[
            ("floating", "Alt+F"),
            ("monocle", "Alt+M"),
            ("tile", "Alt+T")
        ])
    );
    // `fair` takes the chord of `tile`, which has none then; the one for `center` is refused.
    let (table, _) =
        with_keys("fair = \"Super+T\"\nmax = \"Super+Alt+M\"\ncenter = \"Super+Shift+L\"\n")?;
    assert_eq!(
        told(&table, "Super"),
        pairs(&[
            ("fair", "Super+T"),
            ("floating", "Super+F"),
            ("monocle", "Super+Alt+M")
        ])
    );
    Ok(())
}

#[test]
fn a_program_gets_a_shortcut_and_the_list_calls_it_by_its_name()
-> Result<(), trellis_proto::ProtoError> {
    let text = "[keys.apps]\nbrave-browser = \"Super+Alt+B\"\ngone = \"Super+Alt+G\"\n\
                \"org.kde.dolphin\" = { keys = \"Super+N\", new = true }\nx = \"Super+3\"\n";
    let config = trellis_proto::TrellisConfig::parse_and_validate(text)?;
    let (table, problems) = KeyTable::with_settings(&config.keys, &Registry::builtin());
    let on = |mods, letter| table.resolve(mods, KeySymbol::Letter(letter));
    let start = |app: &str, new| {
        let app = app.to_owned();
        Some(CompositorAction::StartApp { app, new })
    };
    let alt = KeyModifiers::SUPER.with_alt();
    assert_eq!(on(alt, 'b'), start("brave-browser", false));
    assert_eq!(on(KeyModifiers::SUPER, 'n'), start("org.kde.dolphin", true));
    let apps = [("brave-browser".to_owned(), "Brave".to_owned())].into();
    let shown = entries(&table.sheet(&SheetNames {
        apps: &apps,
        ..NAMES
    }));
    for (chord, text) in [("Super+Alt+B", "Brave"), ("Super+Alt+G", "Program gone")] {
        let line = (chord.to_owned(), text.to_owned());
        assert!(shown.contains(&line), "{shown:?}");
    }
    // The note about a window has lost its shortcut, and the workspace keeps its own.
    assert_eq!(problems.len(), 2, "{problems:?}");
    let third = table.resolve(KeyModifiers::SUPER, KeySymbol::Digit(3));
    assert_eq!(third, Some(CompositorAction::ViewTag(3)));
    Ok(())
}

#[test]
fn a_scene_gets_a_shortcut_and_the_list_shows_it() -> Result<(), trellis_proto::ProtoError> {
    let text =
        "[keys.scenes]\n3d-printing = \"Super+Alt+P\"\nwork = \"Super+N\"\nx = \"Super+3\"\n";
    let config = trellis_proto::TrellisConfig::parse_and_validate(text)?;
    let (table, problems) = KeyTable::with_settings(&config.keys, &Registry::builtin());
    let on = |mods, letter| table.resolve(mods, KeySymbol::Letter(letter));
    let start = |id: &str| Some(CompositorAction::StartScene(id.to_owned()));
    assert_eq!(
        on(KeyModifiers::SUPER.with_alt(), 'p'),
        start("3d-printing")
    );
    assert_eq!(on(KeyModifiers::SUPER, 'n'), start("work"));
    let shown = entries(&table.sheet(&NAMES));
    let line = ("Super+Alt+P".to_owned(), "Scene 3d-printing".to_owned());
    assert!(shown.contains(&line), "{shown:?}");
    // The note about a window has lost its shortcut, and the workspace keeps its own.
    assert_eq!(problems.len(), 2, "{problems:?}");
    let third = table.resolve(KeyModifiers::SUPER, KeySymbol::Digit(3));
    assert_eq!(third, Some(CompositorAction::ViewTag(3)));
    Ok(())
}
