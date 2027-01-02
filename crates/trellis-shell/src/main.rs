//! `trellis-shell`: one program for every surface of the desktop shell, chosen by a flag.

#[cfg(feature = "preview")]
mod preview;

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use clap::Parser;
use trellis_proto::LayoutId;
use trellis_shell::bar_loop::{BarOptions, run_bar};
use trellis_shell::chat::run_chat_panel;
use trellis_shell::clipboard_list::run_clipboard_list;
use trellis_shell::gallery::{run_drawer, toggle_widgets};
use trellis_shell::ipc_client::LiveShellState;
use trellis_shell::key_sheet::run_key_sheet;
use trellis_shell::launcher::{exec_app, run_terminal_launcher};
use trellis_shell::lock_screen::run_default_screen_locker;
use trellis_shell::note_popup::{NoteOutcome, run_default_note_popup};
use trellis_shell::power_menu::run_power_menu;
use trellis_shell::widgets::{limit_process, run_widget_tool, run_widgets};
use trellis_shell::zone_editor::run_zone_editor;

/// Command-line flags for `trellis-shell`.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Parser)]
#[command(
    name = "trellis-shell",
    about = "Status bar and desktop shell for Trellis Desktop"
)]
struct Cli {
    /// Path to `trellis-supervisor` Unix domain socket.
    #[arg(long)]
    socket: Option<PathBuf>,

    /// Run the status bar (a `wlr-layer-shell-v1` surface).
    #[arg(long)]
    layer_shell: bool,

    /// Run the terminal `.desktop` application launcher (the `Super+R` fallback when
    /// `j4-dmenu-desktop` or `bemenu` is missing).
    #[arg(long)]
    launcher: bool,

    /// Open the drawer of the user's widgets, or toggle the one that is open (`Super+Shift+D` or
    /// the bar's `TOOLS`; see `trellis_shell::gallery`).
    #[arg(long)]
    drawer: bool,

    /// Lock the active Wayland session via `ext-session-lock-v1` (PAM + optional `fprintd`).
    #[arg(long)]
    lock: bool,

    /// Run the quick-note popup (triggered by `Super+N`; spawned by `trellis-comp`).
    #[arg(long)]
    note: bool,

    /// `--note`: compositor id of the window the note is about.
    #[arg(long, requires = "note")]
    window_id: Option<u64>,

    /// `--note`: title of that window, shown as a hint.
    #[arg(long, requires = "note", allow_hyphen_values = true)]
    window_title: Option<String>,

    /// `--note`: workshop program (`$TRELLIS_WORKSHOP_CMD` still overrides it).
    #[arg(long, requires = "note", allow_hyphen_values = true)]
    workshop_command: Option<String>,

    /// Open the AI chat panel, or toggle the one already running (`Super+Space`; started by
    /// `trellis-comp`).
    #[arg(long)]
    chat: bool,

    /// `--chat`: Privacy Blackout is on, so only say so.
    #[arg(long, requires = "chat")]
    blackout: bool,

    /// `--chat`: started for `Super+Ctrl+Space`; whether a window opens is up to `[ai.workflow]`.
    #[arg(long, requires = "chat")]
    talk: bool,

    /// Show the power menu (started by `trellis-comp`, which it asks over stdin and stdout; see
    /// `trellis_shell::power_menu`).
    #[arg(long)]
    power_menu: bool,

    /// Show the keyboard shortcuts (`Super+S`; started by `trellis-comp`, which writes the list to
    /// its stdin).
    #[arg(long)]
    keys: bool,

    /// Edit the zones of a layout for an output (`Super+Shift+Z`; started by `trellis-comp`).
    #[arg(long, num_args = 2, value_names = ["LAYOUT", "OUTPUT"])]
    zones: Option<Vec<String>>,

    /// Show what was copied before (`Super+V`; started by `trellis-comp`, with a socket to the
    /// clipboard keeper as its stdin and its Wayland connection as its stdout; see
    /// `trellis_shell::clipboard_list`).
    #[arg(long)]
    clipboard: bool,

    /// Internal, for `--clipboard`: where the pointer is, as `X,Y` in logical pixels.
    #[arg(long, value_parser = parse_point, default_value = "0,0", hide = true)]
    at: (u32, u32),

    /// Internal, for `--clipboard`: show only this sentence.
    #[arg(long, hide = true)]
    say: Option<String>,

    /// Show the desktop widgets (started with the session; see `trellis_shell::widgets`).
    #[arg(long)]
    widgets: bool,

    /// Hide every widget, or bring them back (`Super+Shift+W`; started by `trellis-comp`).
    #[arg(long)]
    toggle_widgets: bool,

    /// Carry out one widget request of the desktop's AI: JSON on stdin and stdout (started by
    /// `trellis-desktop-mcp`; see `trellis_shell::widgets::tool`).
    #[arg(long)]
    widget_tool: bool,

