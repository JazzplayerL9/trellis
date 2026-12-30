//! Immutable escape hatches, classic `dwl` keybindings, and typed compositor actions.
//!
//! Security invariant: **Immutable escape hatches** (Privacy Blackout toggle, Safe-Mode
//! rollback chord, AI console, Workshop voice toggle, Modify/Graft focused app) are always
//! evaluated *before* any user-configurable bindings so no misconfigured TOML file or AI
//! tweak can ever trap the user or disable Privacy Blackout.

use trellis_proto::night_light::NightCommand;
use trellis_proto::stay_awake::{AwakeCommand, StayAwakeLevel};
use trellis_proto::{LayoutId, PrivacyState};

/// Wayland `app_id` of the `Super+N` quick-note popup (`trellis-shell --note`).
///
/// The compositor uses it to recognise the popup: never file a note about the popup itself,
/// close it when Privacy Blackout engages, and skip it in reload checkpoints.
pub const NOTE_POPUP_APP_ID: &str = "trellis-note";

/// Longest window title (in characters) passed to the note popup as its hint.
pub const MAX_NOTE_TITLE_CHARS: usize = 256;

/// The window a `Super+N` quick note is about, captured when the chord is pressed.
///
/// Captured in the compositor *before* the popup maps, because the popup is itself a
/// window: once it maps it takes keyboard focus and becomes `focused_window_id`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoteTarget {
    /// Compositor window id ([`trellis_proto::WindowSummary::id`]) focused at the chord.
    pub window_id: u64,
    /// That window's title at the time, shown as a faint hint in the popup.
    pub title: String,
}

/// Builds the argv (after the program name) for `trellis-shell --note`.
///
/// Every value travels as one `--flag=value` element, so a title or command starting with
/// `-` can never be parsed as another option, and nothing passes through a shell. Control
/// characters in the title (a newline in a browser tab title, say) become spaces, and the
/// title is cut to [`MAX_NOTE_TITLE_CHARS`]; it is only a display hint. With no `target`
/// the window flags are omitted and the popup files a note about no particular window.
#[must_use]
pub fn note_popup_args(target: Option<&NoteTarget>, workshop_command: &str) -> Vec<String> {
    let mut args = vec![
        "--note".to_owned(),
        format!("--workshop-command={workshop_command}"),
    ];
    if let Some(t) = target {
        let title: String = t
            .title
            .chars()
            .take(MAX_NOTE_TITLE_CHARS)
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect();
        args.push(format!("--window-id={}", t.window_id));
        args.push(format!("--window-title={title}"));
    }
    args
}

/// Bitmask of logical modifier keys held during a key press.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct KeyModifiers(u8);

impl KeyModifiers {
    const SUPER_BIT: u8 = 0b0001;
    const SHIFT_BIT: u8 = 0b0010;
    const CTRL_BIT: u8 = 0b0100;
    const ALT_BIT: u8 = 0b1000;

    /// Empty modifier set (no modifiers held).
    pub const NONE: Self = Self(0);

    /// Convenience constant for `Super` alone.
    pub const SUPER: Self = Self(Self::SUPER_BIT);

    /// Convenience constant for `Super + Shift`.
    pub const SUPER_SHIFT: Self = Self(Self::SUPER_BIT | Self::SHIFT_BIT);

    /// Convenience constant for `Super + Ctrl`.
    pub const SUPER_CTRL: Self = Self(Self::SUPER_BIT | Self::CTRL_BIT);

    /// Convenience constant for `Super + Ctrl + Shift`.
    pub const SUPER_CTRL_SHIFT: Self = Self(Self::SUPER_BIT | Self::CTRL_BIT | Self::SHIFT_BIT);

    /// Returns a copy with the Super modifier enabled.
    #[must_use]
    pub const fn with_super(self) -> Self {
        Self(self.0 | Self::SUPER_BIT)
    }

    /// Returns a copy with the Shift modifier enabled.
    #[must_use]
    pub const fn with_shift(self) -> Self {
        Self(self.0 | Self::SHIFT_BIT)
    }

    /// Returns a copy with the Ctrl modifier enabled.
    #[must_use]
    pub const fn with_ctrl(self) -> Self {
        Self(self.0 | Self::CTRL_BIT)
    }

    /// Returns a copy with the Alt modifier enabled.
    #[must_use]
    pub const fn with_alt(self) -> Self {
        Self(self.0 | Self::ALT_BIT)
    }

    /// Returns `true` if `self` and `other` have a modifier in common.
    #[must_use]
    pub const fn intersects(self, other: Self) -> bool {
        (self.0 & other.0) != 0
    }

    /// Returns `true` if the Super / Logo modifier is held.
    #[must_use]
    pub const fn super_key(self) -> bool {
        (self.0 & Self::SUPER_BIT) != 0
    }

    /// Returns `true` if Shift is held.
    #[must_use]
    pub const fn shift(self) -> bool {
        (self.0 & Self::SHIFT_BIT) != 0
    }

