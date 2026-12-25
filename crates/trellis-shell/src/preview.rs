//! The status bar in an ordinary window, for looking at it without a layer-shell compositor.
//!
//! Only with the `preview` feature: `eframe` and `wgpu` are for this window alone, and take
//! longer to build than the rest of the shell.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::Local;
use egui::{Context, ViewportBuilder};
use trellis_shell::bar::render_status_bar;
use trellis_shell::ipc_client::{LiveShellState, spawn_ipc_thread};
use trellis_shell::theme::{ResolvedTheme, apply_to_ctx};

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
            apply_to_ctx(&theme, &ctx);
            self.last_theme = Some(theme);
        }

        let clock_text =
            trellis_proto::format_clock(&Local::now(), &snapshot.config.bar.clock_format);

        render_status_bar(ui, &snapshot, &theme, &clock_text, connected);

        // Event-driven repainting: wake at most once per second for the clock if no IPC delta arrives.
        ctx.request_repaint_after(Duration::from_secs(1));
    }
}

/// Shows the bar, `width` logical pixels wide, until its window is closed.
pub fn run(socket_path: PathBuf, width: f32) -> Result<(), Box<dyn std::error::Error>> {
    let shared = Arc::new(Mutex::new(LiveShellState::default()));

    let initial_height = f32::from(trellis_proto::TrellisConfig::default().bar.height_px);

    let native_options = eframe::NativeOptions {
        viewport: ViewportBuilder::default()
            .with_inner_size([width, initial_height])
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
