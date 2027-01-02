//! `Super+N` quick-note popup (`trellis-shell --note`): one line of text about the window the
//! user was looking at, handed to `trellis-workshop` for the background co-developer.
//!
//! # Flow
//! 1. `trellis-comp` resolves `Super+N`, refuses it during Privacy Blackout, captures the
//!    focused window's id and title, and spawns
//!    `trellis-shell --note --workshop-command=<cmd> --window-id=<ID> --window-title=<T>`.
//! 2. This module maps a small `xdg_toplevel` (`app_id` `trellis-note`, auto-floated and
//!    centred by a default window rule), drawn into `wl_shm` at the output's buffer scale with
//!    the shared [`crate::text`] engine (`theme.font_family`) and [`ResolvedTheme`] colours, with keys read straight from `wl_keyboard` + `xkbcommon`
//!    (the same stack as [`crate::lock_screen`], so it runs and is tested headlessly).
//! 3. Enter keeps the text as a note in the project's folder, and Ctrl+Enter gives it to the
//!    background worker: `<cmd> note [--keep] --ask [--window-id <ID>] -- <TEXT>` (see
//!    [`workshop_note_args`] and [`run_workshop_note`]). The popup waits briefly for the
//!    verdict. Accepted: it closes. No project found: it asks which one ([`Choice`]) and runs
//!    the command again with the answer. Refused: it stays open with the reason. The text is
//!    intact all the time, so a note is never silently lost. Escape or a compositor `close`
//!    cancels; blank text does nothing.
//!
//! # Why the id is captured by the compositor
//! The popup is a regular toplevel, so once it maps it *is* the focused window
//! (`WmState::focused_window_id` becomes the popup). The id must therefore be read when the
//! chord is pressed, not by the popup. A `wlr-layer-shell` overlay would not have changed
//! `focused_window_id` (Trellis never turns layer surfaces into managed windows), but
//! `trellis-comp` currently treats every layer surface as the status bar: it never gives one
//! keyboard focus and always lays it out full-width at the bar edge, so a layer-shell popup
//! could not receive a single keystroke today.
//!
//! # Research (Rule #5), from reading upstream source; see `ATTRIBUTION.md`
//! - **GNOME Shell**: the run dialog and overview are stage actors behind `Main.pushModal`
//!   (a Clutter grab). Mutter's focused `MetaWindow` never changes; the client only sees
//!   `wl_keyboard.leave`/`enter`, and `popModal` restores the saved key focus.
//! - **KDE `KRunner`**: a layer-shell surface (`on_demand` keyboard) that `KWin` activates as a
//!   real window; on close `activateNextWindow` walks the per-desktop most-recently-used
//!   focus chain, which lands on the previously active window.
//! - **Hyprland**: layer surfaces with keyboard interactivity take *seat* focus only; the
//!   active window (`hyprctl activewindow`) stays put, and on unmap `refocusLastWindow`
//!   gives focus back to it.
//! - **COSMIC**: `cosmic-launcher` is an `exclusive` layer surface; `cosmic-comp` keeps the
//!   seat focus target apart from each workspace's window focus stack and, when the layer
//!   goes away, refocuses the top of that stack.
//!
//! Trellis follows `KWin`'s shape (the popup is a real, focused window) because that is what
//! the compositor supports today, and borrows the shared lesson for focus return: closing the
//! focused window hands focus to the most recently focused visible window (`dwl`'s focus
//! stack, `CompositorCore`'s focus history), so dismissing the popup puts the keyboard back on
//! the game. A future layer-shell rework could switch to the Hyprland/COSMIC split.

use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::process::CommandExt as _;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender};
use std::time::{Duration, Instant};

use egui::Color32;
use smithay_client_toolkit::compositor::{CompositorHandler, CompositorState};
use smithay_client_toolkit::data_device_manager::DataDeviceManagerState;
use smithay_client_toolkit::data_device_manager::data_device::DataDevice;
use smithay_client_toolkit::output::{OutputHandler, OutputState};
use smithay_client_toolkit::reexports::client::globals::registry_queue_init;
use smithay_client_toolkit::reexports::client::protocol::{
    wl_keyboard, wl_output, wl_seat, wl_shm, wl_surface,
};
use smithay_client_toolkit::reexports::client::{
    Connection, Dispatch, EventQueue, QueueHandle, WEnum,
};
use smithay_client_toolkit::registry::{ProvidesRegistryState, RegistryState};
use smithay_client_toolkit::seat::{Capability, SeatHandler, SeatState};
use smithay_client_toolkit::shell::WaylandSurface;
use smithay_client_toolkit::shell::xdg::XdgShell;
use smithay_client_toolkit::shell::xdg::window::{
    Window, WindowConfigure, WindowDecorations, WindowHandler,
};
use smithay_client_toolkit::shm::slot::SlotPool;
use smithay_client_toolkit::shm::{Shm, ShmHandler};
use smithay_client_toolkit::{
    delegate_compositor, delegate_output, delegate_registry, delegate_seat, delegate_shm,
    delegate_xdg_shell, delegate_xdg_window,
};
use thiserror::Error;
use tracing::{info, warn};
use trellis_proto::DEFAULT_WORKSHOP_NOTE_COMMAND;
use xkbcommon::xkb;

use crate::canvas::Canvas;
use crate::chat::keyboard::Keyboard;
use crate::chat::keys::Command as KeyCommand;
use crate::layer_shell::MAX_BUFFER_SCALE;
use crate::lock_screen::load_user_config_or_default;
use crate::paste::{Paste, SECRET_NOTICE, paste};
use crate::text::{TextRenderer, font_px};
use crate::theme::ResolvedTheme;

/// Wayland `app_id` of the popup; must match `trellis_comp::NOTE_POPUP_APP_ID` so the default
/// `^trellis-note$` rule floats it and the compositor recognises it.
pub const NOTE_POPUP_APP_ID: &str = "trellis-note";

/// Longest note, in characters. Typing stops at the cap and [`workshop_note_args`] enforces
/// it again, so no path can hand the workshop an unbounded argument.
pub const MAX_NOTE_CHARS: usize = 2000;

/// Environment variable that overrides the workshop program for one process tree.
pub const WORKSHOP_COMMAND_ENV: &str = "TRELLIS_WORKSHOP_CMD";

/// How often the event loop looks around when nothing happens.
const POLL: Duration = Duration::from_millis(100);

const DEFAULT_WIDTH: u32 = 640;
const DEFAULT_HEIGHT: u32 = 140;
const MAX_SURFACE_DIM: u32 = 8192;

/// Errors returned while running the quick-note popup.
#[derive(Debug, Error)]
pub enum NotePopupError {
    /// Failed to connect to the Wayland display.
    #[error("failed to connect to Wayland display: {0}")]
    WaylandConnect(String),
    /// A required global (`wl_compositor`, `wl_shm`, `xdg_wm_base`) is missing.
    #[error("required Wayland global missing: {0}")]
    MissingGlobal(String),
    /// Shared-memory buffer allocation failed.
    #[error("shared-memory allocation failed: {0}")]
    Shm(String),
    /// Wayland event dispatch or socket I/O failed.
    #[error("Wayland dispatch error: {0}")]
    Dispatch(String),
}

/// How a popup session ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NoteOutcome {
    /// The workshop accepted the note (or was still running when the popup stopped waiting).
    Submitted,
    /// The user pressed Escape.
    Cancelled,
    /// The compositor sent `xdg_toplevel::close` (for example on Privacy Blackout).
    ClosedByCompositor,
}

/// Picks the workshop program to run for a note.
///
/// A non-blank `$TRELLIS_WORKSHOP_CMD` (trimmed) wins, then the configured value (`--workshop-command`, which the compositor fills from
/// `workshop.note_command`), then [`DEFAULT_WORKSHOP_NOTE_COMMAND`].
#[must_use]
pub fn resolve_workshop_command(env_value: Option<&str>, configured: Option<&str>) -> String {
    env_value
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .or_else(|| configured.map(str::trim).filter(|v| !v.is_empty()))
        .unwrap_or(DEFAULT_WORKSHOP_NOTE_COMMAND)
        .to_owned()
}

