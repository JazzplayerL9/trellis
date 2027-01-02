//! The keyboard's layouts, and what a key means to a shortcut in the one in use.
//!
//! # Which layouts
//! `input.xkb_layout` if it names any. Else `$XKB_DEFAULT_LAYOUT`, which xkbcommon reads itself.
//! Else what the system was set to (`localectl`, or Debian's `/etc/default/keyboard`), but only in
//! a real session ([`HeadlessWaylandServer::follow_system_keyboard`]). Else US. Layouts that XKB
//! does not know change nothing, and the user is told. With several, an XKB option chooses how to
//! switch, such as `grp:alt_shift_toggle`.
//!
//! # Shortcuts follow the letters
//! `Super+F` is the key that types F. [`HeadlessWaylandState::us_key_of`] names the key that means
//! the same on a US keyboard, and everything behind it knows only those:
//! - Digits keep their place, so workspaces are in the top row in French, too.
//! - A key with a letter that is not Latin has the one of the first other layout that is, and with
//!   no such layout the one of its place.
//! - A key whose Latin letter went elsewhere has none of its own: in Dvorak `'` is not Q.
//! - Options that make another key Ctrl or Escape (`ctrl:nocaps`) count, too.
//!
//! # Research (upstream sources read 2027-01-02)
//! - **niri** (`src/input/mod.rs`; GPL, behavior only): the key as it is typed first, then without
//!   modifiers, then that of another layout if this is not ASCII.
//! - **sway** (`sway/input/keyboard.c`; MIT): a binding matches the letter; by key code only if it
//!   says so.
//! - systemd's `localectl` and GNOME start from the system's layout.

use std::path::Path;
use std::sync::PoisonError;

use smithay::input::keyboard::{Keysym, XkbConfig};
use tracing::{info, warn};
use trellis_proto::keyboard::KeyboardLayouts;

use super::{HeadlessWaylandServer, HeadlessWaylandState};
use crate::actions::{KeySymbol, evdev_to_key_symbol};

/// Where a system says which layout it was set to.
const SYSTEM_FILES: [&str; 2] = ["/etc/vconsole.conf", "/etc/default/keyboard"];

/// The digits of the top row.
const DIGITS: std::ops::RangeInclusive<u32> = 2..=11;

/// The layouts in use and those of the system.
#[derive(Debug, Default)]
pub(super) struct KeyboardLayout {
    /// Without a name: that of the environment, else US.
    now: KeyboardLayouts,
    system: Option<KeyboardLayouts>,
    /// Named by the settings and not known here; the user has not been told yet.
    unknown: Option<String>,
}

impl HeadlessWaylandServer {
    /// From now on the system's layout counts if the settings name none.
    pub fn follow_system_keyboard(&mut self) {
        if std::env::var_os("XKB_DEFAULT_LAYOUT").is_some_and(|name| !name.is_empty()) {
            return;
        }
        self.state.keyboard_layout.system = SYSTEM_FILES
            .iter()
            .filter_map(|file| std::fs::read_to_string(Path::new(file)).ok())
            .find_map(|text| KeyboardLayouts::of_system(&text));
        self.state.follow_keyboard_settings();
    }

    /// Says so if the settings name a layout that does not exist.
    pub(super) fn tell_unknown_layout(&mut self) {
        if let Some(named) = self.state.keyboard_layout.unknown.take() {
            self.tell_session(
                "The keyboard stays as it is",
                &format!(
                    "There is no layout {named} here. \
                     `localectl list-x11-keymap-layouts` shows all."
                ),
            );
        }
    }

    /// The key that means on a US keyboard what the key `evdev` means now; `0`, which is no key,
    /// if that has none.
    pub fn us_key_of(&mut self, evdev: u32) -> u32 {
        self.state.us_key_of(evdev)
    }
}

impl HeadlessWaylandState {
    /// Uses the layouts that the settings name.
    pub(super) fn follow_keyboard_settings(&mut self) {
        let input = &self.core.config().input;
        let named = KeyboardLayouts::parse(&input.xkb_layout, &input.xkb_options);
        let system = self.keyboard_layout.system.as_ref();
        let named = named.ok().flatten();
        let mut wanted = named.or_else(|| system.cloned()).unwrap_or_default();
        wanted.options.clone_from(&input.xkb_options);
        if let Some(system) = system.filter(|_| input.xkb_options.trim().is_empty()) {
            wanted.options.clone_from(&system.options);
        }
        if wanted == self.keyboard_layout.now {
            return;
        }
        let config = XkbConfig {
            layout: &wanted.layout,
            variant: &wanted.variant,
            model: &wanted.model,
            options: (!wanted.options.is_empty()).then(|| wanted.options.clone()),
            ..XkbConfig::default()
        };
        let keyboard = self.keyboard.clone();
        if keyboard.set_xkb_config(self, config).is_ok() {
            info!(%wanted, options = wanted.options, "keyboard layouts");
            self.keyboard_layout.now = wanted;
            return;
        }
        warn!(%wanted, options = wanted.options, "unknown keyboard layout");
        self.keyboard_layout.unknown = Some(wanted.to_string());
    }

    /// The key that means on a US keyboard what the key `evdev` means now; `0`, which is no key,
    /// if that has none.
    pub(crate) fn us_key_of(&mut self, evdev: u32) -> u32 {
        if DIGITS.contains(&evdev) {
            return evdev;
        }
        let keyboard = self.keyboard.clone();
        let keycode = evdev.saturating_add(8).into();
        let sym = keyboard.with_xkb_state(self, |context| {
            let xkb = context.xkb().lock().unwrap_or_else(PoisonError::into_inner);
            let now = xkb.active_layout();
            let in_layout = |layout| {
                let syms = xkb.raw_syms_for_key_in_layout(keycode, layout);
                syms.first().copied()
            };
            let own = in_layout(now);
            let typed = own.and_then(Keysym::key_char);
            if typed.is_none_or(|c| c.is_ascii()) {
                return own;
            }
            xkb.layouts()
                .filter(|layout| *layout != now)
                .filter_map(in_layout)
                .find(|sym| sym.key_char().is_some_and(|c| c.is_ascii_graphic()))
                .or(own)
        });
        sym.map_or(evdev, |sym| same_on_us(sym, evdev))
    }
}

/// The key on a US keyboard with `sym`, which the key `evdev` has here.
fn same_on_us(sym: Keysym, evdev: u32) -> u32 {
    match sym {
        Keysym::Super_L => return 125,
        Keysym::Super_R => return 126,
        Keysym::Shift_L => return 42,
        Keysym::Shift_R => return 54,
        Keysym::Control_L => return 29,
        Keysym::Control_R => return 97,
        Keysym::Alt_L => return 56,
        Keysym::Alt_R => return 100,
        Keysym::ISO_Level3_Shift => return 0,
        Keysym::Escape => return 1,
        _ => {}
    }
    let typed = sym.key_char().filter(char::is_ascii_graphic);
    let Some(typed) = typed.map(|c| c.to_ascii_lowercase()) else {
        return evdev;
    };
    let wanted = match typed {
        'a'..='z' => KeySymbol::Letter(typed),
        '[' => KeySymbol::BracketLeft,
        ']' => KeySymbol::BracketRight,
        _ => {
            let letter = matches!(
                evdev_to_key_symbol(evdev),
                Some(KeySymbol::Letter(_) | KeySymbol::BracketLeft | KeySymbol::BracketRight)
            );
            return if letter { 0 } else { evdev };
        }
    };
    (1..128)
        .find(|&key| evdev_to_key_symbol(key) == Some(wanted))
        .unwrap_or(evdev)
}
