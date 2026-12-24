//! Compositor-authoritative Privacy Blackout state machine and Wayland protocol gate.
//!
//! A critical security detail modeled here: **user hotkey privacy** and **screen-lock
//! privacy** are tracked as independent booleans. If a user manually activates Privacy
//! Blackout, locks their laptop, and later unlocks it, Privacy Blackout remains active
//! until the user explicitly toggles it off with the hardcoded compositor hotkey.

use trellis_proto::{ClientRole, PrivacyState, PrivacyTrigger};

/// Sensitive Wayland / compositor protocols gated during Privacy Blackout Mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GatedProtocol {
    /// `wlr-screencopy-v1` / `ext-image-copy-capture-v1`.
    Screencopy,
    /// `ext-data-control-v1` clipboard observation/manipulation.
    DataControl,
    /// `wlr-foreign-toplevel-management-v1` window list inspection.
    ForeignToplevel,
    /// `virtual-keyboard-v1` / `virtual-pointer-v1` synthetic input injection.
    VirtualInput,
}

/// Screen-lock state as seen by the privacy gate.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum ScreenLock {
    /// Session is not locked.
    #[default]
    Unlocked,
    /// Locked while `blackout_on_screen_lock` was disabled.
    Locked,
    /// Locked and blacked out. **Latched:** once a lock blacks out, only unlocking ends it,
    /// so a config hot-reload that turns the policy off (possibly written by an AI agent with
    /// file access) cannot end a lock blackout early.
    LockedBlackout,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct PrivacyPolicy {
    blackout_on_screen_lock: bool,
    mask_clipboard_after_blackout: bool,
}

/// Authoritative Privacy Blackout gate owned exclusively by `trellis-comp`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PrivacyGate {
    user_hotkey_active: bool,
    screen_lock: ScreenLock,
    clipboard_masked: bool,
    policy: PrivacyPolicy,
}

impl PrivacyGate {
    /// Creates a new [`PrivacyGate`] configured from [`trellis_proto::config::PrivacyConfig`].
    #[must_use]
    pub const fn new(blackout_on_screen_lock: bool, mask_clipboard_after_blackout: bool) -> Self {
        Self {
            user_hotkey_active: false,
            screen_lock: ScreenLock::Unlocked,
            clipboard_masked: false,
            policy: PrivacyPolicy {
                blackout_on_screen_lock,
                mask_clipboard_after_blackout,
            },
        }
    }

    /// Updates non-authoritative policy flags (for example after a TOML config hot-reload)
    /// without ever clearing an active blackout: neither a user-hotkey blackout nor a
    /// screen-lock blackout already in force can be ended by a policy change. Enabling
    /// `blackout_on_screen_lock` while locked engages the blackout immediately.
    pub const fn apply_policy(
        &mut self,
        blackout_on_screen_lock: bool,
        mask_clipboard_after_blackout: bool,
    ) {
        let was_active = self.is_active();
        self.policy.blackout_on_screen_lock = blackout_on_screen_lock;
        self.policy.mask_clipboard_after_blackout = mask_clipboard_after_blackout;
        if blackout_on_screen_lock && matches!(self.screen_lock, ScreenLock::Locked) {
            self.screen_lock = ScreenLock::LockedBlackout;
        }
        self.update_clipboard_mask(was_active);
    }

    /// Toggles Privacy Blackout in response to the hardcoded compositor keybind and returns
    /// the resulting [`PrivacyState`].
    pub const fn toggle_user_hotkey(&mut self) -> PrivacyState {
        let was_active = self.is_active();
        self.user_hotkey_active = !self.user_hotkey_active;
        self.update_clipboard_mask(was_active);
        self.state()
    }

    /// Updates lock-screen state (`ext-session-lock-v1`) and returns the resulting
    /// [`PrivacyState`].
    pub const fn set_screen_locked(&mut self, locked: bool) -> PrivacyState {
        let was_active = self.is_active();
        self.screen_lock = match (locked, self.policy.blackout_on_screen_lock) {
            (false, _) => ScreenLock::Unlocked,
            (true, _) if matches!(self.screen_lock, ScreenLock::LockedBlackout) => {
                ScreenLock::LockedBlackout
            }
            (true, true) => ScreenLock::LockedBlackout,
            (true, false) => ScreenLock::Locked,
        };
        self.update_clipboard_mask(was_active);
        self.state()
    }

    /// Clears the post-blackout clipboard mask once the user performs a fresh copy event
    /// *after* leaving Privacy Blackout Mode.
    pub const fn notify_user_clipboard_copy(&mut self) {
        if !self.is_active() {
            self.clipboard_masked = false;
        }
    }

