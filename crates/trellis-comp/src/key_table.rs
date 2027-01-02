//! Every keyboard shortcut of the compositor, in one table.
//!
//! [`KeyTable`] is a value: the compositor holds one, resolves every chord with it
//! ([`KeyTable::resolve`]) and shows the same one to the user. It is [`KeyTable::built_in`] with
//! the user's own shortcuts put in ([`KeyTable::with_settings`]; layouts and scenes so far), made anew
//! when the settings change, and everything that reads it follows. `README.md` is checked
//! against the built-in one by a test.
//!
//! # A shortcut from the settings that is taken already
//! It wins over an ordinary shortcut, which then has none: the user wrote it down, and the list
//! shows what is in effect. It never wins over an escape hatch, the digits or the arrows.
//!
//! One line of [`KeyTable::built_in`] is one shortcut. To add one, add a line; its place in the
//! group is its place in the list the user sees. A line without a text works but is not listed.
//!
//! # Two sorts of lines
//! - **Resolved here:** a key, the digits `1` to `9` or the four arrows, with exactly these
//!   modifiers.
//! - **Listed only** ([`Keys::Elsewhere`]): what is not a chord of this table but belongs in a
//!   list for people: dragging with the mouse, the media keys, the power button, switching to
//!   another virtual terminal. They are handled where they were before; [`KeyTable::resolve`]
//!   never answers with one.
//!
//! # Escape hatches
//! Privacy Blackout, safe mode, lock, log out, reload and the AI keys are `fixed`:
//! [`KeyTable::resolve`] looks at them before all others, so no other line can take their
//! chord, whatever its place in the table.
//!
//! # Research (Rule #0; see `ATTRIBUTION.md`)
//! **Awesome** (`awful.key`, `lib/awful/hotkeys_popup`; GPL, behaviour only): a key binding is
//! declared together with its group and description, and the help window is made from the
//! bindings that are in effect. A binding without a description is left out, and bindings with
//! the same description share a line.

use std::borrow::Cow;
use std::collections::BTreeMap;

use trellis_layout::Registry;
use trellis_proto::LayoutId;
use trellis_proto::key_sheet::{KeySheet, SheetGroup, SheetLine};
use trellis_proto::keys::{Chord, ChordKey, KeysConfig};
use trellis_proto::stay_awake::StayAwakeLevel;

use crate::actions::{CompositorAction, KeyModifiers, KeySymbol};
use crate::direction::Direction;
use crate::window_keys::WindowAction;

/// The heading a shortcut is listed under.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum KeyGroup {
    /// Choosing, moving and arranging windows.
    Windows,
    /// The nine tags.
    Tags,
    /// Opening programs and panels.
    Open,
    /// The session, the screen and the machine.
    Session,
}

impl KeyGroup {
    /// Every group, in the order shown.
    pub const ALL: [Self; 4] = [Self::Windows, Self::Tags, Self::Open, Self::Session];

    /// The heading.
    #[must_use]
    pub const fn title(self) -> &'static str {
        match self {
            Self::Windows => "Windows",
            Self::Tags => "Tags",
            Self::Open => "Open",
            Self::Session => "Session",
        }
    }
}

/// The key or keys of a [`Shortcut`], and what they do.
#[derive(Debug, Clone)]
pub enum Keys {
    /// One key. Letters are lowercase here and match in either case.
    One(KeySymbol, CompositorAction),
    /// The digits `1` to `9`; the action gets the digit.
    Digits(fn(u8) -> CompositorAction),
    /// The four arrows; the action gets the direction.
    Arrows(fn(Direction) -> WindowAction),
    /// Handled elsewhere and only listed: what to write after the modifiers.
    Elsewhere(&'static str),
}

/// One line of the table.
#[derive(Debug, Clone)]
pub struct Shortcut {
    /// Where it is listed.
    pub group: KeyGroup,
    /// Exactly the modifiers to hold.
    pub mods: KeyModifiers,
    /// The keys, and what they do.
    pub keys: Keys,
    /// What it does, in a few words. Empty: not listed.
    pub text: Cow<'static, str>,
    /// An escape hatch: resolved before all others.
    pub fixed: bool,
}

impl Shortcut {
    /// The action of `mods + key` if it is this shortcut. `key` is lowercase.
    fn action(&self, mods: KeyModifiers, key: KeySymbol) -> Option<CompositorAction> {
        if self.mods != mods {
            return None;
        }
        match (&self.keys, key) {
            (Keys::One(own, action), key) if *own == key => Some(action.clone()),
            (Keys::Digits(action), KeySymbol::Digit(digit @ 1..=9)) => Some(action(digit)),
            (Keys::Arrows(action), key) => {
                let direction = match key {
                    KeySymbol::Left => Direction::Left,
                    KeySymbol::Right => Direction::Right,
                    KeySymbol::Up => Direction::Up,
                    KeySymbol::Down => Direction::Down,
                    _ => return None,
                };
                Some(CompositorAction::Window(action(direction)))
            }
            _ => None,
        }
    }