/// Returns `text` without NUL characters (which `execve` cannot carry) and cut to
/// [`MAX_NOTE_CHARS`] characters. Everything else, newlines and quotes included, is kept.
#[must_use]
pub fn cap_note_text(text: &str) -> String {
    text.chars()
        .filter(|&c| c != '\0')
        .take(MAX_NOTE_CHARS)
        .collect()
}

/// What a note is for.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum NoteUse {
    /// To be kept in the project's folder. Nothing acts on it.
    #[default]
    Keep,
    /// Something for the background worker to do.
    Work,
}

/// What happens to a note if the window does not tell which project it is about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Filing {
    /// The workshop keeps nothing and says which projects may be meant.
    Ask,
    /// The user chose this one.
    Project(String),
    /// The user chose none: it waits in the unsorted list.
    Nowhere,
}

/// Builds the workshop argv after the program name:
/// `note [--keep] (--ask | --project <PATH>)? [--window-id <ID>] -- <TEXT>`.
///
/// The text is a single element after `--`, so a note starting with `-` is never read as an
/// option, and it is passed to `execve` directly, never through a shell. Returns `None` when
/// the text is blank (empty notes do nothing). The text is otherwise passed verbatim apart from
/// [`cap_note_text`].
#[must_use]
pub fn workshop_note_args(
    window_id: Option<u64>,
    text: &str,
    use_of: NoteUse,
    filing: &Filing,
) -> Option<Vec<String>> {
    let capped = cap_note_text(text);
    if capped.trim().is_empty() {
        return None;
    }
    let mut args = vec!["note".to_owned()];
    if use_of == NoteUse::Keep {
        args.push("--keep".to_owned());
    }
    match filing {
        Filing::Ask => args.push("--ask".to_owned()),
        Filing::Project(root) => args.extend(["--project".to_owned(), root.clone()]),
        Filing::Nowhere => {}
    }
    if let Some(id) = window_id {
        args.push("--window-id".to_owned());
        args.push(id.to_string());
    }
    args.push("--".to_owned());
    args.push(capped);
    Some(args)
}

/// How long the popup waits for the workshop's verdict before assuming it was accepted.
///
/// `trellis-workshop note` queries the supervisor and `/proc`, and gives the window's picture at
/// most two seconds (`trellis_workshop::capture::PICTURE_TIMEOUT`), so it answers well within
/// this.
pub const WORKSHOP_VERDICT_TIMEOUT: Duration = Duration::from_secs(5);

/// At most this much of the workshop's stderr (or stdout) is read.
const MAX_REFUSAL_BYTES: u64 = 64 * 1024;

/// How `trellis-workshop note` starts its stdout when it kept a note as unsorted. This is the
/// contract between the two programs; `trellis-workshop`'s loop test pins its side.
pub const UNSORTED_MARKER: &str = "kept as unsorted";

/// How `trellis-workshop note --ask` starts its stdout when no project was found. Projects that
/// may be meant follow, each on a line.
pub const QUESTION_MARKER: &str = "which project?";

/// How `trellis-workshop note --keep` starts its stdout; the file it wrote to follows.
pub const NOTED_MARKER: &str = "noted in ";

/// How long it says in which project a note was kept.
pub const NOTED_DURATION: Duration = Duration::from_millis(700);

/// How long the "kept as unsorted" notice stays up before the popup closes.
pub const NOTICE_DURATION: Duration = Duration::from_millis(1500);

/// What the workshop said about a note.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NoteVerdict {
    /// It exited successfully: the note is queued for a project.
    Accepted,
    /// It wrote the note into this file.
    Noted(String),
    /// It kept nothing and asks which project is meant, perhaps one of these.
    Which(Vec<String>),
    /// It exited successfully but found no project, so the note waits in the workshop's
    /// unsorted list (its first stdout line starts with [`UNSORTED_MARKER`]).
    Unsorted,
    /// It is still running after the timeout (left running in its own process group).
    Pending {
        /// Its process id.
        pid: u32,
    },
    /// It exited with a failure; the message is its first stderr line, without the program
    /// name prefix.
    Refused(String),
}

/// Runs `program args…` in its own process group and waits up to `timeout` for its verdict.
///
/// # Errors
/// Returns the I/O error from `spawn` (for example `NotFound` when the program is missing).
pub fn run_workshop_note(
    program: &str,
    args: &[String],
    timeout: Duration,
) -> io::Result<NoteVerdict> {
    use std::io::Read as _;
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .spawn()?;
    let deadline = Instant::now() + timeout;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if Instant::now() >= deadline {
            return Ok(NoteVerdict::Pending { pid: child.id() });
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    if status.success() {
        let mut stdout = String::new();
        if let Some(pipe) = child.stdout.take() {
            let _ = pipe.take(MAX_REFUSAL_BYTES).read_to_string(&mut stdout);
        }
        return Ok(verdict_of(&stdout));
    }
    let mut stderr = String::new();
    if let Some(pipe) = child.stderr.take() {
        let _ = pipe.take(MAX_REFUSAL_BYTES).read_to_string(&mut stderr);
    }
    Ok(NoteVerdict::Refused(refusal_message(
        program, &stderr, status,
    )))
}

/// The verdict that a successful run printed.
fn verdict_of(stdout: &str) -> NoteVerdict {
    let mut lines = stdout.trim_start().lines();
    let first = lines.next().unwrap_or_default();
    if first.starts_with(UNSORTED_MARKER) {
        NoteVerdict::Unsorted
    } else if first == QUESTION_MARKER {
        let paths = lines.filter(|line| line.starts_with('/'));
        NoteVerdict::Which(paths.take(MAX_CHOICES).map(str::to_owned).collect())
    } else if let Some(file) = first.strip_prefix(NOTED_MARKER) {
        NoteVerdict::Noted(file.to_owned())
    } else {
        NoteVerdict::Accepted
    }
}

/// The first non-blank stderr line without a leading `<program name>: `, or a generic message.
fn refusal_message(program: &str, stderr: &str, status: std::process::ExitStatus) -> String {
    let name = std::path::Path::new(program)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(program);
    stderr
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map_or_else(
            || format!("{name} failed ({status})"),
            |line| {
                line.strip_prefix(name)
                    .and_then(|rest| rest.strip_prefix(':'))
                    .map_or(line, str::trim_start)
                    .to_owned()
            },
        )
}

/// What a key press did to the popup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoteKeyAction {
    /// Enter: try to submit the current text, or the project chosen for it.
    Submit(NoteUse),
    /// Escape: close without submitting.
    Cancel,
    /// The text changed (typed, deleted, or cleared).
    Edited,
    /// Nothing happened (unbound key, or typing at the cap).
    Ignored,
}

/// The most projects offered: each has a digit key.
const MAX_CHOICES: usize = 9;

/// "Which project is this about?", in place of the text field.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Choice {
    /// Folders of projects. After the last comes "none of these".
    projects: Vec<String>,
    at: usize,
}

impl Choice {
    /// A question with these answers, the first one chosen.
    #[must_use]
    pub const fn new(projects: Vec<String>) -> Self {
        Self { projects, at: 0 }
    }

    /// What is chosen.
    #[must_use]
    pub fn filing(&self) -> Filing {
        let chosen = self.projects.get(self.at).cloned();
        chosen.map_or(Filing::Nowhere, Filing::Project)
    }

    /// The chosen answer as it is shown: `2/5  lamp`.
    fn shown(&self) -> String {
        let name = self
            .projects
            .get(self.at)
            .map_or("None of these: keep it unsorted", |root| last_part(root));
        let number = self.at.saturating_add(1);
        format!("{number}/{}  {name}", self.projects.len().saturating_add(1))
    }

    /// Applies a key; `true` if another answer is chosen now.
    fn apply_key(&mut self, keysym: u32) -> bool {
        let last = self.projects.len();
        let before = self.at;
        self.at = match keysym {
            xkb::keysyms::KEY_Down | xkb::keysyms::KEY_Tab => {
                if before >= last {
                    0
                } else {
                    before.saturating_add(1)
                }
            }
            xkb::keysyms::KEY_Up | xkb::keysyms::KEY_ISO_Left_Tab => {
                before.checked_sub(1).unwrap_or(last)
            }
            xkb::keysyms::KEY_1..=xkb::keysyms::KEY_9 => {
                let digit = keysym.saturating_sub(xkb::keysyms::KEY_1);
                usize::try_from(digit).unwrap_or(0).min(last)
            }
            _ => before,
        };
        self.at != before
    }
}

