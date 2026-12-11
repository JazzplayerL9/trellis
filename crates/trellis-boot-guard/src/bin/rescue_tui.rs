//! Minimal VT/TTY recovery console (`trellis-rescue-tui`).
//!
//! Runs with zero GUI/Wayland dependencies so users can inspect `pstore` kernel logs, assess
//! pending boot checkpoints, and atomically roll back a broken `trellis.toml` directly from a
//! Linux TTY or recovery terminal.

use std::io::{self, Write as _};
use std::path::PathBuf;
use std::process::ExitCode;

use clap::Parser;
use trellis_boot_guard::rescue::{
    RescueAction, RescueContext, execute_rescue_action, inspect_system, parse_rescue_action,
    render_rescue_report, rollback_config_to_default,
};

#[derive(Debug, Parser)]
#[command(
    name = "trellis-rescue-tui",
    version,
    about = "Minimal TTY recovery console for Trellis Desktop configuration and boot safety"
)]
struct Cli {
    /// Boot partition root directory.
    #[arg(long, default_value = "/boot")]
    boot_root: PathBuf,

    /// Path to `pending_reboot.json`.
    #[arg(long)]
    checkpoint: Option<PathBuf>,

    /// `pstore` crash-dump directories to scan (may be repeated).
    #[arg(long = "pstore-dir")]
    pstore_dirs: Vec<PathBuf>,

    /// Path to `trellis.toml`.
    #[arg(long)]
    config: Option<PathBuf>,

    /// Print system inspection dashboard once and exit 0.
    #[arg(long)]
    non_interactive: bool,

    /// Back up `trellis.toml` (if present), restore default config, and exit 0.
    #[arg(long)]
    rollback_config: bool,
}

fn default_config_path() -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .filter(|v| !v.is_empty())
                .map(|home| PathBuf::from(home).join(".config"))
        })
        .map_or_else(
            || PathBuf::from("/etc/trellis/trellis.toml"),
            |base| base.join("trellis/trellis.toml"),
        )
}

fn default_checkpoint_path() -> PathBuf {
    std::env::var_os("XDG_STATE_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .filter(|v| !v.is_empty())
                .map(|home| PathBuf::from(home).join(".local/state"))
        })
        .map_or_else(
            || PathBuf::from("/var/lib/trellis/pending_reboot.json"),
            |base| base.join("trellis/pending_reboot.json"),
        )
}

fn run_interactive(ctx: &RescueContext) -> io::Result<()> {
    let mut out = io::stdout();
    let mut snapshot = inspect_system(ctx, "unknown", None, false);
    writeln!(out, "{}", render_rescue_report(&snapshot))?;
    print_menu(&mut out)?;

    let stdin = io::stdin();
    let mut line = String::new();
    loop {
        line.clear();
        write!(out, "rescue> ")?;
        out.flush()?;
        if stdin.read_line(&mut line)? == 0 {
            break;
        }
        match parse_rescue_action(&line) {
            Some(RescueAction::Quit) => {
                writeln!(
                    out,
                    "{}",
                    execute_rescue_action(ctx, &mut snapshot, RescueAction::Quit)
                )?;
                break;
            }
            Some(action) => {
                let output = execute_rescue_action(ctx, &mut snapshot, action);
                writeln!(out, "{output}")?;
                print_menu(&mut out)?;
            }
            None => {
                if !line.trim().is_empty() {
                    writeln!(out, "Unknown choice. Select 1, 2, 3, 4, or q.")?;
                }
            }
        }
    }
    Ok(())
}

fn print_menu(out: &mut io::Stdout) -> io::Result<()> {
    writeln!(
        out,
        "[1] Refresh  [2] Pstore logs  [3] Rollback trellis.toml  [4] Clear pending checkpoint  [q] Quit"
    )
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let pstore_dirs = if cli.pstore_dirs.is_empty() {
        vec![
            PathBuf::from("/sys/fs/pstore"),
            PathBuf::from("/var/lib/systemd/pstore"),
        ]
    } else {
        cli.pstore_dirs
    };
    let ctx = RescueContext {
        boot_root: cli.boot_root,
        checkpoint_path: cli.checkpoint.unwrap_or_else(default_checkpoint_path),
        pstore_dirs,
        config_path: cli.config.unwrap_or_else(default_config_path),
    };

    if cli.rollback_config {
        let mut out = io::stdout();
        let mut err_out = io::stderr();
        return match rollback_config_to_default(&ctx.config_path) {
            Ok(Some(backup)) => {
                let _ = writeln!(
                    out,
                    "Backed up broken config to {} and restored default trellis.toml",
                    backup.display()
                );
                ExitCode::SUCCESS
            }
            Ok(None) => {
                let _ = writeln!(
                    out,
                    "Wrote default trellis.toml to {}",
                    ctx.config_path.display()
                );
                ExitCode::SUCCESS
            }
            Err(err) => {
                let _ = writeln!(err_out, "error rolling back trellis.toml: {err}");
                ExitCode::FAILURE
            }
        };
    }

    if cli.non_interactive {
        let snapshot = inspect_system(&ctx, "unknown", None, false);
        let mut out = io::stdout();
        let _ = writeln!(out, "{}", render_rescue_report(&snapshot));
        return ExitCode::SUCCESS;
    }

    match run_interactive(&ctx) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            let mut err_out = io::stderr();
            let _ = writeln!(err_out, "trellis-rescue-tui error: {err}");
            ExitCode::FAILURE
        }
    }
}