    /// Returns `true` if Privacy Blackout Mode is currently engaged from any trigger.
    #[must_use]
    pub const fn is_active(&self) -> bool {
        self.user_hotkey_active || matches!(self.screen_lock, ScreenLock::LockedBlackout)
    }

    /// Returns the exportable [`PrivacyState`] snapshot.
    #[must_use]
    pub const fn state(&self) -> PrivacyState {
        let active = self.is_active();
        let trigger = if self.user_hotkey_active {
            Some(PrivacyTrigger::UserHotkey)
        } else if matches!(self.screen_lock, ScreenLock::LockedBlackout) {
            Some(PrivacyTrigger::ScreenLock)
        } else {
            None
        };
        PrivacyState {
            active,
            trigger,
            clipboard_masked: active || self.clipboard_masked,
            session_locked: !matches!(self.screen_lock, ScreenLock::Unlocked),
        }
    }

    /// Decides whether a client with `role` is permitted to access `protocol` right now.
    ///
    /// - During Privacy Blackout, AI and External MCP clients are denied every gated protocol.
    /// - Even *after* leaving Privacy Blackout, AI/MCP [`GatedProtocol::DataControl`] reads
    ///   remain denied until [`Self::notify_user_clipboard_copy`] clears the clipboard mask.
    /// - Local shell and compositor components continue operating normally.
    #[must_use]
    pub const fn allows_protocol(&self, role: ClientRole, protocol: GatedProtocol) -> bool {
        if !role.blocked_in_privacy_mode() {
            return true;
        }
        if self.is_active() {
            return false;
        }
        if matches!(protocol, GatedProtocol::DataControl) && self.clipboard_masked {
            return false;
        }
        true
    }