/// The last part of a path.
fn last_part(path: &str) -> &str {
    let name = std::path::Path::new(path).file_name();
    name.and_then(std::ffi::OsStr::to_str).unwrap_or(path)
}

/// Editable state of the popup.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NoteUiState {
    text: String,
    /// Title of the window the note is about (`None`: no window was focused).
    pub target_title: Option<String>,
    /// Last submit error, shown in the urgent colour until the next edit.
    pub error: Option<String>,
    /// A brief notice after a successful submit (for example "kept as unsorted"), shown in
    /// the accent colour just before the popup closes.
    pub notice: Option<String>,
    /// The question which project the note is about, while it is asked.
    pub choice: Option<Choice>,
    /// What the text was sent for.
    pub use_of: NoteUse,
}

impl NoteUiState {
    /// Creates an empty note about the window titled `target_title`.
    #[must_use]
    pub const fn new(target_title: Option<String>) -> Self {
        Self {
            text: String::new(),
            target_title,
            error: None,
            notice: None,
            choice: None,
            use_of: NoteUse::Keep,
        }
    }

    /// The text typed so far.
    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Number of characters typed so far.
    #[must_use]
    pub fn char_count(&self) -> usize {
        self.text.chars().count()
    }

    /// Appends printable characters, dropping control characters and stopping at
    /// [`MAX_NOTE_CHARS`]. Returns `true` if anything was added.
    pub fn push_text(&mut self, typed: &str) -> bool {
        let mut count = self.char_count();
        let mut changed = false;
        for ch in typed.chars().filter(|c| !c.is_control()) {
            if count >= MAX_NOTE_CHARS {
                break;
            }
            self.text.push(ch);
            count = count.saturating_add(1);
            changed = true;
        }
        if changed {
            self.error = None;
        }
        changed
    }

    /// [`Self::push_text`] for pasted text: the field has one line, so a line break or a tab
    /// becomes a space.
    pub fn push_lines(&mut self, pasted: &str) -> bool {
        let words: Vec<&str> = pasted.split(['\n', '\r', '\t']).collect();
        let words = words
            .iter()
            .map(|part| part.trim())
            .filter(|part| !part.is_empty());
        self.push_text(&words.collect::<Vec<_>>().join(" "))
    }

    /// Deletes the last character. Returns `true` if one was removed.
    pub fn pop_char(&mut self) -> bool {
        let removed = self.text.pop().is_some();
        if removed {
            self.error = None;
        }
        removed
    }

    /// Deletes the last word and the spaces after it (`Ctrl+W`).
    pub fn delete_word(&mut self) -> bool {
        let before = self.text.len();
        let trimmed_len = self.text.trim_end().len();
        self.text.truncate(trimmed_len);
        let keep = self.text.rfind(char::is_whitespace).map_or(0, |i| i + 1);
        self.text.truncate(keep);
        let changed = self.text.len() != before;
        if changed {
            self.error = None;
        }
        changed
    }

    /// Clears the whole line (`Ctrl+U`).
    pub fn clear(&mut self) -> bool {
        let changed = !self.text.is_empty();
        self.text.clear();
        self.error = None;
        changed
    }

    /// Applies one key press: `keysym` is the raw xkb keysym, `utf8` the text it produces,
    /// `ctrl` whether Control is held.
    pub fn apply_key(&mut self, keysym: u32, utf8: &str, ctrl: bool) -> NoteKeyAction {
        let edited = |changed: bool| {
            if changed {
                NoteKeyAction::Edited
            } else {
                NoteKeyAction::Ignored
            }
        };
        let enter = matches!(
            keysym,
            xkb::keysyms::KEY_Return | xkb::keysyms::KEY_KP_Enter
        );
        if let Some(choice) = &mut self.choice {
            return match keysym {
                _ if enter => NoteKeyAction::Submit(self.use_of),
                // Back to the text.
                xkb::keysyms::KEY_Escape => {
                    self.choice = None;
                    NoteKeyAction::Edited
                }
                _ => edited(choice.apply_key(keysym)),
            };
        }
        match keysym {
            _ if enter && ctrl => NoteKeyAction::Submit(NoteUse::Work),
            _ if enter => NoteKeyAction::Submit(NoteUse::Keep),
            xkb::keysyms::KEY_Escape => NoteKeyAction::Cancel,
            xkb::keysyms::KEY_BackSpace | xkb::keysyms::KEY_w | xkb::keysyms::KEY_W if ctrl => {
                edited(self.delete_word())
            }
            xkb::keysyms::KEY_BackSpace => edited(self.pop_char()),
            xkb::keysyms::KEY_u | xkb::keysyms::KEY_U if ctrl => edited(self.clear()),
            _ if ctrl => NoteKeyAction::Ignored,
            _ => edited(self.push_text(utf8)),
        }
    }
}

/// Canvas plus the geometry every draw call needs.
struct Painter<'c, 'a> {
    canvas: Canvas<'a>,
    text: &'c TextRenderer,
    scale: u32,
    size_px: f32,
}

impl Painter<'_, '_> {
    /// A logical length in buffer pixels.
    const fn px(&self, logical: u32) -> u32 {
        logical.saturating_mul(self.scale)
    }

    fn rect(&mut self, x: u32, y: u32, w: u32, h: u32, color: Color32) {
        self.canvas.fill_rect(x, y, w, h, color);
    }

    fn rounded(&mut self, (x, y, w, h): (u32, u32, u32, u32), radius: u32, color: Color32) {
        #[allow(clippy::cast_precision_loss)]
        let radius_px = self.px(radius) as f32;
        self.canvas.fill_rounded_rect(x, y, w, h, radius_px, color);
    }

    /// Draws one line of text whose line box starts at `top`.
    fn line(&mut self, x: u32, top: u32, text: &str, color: Color32) -> u32 {
        let baseline = top.saturating_add(self.text.metrics(self.size_px).ascent);
        self.text
            .draw(&mut self.canvas, x, baseline, text, self.size_px, color)
    }

    fn fit(&self, text: &str, max_w: u32) -> String {
        self.text.ellipsize(text, self.size_px, max_w)
    }
}