    /// [`Self::text`], with the program that opens where that is known.
    fn words(&self, names: &SheetNames<'_>) -> String {
        if let Keys::One(_, CompositorAction::StartApp { app, .. }) = &self.keys
            && let Some(name) = names.apps.get(app)
        {
            return name.chars().filter(|c| !c.is_control()).take(40).collect();
        }
        let program = match &self.keys {
            Keys::One(_, CompositorAction::SpawnTerminal) => names.terminal,
            Keys::One(_, CompositorAction::SpawnLauncher) => names.launcher,
            _ => None,
        };
        let name = program
            .and_then(|program| std::path::Path::new(program).file_name())
            .map(|name| name.to_string_lossy());
        name.map_or_else(
            || self.text.to_string(),
            |name| {
                let name: String = name.chars().filter(|c| !c.is_control()).take(24).collect();
                format!("{} ({name})", self.text)
            },
        )
    }

    /// The chord as people read it, with `main_key` as the name of the `Super` key:
    /// `Super+Shift+F`, `Super+1 … 9`.
    #[must_use]
    pub fn chord(&self, main_key: &str) -> String {
        let mut held = Vec::new();
        for (down, name) in [
            (self.mods.super_key(), main_key),
            (self.mods.ctrl(), "Ctrl"),
            (self.mods.alt(), "Alt"),
            (self.mods.shift(), "Shift"),
        ] {
            if down {
                held.push(name.to_owned());
            }
        }
        match &self.keys {
            Keys::One(key, _) => held.push(key_name(*key)),
            Keys::Digits(_) => held.push("1 … 9".to_owned()),
            Keys::Arrows(_) => held.push("←/→/↑/↓".to_owned()),
            Keys::Elsewhere(what) => return format!("{}{what}", held.join("+")),
        }
        held.join("+")
    }
}

/// `chord` as the keyboard reports it.
const fn symbols(chord: Chord) -> (KeyModifiers, KeySymbol) {
    let mut mods = KeyModifiers::SUPER;
    if chord.ctrl {
        mods = mods.with_ctrl();
    }
    if chord.alt {
        mods = mods.with_alt();
    }
    if chord.shift {
        mods = mods.with_shift();
    }
    let key = match chord.key {
        ChordKey::Letter(letter) => KeySymbol::Letter(letter),
        ChordKey::Digit(digit) => KeySymbol::Digit(digit),
        ChordKey::Function(number) => KeySymbol::Function(number),
        ChordKey::Space => KeySymbol::Space,
        ChordKey::Enter => KeySymbol::Return,
        ChordKey::Escape => KeySymbol::Escape,
        ChordKey::Tab => KeySymbol::Tab,
        ChordKey::Left => KeySymbol::Left,
        ChordKey::Right => KeySymbol::Right,
        ChordKey::Up => KeySymbol::Up,
        ChordKey::Down => KeySymbol::Down,
        ChordKey::PageUp => KeySymbol::PageUp,
        ChordKey::PageDown => KeySymbol::PageDown,
        ChordKey::BracketLeft => KeySymbol::BracketLeft,
        ChordKey::BracketRight => KeySymbol::BracketRight,
    };
    (mods, key)
}

/// What the list says for a layout: "Fair layout: a grid, column after column".
fn layout_text(layouts: &Registry, id: LayoutId) -> String {
    let Some(info) = layouts.info(id) else {
        return format!("{id} layout");
    };
    let more = info.name.split_once(':').map(|(_, more)| more);
    let more = more.map_or_else(String::new, |more| format!(":{more}"));
    format!("{} layout{more}", info.short_name())
}

/// What is printed on `key`.
fn key_name(key: KeySymbol) -> String {
    match key {
        KeySymbol::Letter(letter) => letter.to_ascii_uppercase().to_string(),
        KeySymbol::Digit(digit) => digit.to_string(),
        KeySymbol::Space => "Space".to_owned(),
        KeySymbol::Return => "Enter".to_owned(),
        KeySymbol::Escape => "Escape".to_owned(),
        KeySymbol::Tab => "Tab".to_owned(),
        KeySymbol::Left => "←".to_owned(),
        KeySymbol::Right => "→".to_owned(),
        KeySymbol::Up => "↑".to_owned(),
        KeySymbol::Down => "↓".to_owned(),
        KeySymbol::PageUp => "Page Up".to_owned(),
        KeySymbol::PageDown => "Page Down".to_owned(),
        KeySymbol::BracketLeft => "[".to_owned(),
        KeySymbol::BracketRight => "]".to_owned(),
        KeySymbol::Function(number) => format!("F{number}"),
    }
}

/// What the list for people says that is not in the table itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SheetNames<'a> {
    /// The name of the key the shortcuts call `Super`: another one in a nested session.
    pub main_key: &'a str,
    /// Trellis has the machine to itself, and so the keys without the main key as well: media
    /// keys, power button, virtual terminals. A nested session leaves them to its host.
    pub whole_machine: bool,
    /// The program that opens as terminal, if known. A path is shortened to its name.
    pub terminal: Option<&'a str>,
    /// The launcher the user has set, if any.
    pub launcher: Option<&'a str>,
    /// The names of programs with a shortcut of their own, by the ids of their desktop files.
    pub apps: &'a BTreeMap<String, String>,
}

