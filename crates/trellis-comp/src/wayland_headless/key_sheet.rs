//! The compositor's side of the shortcut list (`trellis-shell --keys`, `Super+S`).
//!
//! The window is a process of its own, started for each use. It is handed the table in effect
//! ([`crate::key_table`]) over its stdin once and has no way to ask for anything, so there is
//! nothing here it could make happen.
//! - One at a time: the shortcut again closes it. It is ended by force then, so one that hangs
//!   cannot keep the keyboard.
//! - Any other shortcut closes it too, and runs. The window still has the keyboard at that
//!   moment, so the keys that choose or move windows ([`super::window_keys`]) only close it.
//! - It never opens on the lock screen, a dark screen or over the power menu, and closes for
//!   them.
//! - When the table changes while it is open, it closes: what is on screen is never out of date.
//!
//! It opens during Privacy Blackout: it shows nothing of the user's, and it is where the way out
//! of the blackout is written.

use std::collections::BTreeMap;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use smithay::reexports::wayland_server::Resource as _;
use tracing::{info, warn};
use trellis_proto::LayoutId;
use trellis_proto::desktop_apps::{application_dirs, find_app};
use trellis_proto::key_sheet::{KEY_SHEET_NAMESPACE, KeySheet, encode};

use super::{CapturedShmBuffer, HeadlessWaylandServer, layer_shell};
use crate::key_table::{KeyTable, SheetNames};
use crate::workspace::CompositorCore;

/// How long a new window may take to appear.
const APPEAR_LIMIT: Duration = Duration::from_secs(5);

/// The keyboard shortcuts in effect.
#[derive(Debug, Default)]
pub(super) struct Shortcuts {
    /// What every key is resolved with, and what the window shows.
    pub(super) table: KeyTable,
    /// The settings were applied since the window was last compared with the table.
    pub(super) settings_applied: bool,
}

impl Shortcuts {
    /// The shortcuts of a new session.
    pub(super) fn of(core: &CompositorCore) -> Self {
        let mut shortcuts = Self::default();
        shortcuts.follow_settings(core);
        shortcuts
    }

    /// Takes the user's own shortcuts from `core`'s settings.
    pub(super) fn follow_settings(&mut self, core: &CompositorCore) {
        let (table, problems) =
            KeyTable::with_settings(&core.config().keys, core.layout_registry());
        for problem in problems {
            warn!("[keys] {problem}");
        }
        self.table = table;
        self.settings_applied = true;
    }
}

/// The window on screen, or on its way there.
#[derive(Debug)]
struct RunningSheet {
    child: Child,
    /// What it was given.
    sheet: KeySheet,
    started: Instant,
    /// Its surface was seen on screen.
    appeared: bool,
}

/// Everything the compositor remembers about the window.
#[derive(Debug, Default)]
pub(super) struct KeySheetLink {
    /// Overrides `trellis-shell` (tests).
    program: Option<PathBuf>,
    open: Option<RunningSheet>,
}

/// The terminals tried for a new terminal window, the user's choice first.
pub(super) fn terminal_programs() -> Vec<String> {
    let chosen = std::env::var("TERMINAL").ok();
    let known = ["foot", "kitty", "alacritty", "konsole", "wezterm"];
    chosen
        .into_iter()
        .filter(|program| !program.trim().is_empty())
        .chain(known.map(str::to_owned))
        .collect()
}

/// The program `Super+Enter` opens: the first of the terminals that is installed.
pub fn default_terminal() -> Option<String> {
    let path = std::env::var_os("PATH");
    terminal_programs()
        .into_iter()
        .find(|program| crate::launcher::program_on_path(program, path.as_deref()))
}

/// What the windows of [`terminal_programs`] are called, in lower case.
pub fn terminal_names() -> Vec<String> {
    let name = |program: String| {
        let name = std::path::Path::new(&program).file_name()?;
        Some(name.to_str()?.to_lowercase())
    };
    let other = [
        "footclient",
        "org.kde.konsole",
        "org.wezfurlong.wezterm",
        "com.mitchellh.ghostty",
    ];
    let mut names: Vec<String> = terminal_programs().into_iter().filter_map(name).collect();
    names.extend(other.map(str::to_owned));
    names
}

impl HeadlessWaylandServer {
    /// Overrides the program started for the shortcut list (default: `trellis-shell` from
    /// `PATH`). Tests use it to run the binary under test.
    pub fn set_key_sheet_program(&mut self, program: impl Into<PathBuf>) {
        self.key_sheet.program = Some(program.into());
    }

    /// Whether the shortcut list is open or opening.
    #[must_use]
    pub const fn key_sheet_open(&self) -> bool {
        self.key_sheet.open.is_some()
    }