    /// Returns `true` if Control is held.
    #[must_use]
    pub const fn ctrl(self) -> bool {
        (self.0 & Self::CTRL_BIT) != 0
    }

    /// Returns `true` if Alt is held.
    #[must_use]
    pub const fn alt(self) -> bool {
        (self.0 & Self::ALT_BIT) != 0
    }

    /// Maps `Alt` onto the compositor's `Super` modifier bit (clearing `Alt` while preserving
    /// `Shift` and `Ctrl`). Used by `--nested` dev mode so shortcuts do not fight a host WM's
    /// `Super` bindings.
    #[must_use]
    pub const fn map_alt_to_super(self) -> Self {
        let mut out = Self(self.0 & (Self::SHIFT_BIT | Self::CTRL_BIT));
        if self.alt() {
            out = out.with_super();
        }
        out
    }
}

/// Platform-independent key identifier used by both backend input handlers and headless
/// simulated-interaction tests.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum KeySymbol {
    /// ASCII letter (`'a'..='z'`, normalized lowercase).
    Letter(char),
    /// Top-row digit `1..=9`.
    Digit(u8),
    /// Space bar.
    Space,
    /// Return / Enter key.
    Return,
    /// Escape key.
    Escape,
    /// Tab key.
    Tab,
    /// Left arrow key.
    Left,
    /// Right arrow key.
    Right,
    /// Up arrow key.
    Up,
    /// Down arrow key.
    Down,
    /// `[`.
    BracketLeft,
    /// `]`.
    BracketRight,
}

/// Typed action dispatched to [`crate::CompositorCore`] or emitted to `trellis-supervisor`.
#[derive(Debug, Clone, PartialEq)]
pub enum CompositorAction {
    // --- Immutable Escape Hatches (always highest priority) ---
    /// Toggle compositor-authoritative Privacy Blackout Mode (`Super+Shift+P`).
    TogglePrivacyBlackout,
    /// Switch immediately to `trellis-safe-shell` / rollback (`Super+Ctrl+Shift+R`).
    EnterSafeModeRollback,
    /// Open or close the AI chat panel (`Super+Space`, `trellis-shell --chat`).
    ToggleAiConsole,
    /// Make the focused window float, or put it back into the tiling (`Super+Shift+Space`, as in
    /// sway and i3).
    ToggleFloating,
    /// Open the AI chat panel listening, for as long as the chord is held (`Super+Ctrl+Space`).
    TalkToAi,
    /// Open AI pre-scoped to the focused Living App's source/provenance (`Super+Shift+G`).
    /// Reserved: does nothing yet.
    ModifyOrGraftFocusedApp,
    /// Cleanly exit the Trellis compositor and return to the display manager (`Super+Shift+E`).
    ExitSession,
    /// Save session checkpoint and live-reload upgraded Trellis binaries (`Super+Ctrl+R`).
    ReloadSession,

    // --- Classic `dwl` Window Manager Controls ---
    /// View a single 1-based tag (`1..=9`).
    ViewTag(u8),
    /// Toggle a 1-based tag (`1..=9`) in the active view mask.
    ToggleViewTag(u8),
    /// Move the currently focused window to 1-based tag (`1..=9`).
    SendFocusedToTag(u8),
    /// Cycle focus to the next visible window on the focused output.
    FocusNext,
    /// Cycle focus to the previous visible window on the focused output.
    FocusPrev,
    /// Adjust master-area fraction `mfact` by `delta` (clamped safely to `0.1..=0.9`).
    AdjustMfact(f32),
    /// Adjust master window count `nmaster` by `delta` (clamped safely to `0..=16`).
    IncNmaster(i8),
    /// Switch the focused output's tiling layout.
    SetLayout(LayoutId),
    /// The next layout of `tiling.layout_cycle` on the focused workspace (`Super+]`).
    NextLayout,
    /// The previous layout of `tiling.layout_cycle` on the focused workspace (`Super+[`).
    PrevLayout,
    /// Make the focused window fullscreen, or end that (`Super+Shift+F`).
    ToggleFullscreen,
    /// Request graceful close (`xdg_toplevel::close`) on the currently focused window.
    CloseFocused,
    /// Launch the user's Wayland terminal emulator (`Super+Return`).
    SpawnTerminal,
    /// Launch the application launcher (`Super+R`): `[launcher] command` if set, else the
    /// themed `j4-dmenu-desktop` + `bemenu` menu (see [`crate::launcher`]).
    SpawnLauncher,
    /// Open the quick-note popup about the focused window (`Super+N`); refused during
    /// Privacy Blackout because notes go to the AI workshop.
    OpenNotePopup,
    /// Open or close the drawer of the user's widgets (`Super+Shift+D`).
    SpawnDrawer,
    /// Hide every desktop widget or bring them back (`Super+Shift+W`).
    ToggleWidgets,
    /// Get the windows of the focused output out of the way so that the widgets can be seen, or
    /// bring them back (`Super+Ctrl+D`). Tapping `D` again while `Super+Ctrl` stays held goes
    /// one step on instead: the widgets go too, then everything is back. See
    /// [`crate::CompositorCore::toggle_show_desktop`] and [`crate::hold_gesture`].
    ShowDesktop,
    /// Lock the active Wayland session via `trellis-shell --lock` (`Super+Shift+L`).
    LockSession,
    /// Toggle a named scratchpad slot.
    ToggleScratchpad(String),
    /// Toggle manual stay-awake at this level (`Super+Shift+A`: `idle`, no idle lock or
    /// screen-off; `Super+Ctrl+A`: `sleep`, also no suspend or lid-close sleep). Any level
    /// that is on turns off. See [`crate::stay_awake`].
    ToggleStayAwake(StayAwakeLevel),
    /// Turn the displays off now (`Super+Shift+B`); any input wakes them. See
    /// [`crate::screen_power`].
    BlankScreens,
    /// Open the power menu (`Super+Escape`), as the power button does.
    OpenPowerMenu,
    /// Choose or move a window from the keyboard (`Super+arrows`, `Super+Tab`, ...): see
    /// [`crate::window_keys`] for the list and the chords.
    Window(crate::window_keys::WindowAction),
    /// Turn the night light on or off (`Super+Shift+N`). See [`crate::night_light`].
    ToggleNightLight,
}

