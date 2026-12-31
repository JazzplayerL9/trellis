//! `trellis-clip`: the clipboard keeper as a program. One per session, started by Trellis's
//! session (`trellis-comp --session`) with its channel as standard input, or by hand on
//! another compositor; see the library docs for what it does and promises.

use std::os::fd::AsFd as _;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::atomic::AtomicBool;

use clap::Parser;
use trellis_clip::channel::Channel;
use trellis_clip::shield;

/// Keeps what was copied when its program closes. In memory only.
#[derive(Debug, Parser)]
#[command(name = "trellis-clip", version)]
struct Cli {
    /// The Wayland socket of a compositor that offers `ext-data-control-v1` to every program.
    /// Default: `$XDG_RUNTIME_DIR/$WAYLAND_DISPLAY`. Trellis itself offers it only to the
    /// keeper it starts.
    #[arg(long, conflicts_with = "handed_over")]
    socket: Option<PathBuf>,

    /// Internal: standard input is the channel on which Trellis hands over the connection.
    #[arg(long)]
    handed_over: bool,
}

/// The normal Wayland socket of the session this process runs in.
fn default_socket() -> Option<PathBuf> {
    let display = PathBuf::from(std::env::var_os("WAYLAND_DISPLAY").filter(|v| !v.is_empty())?);
    if display.is_absolute() {
        return Some(display);
    }
    Some(PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR")?).join(display))
}

/// Runs as the keeper Trellis started, until the session is over.
fn keep_for_trellis() -> ExitCode {
    let channel = match std::io::stdin().as_fd().try_clone_to_owned() {
        Ok(end) => Channel::new(end),
        Err(err) => {
            tracing::error!(error = %err, "no channel to the compositor");
            return ExitCode::from(2);
        }
    };
    // Not possible any more once this process is confined.
    if let Err(err) = trellis_clip::keeper::load_wayland() {
        tracing::error!(error = %err, "no Wayland library");
        return ExitCode::FAILURE;
    }
    if let Err(err) = shield::confine() {
        tracing::warn!(error = %err, "could not confine this process fully");
    }
    match trellis_clip::run_handed_over(&channel, &AtomicBool::new(false)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            tracing::warn!(error = %err, "ending");
            ExitCode::FAILURE
        }
    }
}

fn main() -> ExitCode {
    let failed = trellis_sandbox::harden::harden_process();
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
    if cli.handed_over {
        return keep_for_trellis();
    }
    let Some(socket) = cli.socket.or_else(default_socket) else {
        tracing::error!("no socket: set XDG_RUNTIME_DIR and WAYLAND_DISPLAY, or give --socket");
        return ExitCode::from(2);
    };
    trellis_clip::run(&socket, &AtomicBool::new(false));
    ExitCode::SUCCESS
}
