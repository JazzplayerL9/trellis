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
    /// Forward an immutable shell/supervisor escape hatch signal (safe mode, AI console, etc.).
    ShellSignal(&'static str),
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
        (false, true, KeySymbol::Letter('q' | 'Q')) => Some(CompositorAction::CloseFocused),
        (false, true, KeySymbol::Return) => {
            Some(CompositorAction::ToggleScratchpad("terminal".to_owned()))
        }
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
            resolve_keybind(KeyModifiers::SUPER, KeySymbol::Digit(0)),
            None
        );
        assert_eq!(
            resolve_keybind(KeyModifiers::default(), KeySymbol::Letter('m')),
            None
        );
    }
}
