//! Clicks on the stay-awake cup, and its menu. The words and the choices are in
//! [`crate::stay_awake`]; the menu's surface is the tray's (`layer_shell/tray_menu.rs`).
//!
//! A request goes into the trigger file beside the status file the bar reads, the same way
//! `trellis-awake` asks, and the compositor's answer comes back through the status file.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use smithay_client_toolkit::seat::pointer::{BTN_LEFT, BTN_RIGHT};
use trellis_proto::chat_signal::chat_request_path;
use trellis_proto::runtime_paths::write_private_atomic;
use trellis_proto::stay_awake::{AwakeCommand, AwakeStatus, trigger_path};

use super::tray_menu::MenuOwner;
use super::{LayerBarState, LayerShellClient};
use crate::controls::spawn_detached;
use crate::stay_awake::{self, boot_secs};
use crate::tray::menu_ui::MenuAction;

/// For how long the next click builds on the last one although the compositor has not reported it
/// yet, so that two quick clicks are two steps.
const ANSWER_DUE: Duration = Duration::from_secs(1);

/// What the bar keeps about the cup.
#[derive(Default)]
pub(super) struct Cup {
    /// Where requests go; `None`: clicks do nothing.
    trigger: Option<PathBuf>,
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

impl LayerShellClient {
    /// Lets the cup send requests to the compositor that writes `status`
    /// ([`trellis_proto::stay_awake::status_path`]). Without this its clicks do nothing.
    pub fn set_stay_awake_status(&mut self, status: &Path) {
        self.state.cup.trigger = status.parent().and_then(Path::parent).map(trigger_path);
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
        let Some(trigger) = &self.cup.trigger else {
            return;
        };
        if let Err(err) = write_private_atomic(trigger, command.to_text().as_bytes()) {
            tracing::warn!(error = %err, "could not ask the compositor to stay awake");
            return;
        }
        if command.sets_level() {
            self.cup.asked = Some((command, Instant::now()));
        }
        // The compositor looks for the file whenever a client wakes it: this commit does.
        self.draw();
    }

    /// Has the compositor open or close the chat. It has to be the one that starts it: the chat
    /// takes `Super+Ctrl+Space` only from the process that did. On another compositor, which has
    /// no such key, the bar starts the chat itself.
    pub(super) fn ask_for_chat(&mut self) {
        let request = self.cup.trigger.as_deref().and_then(Path::parent);
        let request = request.and_then(Path::parent).map(chat_request_path);
        // Only Trellis's compositor reports whether it stays awake.
        let Some(request) = request.filter(|_| self.awake_status().is_some()) else {
            spawn_detached("trellis-shell", &["--chat"]);
            return;
        };
        if let Err(err) = write_private_atomic(&request, b"toggle\n") {
            tracing::warn!(error = %err, "could not ask the compositor for the chat");
            return;
        }
        // As for the cup: this commit makes the compositor look.
        self.draw();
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
        match action {
            MenuAction::None => {}
            MenuAction::Redraw | MenuAction::OpenedSubmenu(_) => self.draw_menu(),
            MenuAction::Close => self.close_menu(false),
            MenuAction::Clicked(id) => {
                // Gone before the screen is, and before a locker takes the keyboard.
                self.close_menu(false);
                let command = self
                    .awake_status()
                    .and_then(|(status, _)| stay_awake::menu_command(id, &status, boot_secs()));
                if let Some(command) = command {
                    self.ask_awake(command);
                }
            }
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