    /// What the shortcut list last drew; `None` while it is not on screen.
    #[must_use]
    pub fn key_sheet_buffer(&self) -> Option<&CapturedShmBuffer> {
        self.state
            .layer_surfaces
            .iter()
            .filter(|surface| layer_shell::has_namespace(surface, KEY_SHEET_NAMESPACE))
            .find_map(|surface| self.state.shm_buffers.get(&surface.wl_surface().id()))
    }

    /// The shortcuts in effect as the window shows them, with the names of the programs they
    /// start.
    #[must_use]
    pub fn key_sheet(&self) -> KeySheet {
        let terminal = default_terminal();
        let dirs = application_dirs();
        let apps = self.state.core.config().keys.apps.keys();
        let apps = apps
            .filter_map(|id| Some((id.clone(), find_app(&dirs, id)?.name)))
            .collect();
        let launcher = self.state.core.config().launcher.command.as_ref();
        self.state.shortcuts.table.sheet(&SheetNames {
            main_key: self.state.main_key(),
            whole_machine: !self.state.alt_is_super(),
            terminal: terminal.as_deref(),
            launcher: launcher.and_then(|argv| argv.first()).map(String::as_str),
            apps: &apps,
        })
    }

    /// The shortcuts of the layouts, for the bar's layout menu ([`WmState::layout_keys`]).
    ///
    /// [`WmState::layout_keys`]: trellis_proto::WmState::layout_keys
    pub(super) fn layout_keys(&self) -> BTreeMap<LayoutId, String> {
        self.state
            .shortcuts
            .table
            .layout_chords(self.state.main_key())
    }

    /// Opens the shortcut list, or closes it.
    pub(super) fn toggle_key_sheet(&mut self) {
        // It may have closed itself a moment ago.
        self.reap_key_sheet();
        if self.key_sheet_open() {
            self.close_key_sheet();
        } else if !self.key_sheet_must_not_show() {
            let sheet = self.key_sheet();
            match self.start_key_sheet(&sheet) {
                Ok(child) => {
                    self.state.shortcuts.settings_applied = false;
                    info!(pid = child.id(), "opened the list of shortcuts");
                    self.key_sheet.open = Some(RunningSheet {
                        child,
                        sheet,
                        started: Instant::now(),
                        appeared: false,
                    });
                }
                Err(err) => warn!(error = %err, "could not show the list of shortcuts"),
            }
        }
    }

    const fn key_sheet_must_not_show(&self) -> bool {
        self.state.is_session_locked()
            || self.state.screens_dark()
            || self.spawns_frozen
            || self.power_menu_open()
    }

    fn start_key_sheet(&self, sheet: &KeySheet) -> std::io::Result<Child> {
        let json = encode(sheet).map_err(std::io::Error::other)?;
        let program = self.key_sheet.program.as_deref();
        let mut child = Command::new(program.unwrap_or_else(|| Path::new("trellis-shell")))
            .arg("--keys")
            .env("WAYLAND_DISPLAY", &self.socket_name)
            .env("XDG_RUNTIME_DIR", self.session_runtime_dir())
            .env("XDG_SESSION_TYPE", "wayland")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        // It fits the pipe, so this does not wait; dropping the pipe ends the list.
        let written = child
            .stdin
            .take()
            .ok_or_else(|| std::io::Error::other("no pipe to the window"))
            .and_then(|mut input| input.write_all(json.as_bytes()));
        if let Err(err) = written {
            let _ = child.kill();
            let _ = child.wait();
            return Err(err);
        }
        Ok(child)
    }

    /// Forgets a window that has ended.
    fn reap_key_sheet(&mut self) {
        let ended = |sheet: &mut RunningSheet| !matches!(sheet.child.try_wait(), Ok(None));
        if self.key_sheet.open.as_mut().is_some_and(ended) {
            self.key_sheet.open = None;
        }
    }

    /// Ends the window, if there is one.
    pub(super) fn close_key_sheet(&mut self) {
        if let Some(mut sheet) = self.key_sheet.open.take() {
            let _ = sheet.child.kill();
            self.spawned_children.push(sheet.child);
        }
    }

    /// Closes the window when it may not stay; called once per pump.
    pub(super) fn sync_key_sheet(&mut self) {
        self.reap_key_sheet();
        let on_screen = self.key_sheet_buffer().is_some();
        let Some(open) = &mut self.key_sheet.open else {
            return;
        };
        open.appeared |= on_screen;
        let missing = !open.appeared && open.started.elapsed() >= APPEAR_LIMIT;
        if missing {
            warn!("ending a list of shortcuts that does not appear");
        }
        if missing || self.key_sheet_must_not_show() || self.key_sheet_is_old() {
            self.close_key_sheet();
        }
    }

    /// Whether the settings were applied again and the open window shows something else than
    /// what is in effect now.
    fn key_sheet_is_old(&mut self) -> bool {
        if !std::mem::take(&mut self.state.shortcuts.settings_applied) {
            return false;
        }
        let open = self.key_sheet.open.as_ref();
        open.is_some_and(|open| open.sheet != self.key_sheet())
    }
}