    /// Explicit Wayland socket path for `--layer-shell`, `--widgets`, `--toggle-widgets`,
    /// `--drawer`, `--chat`, `--power-menu`, `--keys` and `--zones` (defaults to `WAYLAND_DISPLAY`).
    #[arg(long)]
    wayland_socket: Option<PathBuf>,

    /// Initial bar width in logical pixels (preview window mode).
    #[cfg(feature = "preview")]
    #[arg(long, default_value_t = 1280.0)]
    width: f32,
}

/// `X,Y`.
fn parse_point(text: &str) -> Result<(u32, u32), String> {
    let number = |part: &str| part.parse().map_err(|_| format!("{part:?} is no number"));
    let (x, y) = text.split_once(',').ok_or("expected X,Y")?;
    Ok((number(x)?, number(y)?))
}

/// `--note`: the `Super+N` quick-note popup (see `trellis_shell::note_popup`).
fn run_note(cli: Cli) -> Result<(), Box<dyn std::error::Error>> {
    let outcome = run_default_note_popup(
        cli.window_id,
        cli.window_title,
        cli.workshop_command.as_deref(),
    )?;
    if outcome != NoteOutcome::Cancelled {
        tracing::info!(?outcome, "quick-note popup closed");
    }
    Ok(())
}

/// `trellis-shell --exec-app <argv>` (run by `j4-dmenu-desktop --wrapper`): takes the app's
/// argv verbatim, so any `--flag` in it belongs to the app. Handled before clap parses
/// anything; returns only if exec failed, `None` when this is not an `--exec-app` call.
fn exec_app_if_requested() -> Option<std::io::Error> {
    let mut raw = std::env::args_os().skip(1);
    raw.next()
        .is_some_and(|first| first == "--exec-app")
        .then(|| exec_app(raw.collect()))
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    if let Some(err) = exec_app_if_requested() {
        return Err(Box::new(err));
    }
    let cli = Cli::parse();
    // Before logging starts: that would mix with the reply on stdout.
    if cli.widget_tool {
        limit_process()?;
        run_widget_tool(std::io::stdin().lock(), std::io::stdout().lock())?;
        return Ok(());
    }
    if cli.power_menu {
        // Its stdout belongs to the compositor as well.
        run_power_menu(cli.wayland_socket.as_deref())?;
        return Ok(());
    }
    if cli.clipboard {
        // Before anything that was copied arrives; nothing is logged about what does not take,
        // as nobody reads it, and the keeper gives no more than a line of each entry.
        let _ = trellis_sandbox::harden::harden_process();
        run_clipboard_list(cli.at, cli.say)?;
        return Ok(());
    }
    tracing_subscriber::fmt::init();

    if cli.launcher {
        run_terminal_launcher()?;
        return Ok(());
    }

    if cli.lock {
        run_default_screen_locker()?;
        return Ok(());
    }

    if cli.keys {
        run_key_sheet(cli.wayland_socket.as_deref())?;
        return Ok(());
    }

    if let Some([layout, output]) = cli.zones.as_deref() {
        let layout = LayoutId::parse(layout)?;
        run_zone_editor(cli.wayland_socket.as_deref(), layout, output.clone())?;
        return Ok(());
    }

    if cli.note {
        return run_note(cli);
    }

    if cli.chat {
        // Started by hand, the panel does not know about blackout; `trellis-ai` checks anyway.
        run_chat_panel(
            cli.wayland_socket.as_deref(),
            cli.blackout.then_some(true),
            cli.talk,
        )?;
        return Ok(());
    }

    if cli.toggle_widgets {
        // Not inside the macro: it leaves out what it is not going to log.
        let done = toggle_widgets(cli.wayland_socket.as_deref())?;
        tracing::info!("{done}");
        return Ok(());
    }

    let socket_path = match cli.socket {
        Some(path) => path,
        None => trellis_proto::runtime_paths::default_supervisor_socket_path()?,
    };
    if cli.drawer {
        run_drawer(socket_path, cli.wayland_socket.as_deref())?;
        return Ok(());
    }
    if cli.widgets {
        run_widgets(socket_path, cli.wayland_socket.as_deref())?;
        return Ok(());
    }
    if cli.layer_shell {
        let shared = Arc::new(Mutex::new(LiveShellState::default()));
        run_bar(&BarOptions::live(socket_path, cli.wayland_socket), &shared)?;
        return Ok(());
    }

    #[cfg(feature = "preview")]
    return preview::run(socket_path, cli.width);
    #[cfg(not(feature = "preview"))]
    Err("nothing to show: choose a mode, such as --layer-shell (see --help). The preview window is \
         only in a build with `--features preview`"
        .into())
}
