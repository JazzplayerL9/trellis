//! `trellis-clip`: the clipboard keeper as a program. One per session, started by
//! `trellis-clip.service`; see the library docs for what it does and promises.

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::atomic::AtomicBool;

use clap::Parser;

/// Keeps what was copied when its program closes. In memory only.
#[derive(Debug, Parser)]
#[command(name = "trellis-clip", version)]
struct Cli {
    /// The Wayland socket that offers `ext-data-control-v1` to this program. Default: the
    /// keeper's socket of Trellis, `$XDG_RUNTIME_DIR/trellis-clip-$WAYLAND_DISPLAY`. On
    /// another compositor, give its normal socket.
    #[arg(long)]
    socket: Option<PathBuf>,
}

/// The keeper's socket of the Trellis session this process runs in.
fn default_socket() -> Option<PathBuf> {
    let runtime_dir = PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR")?);
    let display = std::env::var("WAYLAND_DISPLAY").ok()?;
    trellis_proto::clipboard::clip_socket_path(&runtime_dir, &display)
}

fn main() -> ExitCode {
    let failed = trellis_clip::harden_process();
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .with_writer(std::io::stderr)
        .init();
    if !failed.is_empty() {
        tracing::warn!(?failed, "could not shield this process fully");
    }
    let cli = Cli::parse();
    let Some(socket) = cli.socket.or_else(default_socket) else {
        tracing::error!("no socket: set XDG_RUNTIME_DIR and WAYLAND_DISPLAY, or give --socket");
        return ExitCode::from(2);
    };
    trellis_clip::run(&socket, &AtomicBool::new(false));
    ExitCode::SUCCESS
}
