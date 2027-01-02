//! The `wl_keyboard` side of the panel: keymap, modifiers, dead keys and key repeat.
//!
//! Wayland leaves key repeat to the client: the compositor announces a delay and a rate
//! (`wl_keyboard.repeat_info`) and the client repeats the last pressed repeating key until it
//! is released or focus leaves. Like `fuzzel`, a newer key takes the repeat over.

use std::ffi::OsString;
use std::fs::File;
use std::io::{Read as _, Seek as _, SeekFrom};
use std::os::fd::OwnedFd;
use std::time::Duration;

use xkbcommon::xkb;

use super::keys::{Command, Mods, command_for};

/// Largest keymap accepted from the compositor, in bytes.
const MAX_KEYMAP_BYTES: u64 = 4 * 1024 * 1024;

/// Keyboard state of the panel.
pub struct Keyboard {
    context: xkb::Context,
    state: Option<xkb::State>,
    compose: Option<xkb::compose::State>,
    /// Delay before repeating and time between repeats; `None` when repeat is off.
    repeat: Option<(Duration, Duration)>,
    /// The key being repeated, and a number that grows with every press and release so an old
    /// timer notices it is out of date.
    held: Option<u32>,
    generation: u64,
    /// The compositor has said which modifiers are down since the keyboard came here.
    modifiers_known: bool,
}

impl Default for Keyboard {
    fn default() -> Self {
        let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
        let compose = compose_state(&context);
        Self {
            context,
            state: None,
            compose,
            repeat: Some((Duration::from_millis(400), Duration::from_millis(40))),
            held: None,
            generation: 0,
            modifiers_known: false,
        }
    }
}

/// Dead-key and Compose sequences for the user's locale (as `libX11` and GTK pick it).
fn compose_state(context: &xkb::Context) -> Option<xkb::compose::State> {
    let locale = ["LC_ALL", "LC_CTYPE", "LANG"]
        .into_iter()
        .find_map(|name| std::env::var_os(name).filter(|v| !v.is_empty()))
        .unwrap_or_else(|| OsString::from("C"));
    let table =
        xkb::compose::Table::new_from_locale(context, &locale, xkb::compose::COMPILE_NO_FLAGS)
            .ok()?;
    Some(xkb::compose::State::new(
        &table,
        xkb::compose::STATE_NO_FLAGS,
    ))
}

impl Keyboard {
    /// Loads the compositor's keymap.
    pub fn load_keymap(&mut self, fd: OwnedFd, size: u32) {
        let size = u64::from(size);
        if size == 0 || size > MAX_KEYMAP_BYTES {
            return;
        }
        let mut file = File::from(fd);
        let mut bytes = Vec::new();
        if file.seek(SeekFrom::Start(0)).is_err()
            || file.take(size).read_to_end(&mut bytes).is_err()
        {
            return;
        }
        let Ok(text) = String::from_utf8(bytes) else {
            return;
        };
        if let Some(keymap) = xkb::Keymap::new_from_string(
            &self.context,
            text.trim_end_matches('\0').to_owned(),
            xkb::KEYMAP_FORMAT_TEXT_V1,
            xkb::KEYMAP_COMPILE_NO_FLAGS,
        ) {
            self.state = Some(xkb::State::new(&keymap));
        }
    }

    /// Whether the keymap has arrived.
    #[must_use]
    pub const fn has_keymap(&self) -> bool {
        self.state.is_some()
    }

    /// Takes the compositor's modifier state.
    pub fn set_modifiers(&mut self, depressed: u32, latched: u32, locked: u32, group: u32) {
        if let Some(state) = &mut self.state {
            state.update_mask(depressed, latched, locked, 0, 0, group);
            self.modifiers_known = true;
        }
    }

    /// The keyboard went elsewhere, and what happens to the modifiers there is not heard here.
    pub const fn forget_modifiers(&mut self) {
        self.modifiers_known = false;
    }

    /// Whether it is known that no modifier key is down. Caps Lock being on does not count.
    #[must_use]
    pub fn modifiers_up(&self) -> bool {
        self.modifiers_known
            && self
                .state
                .as_ref()
                .is_some_and(|state| state.serialize_mods(xkb::STATE_MODS_DEPRESSED) == 0)
    }