/// Renders the popup into an `Argb8888` (`[B, G, R, A]`) buffer of `width × height` buffer
/// pixels, laid out for integer buffer `scale` (logical sizes are multiplied by it).
///
/// Draws a faint "Note about" hint with the target title, the text field with a cursor (or a
/// muted placeholder), and a footer with the key hints and the character count (or the last
/// error, in the urgent colour, which also tints the border).
pub fn render_note_bgra(
    canvas: &mut [u8],
    (width, height, scale): (u32, u32, u32),
    theme: &ResolvedTheme,
    ui: &NoteUiState,
    text: &TextRenderer,
) {
    if width == 0 || height == 0 {
        return;
    }
    let scale = scale.clamp(1, MAX_BUFFER_SCALE);
    let mut p = Painter {
        canvas: Canvas::new(canvas, width, height),
        text,
        scale,
        size_px: font_px(theme.font_size_pt(), scale),
    };
    let border = if ui.error.is_some() {
        theme.urgent
    } else {
        theme.accent
    };
    let bw = p.px(2);
    p.rect(0, 0, width, height, border);
    p.rect(
        bw,
        bw,
        width.saturating_sub(bw.saturating_mul(2)),
        height.saturating_sub(bw.saturating_mul(2)),
        theme.background,
    );

    let line_h = text.metrics(p.size_px).height();
    let pad = p.px(14);
    let inner_w = width.saturating_sub(pad.saturating_mul(2));

    let hint = match (&ui.choice, ui.target_title.as_deref()) {
        (Some(_), _) => "Which project is this about?".to_owned(),
        (None, None) => "Note \u{2014} no window was focused".to_owned(),
        (None, Some(title)) => format!("Note about: {title}"),
    };
    let hint = p.fit(&hint, inner_w);
    p.line(pad, pad, &hint, theme.muted);

    // Text field.
    let field_pad = p.px(8);
    let box_y = pad.saturating_add(line_h).saturating_add(p.px(8));
    let box_h = line_h.saturating_add(field_pad.saturating_mul(2));
    p.rounded((pad, box_y, inner_w, box_h), 6, theme.panel_surface());
    let text_x = pad.saturating_add(p.px(10));
    let text_y = box_y.saturating_add(field_pad);
    let field_w = inner_w.saturating_sub(p.px(24));
    if let Some(choice) = &ui.choice {
        let shown = p.fit(&choice.shown(), field_w);
        p.line(text_x, text_y, &shown, theme.foreground);
    } else {
        let shown = text.tail_fitting(&ui.text, p.size_px, field_w);
        if shown.is_empty() {
            p.line(text_x, text_y, "Type a note\u{2026}", theme.muted);
        }
        let typed_w = p.line(text_x, text_y, shown, theme.foreground);
        let cursor_x = if shown.is_empty() {
            text_x
        } else {
            text_x.saturating_add(typed_w).saturating_add(p.px(1))
        };
        p.rect(cursor_x, text_y, p.px(2), line_h, theme.accent);
    }

    // Footer: key hints and count, or the last error.
    let footer_y = box_y.saturating_add(box_h).saturating_add(p.px(8));
    if let Some(err) = &ui.error {
        let err = p.fit(err, inner_w);
        p.line(pad, footer_y, &err, theme.urgent);
        return;
    }
    if let Some(notice) = &ui.notice {
        let notice = p.fit(notice, inner_w);
        p.line(pad, footer_y, &notice, theme.accent);
        return;
    }
    if ui.choice.is_some() {
        let keys = "\u{2191} \u{2193} or 1-9 to choose \u{b7} Enter to file it \u{b7} Esc back";
        let keys = p.fit(keys, inner_w);
        p.line(pad, footer_y, &keys, theme.muted);
        return;
    }
    let count = format!("{}/{MAX_NOTE_CHARS}", ui.char_count());
    let count_x = width
        .saturating_sub(pad)
        .saturating_sub(text.measure(&count, p.size_px));
    let count_color = if ui.char_count() >= MAX_NOTE_CHARS {
        theme.urgent
    } else {
        theme.muted
    };
    p.line(count_x, footer_y, &count, count_color);
    let keys = "Enter: keep it \u{b7} Ctrl+Enter: have it done \u{b7} Esc";
    let room = count_x.saturating_sub(pad).saturating_sub(p.px(10));
    let keys = p.fit(keys, room);
    p.line(pad, footer_y, &keys, theme.muted);
}

/// Options for [`run_note_popup`].
#[derive(Debug, Clone)]
pub struct NotePopupOptions {
    /// Explicit Wayland socket path (`None`: `WAYLAND_DISPLAY`).
    pub wayland_socket: Option<String>,
    /// Compositor id of the window the note is about.
    pub window_id: Option<u64>,
    /// Title of that window, shown as a hint.
    pub window_title: Option<String>,
    /// Program to run on submit (already resolved, see [`resolve_workshop_command`]).
    pub workshop_command: String,
    /// Colours and font size.
    pub theme: ResolvedTheme,
    /// Font engine for the popup's text (production: `theme.font_family` via fontconfig).
    pub text: Arc<TextRenderer>,
    /// Notified once the first frame is committed and the keymap is loaded.
    pub ready_tx: Option<Sender<()>>,
}

/// Runs the popup with the user's theme and resolved workshop program.
///
/// The theme comes from `trellis.toml`; the program from `$TRELLIS_WORKSHOP_CMD`, then `configured_command` (the compositor's `--workshop-command`),
/// then the config file, then the default.
///
/// # Errors
/// Returns [`NotePopupError`] if Wayland setup or dispatch fails.
pub fn run_default_note_popup(
    window_id: Option<u64>,
    window_title: Option<String>,
    configured_command: Option<&str>,
) -> Result<NoteOutcome, NotePopupError> {
    let config = load_user_config_or_default();
    let env_value = std::env::var(WORKSHOP_COMMAND_ENV).ok();
    let configured = configured_command.unwrap_or(&config.workshop.note_command);
    run_note_popup(NotePopupOptions {
        wayland_socket: None,
        window_id,
        window_title,
        workshop_command: resolve_workshop_command(env_value.as_deref(), Some(configured)),
        theme: ResolvedTheme::current(&config.theme),
        text: TextRenderer::system(&config.theme.font_family),
        ready_tx: None,
    })
}

struct NoteApp {
    registry_state: RegistryState,
    compositor_state: CompositorState,
    output_state: OutputState,
    seat_state: SeatState,
    shm: Shm,
    pool: SlotPool,
    window: Option<Window>,
    width: u32,
    height: u32,
    /// Integer buffer scale from the compositor; the buffer is `width·scale × height·scale`.
    scale: u32,
    configured: bool,
    dirty: bool,
    first_commit_sent: bool,
    theme: ResolvedTheme,
    text: Arc<TextRenderer>,
    ui: NoteUiState,
    window_id: Option<u64>,
    workshop_command: String,
    ready_tx: Option<Sender<()>>,
    /// The keymap, modifiers, accents and key repeat, as in the chat.
    keys: Keyboard,
    /// The next repeat of the key that is held: its press, when, and the time between two.
    repeat: Option<(u64, Instant, Duration)>,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    data_devices: Option<DataDeviceManagerState>,
    data_device: Option<DataDevice>,
    /// Text from the clipboard arrives here.
    pasted: (Sender<String>, Receiver<String>),
    outcome: Option<NoteOutcome>,
    /// When to close after showing a notice.
    close_at: Option<Instant>,
}

impl NoteApp {
    fn redraw(&mut self) -> Result<(), NotePopupError> {
        if !self.configured || !self.dirty {
            return Ok(());
        }
        let Some(window) = self.window.as_ref() else {
            return Ok(());
        };
        let scale = self.scale.clamp(1, MAX_BUFFER_SCALE);
        let (buf_w, buf_h) = (
            self.width.saturating_mul(scale),
            self.height.saturating_mul(scale),
        );
        let (Ok(w), Ok(h), Ok(stride), Ok(scale_i32)) = (
            i32::try_from(buf_w),
            i32::try_from(buf_h),
            i32::try_from(buf_w.saturating_mul(4)),
            i32::try_from(scale),
        ) else {
            return Ok(());
        };
        let needed = usize::try_from(u64::from(buf_w) * u64::from(buf_h) * 4).unwrap_or(0);
        if needed > self.pool.len() {
            self.pool
                .resize(needed)
                .map_err(|err| NotePopupError::Shm(err.to_string()))?;
        }
        let (buffer, canvas) = self
            .pool
            .create_buffer(w, h, stride, wl_shm::Format::Argb8888)
            .map_err(|err| NotePopupError::Shm(err.to_string()))?;
        render_note_bgra(
            canvas,
            (buf_w, buf_h, scale),
            &self.theme,
            &self.ui,
            &self.text,
        );
        let surface = window.wl_surface();
        surface.set_buffer_scale(scale_i32);
        buffer
            .attach_to(surface)
            .map_err(|err| NotePopupError::Shm(err.to_string()))?;
        surface.damage_buffer(0, 0, w, h);
        surface.commit();
        self.dirty = false;
        self.first_commit_sent = true;
        self.maybe_notify_ready();
        Ok(())
    }

    fn maybe_notify_ready(&mut self) {
        if self.first_commit_sent
            && self.keys.has_keymap()
            && let Some(tx) = self.ready_tx.take()
        {
            let _ = tx.send(());
        }
    }

    /// Shows `notice` for a moment before the popup closes.
    fn close_with(&mut self, notice: String, after: Duration) {
        self.ui.notice = Some(notice);
        self.ui.choice = None;
        self.dirty = true;
        self.close_at = Some(Instant::now() + after);
    }

