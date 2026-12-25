//! `trellis-lock`: locks the session until the password or a fingerprint is right.
//!
//! The same as `trellis-shell --lock`, for use without the shell.

use clap::Parser;
use trellis_lock::{LockScreenError, run_default_screen_locker};

/// Locks the Wayland session (`ext-session-lock-v1`) until the password or a fingerprint is right.
#[derive(Debug, Parser)]
#[command(name = "trellis-lock", version)]
struct Cli {}

fn main() -> Result<(), LockScreenError> {
    let Cli {} = Cli::parse();
    tracing_subscriber::fmt::init();
    run_default_screen_locker()
}
