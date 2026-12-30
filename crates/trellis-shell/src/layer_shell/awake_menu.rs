//! Clicks on the stay-awake cup, and its menu. The words and the choices are in
//! [`crate::stay_awake`]; the menu's surface is the tray's (`layer_shell/tray_menu.rs`).
//!
//! A request goes into the trigger file beside the status file the bar reads, the same way
//! `trellis-awake` asks, and the compositor's answer comes back through the status file.

use std::time::{Duration, Instant};

use smithay_client_toolkit::seat::pointer::{BTN_LEFT, BTN_RIGHT};
use trellis_proto::chat_signal::chat_request_path;
use trellis_proto::stay_awake::{AwakeCommand, AwakeStatus, trigger_path};

use super::LayerBarState;
use super::tray_menu::MenuOwner;
use crate::controls::spawn_detached;
use crate::stay_awake::{self, boot_secs};
use crate::tray::menu_ui::MenuAction;

/// For how long the next click builds on the last one although the compositor has not reported it
/// yet, so that two quick clicks are two steps.
const ANSWER_DUE: Duration = Duration::from_secs(1);

/// What the bar keeps about the cup.
#[derive(Default)]
pub(super) struct Cup {
    /// The last request for a level, and when, until the compositor has carried it out.
    asked: Option<(AwakeCommand, Instant)>,
    /// Serial of the newest menu.
    serial: u64,
}

impl Cup {
    /// The compositor reports `status`: a request it has carried out is history, so the next
    /// click builds on what is on then, also after a key or an app changed it.
    pub(super) fn heard(&mut self, status: Option<&AwakeStatus>) {
        let done = |(asked, _): &(AwakeCommand, Instant)| {
            status.is_some_and(|s| {
                asked.apply(s.level) == s.level && asked.ends_at() == s.until_boot_secs
            })
        };
        self.asked = self.asked.take().filter(|asked| !done(asked));
    }
}

impl LayerBarState {
    /// The status as last read, and whether app names must stay hidden.
    pub(super) fn awake_status(&self) -> Option<(AwakeStatus, bool)> {
        let guard = self.shared.lock().ok()?;
        Some((guard.stay_awake.clone()?, guard.snapshot.privacy.active))
    }

    /// A press at logical `x`; `false` if it is not on the cup.
    pub(super) fn awake_press(&mut self, x: f64, button: u32) -> bool {
        let Some(span) = self
            .hit_regions
            .awake
            .filter(|(x0, x1)| x >= f64::from(*x0) && x < f64::from(*x1))
        else {
            return false;
        };
        let Some((mut status, hide)) = self.awake_status() else {
            return true;
        };
        match button {
            BTN_LEFT => {
                if let Some((asked, at)) = self.cup.asked
                    && at.elapsed() < ANSWER_DUE
                {
                    status.level = asked.apply(status.level);
                    status.until_boot_secs = asked.ends_at();
                }
                self.ask_awake(stay_awake::click(&status));
            }
            BTN_RIGHT => {
                self.cup.serial = self.cup.serial.wrapping_add(1);
                let x = i32::try_from(u32::midpoint(span.0, span.1)).unwrap_or(0);
                let menu = stay_awake::menu(&status, hide, boot_secs(), x, self.cup.serial);
                self.open_menu_surface(&menu, MenuOwner::Cup);
            }
            _ => {}
        }
        true
    }

    fn ask_awake(&mut self, command: AwakeCommand) {
        if self.ask_compositor(trigger_path, &command.to_text()) && command.sets_level() {
            self.cup.asked = Some((command, Instant::now()));
        }
    }

    /// Has the compositor open or close the chat. It has to be the one that starts it: the chat
    /// takes `Super+Ctrl+Space` only from the process that did. On another compositor, which has
    /// no such key, the bar starts the chat itself.
    pub(super) fn ask_for_chat(&mut self) {
        if self.compositor_listens() {
            self.ask_compositor(chat_request_path, "toggle\n");
        } else {
            spawn_detached("trellis-shell", &["--chat"]);
        }
    }

    /// Brings an open cup menu up to date with the status.
    pub(super) fn sync_awake_menu(&mut self) {
        let Some(open) = self.menu.as_ref().filter(|m| m.owner() == MenuOwner::Cup) else {
            return;
        };
        let (x, serial) = (open.anchor_x(), self.cup.serial);
        match self.awake_status() {
            Some((status, hide)) => {
                let menu = stay_awake::menu(&status, hide, boot_secs(), x, serial);
                self.refresh_menu(&menu);
            }
            None => self.close_menu(false),
        }
    }

    /// Something happened in the open cup menu.
    pub(super) fn awake_menu_action(&mut self, action: MenuAction) {
        // The menu is gone before the screen is, and before a locker takes the keyboard.
        let command = self.own_menu_choice(action).and_then(|id| {
            let (status, _) = self.awake_status()?;
            stay_awake::menu_command(id, &status, boot_secs())
        });
        if let Some(command) = command {
            self.ask_awake(command);
        }
    }

    /// When the time left on screen, in the tooltip or the menu, changes next.
    pub(super) fn awake_words_due(&self, now: Instant) -> Option<Instant> {
        let menu = self
            .menu
            .as_ref()
            .is_some_and(|m| m.owner() == MenuOwner::Cup);
        if !menu && !self.tooltip_open() {
            return None;
        }
        let (status, _) = self.awake_status()?;
        let secs = stay_awake::words_change_in(&status, boot_secs())?;
        Some(now + Duration::from_secs(secs))
    }
}