    const fn update_clipboard_mask(&mut self, was_active: bool) {
        let now_active = self.is_active();
        if now_active {
            self.clipboard_masked = true;
        } else if was_active && !now_active {
            self.clipboard_masked = self.policy.mask_clipboard_after_blackout;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_reload_cannot_end_screen_lock_blackout_early() {
        let mut gate = PrivacyGate::new(true, true);
        let _ = gate.set_screen_locked(true);
        assert!(gate.is_active());
        // Hot-reload turns the policy off while still locked: blackout must persist.
        gate.apply_policy(false, true);
        assert!(
            gate.is_active(),
            "policy change must not end an in-force lock blackout"
        );
        assert_eq!(gate.state().trigger, Some(PrivacyTrigger::ScreenLock));
        assert!(!gate.allows_protocol(ClientRole::AiAgent, GatedProtocol::Screencopy));
        // Only unlocking ends it.
        let _ = gate.set_screen_locked(false);
        assert!(!gate.is_active());
        // With the policy now off, the next lock does not black out.
        let _ = gate.set_screen_locked(true);
        assert!(!gate.is_active());
        // Re-enabling the policy mid-lock engages it immediately.
        gate.apply_policy(true, true);
        assert!(gate.is_active());
        assert!(gate.state().clipboard_masked);
    }

    #[test]
    fn screen_unlock_never_disables_manual_user_privacy_mode() {
        let mut gate = PrivacyGate::new(true, true);
        assert!(!gate.is_active());

        // User enables Privacy Mode manually.
        let s1 = gate.toggle_user_hotkey();
        assert!(s1.active);
        assert_eq!(s1.trigger, Some(PrivacyTrigger::UserHotkey));

        // Screen locks and unlocks.
        let _ = gate.set_screen_locked(true);
        let s2 = gate.set_screen_locked(false);
        assert!(
            s2.active,
            "unlocking screen must NOT clear manual Privacy Mode"
        );
        assert_eq!(s2.trigger, Some(PrivacyTrigger::UserHotkey));
    }

    #[test]
    fn clipboard_stays_masked_for_ai_after_blackout_until_next_copy() {
        let mut gate = PrivacyGate::new(true, true);
        assert!(gate.allows_protocol(ClientRole::AiAgent, GatedProtocol::DataControl));

        let _ = gate.toggle_user_hotkey();
        assert!(!gate.allows_protocol(ClientRole::AiAgent, GatedProtocol::Screencopy));
        assert!(!gate.allows_protocol(ClientRole::AiAgent, GatedProtocol::DataControl));
        assert!(gate.allows_protocol(ClientRole::Shell, GatedProtocol::Screencopy));

        // Copy during blackout must NOT unmask clipboard.
        gate.notify_user_clipboard_copy();
        assert!(!gate.allows_protocol(ClientRole::AiAgent, GatedProtocol::DataControl));

        // Exit blackout: screencopy resumes, but clipboard stays masked until fresh copy!
        let exited = gate.toggle_user_hotkey();
        assert!(!exited.active);
        assert!(exited.clipboard_masked);
        assert!(gate.allows_protocol(ClientRole::AiAgent, GatedProtocol::Screencopy));
        assert!(!gate.allows_protocol(ClientRole::AiAgent, GatedProtocol::DataControl));

        // Fresh user copy after exiting blackout clears the mask.
        gate.notify_user_clipboard_copy();
        assert!(gate.allows_protocol(ClientRole::AiAgent, GatedProtocol::DataControl));
        assert!(!gate.state().clipboard_masked);
    }

    #[test]
    fn screen_lock_engages_and_releases_blackout_when_configured() {
        let mut gate = PrivacyGate::new(true, false);
        assert_eq!(gate.state().trigger, None);
        assert!(!gate.state().clipboard_masked);

        let locked = gate.set_screen_locked(true);
        assert!(locked.active);
        assert_eq!(locked.trigger, Some(PrivacyTrigger::ScreenLock));
        assert!(!gate.allows_protocol(ClientRole::ExternalMcp, GatedProtocol::VirtualInput));

        let unlocked = gate.set_screen_locked(false);
        assert!(!unlocked.active);
        assert_eq!(unlocked.trigger, None);
        assert!(!unlocked.clipboard_masked);
        assert!(gate.allows_protocol(ClientRole::ExternalMcp, GatedProtocol::VirtualInput));
    }

    #[test]
    fn apply_policy_updates_lock_and_clipboard_behavior_without_false_masking() {
        let mut gate = PrivacyGate::new(false, true);
        // Unlocking when already inactive must NOT spuriously mask clipboard.
        let idle = gate.set_screen_locked(false);
        assert!(!idle.active);
        assert!(!idle.clipboard_masked);

        // With blackout_on_screen_lock=false, locking does not engage blackout.
        let locked_no_blackout = gate.set_screen_locked(true);
        assert!(!locked_no_blackout.active);
        assert_eq!(locked_no_blackout.trigger, None);

        // Enabling policy dynamically takes effect immediately.
        gate.apply_policy(true, false);
        assert!(gate.is_active());
        assert_eq!(gate.state().trigger, Some(PrivacyTrigger::ScreenLock));

        let unlocked = gate.set_screen_locked(false);
        assert!(!unlocked.active);
        assert!(!unlocked.clipboard_masked);
    }

    #[test]
    fn apply_policy_engages_blackout_only_when_locked_and_enabled() {
        // Enabling the policy while *unlocked* must not black out the session.
        let mut gate = PrivacyGate::new(false, false);
        gate.apply_policy(true, false);
        assert!(!gate.is_active(), "unlocked session must stay visible");
        assert_eq!(gate.state().trigger, None);

        // A lock that did not black out stays non-blackout when the policy remains off.
        let mut locked = PrivacyGate::new(false, false);
        let _ = locked.set_screen_locked(true);
        locked.apply_policy(false, true);
        assert!(
            !locked.is_active(),
            "policy off while locked must not engage blackout"
        );
        assert_eq!(locked.state().trigger, None);
    }

    #[test]
    fn the_exported_state_reports_the_lock_apart_from_blackout() {
        // Policy off: locked without a blackout.
        let mut gate = PrivacyGate::new(false, false);
        assert!(!gate.state().session_locked);
        let locked = gate.set_screen_locked(true);
        assert!(locked.session_locked && !locked.active);
        assert!(!gate.set_screen_locked(false).session_locked);
        // A user blackout is not a lock, and hides neither the lock nor the unlock.
        let mut gate = PrivacyGate::new(true, false);
        assert!(!gate.toggle_user_hotkey().session_locked);
        assert!(gate.set_screen_locked(true).session_locked);
        let unlocked = gate.set_screen_locked(false);
        assert!(unlocked.active && !unlocked.session_locked);
    }

    #[test]
    fn repeated_lock_keeps_latched_blackout_after_policy_disabled() {
        let mut gate = PrivacyGate::new(true, false);
        let _ = gate.set_screen_locked(true);
        gate.apply_policy(false, false);
        // A second lock notification (e.g. a re-sent ext-session-lock event) while the
        // policy is now off must not downgrade the latched lock blackout.
        let again = gate.set_screen_locked(true);
        assert!(again.active, "latched lock blackout must survive a re-lock");
        assert_eq!(again.trigger, Some(PrivacyTrigger::ScreenLock));
        assert!(!gate.allows_protocol(ClientRole::AiAgent, GatedProtocol::Screencopy));
    }
}