    fn submit(&mut self, use_of: NoteUse) {
        // Already sent and showing its notice: a second Enter must not send it twice.
        if self.close_at.is_some() {
            return;
        }
        let filing = self.ui.choice.as_ref().map_or(Filing::Ask, Choice::filing);
        let Some(args) = workshop_note_args(self.window_id, self.ui.text(), use_of, &filing) else {
            return;
        };
        self.ui.use_of = use_of;
        match run_workshop_note(&self.workshop_command, &args, WORKSHOP_VERDICT_TIMEOUT) {
            Ok(NoteVerdict::Accepted) => {
                info!(program = %self.workshop_command, window_id = ?self.window_id, "the workshop queued the quick note");
                self.outcome = Some(NoteOutcome::Submitted);
            }
            Ok(NoteVerdict::Noted(file)) => {
                info!(program = %self.workshop_command, window_id = ?self.window_id, "the quick note was kept");
                let folder = std::path::Path::new(&file).parent();
                let folder = folder.and_then(std::path::Path::to_str).unwrap_or(&file);
                self.close_with(format!("Noted in {}", last_part(folder)), NOTED_DURATION);
            }
            Ok(NoteVerdict::Which(projects)) if filing == Filing::Ask => {
                self.ui.choice = Some(Choice::new(projects));
                self.ui.error = None;
                self.dirty = true;
            }
            Ok(NoteVerdict::Which(_)) => {
                self.ui.error = Some("The note was not kept: no project was accepted".to_owned());
                self.ui.choice = None;
                self.dirty = true;
            }
            Ok(NoteVerdict::Unsorted) => {
                info!(program = %self.workshop_command, window_id = ?self.window_id, "the workshop kept the quick note as unsorted");
                self.close_with("Kept as unsorted".to_owned(), NOTICE_DURATION);
            }
            Ok(NoteVerdict::Pending { pid }) => {
                info!(pid, program = %self.workshop_command, "the workshop is still running; assuming the note is queued");
                self.outcome = Some(NoteOutcome::Submitted);
            }
            Ok(NoteVerdict::Refused(reason)) => {
                warn!(program = %self.workshop_command, %reason, "the workshop refused the quick note");
                self.ui.error = Some(reason);
                self.dirty = true;
            }
            Err(err) => {
                warn!(program = %self.workshop_command, error = %err, "failed to run the workshop note command");
                self.ui.error = Some(format!("Could not run {}: {err}", self.workshop_command));
                self.dirty = true;
            }
        }
    }

    /// The key `code` went down.
    fn key_down(&mut self, code: u32) {
        let command = self.key(code);
        let repeat = command.and_then(|command| self.keys.pressed(code, &command));
        self.repeat = repeat.map(|(press, delay, every)| (press, Instant::now() + delay, every));
    }

    /// Does what the key `code` is for, and says what it was.
    fn key(&mut self, code: u32) -> Option<KeyCommand> {
        let (sym, mods) = self.keys.sym(code)?;
        let command = self.keys.command(code);
        let text = match &command {
            Some(KeyCommand::Paste) if self.ui.choice.is_none() => {
                self.paste();
                return command;
            }
            Some(KeyCommand::Insert(text)) => text.as_str(),
            _ => "",
        };
        match self.ui.apply_key(sym, text, mods.ctrl) {
            NoteKeyAction::Submit(use_of) => self.submit(use_of),
            NoteKeyAction::Cancel => self.outcome = Some(NoteOutcome::Cancelled),
            NoteKeyAction::Edited => self.dirty = true,
            NoteKeyAction::Ignored => {}
        }
        command
    }

    /// Repeats the key that is held, if it is time.
    fn repeat_if_due(&mut self, now: Instant) {
        let Some((press, at, every)) = self.repeat else {
            return;
        };
        let Some(code) = self.keys.repeating(press) else {
            self.repeat = None;
            return;
        };
        if now >= at {
            let _ = self.key(code);
            // Not all at once what was missed while the workshop was asked.
            self.repeat = Some((press, now + every, every));
        }
    }

    /// Ends the repeat: the keyboard is elsewhere.
    fn let_go(&mut self) {
        self.keys.release_all();
        self.repeat = None;
    }

    fn paste(&mut self) {
        let sender = self.pasted.0.clone();
        // A character has up to four bytes.
        let limit = MAX_NOTE_CHARS.saturating_mul(4);
        let asked = paste(self.data_device.as_ref(), limit, move |text| {
            let _ = sender.send(text);
        });
        if asked == Paste::Secret {
            self.ui.error = Some(SECRET_NOTICE.to_owned());
            self.dirty = true;
        }
    }

    /// Puts in what has arrived from the clipboard.
    fn take_pasted(&mut self) {
        while let Ok(text) = self.pasted.1.try_recv() {
            self.dirty |= self.close_at.is_none() && self.ui.push_lines(&text);
        }
    }

    /// How long the event loop may wait, in milliseconds.
    fn wait_ms(&self, now: Instant) -> i32 {
        let repeat = self
            .repeat
            .map(|(_, at, _)| at.saturating_duration_since(now));
        let wait = repeat.map_or(POLL, |repeat| repeat.min(POLL));
        i32::try_from(wait.as_millis())
            .unwrap_or(0)
            .saturating_add(1)
    }
}

fn connect(socket: Option<&str>) -> Result<Connection, NotePopupError> {
    crate::wayland_connect::connect(socket.map(std::path::Path::new))
        .map_err(NotePopupError::WaylandConnect)
}

/// Shows the popup until the note is submitted, cancelled, or closed by the compositor.
///
/// # Errors
/// Returns [`NotePopupError`] if connecting, binding globals, allocating `wl_shm`, or
/// dispatching Wayland events fails. A failing workshop program is *not* an error: the popup
/// stays open showing the failure so the note is not lost.
pub fn run_note_popup(opts: NotePopupOptions) -> Result<NoteOutcome, NotePopupError> {
    let conn = connect(opts.wayland_socket.as_deref())?;
    let (globals, mut queue) = registry_queue_init::<NoteApp>(&conn)
        .map_err(|err| NotePopupError::WaylandConnect(err.to_string()))?;
    let qh = queue.handle();
    let compositor_state = CompositorState::bind(&globals, &qh)
        .map_err(|err| NotePopupError::MissingGlobal(err.to_string()))?;
    let shm =
        Shm::bind(&globals, &qh).map_err(|err| NotePopupError::MissingGlobal(err.to_string()))?;
    let xdg_shell = XdgShell::bind(&globals, &qh)
        .map_err(|err| NotePopupError::MissingGlobal(err.to_string()))?;
    let pool = SlotPool::new(
        usize::try_from(DEFAULT_WIDTH * DEFAULT_HEIGHT * 4).unwrap_or(358_400),
        &shm,
    )
    .map_err(|err| NotePopupError::Shm(err.to_string()))?;

    let mut app = NoteApp {
        registry_state: RegistryState::new(&globals),
        compositor_state,
        output_state: OutputState::new(&globals, &qh),
        seat_state: SeatState::new(&globals, &qh),
        shm,
        pool,
        window: None,
        width: DEFAULT_WIDTH,
        height: DEFAULT_HEIGHT,
        scale: 1,
        configured: false,
        dirty: true,
        first_commit_sent: false,
        theme: opts.theme,
        text: opts.text,
        ui: NoteUiState::new(opts.window_title),
        window_id: opts.window_id,
        workshop_command: opts.workshop_command,
        ready_tx: opts.ready_tx,
        keys: Keyboard::default(),
        repeat: None,
        keyboard: None,
        data_devices: DataDeviceManagerState::bind(&globals, &qh).ok(),
        data_device: None,
        pasted: std::sync::mpsc::channel(),
        outcome: None,
        close_at: None,
    };
    // Bind the keyboard before the window maps so focus and the keymap arrive with it.
    queue
        .roundtrip(&mut app)
        .map_err(|err| NotePopupError::Dispatch(err.to_string()))?;

    let surface = app.compositor_state.create_surface(&qh);
    let window = xdg_shell.create_window(surface, WindowDecorations::ServerDefault, &qh);
    window.set_app_id(NOTE_POPUP_APP_ID);
    window.set_title("Trellis Note");
    window.set_min_size(Some((DEFAULT_WIDTH / 2, DEFAULT_HEIGHT / 2)));
    window.wl_surface().commit();
    app.window = Some(window);

    let outcome = run_event_loop(&conn, &mut queue, &mut app)?;
    // Unmap right away; the workshop keeps running on its own.
    app.window = None;
    let _ = conn.flush();
    Ok(outcome)
}

