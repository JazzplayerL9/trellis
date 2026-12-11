//! Immutable escape hatches, classic `dwl` keybindings, and typed compositor actions.
//!
//! Security invariant: **Immutable escape hatches** (Privacy Blackout toggle, Safe-Mode
//! rollback chord, AI console, Workshop voice toggle, Modify/Graft focused app) are always
//! evaluated *before* any user-configurable bindings so no misconfigured TOML file or AI
//! tweak can ever trap the user or disable Privacy Blackout.

use trellis_proto::{LayoutKind, PrivacyState};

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
}

/// Typed action dispatched to [`crate::CompositorCore`] or emitted to `trellis-supervisor`.
#[derive(Debug, Clone, PartialEq)]
pub enum CompositorAction {
    // --- Immutable Escape Hatches (always highest priority) ---
    /// Toggle compositor-authoritative Privacy Blackout Mode (`Super+Shift+P`).
    TogglePrivacyBlackout,
    /// Switch immediately to `trellis-safe-shell` / rollback (`Super+Ctrl+Shift+R`).
    EnterSafeModeRollback,
    /// Summon or hide the AI slide-out text console (`Super+Space`).
    ToggleAiConsole,
    /// Start/stop Jarvis Workshop voice dialogue (`Super+Shift+Space`).
    ToggleVoiceWorkshop,
    /// Open AI pre-scoped to the focused Living App's source/provenance (`Super+Shift+G`).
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
    /// Adjust master window count `nmaster` by `delta` (clamped safely to `1..=16`).
    IncNmaster(i8),
    /// Switch the focused output's tiling layout.
    SetLayout(LayoutKind),
    /// Request graceful close (`xdg_toplevel::close`) on the currently focused window.
    CloseFocused,
    /// Launch the user's Wayland terminal emulator (`Super+Return`).
    SpawnTerminal,
    /// Launch the interactive desktop application launcher (`Super+R`).
    SpawnLauncher,
    /// Launch the Rhai ephemeral-tool slide-out drawer (`Super+Shift+D`).
    SpawnDrawer,
    /// Lock the active Wayland session via `trellis-shell --lock` (`Super+Shift+L`).
    LockSession,
    /// Toggle a named scratchpad slot.
    ToggleScratchpad(String),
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
    /// Request the Wayland frontend to spawn the interactive application launcher (`Super+R`).
    SpawnLauncherRequested,
    /// Request the Wayland frontend to spawn the Rhai slide-out drawer (`Super+Shift+D`).
    SpawnDrawerRequested,
    /// Request the Wayland frontend to lock the session via `trellis-shell --lock`.
    LockSessionRequested,
    /// Forward an immutable shell/supervisor escape hatch signal (safe mode, AI console, etc.).
    ShellSignal(&'static str),
    /// User requested a clean compositor/session logout (`Super+Shift+E`).
    ExitRequested,
    /// User requested an in-session live reload of upgraded Trellis binaries (`Super+Ctrl+R`).
    ReloadRequested,
    /// Action had no effect (e.g., closing when no window is focused).
    NoOp,
}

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
        (false, true, KeySymbol::Space) => return Some(CompositorAction::ToggleVoiceWorkshop),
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
            Some(CompositorAction::SetLayout(LayoutKind::Tile))
        }
        (false, false, KeySymbol::Letter('m' | 'M')) => {
            Some(CompositorAction::SetLayout(LayoutKind::Monocle))
        }
        (false, false, KeySymbol::Letter('f' | 'F')) => {
            Some(CompositorAction::SetLayout(LayoutKind::Floating))
        }
        (false, false | true, KeySymbol::Letter('c' | 'C'))
        | (false, true, KeySymbol::Letter('q' | 'Q')) => Some(CompositorAction::CloseFocused),
        (false, false, KeySymbol::Letter('r' | 'R')) => Some(CompositorAction::SpawnLauncher),
        (false, true, KeySymbol::Letter('d' | 'D')) => Some(CompositorAction::SpawnDrawer),
        (false, false, KeySymbol::Return) => Some(CompositorAction::SpawnTerminal),
        (false, true, KeySymbol::Return) => {
            Some(CompositorAction::ToggleScratchpad("terminal".to_owned()))
        }
        _ => None,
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

/// Converts a standard US-QWERTY Linux `evdev` scancode into a [`KeySymbol`].
#[must_use]
pub const fn evdev_to_key_symbol(evdev_code: u32) -> Option<KeySymbol> {
    match evdev_code {
        1 => Some(KeySymbol::Escape),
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
            Some(CompositorAction::ToggleVoiceWorkshop)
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
