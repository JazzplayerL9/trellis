//! Binary entrypoint for `trellis-shell` (Phase 1 event-driven `egui` + `wgpu` status bar).

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::Local;
use clap::Parser;
use egui::{Context, ViewportBuilder};
use trellis_shell::bar::render_status_bar;
use trellis_shell::chat::run_chat_panel;
use trellis_shell::drawer::{DrawerState, render_drawer_ui};
use trellis_shell::ipc_client::{LiveShellState, spawn_ipc_thread};
use trellis_shell::launcher::{exec_app, run_terminal_launcher};
use trellis_shell::layer_shell::LayerShellClient;
use trellis_shell::lock_screen::run_default_screen_locker;
use trellis_shell::note_popup::{NoteOutcome, run_default_note_popup};
use trellis_shell::power_menu::run_power_menu;
use trellis_shell::theme::{LiveTheme, ResolvedTheme};
use trellis_shell::widgets::{limit_process, run_widget_tool, run_widgets};

/// Command-line flags for `trellis-shell`.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Parser)]
#[command(
    name = "trellis-shell",
    about = "Immediate-mode egui + wgpu status bar and desktop shell for Trellis Desktop"
)]
struct Cli {
    /// Path to `trellis-supervisor` Unix domain socket.
    #[arg(long)]
    socket: Option<PathBuf>,

    /// Run as a native Wayland `wlr-layer-shell-v1` bar instead of a standalone preview window.
    #[arg(long)]
    layer_shell: bool,

    /// Run the terminal `.desktop` application launcher (the `Super+R` fallback when
    /// `j4-dmenu-desktop` or `bemenu` is missing).
    #[arg(long)]
    launcher: bool,

    /// Run the Rhai `UiNode` slide-out drawer (triggered by `Super+Shift+D` or clicking `TOOLS`).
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

    /// Show the power menu (started by `trellis-comp`, which it asks over stdin and stdout; see
    /// `trellis_shell::power_menu`).
    #[arg(long)]
    power_menu: bool,

    /// Show the desktop widgets (started with the session; see `trellis_shell::widgets`).
    #[arg(long)]
    widgets: bool,

    /// Carry out one widget request of the desktop's AI: JSON on stdin and stdout (started by
    /// `trellis-desktop-mcp`; see `trellis_shell::widgets::tool`).
    #[arg(long)]
    widget_tool: bool,

    /// Explicit Wayland socket path for `--layer-shell`, `--widgets`, `--chat` and `--power-menu` (defaults to `WAYLAND_DISPLAY`).
    #[arg(long)]
    wayland_socket: Option<PathBuf>,

    /// Initial bar width in logical pixels (preview window mode).
    #[arg(long, default_value_t = 1280.0)]
    width: f32,
}

struct ShellApp {
    shared: Arc<Mutex<LiveShellState>>,
    last_theme: Option<ResolvedTheme>,
}

impl eframe::App for ShellApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx: Context = ui.ctx().clone();
        let (snapshot, connected) = self.shared.lock().map_or_else(
            |_| (trellis_proto::StateSnapshot::default(), false),
            |g| (g.snapshot.clone(), g.connected),
        );

        let theme = ResolvedTheme::current(&snapshot.config.theme);
        if self.last_theme != Some(theme) {
            theme.apply_to_ctx(&ctx);
            self.last_theme = Some(theme);
        }

        let clock_text =
            trellis_proto::format_clock(&Local::now(), &snapshot.config.bar.clock_format);

        render_status_bar(ui, &snapshot, &theme, &clock_text, connected);

        // Event-driven repainting: wake at most once per second for the clock if no IPC delta arrives.
        ctx.request_repaint_after(Duration::from_secs(1));
    }
}

struct DrawerApp {
    shared: Arc<Mutex<LiveShellState>>,
    drawer: DrawerState,
    last_theme: Option<ResolvedTheme>,
}

impl eframe::App for DrawerApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx: Context = ui.ctx().clone();
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }
        let (snapshot, connected) = self.shared.lock().map_or_else(
            |_| (trellis_proto::StateSnapshot::default(), false),
            |g| (g.snapshot.clone(), g.connected),
        );

        let theme = ResolvedTheme::current(&snapshot.config.theme);
        if self.last_theme != Some(theme) {
            theme.apply_to_ctx(&ctx);
            self.last_theme = Some(theme);
        }

        let frame = egui::Frame::NONE
            .fill(theme.background)
            .inner_margin(egui::Margin::same(12));
        let mut close_requested = false;
        egui::CentralPanel::default().frame(frame).show(ui, |ui| {
            close_requested = render_drawer_ui(ui, &mut self.drawer, &snapshot, &theme, connected);
        });
        if close_requested {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        ctx.request_repaint_after(Duration::from_secs(1));
    }
}