/// The shortcuts in effect.
#[derive(Debug, Clone)]
pub struct KeyTable {
    shortcuts: Vec<Shortcut>,
}

impl Default for KeyTable {
    fn default() -> Self {
        Self::built_in()
    }
}

const fn row(group: KeyGroup, mods: KeyModifiers, keys: Keys, text: &'static str) -> Shortcut {
    Shortcut {
        group,
        mods,
        keys,
        text: Cow::Borrowed(text),
        fixed: false,
    }
}

/// An escape hatch.
const fn hatch(group: KeyGroup, mods: KeyModifiers, keys: Keys, text: &'static str) -> Shortcut {
    Shortcut {
        group,
        mods,
        keys,
        text: Cow::Borrowed(text),
        fixed: true,
    }
}

const fn key(letter: char, action: CompositorAction) -> Keys {
    Keys::One(KeySymbol::Letter(letter), action)
}

impl KeyTable {
    /// The shortcuts Trellis comes with. One line each, so that two branches that add one do
    /// not touch each other's.
    #[must_use]
    #[rustfmt::skip]
    pub fn built_in() -> Self {
        use CompositorAction as A;
        use KeyGroup::{Open, Session, Tags, Windows};
        use KeySymbol::{BracketLeft, BracketRight, Escape, Function, PageDown, PageUp, Return, Space, Tab};
        use Keys::{Arrows, Digits, Elsewhere, One};
        use WindowAction as W;
        const NONE: KeyModifiers = KeyModifiers::NONE;
        const S: KeyModifiers = KeyModifiers::SUPER;
        const SS: KeyModifiers = KeyModifiers::SUPER_SHIFT;
        const SA: KeyModifiers = KeyModifiers::SUPER.with_alt();
        const SC: KeyModifiers = KeyModifiers::SUPER_CTRL;
        const SCS: KeyModifiers = KeyModifiers::SUPER_CTRL_SHIFT;
        const CA: KeyModifiers = KeyModifiers::NONE.with_ctrl().with_alt();
        let shortcuts = vec![
            row(Windows, S, key('j', A::FocusNext), "Next window"),
            row(Windows, S, key('k', A::FocusPrev), "Previous window"),
            row(Windows, S, Arrows(W::Focus), "Window on that side, or the next screen"),
            row(Windows, S, One(Tab, A::Window(W::Switch { backward: false })), "Window used before; hold and tap on for more"),
            row(Windows, SS, One(Tab, A::Window(W::Switch { backward: true })), "The same, backwards"),
            row(Windows, S, key('u', A::Window(W::FocusUrgent)), "Urgent window"),
            row(Windows, SS, Arrows(W::Swap), "Swap to that side"),
            row(Windows, SS, key('j', A::Window(W::SwapNext)), "Swap with the next window"),
            row(Windows, SS, key('k', A::Window(W::SwapPrev)), "Swap with the one before"),
            row(Windows, SC, One(Return, A::Window(W::Promote)), "Make it the master window"),
            row(Windows, S, key('o', A::Window(W::SendToNextOutput)), "Send to the next screen"),
            row(Windows, S, key('c', A::CloseFocused), "Close the window"),
            row(Windows, SS, key('c', A::CloseFocused), "Close the window"),
            row(Windows, SS, key('q', A::CloseFocused), "Close the window"),
            row(Windows, SS, key('f', A::ToggleFullscreen), "Fullscreen on or off"),
            hatch(Windows, SS, One(Space, A::ToggleFloating), "Float or tile the window"),
            row(Windows, S, key('h', A::AdjustMfact(-0.05)), "Master area narrower"),
            row(Windows, S, key('l', A::AdjustMfact(0.05)), "Master area wider"),
            row(Windows, SC, Arrows(W::Resize), "Move the border that way"),
            row(Windows, SC, key('e', A::Window(W::EvenOut)), "All tiles the same size again"),
            row(Windows, SC, key('t', A::Window(W::Turn)), "Tree: turn the tile and its neighbour"),
            row(Windows, SA, Arrows(W::NextOn), "Tree: the next window opens on that side"),
            row(Windows, S, key('g', A::Window(W::ToggleGroup)), "Group: new windows open as tabs; again: apart"),
            row(Windows, SCS, Arrows(W::Group), "Out of the group, or into the tile on that side"),
            row(Windows, S, One(PageDown, A::Window(W::NextTab)), "Next tab of the group"),
            row(Windows, S, One(PageUp, A::Window(W::PrevTab)), "Previous tab"),
            row(Windows, S, key('t', A::SetLayout(LayoutId::TILE)), "Tiled layout"),
            row(Windows, S, key('m', A::SetLayout(LayoutId::MONOCLE)), "One window at a time"),
            row(Windows, S, key('f', A::SetLayout(LayoutId::FLOATING)), "Floating layout"),
            row(Windows, S, One(BracketRight, A::NextLayout), "Next layout"),
            row(Windows, S, One(BracketLeft, A::PrevLayout), "Previous layout"),
            row(Windows, SS, key('z', A::EditZones), "Edit the zones for windows"),
            row(Windows, SC, key('d', A::ShowDesktop), "Show the desktop; hold and tap on for more"),
            row(Windows, S, Elsewhere(" + left drag"), "Move the window"),
            row(Windows, S, Elsewhere(" + right drag"), "Resize the window"),
            row(Windows, S, Elsewhere(", alone"), "Free a caught pointer"),
            row(Tags, S, Digits(A::ViewTag), "Show a tag"),
            row(Tags, SC, Digits(A::ToggleViewTag), "Add or remove a tag"),
            row(Tags, SS, Digits(A::SendFocusedToTag), "Send the window to a tag"),
            row(Tags, SC, One(Tab, A::Window(W::ViewLastTags)), "Tags shown before"),
            row(Open, S, One(Return, A::SpawnTerminal), "Terminal"),
            row(Open, S, key('r', A::SpawnLauncher), "Launcher"),
            hatch(Open, S, One(Space, A::ToggleAiConsole), "AI chat panel"),
            hatch(Open, SC, One(Space, A::TalkToAi), "Talk to the AI while held"),
            row(Open, S, key('n', A::OpenNotePopup), "Note about this window"),
            row(Open, SS, key('d', A::SpawnDrawer), "Drawer with your widgets"),
            row(Open, SS, key('w', A::ToggleWidgets), "Hide or show all widgets"),
            row(Open, SS, One(Return, A::ToggleScratchpad("terminal".to_owned())), "Scratchpad terminal"),
            row(Open, S, key('s', A::ToggleKeySheet), "This list"),
            row(Open, S, One(Function(1), A::ToggleKeySheet), "This list"),
            row(Open, S, key('v', A::ClipboardList { older: true }), "What was copied before"),
            row(Open, SS, key('v', A::ClipboardList { older: false }), "The same, oldest first"),
            hatch(Open, SS, key('g', A::ModifyOrGraftFocusedApp), ""),
            hatch(Session, SS, key('p', A::TogglePrivacyBlackout), "Privacy Blackout on or off"),
            hatch(Session, SS, key('l', A::LockSession), "Lock"),
            row(Session, SS, key('a', A::ToggleStayAwake(StayAwakeLevel::Idle)), "Stay awake: no idle lock"),
            row(Session, SC, key('a', A::ToggleStayAwake(StayAwakeLevel::Sleep)), "Stay awake: no sleep either"),
            row(Session, SS, key('b', A::BlankScreens), "Screen off now"),
            row(Session, SS, key('n', A::ToggleNightLight), "Night light off until the morning, or on"),
            row(Session, S, One(Escape, A::OpenPowerMenu), "Power menu"),
            row(Session, NONE, Elsewhere("Power button"), "Power menu"),
            hatch(Session, SC, key('r', A::ReloadSession), "Reload Trellis"),
            hatch(Session, SCS, key('r', A::EnterSafeModeRollback), "Safe mode"),
            hatch(Session, SS, key('e', A::ExitSession), "Log out"),
            row(Session, CA, Elsewhere("+F1 … F12"), "Another virtual terminal"),
            row(Session, NONE, Elsewhere("Media keys"), "Volume, microphone, brightness, music"),
        ];
        Self { shortcuts }
    }