impl CompositorAction {
    /// Whether the user chooses a window with this, which then gets the keyboard even from an
    /// open chat panel.
    #[must_use]
    pub const fn moves_focus(&self) -> bool {
        match self {
            Self::FocusNext
            | Self::FocusPrev
            | Self::ViewTag(_)
            | Self::ToggleViewTag(_)
            | Self::ToggleScratchpad(_) => true,
            Self::Window(action) => action.moves_focus(),
            _ => false,
        }
    }
}

/// Side effect produced when executing a [`CompositorAction`] on [`crate::CompositorCore`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActionOutcome {
    /// Window manager state mutated; Wayland toplevel configures should be pushed.
    RelayoutRequired,
    /// Compositor-owned Privacy Blackout state toggled.
    PrivacyChanged(PrivacyState),
    /// Request the Wayland frontend to send `xdg_toplevel::close` to window `id`.
    CloseWindowRequested(u64),
    /// Request the Wayland frontend to spawn the configured terminal (`foot` / `$TERMINAL`).
    SpawnTerminalRequested,
    /// Request the Wayland frontend to spawn the application launcher (`Super+R`, see
    /// [`crate::launcher`]).
    SpawnLauncherRequested,
    /// Request the Wayland frontend to spawn the `Super+N` quick-note popup about the given
    /// window (`None`: no window was focused). Never produced during Privacy Blackout.
    NotePopupRequested(Option<NoteTarget>),
    /// Request the Wayland frontend to open or close the drawer (`Super+Shift+D`).
    SpawnDrawerRequested,
    /// Request the Wayland frontend to have the widgets hidden or brought back
    /// (`Super+Shift+W`).
    ToggleWidgetsRequested,
    /// Request the Wayland frontend to lock the session via `trellis-shell --lock`.
    LockSessionRequested,
    /// Forward an immutable shell/supervisor escape hatch signal (safe mode, AI console, etc.).
    ShellSignal(&'static str),
    /// User requested a clean compositor/session logout (`Super+Shift+E`).
    ExitRequested,
    /// User requested an in-session live reload of upgraded Trellis binaries (`Super+Ctrl+R`).
    ReloadRequested,
    /// Apply this stay-awake command in the Wayland frontend (`Super+Shift+A` / `Super+Ctrl+A` /
    /// `Super+Shift+B`).
    StayAwakeRequested(AwakeCommand),
    /// Request the Wayland frontend to open the power menu (`Super+Escape`).
    PowerMenuRequested,
    /// Apply this night light command in the Wayland frontend (`Super+Shift+N`).
    NightLightRequested(NightCommand),
    /// Action had no effect (e.g., closing when no window is focused).
    NoOp,
}

/// The chord for [`CompositorAction::SpawnDrawer`], as log messages name it.
pub const DRAWER_SHORTCUT: &str = "Super+Shift+D";

/// The chord for [`CompositorAction::ToggleWidgets`], as log messages name it.
pub const WIDGETS_SHORTCUT: &str = "Super+Shift+W";

/// The chord for [`CompositorAction::ShowDesktop`], as the documentation names it.
pub const SHOW_DESKTOP_SHORTCUT: &str = "Super+Ctrl+D";