fn connect_layer_shell_with_retry(
    wayland_socket: Option<&std::path::Path>,
    shared: &Arc<Mutex<LiveShellState>>,
) -> Result<LayerShellClient, trellis_shell::LayerShellError> {
    let mut last_err = None;
    for _ in 0..50 {
        match LayerShellClient::connect(wayland_socket, Arc::clone(shared)) {
            Ok(client) => return Ok(client),
            Err(err) => {
                last_err = Some(err);
                std::thread::sleep(Duration::from_millis(150));
            }
        }
    }
    Err(last_err.unwrap_or_else(|| {
        trellis_shell::LayerShellError::Connect("timed out waiting for Wayland display".to_owned())
    }))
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

/// Re-reads the compositor's stay-awake status file (`trellis-awake`) about once a second
/// for the bar's indicator.
struct StayAwakePoll {
    path: Option<PathBuf>,
    next: std::time::Instant,
}

impl StayAwakePoll {
    fn new() -> Self {
        Self {
            path: trellis_proto::runtime_paths::runtime_base_dir()
                .ok()
                .map(|dir| trellis_proto::stay_awake::status_path(&dir)),
            next: std::time::Instant::now(),
        }
    }

    /// Updates the shared label when due, setting `dirty` (redraw the bar) if it changed.
    fn poll(&mut self, shared: &Mutex<LiveShellState>, dirty: &std::sync::atomic::AtomicBool) {
        let now = std::time::Instant::now();
        let Some(path) = &self.path else {
            return;
        };
        if now < self.next {
            return;
        }
        self.next = now + Duration::from_secs(1);
        let label = trellis_shell::layer_shell::stay_awake_label_from_file(path);
        if let Ok(mut guard) = shared.lock()
            && guard.stay_awake_label != label
        {
            guard.stay_awake_label = label;
            dirty.store(true, std::sync::atomic::Ordering::Release);
        }
    }
}

/// Redraws the bar when its colors change with day and night.
fn poll_colors(
    colors: &mut LiveTheme,
    shared: &Mutex<LiveShellState>,
    dirty: &std::sync::atomic::AtomicBool,
) {
    if let Ok(guard) = shared.lock() {
        colors.set_config(&guard.snapshot.config.theme);
    }
    if colors.poll(std::time::Instant::now()) {
        dirty.store(true, std::sync::atomic::Ordering::Release);
    }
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

/// How long the bar waits for the supervisor's config before deciding on the tray anyway.
const TRAY_START_GRACE: Duration = Duration::from_secs(3);

/// Starts the system tray thread once the bar knows whether its config enables the `tray`
/// module: after the first supervisor snapshot, or after [`TRAY_START_GRACE`] with the
/// defaults. Started once; turning the module off later only hides the icons. Not starting
/// it at all when the module is off leaves the `StatusNotifierWatcher` name free for another
/// bar (waybar).
struct TrayStarter {
    started_at: std::time::Instant,
    decided: bool,
}

impl TrayStarter {
    fn poll(
        &mut self,
        client: &mut LayerShellClient,
        shared: &Mutex<LiveShellState>,
        dirty: &Arc<std::sync::atomic::AtomicBool>,
    ) {
        if self.decided {
            return;
        }
        let (connected, wanted) = shared.lock().map_or((false, false), |g| {
            (
                g.connected,
                g.snapshot
                    .config
                    .bar
                    .has_module(trellis_proto::config::BarModule::Tray),
            )
        });
        if !connected && self.started_at.elapsed() < TRAY_START_GRACE {
            return;
        }
        self.decided = true;
        if wanted {
            let wake = Arc::clone(dirty);
            client.set_tray(trellis_shell::tray::spawn_tray(move || {
                wake.store(true, std::sync::atomic::Ordering::Release);
            }));
        }
    }
}

/// Starts the notification service when the config wants it and stops it (releasing the D-Bus
/// name for another daemon) when it no longer does. Like the tray, it waits for the first
/// supervisor snapshot, or [`TRAY_START_GRACE`], before acting on the default config.
fn sync_notification_service(
    client: &mut LayerShellClient,
    shared: &Mutex<LiveShellState>,
    started_at: std::time::Instant,
) {
    let (synced, wanted) = shared.lock().map_or((false, false), |g| {
        (g.synced, g.snapshot.config.notifications.enabled)
    });
    if wanted == client.has_notifications() || (!synced && started_at.elapsed() < TRAY_START_GRACE)
    {
        return;
    }
    client.set_notifications(wanted.then(trellis_shell::notify::spawn));
}

/// The `--layer-shell` bar: redraws when the supervisor state, the clock, the stay-awake
/// label, the tray or the time of day's colors change, until the compositor closes the connection.
fn run_layer_shell_bar(
    socket_path: PathBuf,
    wayland_socket: Option<&std::path::Path>,
    shared: &Arc<Mutex<LiveShellState>>,
) -> Result<(), Box<dyn std::error::Error>> {
    let dirty = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let dirty_cb = Arc::clone(&dirty);
    spawn_ipc_thread(socket_path, Arc::clone(shared), move || {
        dirty_cb.store(true, std::sync::atomic::Ordering::Release);
    });
    let mut client = connect_layer_shell_with_retry(wayland_socket, shared)?;
    client.roundtrip()?;
    let mut last_clock = String::new();
    let mut awake = StayAwakePoll::new();
    let mut colors = LiveTheme::new(trellis_proto::config::ThemeConfig::default());
    let mut tray = TrayStarter {
        started_at: std::time::Instant::now(),
        decided: false,
    };
    while !client.is_closed() {
        awake.poll(shared, &dirty);
        poll_colors(&mut colors, shared, &dirty);
        tray.poll(&mut client, shared, &dirty);
        sync_notification_service(&mut client, shared, tray.started_at);
        let clock_fmt = shared.lock().map_or_else(
            |_| "%H:%M".to_owned(),
            |g| g.snapshot.config.bar.clock_format.clone(),
        );
        let now_clock = trellis_proto::format_clock(&Local::now(), &clock_fmt);
        if now_clock != last_clock {
            last_clock = now_clock;
            dirty.store(true, std::sync::atomic::Ordering::Release);
        }
        if dirty.swap(false, std::sync::atomic::Ordering::AcqRel) {
            client.redraw_and_flush()?;
        }
        client.sync_popups()?;
        client.roundtrip()?;
        std::thread::sleep(Duration::from_millis(50));
    }
    Ok(())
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
    tracing_subscriber::fmt::init();

    if cli.launcher {
        run_terminal_launcher()?;
        return Ok(());
    }

    if cli.lock {
        run_default_screen_locker()?;
        return Ok(());
    }

    if cli.note {
        return run_note(cli);
    }

    if cli.chat {
        // Started by hand, the panel does not know about blackout; `trellis-ai` checks anyway.
        run_chat_panel(cli.wayland_socket.as_deref(), cli.blackout.then_some(true))?;
        return Ok(());
    }

    let socket_path = match cli.socket {
        Some(path) => path,
        None => trellis_proto::runtime_paths::default_supervisor_socket_path()?,
    };
    if cli.widgets {
        run_widgets(socket_path, cli.wayland_socket.as_deref())?;
        return Ok(());
    }
    let shared = Arc::new(Mutex::new(LiveShellState::default()));

    if cli.drawer {
        let native_options = eframe::NativeOptions {
            viewport: ViewportBuilder::default()
                .with_inner_size([380.0, 620.0])
                .with_decorations(false)
                .with_app_id("trellis-drawer")
                .with_title("Trellis Drawer"),
            ..eframe::NativeOptions::default()
        };
        let shared_for_app = Arc::clone(&shared);
        eframe::run_native(
            "Trellis Drawer",
            native_options,
            Box::new(move |cc| {
                let ctx_clone = cc.egui_ctx.clone();
                spawn_ipc_thread(socket_path, Arc::clone(&shared_for_app), move || {
                    ctx_clone.request_repaint();
                });
                Ok(Box::new(DrawerApp {
                    shared: shared_for_app,
                    drawer: DrawerState::default(),
                    last_theme: None,
                }))
            }),
        )?;
        return Ok(());
    }

    if cli.layer_shell {
        return run_layer_shell_bar(socket_path, cli.wayland_socket.as_deref(), &shared);
    }

    let initial_height = f32::from(trellis_proto::TrellisConfig::default().bar.height_px);

    let native_options = eframe::NativeOptions {
        viewport: ViewportBuilder::default()
            .with_inner_size([cli.width, initial_height])
            .with_decorations(false)
            .with_resizable(false)
            .with_title("trellis-shell"),
        ..eframe::NativeOptions::default()
    };

    let shared_for_app = Arc::clone(&shared);
    eframe::run_native(
        "trellis-shell",
        native_options,
        Box::new(move |cc| {
            let ctx_clone = cc.egui_ctx.clone();
            spawn_ipc_thread(socket_path, Arc::clone(&shared_for_app), move || {
                ctx_clone.request_repaint();
            });
            Ok(Box::new(ShellApp {
                shared: shared_for_app,
                last_theme: None,
            }))
        }),
    )?;

    Ok(())
}