    /// Every line, in the order shown within its group.
    #[must_use]
    pub fn shortcuts(&self) -> &[Shortcut] {
        &self.shortcuts
    }

    /// The built-in shortcuts with the user's own put in, and what could not be done, in words
    /// for the log.
    #[must_use]
    pub fn with_settings(keys: &KeysConfig, layouts: &Registry) -> (Self, Vec<String>) {
        let mut table = Self::built_in();
        let mut problems = Vec::new();
        let mut wanted = Vec::new();
        for (name, chord) in &keys.layouts {
            let Some(id) = layouts.resolve(name.as_str()) else {
                problems.push(format!("{chord}: there is no layout `{name}`"));
                continue;
            };
            let (mods, key) = symbols(*chord);
            if let Some(text) = table.untouchable(mods, key) {
                problems.push(format!(
                    "{chord} cannot be the shortcut of layout `{name}`: it stays with \"{text}\""
                ));
                continue;
            }
            wanted.push((id, mods, key));
        }
        // First all that go, so that two layouts can exchange their shortcuts.
        let mut texts = Vec::new();
        for (id, ..) in &wanted {
            let own = |line: &Shortcut| matches!(&line.keys, Keys::One(_, CompositorAction::SetLayout(of)) if of == id);
            let text = table.shortcuts.iter().find(|line| own(line));
            texts.push(text.map_or_else(
                || Cow::Owned(layout_text(layouts, *id)),
                |line| line.text.clone(),
            ));
            table.shortcuts.retain(|line| !own(line));
        }
        for ((id, mods, key), text) in wanted.into_iter().zip(texts) {
            table.free(mods, key, &format!("layout `{id}`"), &mut problems);
            let next =
                |line: &Shortcut| matches!(line.keys, Keys::One(_, CompositorAction::NextLayout));
            let at = table.shortcuts.iter().position(next);
            let line = Shortcut {
                group: KeyGroup::Windows,
                mods,
                keys: Keys::One(key, CompositorAction::SetLayout(id)),
                text,
                fixed: false,
            };
            table.shortcuts.insert(at.unwrap_or(0), line);
        }
        for (id, chord) in &keys.scenes {
            let start = CompositorAction::StartScene(id.clone());
            table.open_with(
                *chord,
                &format!("scene `{id}`"),
                start,
                format!("Scene {id}"),
                &mut problems,
            );
        }
        for (id, app) in &keys.apps {
            let start = CompositorAction::StartApp {
                app: id.clone(),
                new: app.new,
            };
            table.open_with(
                app.keys,
                &format!("program `{id}`"),
                start,
                format!("Program {id}"),
                &mut problems,
            );
        }
        (table, problems)
    }