fn run_event_loop(
    conn: &Connection,
    queue: &mut EventQueue<NoteApp>,
    app: &mut NoteApp,
) -> Result<NoteOutcome, NotePopupError> {
    loop {
        queue
            .dispatch_pending(app)
            .map_err(|err| NotePopupError::Dispatch(err.to_string()))?;
        if let Some(outcome) = app.outcome.take() {
            return Ok(outcome);
        }
        if app.close_at.is_some_and(|at| Instant::now() >= at) {
            return Ok(NoteOutcome::Submitted);
        }
        let now = Instant::now();
        app.repeat_if_due(now);
        app.take_pasted();
        if app.outcome.is_some() {
            continue;
        }
        app.redraw()?;
        conn.flush()
            .map_err(|err| NotePopupError::Dispatch(err.to_string()))?;
        if let Some(guard) = queue.prepare_read() {
            let mut pfd = libc::pollfd {
                fd: guard.connection_fd().as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            // SAFETY: `pfd` points to a single valid `pollfd` on the stack.
            let ready = unsafe { libc::poll(&raw mut pfd, 1, app.wait_ms(now)) };
            if ready > 0 && (pfd.revents & libc::POLLIN) != 0 {
                crate::wayland_connect::read_ready(guard)
                    .map_err(|err| NotePopupError::Dispatch(err.to_string()))?;
            }
        }
    }
}

impl CompositorHandler for NoteApp {
    fn scale_factor_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        new_factor: i32,
    ) {
        let scale = u32::try_from(new_factor)
            .unwrap_or(1)
            .clamp(1, MAX_BUFFER_SCALE);
        if scale != self.scale {
            self.scale = scale;
            self.dirty = true;
        }
    }

    fn transform_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: wl_output::Transform,
    ) {
    }

    fn frame(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: u32) {}

    fn surface_enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: &wl_output::WlOutput,
    ) {
    }

    fn surface_leave(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: &wl_output::WlOutput,
    ) {
    }
}

impl WindowHandler for NoteApp {
    fn request_close(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &Window) {
        self.outcome = Some(NoteOutcome::ClosedByCompositor);
    }

    fn configure(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &Window,
        configure: WindowConfigure,
        _: u32,
    ) {
        let (w, h) = configure.new_size;
        self.width = w.map_or(DEFAULT_WIDTH, |v| v.get().min(MAX_SURFACE_DIM));
        self.height = h.map_or(DEFAULT_HEIGHT, |v| v.get().min(MAX_SURFACE_DIM));
        self.configured = true;
        self.dirty = true;
    }
}

impl OutputHandler for NoteApp {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.output_state
    }

    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}

    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}

    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
}

impl ShmHandler for NoteApp {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

impl SeatHandler for NoteApp {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seat_state
    }

    fn new_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}

    fn new_capability(
        &mut self,
        _: &Connection,
        qh: &QueueHandle<Self>,
        seat: wl_seat::WlSeat,
        capability: Capability,
    ) {
        if capability == Capability::Keyboard && self.keyboard.is_none() {
            self.keyboard = Some(seat.get_keyboard(qh, ()));
        }
        if self.data_device.is_none()
            && let Some(manager) = &self.data_devices
        {
            self.data_device = Some(manager.get_data_device(qh, &seat));
        }
    }

    fn remove_capability(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: wl_seat::WlSeat,
        capability: Capability,
    ) {
        if capability == Capability::Keyboard
            && let Some(kbd) = self.keyboard.take()
        {
            kbd.release();
            self.let_go();
        }
    }

    fn remove_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}
}

impl Dispatch<wl_keyboard::WlKeyboard, ()> for NoteApp {
    fn event(
        state: &mut Self,
        _: &wl_keyboard::WlKeyboard,
        event: wl_keyboard::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_keyboard::Event::Keymap {
                format: WEnum::Value(wl_keyboard::KeymapFormat::XkbV1),
                fd,
                size,
            } => {
                state.keys.load_keymap(fd, size);
                state.maybe_notify_ready();
            }
            wl_keyboard::Event::RepeatInfo { rate, delay } => state.keys.set_repeat(rate, delay),
            wl_keyboard::Event::Leave { .. } => state.let_go(),
            wl_keyboard::Event::Modifiers {
                mods_depressed,
                mods_latched,
                mods_locked,
                group,
                ..
            } => state
                .keys
                .set_modifiers(mods_depressed, mods_latched, mods_locked, group),
            wl_keyboard::Event::Key {
                key,
                state: WEnum::Value(pressed),
                ..
            } => match pressed {
                wl_keyboard::KeyState::Pressed => state.key_down(key),
                _ => state.keys.released(key),
            },
            _ => {}
        }
    }
}

impl ProvidesRegistryState for NoteApp {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry_state
    }

    smithay_client_toolkit::registry_handlers![OutputState, SeatState];
}

delegate_compositor!(NoteApp);
delegate_output!(NoteApp);
delegate_shm!(NoteApp);
delegate_seat!(NoteApp);
delegate_xdg_shell!(NoteApp);
delegate_xdg_window!(NoteApp);
delegate_registry!(NoteApp);
crate::paste::delegate_paste!(NoteApp);

#[cfg(test)]
mod tests {
    use trellis_proto::TrellisConfig;

    use super::*;

    fn sh(script: &str) -> Vec<String> {
        vec!["-c".to_owned(), script.to_owned()]
    }

    #[test]
    fn workshop_verdicts_follow_exit_status_and_stderr() -> io::Result<()> {
        let quick = Duration::from_secs(5);
        assert_eq!(
            run_workshop_note("/bin/sh", &sh("exit 0"), quick)?,
            NoteVerdict::Accepted
        );
        assert_eq!(
            run_workshop_note(
                "/bin/sh",
                &sh("echo >&2; echo 'sh: cannot tell which project' >&2; exit 1"),
                quick
            )?,
            NoteVerdict::Refused("cannot tell which project".to_owned())
        );
        assert_eq!(
            run_workshop_note(
                "/bin/sh",
                &sh(
                    "echo 'kept as unsorted: no project found for x (foot)'; echo 'file it with: ...'"
                ),
                quick
            )?,
            NoteVerdict::Unsorted
        );
        assert_eq!(
            run_workshop_note("/bin/sh", &sh("echo 'queued for /p (Executable)'"), quick)?,
            NoteVerdict::Accepted
        );
        assert!(matches!(
            run_workshop_note("/bin/sh", &sh("exit 3"), quick)?,
            NoteVerdict::Refused(msg) if msg.starts_with("sh failed")
        ));
        assert!(matches!(
            run_workshop_note("/bin/sh", &sh("sleep 5"), Duration::from_millis(100))?,
            NoteVerdict::Pending { .. }
        ));
        assert!(run_workshop_note("/nonexistent/trellis-workshop", &[], quick).is_err());
        Ok(())
    }

    #[test]
    fn refusal_messages_drop_only_the_program_prefix() -> io::Result<()> {
        let failed = Command::new("/bin/sh").args(["-c", "exit 1"]).status()?;
        let prog = "/usr/bin/trellis-workshop";
        assert_eq!(
            refusal_message(
                prog,
                "trellis-workshop: no project; run once with --project\n",
                failed
            ),
            "no project; run once with --project"
        );
        assert_eq!(
            refusal_message(prog, "plain failure\n", failed),
            "plain failure"
        );
        assert_eq!(
            refusal_message(prog, "trellis-workshopper: other\n", failed),
            "trellis-workshopper: other"
        );
        assert!(refusal_message(prog, "  \n", failed).starts_with("trellis-workshop failed"));
        Ok(())
    }

    #[test]
    fn workshop_args_carry_id_and_text_as_one_element_after_double_dash() {
        let text = "-rf \"jump\" feels 'floaty'\nsecond line\t$(id) ; |";
        assert_eq!(
            workshop_note_args(Some(42), text, NoteUse::Work, &Filing::Nowhere),
            Some(vec![
                "note".to_owned(),
                "--window-id".to_owned(),
                "42".to_owned(),
                "--".to_owned(),
                text.to_owned(),
            ])
        );
        assert_eq!(
            workshop_note_args(None, "--help", NoteUse::Work, &Filing::Nowhere),
            Some(vec![
                "note".to_owned(),
                "--".to_owned(),
                "--help".to_owned()
            ])
        );
        assert_eq!(
            workshop_note_args(Some(u64::MAX), "x", NoteUse::Work, &Filing::Nowhere)
                .as_ref()
                .and_then(|a| a.get(2))
                .map(String::as_str),
            Some("18446744073709551615")
        );
    }

