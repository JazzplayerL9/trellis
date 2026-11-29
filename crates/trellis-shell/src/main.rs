//! Binary entrypoint for `trellis-shell` (Phase 1 event-driven `egui` + `wgpu` status bar).

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::Local;
use clap::Parser;
use egui::{Context, ViewportBuilder};
use trellis_shell::bar::render_status_bar;
use trellis_shell::ipc_client::{LiveShellState, spawn_ipc_thread};
use trellis_shell::launcher::run_terminal_launcher;
use trellis_shell::layer_shell::LayerShellClient;
use trellis_shell::theme::ResolvedTheme;

/// Command-line flags for `trellis-shell`.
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

    /// Run the interactive `.desktop` application launcher (triggered by `Super+R`).
    #[arg(long)]
    launcher: bool,

    /// Explicit Wayland socket path for `--layer-shell` (defaults to `WAYLAND_DISPLAY`).
    #[arg(long)]
    wayland_socket: Option<PathBuf>,

    /// Initial bar width in logical pixels (preview window mode).
    #[arg(long, default_value_t = 1280.0)]
    width: f32,
}

fn default_socket_path() -> PathBuf {
    if let Ok(runtime) = std::env::var("XDG_RUNTIME_DIR")
        && !runtime.trim().is_empty()
    {
        return PathBuf::from(runtime)
            .join("trellis")
            .join("supervisor.sock");
    }
    PathBuf::from("/tmp/trellis-supervisor.sock")
}

struct ShellApp {
    shared: Arc<Mutex<LiveShellState>>,
    last_theme: Option<ResolvedTheme>,
}

impl eframe::App for ShellApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx: Context = ui.ctx().clone();
        let (snapshot, connected) = self
            .shared
            .lock()
            .map_or_else(|_| (trellis_proto::StateSnapshot::default(), false), |g| {
                (g.snapshot.clone(), g.connected)
            });

        let theme = ResolvedTheme::from_config(&snapshot.config.theme);
        if self.last_theme != Some(theme) {
            theme.apply_to_ctx(&ctx);
            self.last_theme = Some(theme);
        }

        let clock_text = Local::now()
            .format(&snapshot.config.bar.clock_format)
            .to_string();

        render_status_bar(ui, &snapshot, &theme, &clock_text, connected);

        // Event-driven repainting: wake at most once per second for the clock if no IPC delta arrives.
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

fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt::init();
    let cli = Cli::parse();

    if cli.launcher {
        run_terminal_launcher()?;
        return Ok(());
    }

    let socket_path = cli.socket.unwrap_or_else(default_socket_path);
    let shared = Arc::new(Mutex::new(LiveShellState::default()));

    if cli.layer_shell {
        let dirty = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let dirty_cb = Arc::clone(&dirty);
        spawn_ipc_thread(socket_path, Arc::clone(&shared), move || {
            dirty_cb.store(true, std::sync::atomic::Ordering::Release);
        });
        let mut client =
            connect_layer_shell_with_retry(cli.wayland_socket.as_deref(), &shared)?;
        client.roundtrip()?;
        let mut last_clock = String::new();
        while !client.is_closed() {
            let clock_fmt = shared.lock().map_or_else(
                |_| "%H:%M".to_owned(),
                |g| g.snapshot.config.bar.clock_format.clone(),
            );
            let now_clock = Local::now().format(&clock_fmt).to_string();
            if now_clock != last_clock {
                last_clock = now_clock;
                dirty.store(true, std::sync::atomic::Ordering::Release);
            }
            if dirty.swap(false, std::sync::atomic::Ordering::AcqRel) {
                client.redraw_and_flush()?;
            }
            client.roundtrip()?;
            std::thread::sleep(Duration::from_millis(50));
        }
        return Ok(());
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