    /// Gives `chord` to `what`, which opens something.
    fn open_with(
        &mut self,
        chord: Chord,
        what: &str,
        action: CompositorAction,
        text: String,
        problems: &mut Vec<String>,
    ) {
        let (mods, key) = symbols(chord);
        if let Some(text) = self.untouchable(mods, key) {
            problems.push(format!(
                "{chord} cannot be the shortcut of {what}: it stays with \"{text}\""
            ));
            return;
        }
        self.free(mods, key, what, problems);
        self.shortcuts.push(Shortcut {
            group: KeyGroup::Open,
            mods,
            keys: Keys::One(key, action),
            text: Cow::Owned(text),
            fixed: false,
        });
    }

    /// What `mods + key` does, if no setting can take it away.
    fn untouchable(&self, mods: KeyModifiers, key: KeySymbol) -> Option<&str> {
        let line = self.shortcuts.iter().find(|line| {
            let whole = line.fixed || !matches!(line.keys, Keys::One(..));
            whole && line.action(mods, key).is_some()
        })?;
        Some(&line.text)
    }

    /// Takes `mods + key` from whatever has it, for `taker`.
    fn free(
        &mut self,
        mods: KeyModifiers,
        key: KeySymbol,
        taker: &str,
        problems: &mut Vec<String>,
    ) {
        self.shortcuts.retain(|line| {
            let clash = line.action(mods, key).is_some();
            if clash {
                problems.push(format!(
                    "\"{}\" has no shortcut now: {taker} has taken it",
                    line.text
                ));
            }
            !clash
        });
    }