    #[test]
    fn blank_notes_produce_no_command() {
        for blank in ["", " ", "\n\t ", "\0\0", " \0 "] {
            assert_eq!(
                workshop_note_args(Some(1), blank, NoteUse::Work, &Filing::Nowhere),
                None,
                "{blank:?}"
            );
        }
        assert!(workshop_note_args(Some(1), " a ", NoteUse::Work, &Filing::Nowhere).is_some());
    }

    #[test]
    fn note_text_is_capped_at_the_char_limit_and_loses_only_nul() {
        let long = "é".repeat(MAX_NOTE_CHARS + 10);
        let args = workshop_note_args(Some(1), &long, NoteUse::Work, &Filing::Nowhere);
        let last = args.as_ref().and_then(|a| a.last());
        assert_eq!(last.map(|t| t.chars().count()), Some(MAX_NOTE_CHARS));
        let exact = "a".repeat(MAX_NOTE_CHARS);
        assert_eq!(cap_note_text(&exact), exact);
        assert_eq!(cap_note_text("a\0b\nc"), "ab\nc");
    }

    #[test]
    fn workshop_command_resolution_prefers_env_then_config_then_default() {
        assert_eq!(
            resolve_workshop_command(Some(" /tmp/fake "), Some("cfg")),
            "/tmp/fake"
        );
        assert_eq!(resolve_workshop_command(Some("  "), Some("cfg")), "cfg");
        assert_eq!(resolve_workshop_command(None, Some("cfg")), "cfg");
        assert_eq!(
            resolve_workshop_command(None, Some("")),
            DEFAULT_WORKSHOP_NOTE_COMMAND
        );
        assert_eq!(
            resolve_workshop_command(None, None),
            DEFAULT_WORKSHOP_NOTE_COMMAND
        );
    }

    #[test]
    fn keys_edit_submit_and_cancel() {
        let mut ui = NoteUiState::new(Some("Game".to_owned()));
        assert_eq!(
            ui.apply_key(xkb::keysyms::KEY_a, "a", false),
            NoteKeyAction::Edited
        );
        assert_eq!(
            ui.apply_key(xkb::keysyms::KEY_space, " ", false),
            NoteKeyAction::Edited
        );
        assert_eq!(
            ui.apply_key(xkb::keysyms::KEY_b, "b", false),
            NoteKeyAction::Edited
        );
        assert_eq!(ui.text(), "a b");
        assert_eq!(
            ui.apply_key(xkb::keysyms::KEY_b, "b", true),
            NoteKeyAction::Ignored
        );
        assert_eq!(
            ui.apply_key(xkb::keysyms::KEY_w, "\u{17}", true),
            NoteKeyAction::Edited
        );
        assert_eq!(ui.text(), "a ");
        assert_eq!(
            ui.apply_key(xkb::keysyms::KEY_BackSpace, "\u{8}", false),
            NoteKeyAction::Edited
        );
        assert_eq!(ui.text(), "a");
        assert_eq!(
            ui.apply_key(xkb::keysyms::KEY_u, "\u{15}", true),
            NoteKeyAction::Edited
        );
        assert_eq!(ui.text(), "");
        assert_eq!(
            ui.apply_key(xkb::keysyms::KEY_BackSpace, "", false),
            NoteKeyAction::Ignored
        );
        assert_eq!(
            ui.apply_key(xkb::keysyms::KEY_Return, "\r", false),
            NoteKeyAction::Submit(NoteUse::Keep)
        );
        assert_eq!(
            ui.apply_key(xkb::keysyms::KEY_KP_Enter, "\r", false),
            NoteKeyAction::Submit(NoteUse::Keep)
        );
        assert_eq!(
            ui.apply_key(xkb::keysyms::KEY_Escape, "\u{1b}", false),
            NoteKeyAction::Cancel
        );
        // Control characters never enter the text.
        assert_eq!(ui.apply_key(0, "\u{7}", false), NoteKeyAction::Ignored);
        assert_eq!(ui.text(), "");
    }

    #[test]
    fn ctrl_enter_is_for_the_worker_and_the_question_takes_the_keys() {
        let mut ui = NoteUiState::default();
        let _ = ui.push_text("hi");
        let enter = xkb::keysyms::KEY_Return;
        let work = NoteKeyAction::Submit(NoteUse::Work);
        assert_eq!(ui.apply_key(enter, "\r", true), work);
        ui.use_of = NoteUse::Work;
        ui.choice = Some(Choice::new(vec![
            "/p/lamp".to_owned(),
            "/p/game".to_owned(),
        ]));
        let filing = |ui: &NoteUiState| ui.choice.as_ref().map(Choice::filing);
        let project = |root: &str| Some(Filing::Project(root.to_owned()));
        assert_eq!(filing(&ui), project("/p/lamp"));
        assert_eq!(
            ui.apply_key(xkb::keysyms::KEY_a, "a", false),
            NoteKeyAction::Ignored
        );
        for (key, expected) in [
            (xkb::keysyms::KEY_Down, project("/p/game")),
            (xkb::keysyms::KEY_Down, Some(Filing::Nowhere)),
            (xkb::keysyms::KEY_Down, project("/p/lamp")),
            (xkb::keysyms::KEY_Up, Some(Filing::Nowhere)),
            (xkb::keysyms::KEY_2, project("/p/game")),
            (xkb::keysyms::KEY_9, Some(Filing::Nowhere)),
        ] {
            assert_eq!(ui.apply_key(key, "", false), NoteKeyAction::Edited);
            assert_eq!(filing(&ui), expected);
        }
        // Sent for what it was typed for, and Escape goes back to the text.
        assert_eq!(ui.apply_key(enter, "\r", false), work);
        assert_eq!(
            ui.apply_key(xkb::keysyms::KEY_Escape, "", false),
            NoteKeyAction::Edited
        );
        assert_eq!((ui.choice.is_none(), ui.text()), (true, "hi"));
    }

    #[test]
    fn verdicts_are_read_from_the_first_line() {
        assert_eq!(
            verdict_of("queued for /p (Learned)\n"),
            NoteVerdict::Accepted
        );
        assert_eq!(verdict_of("kept as unsorted: x\n"), NoteVerdict::Unsorted);
        let noted = NoteVerdict::Noted("/p/N.md".to_owned());
        assert_eq!(verdict_of("noted in /p/N.md\n"), noted);
        let which = NoteVerdict::Which(vec!["/a b".to_owned(), "/c".to_owned()]);
        assert_eq!(verdict_of("which project?\n/a b\nnot one\n/c\n"), which);
        assert_eq!(
            verdict_of("which project?\n"),
            NoteVerdict::Which(Vec::new())
        );
        let args = workshop_note_args(Some(1), "x", NoteUse::Keep, &Filing::Project("/p".into()));
        let expected = [
            "note",
            "--keep",
            "--project",
            "/p",
            "--window-id",
            "1",
            "--",
            "x",
        ];
        assert_eq!(args, Some(expected.map(str::to_owned).to_vec()));
    }

    #[test]
    fn typing_stops_at_the_cap() {
        let mut ui = NoteUiState::default();
        assert!(ui.push_text(&"x".repeat(MAX_NOTE_CHARS - 1)));
        assert!(ui.push_text("yz"));
        assert_eq!(ui.char_count(), MAX_NOTE_CHARS);
        assert!(ui.text().ends_with('y'));
        assert!(!ui.push_text("q"));
        assert_eq!(
            ui.apply_key(xkb::keysyms::KEY_q, "q", false),
            NoteKeyAction::Ignored
        );
    }

    #[test]
    fn pasted_lines_become_one() {
        let mut ui = NoteUiState::new(None);
        assert!(ui.push_lines("error:\r\n\tno such file\n\n"));
        assert_eq!(ui.text(), "error: no such file");
        assert!(!ui.push_lines("\n\t\n"));
    }