    /// Takes the compositor's repeat settings: keys per second (0: off) and delay in ms.
    pub fn set_repeat(&mut self, rate: i32, delay: i32) {
        self.repeat = u32::try_from(rate)
            .ok()
            .filter(|rate| *rate > 0)
            .map(|rate| {
                (
                    Duration::from_millis(u64::try_from(delay).unwrap_or(0)),
                    Duration::from_secs(1) / rate,
                )
            });
    }

    /// The keysym of evdev key `code` and the modifiers held, for keys that type nothing.
    #[must_use]
    pub fn sym(&self, code: u32) -> Option<(u32, Mods)> {
        let state = self.state.as_ref()?;
        let key = xkb::Keycode::new(code.saturating_add(8));
        Some((state.key_get_one_sym(key).raw(), Mods::of(state)))
    }

    /// The command of evdev key `code`, pressed (or repeating) now.
    pub fn command(&mut self, code: u32) -> Option<Command> {
        let state = self.state.as_ref()?;
        let key = xkb::Keycode::new(code.saturating_add(8));
        let sym = state.key_get_one_sym(key);
        let mods = Mods::of(state);
        let mut text = state.key_get_utf8(key);
        if let Some(compose) = &mut self.compose
            && !mods.ctrl
            && !mods.logo
        {
            compose.feed(sym);
            match compose.status() {
                xkb::compose::Status::Composing => return None,
                xkb::compose::Status::Composed => {
                    text = compose.utf8().unwrap_or_default();
                    compose.reset();
                    return (!text.is_empty()).then_some(Command::Insert(text));
                }
                xkb::compose::Status::Cancelled => {
                    compose.reset();
                    return None;
                }
                xkb::compose::Status::Nothing => {}
            }
        }
        command_for(sym.raw(), &text, mods)
    }

    /// Whether `code` is a Control key, which a chord has to start with.
    #[must_use]
    pub fn is_control(&self, code: u32) -> bool {
        self.state.as_ref().is_some_and(|state| {
            let sym = state.key_get_one_sym(xkb::Keycode::new(code.saturating_add(8)));
            matches!(sym, xkb::Keysym::Control_L | xkb::Keysym::Control_R)
        })
    }

    /// Notes that `code` went down with `command`. Returns the repeat to schedule: this
    /// press's number, the delay and the interval.
    pub fn pressed(&mut self, code: u32, command: &Command) -> Option<(u64, Duration, Duration)> {
        self.generation += 1;
        self.held = None;
        let (delay, interval) = self.repeat.filter(|_| command.repeats())?;
        self.held = Some(code);
        Some((self.generation, delay, interval))
    }

    /// Notes that `code` was released; its repeat ends.
    pub fn released(&mut self, code: u32) {
        if self.held == Some(code) {
            self.release_all();
        }
    }

    /// Ends any repeat (focus left, the panel closed).
    pub fn release_all(&mut self) {
        self.held = None;
        self.generation += 1;
        if let Some(compose) = &mut self.compose {
            compose.reset();
        }
    }

    /// The key to repeat for press number `generation`, if it is still held.
    #[must_use]
    pub const fn repeating(&self, generation: u64) -> Option<u32> {
        if self.generation == generation {
            self.held
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_repeat_ends_with_its_key_and_a_newer_key_takes_over() {
        let mut kb = Keyboard::default();
        let typed = Command::Insert("a".into());
        kb.set_repeat(25, 300);
        let first = kb.pressed(30, &typed);
        assert_eq!(
            first.map(|(_, d, i)| (d.as_millis(), i.as_millis())),
            Some((300, 40))
        );
        let first = first.map_or(0, |r| r.0);
        assert_eq!(kb.repeating(first), Some(30));
        let second = kb.pressed(31, &typed).map_or(0, |r| r.0);
        assert_eq!(kb.repeating(first), None);
        kb.released(30);
        assert_eq!(kb.repeating(second), Some(31), "another key's release");
        kb.released(31);
        assert_eq!(kb.repeating(second), None);
    }

    #[test]
    fn sending_and_closing_never_repeat_and_rate_zero_turns_it_off() {
        let mut kb = Keyboard::default();
        // Confirm least of all: a held Ctrl+Enter must not be the second press of a share.
        for command in [
            Command::Confirm,
            Command::Send,
            Command::Close,
            Command::Stop,
            Command::New,
            Command::Switch,
            Command::Talk,
        ] {
            assert_eq!(kb.pressed(28, &command), None);
        }
        kb.set_repeat(0, 300);
        assert_eq!(kb.pressed(30, &Command::Up), None);
        assert_eq!(kb.command(30), None, "no keymap yet");
    }
}