    /// The action of chord `mods + key`: an escape hatch if it is one, else the first line that
    /// has it.
    #[must_use]
    pub fn resolve(&self, mods: KeyModifiers, key: KeySymbol) -> Option<CompositorAction> {
        let key = match key {
            KeySymbol::Letter(letter) => KeySymbol::Letter(letter.to_ascii_lowercase()),
            other => other,
        };
        let first = |fixed: bool| {
            self.shortcuts
                .iter()
                .filter(|shortcut| shortcut.fixed == fixed)
                .find_map(|shortcut| shortcut.action(mods, key))
        };
        first(true).or_else(|| first(false))
    }

    /// The shortcut of every layout that has one, as people read it; `main_key` as in
    /// [`Shortcut::chord`].
    #[must_use]
    pub fn layout_chords(&self, main_key: &str) -> BTreeMap<LayoutId, String> {
        let mut chords = BTreeMap::new();
        for line in &self.shortcuts {
            if let Keys::One(_, CompositorAction::SetLayout(id)) = &line.keys {
                chords.entry(*id).or_insert_with(|| line.chord(main_key));
            }
        }
        chords
    }

    /// The table as a list for people. Neighbours that do the same share an entry.
    #[must_use]
    pub fn sheet(&self, names: &SheetNames<'_>) -> KeySheet {
        let groups = KeyGroup::ALL.into_iter().map(|group| {
            let mut lines: Vec<SheetLine> = Vec::new();
            for shortcut in self.shortcuts.iter().filter(|line| line.group == group) {
                let ours = names.whole_machine || shortcut.mods.super_key();
                if shortcut.text.is_empty() || !ours {
                    continue;
                }
                let chord = shortcut.chord(names.main_key);
                let text = shortcut.words(names);
                match lines.last_mut() {
                    Some(last) if last.text == text => last.chords.push(chord),
                    _ => lines.push(SheetLine {
                        chords: vec![chord],
                        text,
                    }),
                }
            }
            SheetGroup {
                title: group.title().to_owned(),
                lines,
            }
        });
        KeySheet {
            groups: groups.filter(|group| !group.lines.is_empty()).collect(),
        }
    }
}

#[cfg(test)]
mod tests;