    #[test]
    fn delete_word_removes_trailing_word_and_spaces() {
        let mut ui = NoteUiState::default();
        let _ = ui.push_text("jump feels  floaty  ");
        assert!(ui.delete_word());
        assert_eq!(ui.text(), "jump feels  ");
        assert!(ui.delete_word());
        assert_eq!(ui.text(), "jump ");
        assert!(ui.delete_word());
        assert_eq!(ui.text(), "");
        assert!(!ui.delete_word());
    }

    #[test]
    fn edits_clear_a_previous_error() {
        let mut ui = NoteUiState {
            error: Some("boom".to_owned()),
            ..NoteUiState::default()
        };
        let _ = ui.push_text("a");
        assert_eq!(ui.error, None);
    }

    #[test]
    fn render_uses_theme_colours_and_flags_errors() -> Result<(), crate::text::TextError> {
        let text = crate::text::test_renderer()?;
        let theme = ResolvedTheme::from_config(&TrellisConfig::default().theme);
        let (w, h) = (DEFAULT_WIDTH, DEFAULT_HEIGHT);
        let len = usize::try_from(w * h * 4).unwrap_or(0);
        let pixel = |canvas: &[u8], x: u32, y: u32| -> Option<Color32> {
            let i = usize::try_from((y * w + x) * 4).ok()?;
            let px = canvas.get(i..i + 4)?;
            Some(Color32::from_rgba_premultiplied(
                *px.get(2)?,
                *px.get(1)?,
                *px.first()?,
                *px.get(3)?,
            ))
        };
        let mut canvas = vec![0_u8; len];
        let mut ui = NoteUiState::new(Some("Game".to_owned()));
        render_note_bgra(&mut canvas, (w, h, 1), &theme, &ui, &text);
        assert_eq!(pixel(&canvas, 0, 0), Some(theme.accent), "accent border");
        assert_eq!(pixel(&canvas, w / 2, 6), Some(theme.background));
        assert!(
            canvas.as_chunks::<4>().0.iter().any(|p| *p
                == [
                    theme.muted.b(),
                    theme.muted.g(),
                    theme.muted.r(),
                    theme.muted.a()
                ]),
            "faint hint drawn in the muted colour"
        );

        // A notice is drawn in the accent colour (with the accent border), not as an error.
        let accent_px = |c: &[u8]| {
            c.as_chunks::<4>()
                .0
                .iter()
                .filter(|p| {
                    **p == [
                        theme.accent.b(),
                        theme.accent.g(),
                        theme.accent.r(),
                        theme.accent.a(),
                    ]
                })
                .count()
        };
        let before = accent_px(&canvas);
        ui.notice = Some("No project found: kept as unsorted".to_owned());
        render_note_bgra(&mut canvas, (w, h, 1), &theme, &ui, &text);
        assert_eq!(
            pixel(&canvas, 0, 0),
            Some(theme.accent),
            "notice keeps the accent border"
        );
        assert!(
            accent_px(&canvas) > before,
            "notice text drawn in the accent colour"
        );
        ui.notice = None;

        ui.error = Some("could not run".to_owned());
        render_note_bgra(&mut canvas, (w, h, 1), &theme, &ui, &text);
        assert_eq!(pixel(&canvas, 0, 0), Some(theme.urgent), "error border");

        // Degenerate sizes never panic or write out of bounds.
        render_note_bgra(&mut [], (0, 0, 1), &theme, &ui, &text);
        render_note_bgra(&mut [0_u8; 16], (2, 2, 2), &theme, &ui, &text);
        render_note_bgra(&mut [0_u8; 3], (64, 64, u32::MAX), &theme, &ui, &text);
        Ok(())
    }

    /// Fraction of rows (top to bottom) that contain any non-background pixel.
    fn inked_rows(canvas: &[u8], w: u32, bg: Color32) -> Vec<bool> {
        let row_bytes = usize::try_from(w * 4).unwrap_or(4).max(4);
        canvas
            .chunks(row_bytes)
            .map(|row| {
                row.as_chunks::<4>()
                    .0
                    .iter()
                    .any(|p| *p != [bg.b(), bg.g(), bg.r(), bg.a()])
            })
            .collect()
    }

    #[test]
    fn render_at_scale_two_is_drawn_at_full_resolution() -> Result<(), crate::text::TextError> {
        let text = crate::text::test_renderer()?;
        let theme = ResolvedTheme::from_config(&TrellisConfig::default().theme);
        let ui = NoteUiState::new(Some("Game".to_owned()));
        let (w, h) = (DEFAULT_WIDTH, DEFAULT_HEIGHT);
        let mut one = vec![0_u8; usize::try_from(w * h * 4).unwrap_or(0)];
        let mut two = vec![0_u8; usize::try_from(w * h * 16).unwrap_or(0)];
        render_note_bgra(&mut one, (w, h, 1), &theme, &ui, &text);
        render_note_bgra(&mut two, (w * 2, h * 2, 2), &theme, &ui, &text);
        // The 2px border scales with the buffer: 4 buffer pixels at scale 2.
        let px = |c: &[u8], i: usize| c.get(i * 4..i * 4 + 4).map(<[u8]>::to_vec);
        let accent = Some(vec![
            theme.accent.b(),
            theme.accent.g(),
            theme.accent.r(),
            255,
        ]);
        assert_eq!(
            px(&two, usize::try_from(w * 2 * 3 + 40).unwrap_or(0)),
            accent
        );
        assert_ne!(px(&one, usize::try_from(w * 3 + 40).unwrap_or(0)), accent);
        // Same layout, twice the rows inked (text and field are drawn, not stretched).
        let rows1 = inked_rows(&one, w, theme.background)
            .iter()
            .filter(|r| **r)
            .count();
        let rows2 = inked_rows(&two, w * 2, theme.background)
            .iter()
            .filter(|r| **r)
            .count();
        assert!(
            rows2 >= rows1 * 2 - 4 && rows2 <= rows1 * 2 + 4,
            "{rows1} vs {rows2}"
        );
        Ok(())
    }

    #[test]
    fn typed_text_keeps_its_case_and_long_text_scrolls() -> Result<(), crate::text::TextError> {
        let text = crate::text::test_renderer()?;
        let theme = ResolvedTheme::from_config(&TrellisConfig::default().theme);
        let (w, h) = (DEFAULT_WIDTH, DEFAULT_HEIGHT);
        let len = usize::try_from(w * h * 4).unwrap_or(0);
        let render = |typed: &str| {
            let mut ui = NoteUiState::new(None);
            ui.push_text(typed);
            let mut c = vec![0_u8; len];
            render_note_bgra(&mut c, (w, h, 1), &theme, &ui, &text);
            c
        };
        assert_ne!(
            render("jump"),
            render("JUMP"),
            "lowercase is not shown as uppercase"
        );
        // A note far wider than the field still renders (the visible tail), never panics.
        let long = render(&"word ".repeat(300));
        assert!(long.as_chunks::<4>().0.contains(&[
            theme.foreground.b(),
            theme.foreground.g(),
            theme.foreground.r(),
            255
        ]));
        Ok(())
    }

    #[test]
    fn pixel_fallback_still_renders_the_popup() {
        let text = crate::text::TextRenderer::pixel_fallback();
        let theme = ResolvedTheme::from_config(&TrellisConfig::default().theme);
        let (w, h) = (DEFAULT_WIDTH, DEFAULT_HEIGHT);
        let mut c = vec![0_u8; usize::try_from(w * h * 4).unwrap_or(0)];
        render_note_bgra(&mut c, (w, h, 1), &theme, &NoteUiState::new(None), &text);
        assert!(
            c.as_chunks::<4>().0.contains(&[
                theme.muted.b(),
                theme.muted.g(),
                theme.muted.r(),
                255
            ]),
            "hint and placeholder are drawn with the fallback font"
        );
    }

    #[test]
    fn popup_app_id_matches_the_default_float_rule() {
        let rules = TrellisConfig::default().rules;
        assert!(rules.iter().any(
            |r| r.app_id_regex.as_deref() == Some("^trellis-note$") && r.floating == Some(true)
        ));
        assert_eq!(NOTE_POPUP_APP_ID, "trellis-note");
    }
}