/// Resolves a physical or simulated `(KeyModifiers, KeySymbol)` chord into a
/// [`CompositorAction`].
///
/// Immutable escape hatches are always checked first and cannot be overridden.
#[must_use]
pub fn resolve_keybind(mods: KeyModifiers, key: KeySymbol) -> Option<CompositorAction> {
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
        (false, false, KeySymbol::Letter('i' | 'I')) => Some(CompositorAction::IncNmaster(1)),
        (false, false, KeySymbol::Letter('d' | 'D')) => Some(CompositorAction::IncNmaster(-1)),
        (false, false, KeySymbol::Letter('t' | 'T')) => {
            Some(CompositorAction::SetLayout(LayoutId::TILE))
        }
        (false, false, KeySymbol::Letter('m' | 'M')) => {
            Some(CompositorAction::SetLayout(LayoutId::MONOCLE))
        }
        (false, false, KeySymbol::Letter('f' | 'F')) => {
            Some(CompositorAction::SetLayout(LayoutId::FLOATING))
        }
        (false, false, KeySymbol::BracketRight) => Some(CompositorAction::NextLayout),
        (false, false, KeySymbol::BracketLeft) => Some(CompositorAction::PrevLayout),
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
        _ => crate::window_keys::resolve_window_key(mods, key).map(CompositorAction::Window),
    }
}

/// Stateful tracker translating raw Linux `evdev` scancodes (press/release) into
/// [`KeyModifiers`] and [`KeySymbol`] pairs.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct EvdevKeyTracker {
    held_bits: u8,
}

impl EvdevKeyTracker {
    const LEFT_SUPER: u8 = 1 << 0;
    const RIGHT_SUPER: u8 = 1 << 1;
    const LEFT_SHIFT: u8 = 1 << 2;
    const RIGHT_SHIFT: u8 = 1 << 3;
    const LEFT_CTRL: u8 = 1 << 4;
    const RIGHT_CTRL: u8 = 1 << 5;
    const LEFT_ALT: u8 = 1 << 6;
    const RIGHT_ALT: u8 = 1 << 7;

    /// Returns the currently held [`KeyModifiers`].
    #[must_use]
    pub const fn modifiers(&self) -> KeyModifiers {
        let mut mods = KeyModifiers::NONE;
        if (self.held_bits & (Self::LEFT_SUPER | Self::RIGHT_SUPER)) != 0 {
            mods = mods.with_super();
        }
        if (self.held_bits & (Self::LEFT_SHIFT | Self::RIGHT_SHIFT)) != 0 {
            mods = mods.with_shift();
        }
        if (self.held_bits & (Self::LEFT_CTRL | Self::RIGHT_CTRL)) != 0 {
            mods = mods.with_ctrl();
        }
        if (self.held_bits & (Self::LEFT_ALT | Self::RIGHT_ALT)) != 0 {
            mods = mods.with_alt();
        }
        mods
    }

    const fn set_bit(&mut self, mask: u8, pressed: bool) {
        if pressed {
            self.held_bits |= mask;
        } else {
            self.held_bits &= !mask;
        }
    }

    /// Clears all tracked modifier bits (call on host window focus loss to avoid stuck keys).
    pub const fn reset(&mut self) {
        self.held_bits = 0;
    }

    /// Updates held modifier state for `evdev_code`, returning `Some((mods, symbol))` when
    /// a non-modifier key is pressed (`pressed == true`).
    pub const fn handle_evdev(
        &mut self,
        evdev_code: u32,
        pressed: bool,
    ) -> Option<(KeyModifiers, KeySymbol)> {
        let modifier_mask = match evdev_code {
            125 => Some(Self::LEFT_SUPER),
            126 => Some(Self::RIGHT_SUPER),
            42 => Some(Self::LEFT_SHIFT),
            54 => Some(Self::RIGHT_SHIFT),
            29 => Some(Self::LEFT_CTRL),
            97 => Some(Self::RIGHT_CTRL),
            56 => Some(Self::LEFT_ALT),
            100 => Some(Self::RIGHT_ALT),
            _ => None,
        };
        if let Some(mask) = modifier_mask {
            self.set_bit(mask, pressed);
            return None;
        }

        if !pressed {
            return None;
        }
        match evdev_to_key_symbol(evdev_code) {
            Some(sym) => Some((self.modifiers(), sym)),
            None => None,
        }
    }
}

/// The modifier that the Linux `evdev` scancode `evdev_code` is (left or right), if it is one.
#[must_use]
pub const fn evdev_to_modifier(evdev_code: u32) -> Option<KeyModifiers> {
    match evdev_code {
        125 | 126 => Some(KeyModifiers::SUPER),
        42 | 54 => Some(KeyModifiers::NONE.with_shift()),
        29 | 97 => Some(KeyModifiers::NONE.with_ctrl()),
        56 | 100 => Some(KeyModifiers::NONE.with_alt()),
        _ => None,
    }
}

