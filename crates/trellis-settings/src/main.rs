//! `trellis-settings`: the settings window. `trellis-settings voice` opens that page.
//!
//! See the library's documentation for what belongs where.

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use clap::Parser;
use egui::ViewportBuilder;
use trellis_settings::look;
use trellis_settings::page::{Page, Pages};
use trellis_settings::voice::fetch::Fetch;
use trellis_settings::voice::talk::Program;
use trellis_settings::voice::{Outside, VoicePage};
use trellis_speak::files::{download_folder, found};
use trellis_speak::store::{Places, Store};

/// Settings of Trellis Desktop.
#[derive(Debug, Parser)]
#[command(name = "trellis-settings", version)]
struct Cli {
    /// The page to open.
    page: Option<String>,
}

/// How often files are looked at while nothing else happens.
const LOOK_EVERY: Duration = Duration::from_millis(500);

struct App {
    pages: Pages,
}

impl eframe::App for App {
    fn logic(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        self.pages.tick();
        ctx.request_repaint_after(LOOK_EVERY);
    }

    fn ui(&mut self, ui: &mut egui::Ui, _: &mut eframe::Frame) {
        self.pages.show(ui);
    }
}

/// The Trellis program `name`: next to this one, else from `$PATH`. `variable` names another one,
/// for tests and development.
fn own_program(name: &str, variable: &str) -> PathBuf {
    let named = std::env::var_os(variable).filter(|path| !path.is_empty());
    if let Some(named) = named {
        return named.into();
    }
    let beside = std::env::current_exe().map(|exe| exe.with_file_name(name));
    beside
        .ok()
        .filter(|path| path.is_file())
        .unwrap_or_else(|| name.into())
}

fn voice_page(ctx: &egui::Context) -> VoicePage {
    let env = |name: &str| std::env::var_os(name);
    let places = Places::standard();
    let ctx = ctx.clone();
    let speak = own_program("trellis-speak", "TRELLIS_SPEAK_CMD");
    let setup = own_program("trellis-voice-setup", "TRELLIS_VOICE_SETUP_CMD");
    let outside = Outside {
        speaker: Box::new(Program::new(speak, Arc::new(move || ctx.request_repaint()))),
        fetch: Fetch::new(setup, download_folder(&env)),
        have_files: {
            let places = places.clone();
            Box::new(move || found(&places, &|name| std::env::var_os(name)))
        },
    };
    VoicePage::new(Store::new(places), outside)
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let options = eframe::NativeOptions {
        viewport: ViewportBuilder::default()
            .with_title("Settings")
            .with_app_id("trellis-settings")
            .with_inner_size([860.0, 700.0])
            .with_min_inner_size([480.0, 360.0]),
        ..eframe::NativeOptions::default()
    };
    let shown = eframe::run_native(
        "trellis-settings",
        options,
        Box::new(move |cc| {
            look::apply(&cc.egui_ctx, &look::user_theme().now());
            let pages: Vec<Box<dyn Page>> = vec![Box::new(voice_page(&cc.egui_ctx))];
            let mut pages = Pages::new(pages);
            if let Some(title) = &cli.page {
                pages.open(title)?;
            }
            Ok(Box::new(App { pages }))
        }),
    );
    match shown {
        Ok(()) => ExitCode::SUCCESS,
        Err(why) => {
            let _ = std::io::Write::write_fmt(
                &mut std::io::stderr(),
                format_args!("trellis-settings: {why}\n"),
            );
            ExitCode::FAILURE
        }
    }
}