/// Converts a standard US-QWERTY Linux `evdev` scancode into a [`KeySymbol`].
#[must_use]
pub const fn evdev_to_key_symbol(evdev_code: u32) -> Option<KeySymbol> {
    match evdev_code {
        1 => Some(KeySymbol::Escape),
        15 => Some(KeySymbol::Tab),
        103 => Some(KeySymbol::Up),
        105 => Some(KeySymbol::Left),
        106 => Some(KeySymbol::Right),
        108 => Some(KeySymbol::Down),
        2 => Some(KeySymbol::Digit(1)),
        3 => Some(KeySymbol::Digit(2)),
        4 => Some(KeySymbol::Digit(3)),
        5 => Some(KeySymbol::Digit(4)),
        6 => Some(KeySymbol::Digit(5)),
        7 => Some(KeySymbol::Digit(6)),
        8 => Some(KeySymbol::Digit(7)),
        9 => Some(KeySymbol::Digit(8)),
        10 => Some(KeySymbol::Digit(9)),
        16 => Some(KeySymbol::Letter('q')),
        17 => Some(KeySymbol::Letter('w')),
        18 => Some(KeySymbol::Letter('e')),
        19 => Some(KeySymbol::Letter('r')),
        20 => Some(KeySymbol::Letter('t')),
        21 => Some(KeySymbol::Letter('y')),
        22 => Some(KeySymbol::Letter('u')),
        23 => Some(KeySymbol::Letter('i')),
        24 => Some(KeySymbol::Letter('o')),
        25 => Some(KeySymbol::Letter('p')),
        26 => Some(KeySymbol::BracketLeft),
        27 => Some(KeySymbol::BracketRight),
        28 | 96 => Some(KeySymbol::Return),
        30 => Some(KeySymbol::Letter('a')),
        31 => Some(KeySymbol::Letter('s')),
        32 => Some(KeySymbol::Letter('d')),
        33 => Some(KeySymbol::Letter('f')),
        34 => Some(KeySymbol::Letter('g')),
        35 => Some(KeySymbol::Letter('h')),
        36 => Some(KeySymbol::Letter('j')),
        37 => Some(KeySymbol::Letter('k')),
        38 => Some(KeySymbol::Letter('l')),
        44 => Some(KeySymbol::Letter('z')),
        45 => Some(KeySymbol::Letter('x')),
        46 => Some(KeySymbol::Letter('c')),
        47 => Some(KeySymbol::Letter('v')),
        48 => Some(KeySymbol::Letter('b')),
        49 => Some(KeySymbol::Letter('n')),
        50 => Some(KeySymbol::Letter('m')),
        57 => Some(KeySymbol::Space),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn immutable_escape_hatches_and_dwl_bindings_resolve_deterministically() {
        assert_eq!(
            resolve_keybind(KeyModifiers::SUPER_SHIFT, KeySymbol::Letter('p')),
            Some(CompositorAction::TogglePrivacyBlackout)
        );
        assert_eq!(
            resolve_keybind(KeyModifiers::SUPER_CTRL_SHIFT, KeySymbol::Letter('r')),
            Some(CompositorAction::EnterSafeModeRollback)
        );
        assert_eq!(
            resolve_keybind(KeyModifiers::SUPER, KeySymbol::Space),
            Some(CompositorAction::ToggleAiConsole)
        );
        assert_eq!(
            resolve_keybind(KeyModifiers::SUPER_SHIFT, KeySymbol::Space),
            Some(CompositorAction::ToggleFloating)
        );
        assert_eq!(
            resolve_keybind(KeyModifiers::SUPER_CTRL, KeySymbol::Space),
            Some(CompositorAction::TalkToAi)
        );
        assert_eq!(
            resolve_keybind(KeyModifiers::SUPER, KeySymbol::Digit(3)),
            Some(CompositorAction::ViewTag(3))
        );
        assert_eq!(
            resolve_keybind(KeyModifiers::SUPER_CTRL, KeySymbol::Digit(3)),
            Some(CompositorAction::ToggleViewTag(3))
        );
        assert_eq!(
            resolve_keybind(KeyModifiers::SUPER_SHIFT, KeySymbol::Digit(3)),
            Some(CompositorAction::SendFocusedToTag(3))
        );
        assert_eq!(
            resolve_keybind(KeyModifiers::SUPER, KeySymbol::Letter('c')),
            Some(CompositorAction::CloseFocused)
        );
        assert_eq!(
            resolve_keybind(KeyModifiers::SUPER_SHIFT, KeySymbol::Letter('c')),
            Some(CompositorAction::CloseFocused)
        );
        assert_eq!(
            resolve_keybind(KeyModifiers::SUPER, KeySymbol::Digit(0)),
            None
        );
        assert_eq!(
            resolve_keybind(KeyModifiers::default(), KeySymbol::Letter('m')),
            None
        );
        assert_eq!(
            resolve_keybind(KeyModifiers::SUPER_SHIFT, KeySymbol::Letter('e')),
            Some(CompositorAction::ExitSession)
        );
        assert_eq!(
            resolve_keybind(KeyModifiers::SUPER_SHIFT, KeySymbol::Letter('l')),
            Some(CompositorAction::LockSession)
        );
    }

    #[test]
    fn the_logged_shortcuts_are_the_ones_that_work() -> Result<(), &'static str> {
        for (shortcut, action) in [
            (DRAWER_SHORTCUT, CompositorAction::SpawnDrawer),
            (WIDGETS_SHORTCUT, CompositorAction::ToggleWidgets),
            (SHOW_DESKTOP_SHORTCUT, CompositorAction::ShowDesktop),
        ] {
            let (mods, key) = shortcut.rsplit_once('+').ok_or("no modifiers")?;
            let mods = match mods {
                "Super" => KeyModifiers::SUPER,
                "Super+Shift" => KeyModifiers::SUPER_SHIFT,
                "Super+Ctrl" => KeyModifiers::SUPER_CTRL,
                _ => return Err("unknown modifiers"),
            };
            let key = key.chars().next().ok_or("no key")?.to_ascii_lowercase();
            assert_eq!(resolve_keybind(mods, KeySymbol::Letter(key)), Some(action));
        }
        Ok(())
    }

    #[test]
    fn every_default_binding_resolves_to_its_action() {
        use CompositorAction as A;
        use KeySymbol::{Letter, Return};
        let s = KeyModifiers::SUPER;
        let ss = KeyModifiers::SUPER_SHIFT;
        let sc = KeyModifiers::SUPER_CTRL;
        let table = [
            (ss, Letter('g'), A::ModifyOrGraftFocusedApp),
            (sc, Letter('r'), A::ReloadSession),
            (s, Letter('j'), A::FocusNext),
            (s, Letter('k'), A::FocusPrev),
            (s, Letter('h'), A::AdjustMfact(-0.05)),
            (s, Letter('l'), A::AdjustMfact(0.05)),
            (s, Letter('i'), A::IncNmaster(1)),
            (s, Letter('d'), A::IncNmaster(-1)),
            (s, Letter('t'), A::SetLayout(LayoutId::TILE)),
            (s, Letter('m'), A::SetLayout(LayoutId::MONOCLE)),
            (s, Letter('f'), A::SetLayout(LayoutId::FLOATING)),
            (s, KeySymbol::BracketRight, A::NextLayout),
            (s, KeySymbol::BracketLeft, A::PrevLayout),
            (ss, Letter('f'), A::ToggleFullscreen),
            (ss, Letter('q'), A::CloseFocused),
            (s, Letter('r'), A::SpawnLauncher),
            (s, Letter('n'), A::OpenNotePopup),
            (ss, Letter('d'), A::SpawnDrawer),
            (ss, Letter('w'), A::ToggleWidgets),
            (sc, Letter('d'), A::ShowDesktop),
            (ss, Letter('a'), A::ToggleStayAwake(StayAwakeLevel::Idle)),
            (sc, Letter('a'), A::ToggleStayAwake(StayAwakeLevel::Sleep)),
            (ss, Letter('b'), A::BlankScreens),
            (ss, Letter('n'), A::ToggleNightLight),
            (s, KeySymbol::Escape, A::OpenPowerMenu),
            (s, Return, A::SpawnTerminal),
            (ss, Return, A::ToggleScratchpad("terminal".to_owned())),
        ];
        for (mods, key, want) in table {
            assert_eq!(resolve_keybind(mods, key), Some(want), "{mods:?}+{key:?}");
        }
    }

    #[test]
    fn modifier_scancodes_are_known_on_both_sides_and_nothing_else_is() {
        let ctrl = KeyModifiers::NONE.with_ctrl();
        let shift = KeyModifiers::NONE.with_shift();
        let alt = KeyModifiers::NONE.with_alt();
        for (codes, modifier) in [
            ([125, 126], KeyModifiers::SUPER),
            ([29, 97], ctrl),
            ([42, 54], shift),
            ([56, 100], alt),
        ] {
            for code in codes {
                assert_eq!(evdev_to_modifier(code), Some(modifier), "{code}");
                assert_eq!(evdev_to_key_symbol(code), None, "{code}");
            }
        }
        for code in [0, 32, 57, 124, 127, u32::MAX] {
            assert_eq!(evdev_to_modifier(code), None, "{code}");
        }
        assert!(KeyModifiers::SUPER_CTRL.intersects(ctrl));
        assert!(KeyModifiers::SUPER_CTRL.intersects(KeyModifiers::SUPER_SHIFT));
        assert!(!KeyModifiers::SUPER_CTRL.intersects(shift));
        assert!(!KeyModifiers::SUPER_CTRL.intersects(KeyModifiers::NONE));
        assert!(!KeyModifiers::NONE.intersects(KeyModifiers::NONE));
    }

    #[test]
    fn show_desktop_has_one_chord_and_leaves_its_neighbours_alone() {
        for key in [KeySymbol::Letter('d'), KeySymbol::Letter('D')] {
            assert_eq!(
                resolve_keybind(KeyModifiers::SUPER_CTRL, key),
                Some(CompositorAction::ShowDesktop)
            );
        }
        let d = KeySymbol::Letter('d');
        assert_eq!(
            resolve_keybind(KeyModifiers::SUPER, d),
            Some(CompositorAction::IncNmaster(-1))
        );
        assert_eq!(
            resolve_keybind(KeyModifiers::SUPER_SHIFT, d),
            Some(CompositorAction::SpawnDrawer)
        );
        for mods in [
            KeyModifiers::NONE.with_ctrl(),
            KeyModifiers::SUPER_CTRL_SHIFT,
            KeyModifiers::SUPER_CTRL.with_alt(),
        ] {
            assert_eq!(resolve_keybind(mods, d), None, "{mods:?}+D is unbound");
        }
        assert!(!CompositorAction::ShowDesktop.moves_focus());
        // Evdev: LeftSuper (125) + LeftCtrl (29) + D (32).
        let mut tracker = EvdevKeyTracker::default();
        let _ = tracker.handle_evdev(125, true);
        let _ = tracker.handle_evdev(29, true);
        let chord = tracker.handle_evdev(32, true);
        assert_eq!(
            chord.and_then(|(m, k)| resolve_keybind(m, k)),
            Some(CompositorAction::ShowDesktop)
        );
    }

    #[test]
    fn super_n_opens_the_note_popup_and_no_other_modifier_combination_does() {
        for key in [KeySymbol::Letter('n'), KeySymbol::Letter('N')] {
            assert_eq!(
                resolve_keybind(KeyModifiers::SUPER, key),
                Some(CompositorAction::OpenNotePopup)
            );
        }
        for mods in [
            KeyModifiers::NONE,
            KeyModifiers::SUPER_SHIFT,
            KeyModifiers::SUPER_CTRL,
            KeyModifiers::SUPER_CTRL_SHIFT,
            KeyModifiers::SUPER.with_alt(),
        ] {
            assert_ne!(
                resolve_keybind(mods, KeySymbol::Letter('n')),
                Some(CompositorAction::OpenNotePopup),
                "{mods:?}+N must not open the note popup"
            );
        }
        // Neighbouring bindings are untouched by the new chord.
        assert_eq!(
            resolve_keybind(KeyModifiers::SUPER, KeySymbol::Letter('r')),
            Some(CompositorAction::SpawnLauncher)
        );
        assert_eq!(
            resolve_keybind(KeyModifiers::SUPER, KeySymbol::Letter('m')),
            Some(CompositorAction::SetLayout(LayoutId::MONOCLE))
        );
        // The evdev path reaches the same action: LeftSuper (125) + N (49).
        let mut tracker = EvdevKeyTracker::default();
        assert_eq!(tracker.handle_evdev(125, true), None);
        let chord = tracker.handle_evdev(49, true);
        assert_eq!(chord, Some((KeyModifiers::SUPER, KeySymbol::Letter('n'))));
        assert_eq!(
            chord.and_then(|(m, k)| resolve_keybind(m, k)),
            Some(CompositorAction::OpenNotePopup)
        );
    }

    #[test]
    fn the_night_light_chord_is_exact_and_reaches_the_toggle_outcome()
    -> Result<(), trellis_proto::ProtoError> {
        for mods in [
            KeyModifiers::SUPER_CTRL,
            KeyModifiers::SUPER_CTRL_SHIFT,
            KeyModifiers::SUPER_SHIFT.with_alt(),
            KeyModifiers::NONE.with_shift(),
        ] {
            assert_eq!(resolve_keybind(mods, KeySymbol::Letter('n')), None);
        }
        let mut core = crate::CompositorCore::new(trellis_proto::TrellisConfig::default())?;
        for key in ['n', 'N'] {
            let action = resolve_keybind(KeyModifiers::SUPER_SHIFT, KeySymbol::Letter(key));
            assert_eq!(action, Some(CompositorAction::ToggleNightLight));
            assert_eq!(
                action.map(|a| core.execute_action(a)),
                Some(ActionOutcome::NightLightRequested(NightCommand::Toggle))
            );
        }
        // The evdev path: LeftSuper (125) + LeftShift (42) + N (49).
        let mut tracker = EvdevKeyTracker::default();
        let _ = tracker.handle_evdev(125, true);
        let _ = tracker.handle_evdev(42, true);
        assert_eq!(
            tracker
                .handle_evdev(49, true)
                .and_then(|(m, k)| resolve_keybind(m, k)),
            Some(CompositorAction::ToggleNightLight)
        );
        Ok(())
    }

    #[test]
    fn stay_awake_chords_are_exact_and_reach_the_toggle_outcome()
    -> Result<(), trellis_proto::ProtoError> {
        for mods in [
            KeyModifiers::SUPER,
            KeyModifiers::SUPER_CTRL_SHIFT,
            KeyModifiers::SUPER_SHIFT.with_alt(),
            KeyModifiers::NONE.with_shift(),
        ] {
            assert_eq!(
                resolve_keybind(mods, KeySymbol::Letter('a')),
                None,
                "{mods:?}+A is unbound"
            );
        }
        let mut core = crate::CompositorCore::new(trellis_proto::TrellisConfig::default())?;
        for (mods, level) in [
            (KeyModifiers::SUPER_SHIFT, StayAwakeLevel::Idle),
            (KeyModifiers::SUPER_CTRL, StayAwakeLevel::Sleep),
        ] {
            let action = resolve_keybind(mods, KeySymbol::Letter('A'));
            assert_eq!(action, Some(CompositorAction::ToggleStayAwake(level)));
            assert_eq!(
                action.map(|a| core.execute_action(a)),
                Some(ActionOutcome::StayAwakeRequested(AwakeCommand::Toggle(
                    level
                )))
            );
        }
        for mods in [KeyModifiers::SUPER, KeyModifiers::SUPER_CTRL] {
            assert_eq!(resolve_keybind(mods, KeySymbol::Letter('b')), None);
        }
        assert_eq!(
            core.execute_action(CompositorAction::BlankScreens),
            ActionOutcome::StayAwakeRequested(AwakeCommand::Blank)
        );
        // Evdev: LeftSuper (125) + LeftShift (42) + A (30).
        let mut tracker = EvdevKeyTracker::default();
        let _ = tracker.handle_evdev(125, true);
        let _ = tracker.handle_evdev(42, true);
        assert_eq!(
            tracker.handle_evdev(30, true),
            Some((KeyModifiers::SUPER_SHIFT, KeySymbol::Letter('a')))
        );
        Ok(())
    }

    #[test]
    fn note_popup_args_pass_each_value_as_one_flag_element() {
        let target = NoteTarget {
            window_id: 42,
            title: "-rf \"Floaty\" Jumper\nbeta".to_owned(),
        };
        assert_eq!(
            note_popup_args(Some(&target), "/opt/ws bin/trellis-workshop"),
            vec![
                "--note".to_owned(),
                "--workshop-command=/opt/ws bin/trellis-workshop".to_owned(),
                "--window-id=42".to_owned(),
                "--window-title=-rf \"Floaty\" Jumper beta".to_owned(),
            ]
        );
        assert_eq!(
            note_popup_args(None, "trellis-workshop"),
            vec![
                "--note".to_owned(),
                "--workshop-command=trellis-workshop".to_owned()
            ]
        );
        let max_id = NoteTarget {
            window_id: u64::MAX,
            title: String::new(),
        };
        assert_eq!(
            note_popup_args(Some(&max_id), "w")
                .get(2)
                .map(String::as_str),
            Some("--window-id=18446744073709551615")
        );
    }

    #[test]
    fn note_popup_title_hint_is_capped_at_the_char_limit() {
        let target = NoteTarget {
            window_id: 7,
            title: "é".repeat(MAX_NOTE_TITLE_CHARS + 50),
        };
        let args = note_popup_args(Some(&target), "w");
        let title = args
            .last()
            .and_then(|a| a.strip_prefix("--window-title="))
            .map(|t| t.chars().count());
        assert_eq!(title, Some(MAX_NOTE_TITLE_CHARS));
        let exact = NoteTarget {
            window_id: 7,
            title: "a".repeat(MAX_NOTE_TITLE_CHARS),
        };
        let args = note_popup_args(Some(&exact), "w");
        assert_eq!(
            args.last().map(String::len),
            Some("--window-title=".len() + MAX_NOTE_TITLE_CHARS)
        );
    }

    #[test]
    fn evdev_key_tracker_resolves_chords_and_releases_modifiers_cleanly() {
        let mut tracker = EvdevKeyTracker::default();
        assert_eq!(tracker.modifiers(), KeyModifiers::NONE);

        // Press LeftSuper (125) + LeftShift (42) + E (18) -> ExitSession chord.
        assert_eq!(tracker.handle_evdev(125, true), None);
        assert_eq!(tracker.handle_evdev(42, true), None);
        assert_eq!(
            tracker.handle_evdev(18, true),
            Some((KeyModifiers::SUPER_SHIFT, KeySymbol::Letter('e')))
        );

        // Release E emits nothing; release Shift leaves Super alone.
        assert_eq!(tracker.handle_evdev(18, false), None);
        assert_eq!(tracker.handle_evdev(42, false), None);
        assert_eq!(tracker.modifiers(), KeyModifiers::SUPER);

        // Press 2 (evdev 3) -> Super+2.
        assert_eq!(
            tracker.handle_evdev(3, true),
            Some((KeyModifiers::SUPER, KeySymbol::Digit(2)))
        );
        // Unknown evdev code returns None cleanly.
        assert_eq!(tracker.handle_evdev(999, true), None);

        // Alt->Super remapping for nested dev sessions + focus-loss reset.
        tracker.reset();
        assert_eq!(tracker.modifiers(), KeyModifiers::NONE);
        assert_eq!(tracker.handle_evdev(56, true), None); // LeftAlt
        assert_eq!(tracker.handle_evdev(42, true), None); // LeftShift
        assert_eq!(
            tracker.modifiers().map_alt_to_super(),
            KeyModifiers::SUPER_SHIFT
        );
    }
}
