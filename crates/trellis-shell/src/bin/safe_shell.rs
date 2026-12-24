//! Minimal fallback locker & safe-mode recovery shell (`trellis-safe-shell`).
//!
//! Intentionally avoids `egui`, `wgpu`, and Rhai so screen locking and `trellis.toml`
//! rollback remain available even if GPU drivers, themes, or sprouts fail.

use std::fs;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use clap::Parser;
use trellis_proto::TrellisConfig;
use trellis_proto::config::ThemeConfig;
use trellis_shell::pam::{PamAuthenticator, current_username};
use trellis_shell::text::TextRenderer;
use trellis_shell::{ResolvedTheme, SessionLockOptions, run_session_locker};

#[derive(Debug, Parser)]
#[command(
    name = "trellis-safe-shell",
    version,
    about = "Minimal fallback session locker and safe-mode recovery console for Trellis Desktop"
)]
struct Cli {
    /// Lock the Wayland session using built-in safe defaults (ignores user `trellis.toml`).
    #[arg(long)]
    lock: bool,

    /// Validate user `trellis.toml` and exit 0 if valid or 1 if broken.
    #[arg(long)]
    check: bool,

    /// Back up `trellis.toml` (if present) and restore safe default `trellis.toml`.
    #[arg(long)]
    rollback_config: bool,

    /// Override `trellis.toml` configuration path.
    #[arg(long)]
    config: Option<PathBuf>,

    /// Explicit Wayland socket path for `--lock` (defaults to `WAYLAND_DISPLAY` / auto-discovery).
    #[arg(long)]
    wayland_socket: Option<PathBuf>,
}

fn default_config_path() -> PathBuf {
    trellis_proto::xdg::trellis_path(trellis_proto::xdg::BaseDir::Config, "trellis.toml")
        .unwrap_or_else(|| PathBuf::from("/etc/trellis/trellis.toml"))
}

fn validate_config_file(path: &Path) -> Result<(), String> {
    let raw = fs::read_to_string(path).map_err(|err| format!("read failed: {err}"))?;
    TrellisConfig::parse_and_validate(&raw)
        .map(|_| ())
        .map_err(|err| err.to_string())
}

fn rollback_config_file(path: &Path) -> io::Result<Option<PathBuf>> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }

    let backup_path = if path.exists() {
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |dur| dur.as_secs());
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("trellis.toml");
        let backup = path.with_file_name(format!("{name}.broken.{ts}"));
        fs::copy(path, &backup)?;
        Some(backup)
    } else {
        None
    };

    let defaults = TrellisConfig::default()
        .to_toml_string()
        .map_err(|err| io::Error::other(err.to_string()))?;
    fs::write(path, defaults.as_bytes())?;
    Ok(backup_path)
}

fn run_fallback_locker(wayland_socket: Option<&Path>) -> ExitCode {
    let mut err_out = io::stderr();
    let theme = ResolvedTheme::from_config(&ThemeConfig::default());
    let res = run_session_locker(SessionLockOptions {
        wayland_socket: wayland_socket.map(|p| p.to_string_lossy().into_owned()),
        username: current_username(),
        theme,
        // The safe locker must work even when fonts or fontconfig are broken, so it skips the
        // font lookup entirely and draws with the built-in pixel font.
        text: Arc::new(TextRenderer::pixel_fallback()),
        font_loader: None,
        authenticator: Arc::new(PamAuthenticator::for_system()),
        enable_fprintd: true,
        // No config is read in safe mode, so fprintd's default finger applies; the password
        // always works.
        fingerprint_finger: None,
        ready_tx: None,
        status_tx: None,
    });
    match res {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            let _ = writeln!(err_out, "trellis-safe-shell --lock failed: {err}");
            ExitCode::FAILURE
        }
    }
}

fn run_interactive_safe_mode(cfg_path: &Path) -> io::Result<()> {
    let mut out = io::stdout();
    writeln!(out, "=== TRELLIS SAFE MODE ===")?;
    writeln!(out, "Config path: {}", cfg_path.display())?;
    print_config_status(&mut out, cfg_path)?;
    print_safe_menu(&mut out)?;

    let stdin = io::stdin();
    let mut line = String::new();
    loop {
        line.clear();
        write!(out, "safe-mode> ")?;
        out.flush()?;
        if stdin.read_line(&mut line)? == 0 {
            break;
        }
        match line.trim() {
            "1" => match rollback_config_file(cfg_path) {
                Ok(Some(backup)) => writeln!(
                    out,
                    "Backed up broken config to {} and restored defaults.",
                    backup.display()
                )?,
                Ok(None) => writeln!(out, "Wrote default trellis.toml.")?,
                Err(err) => writeln!(out, "Rollback failed: {err}")?,
            },
            "2" => {
                let status = Command::new("trellis-rescue-tui")
                    .arg("--config")
                    .arg(cfg_path)
                    .status();
                if let Err(err) = status {
                    writeln!(out, "Failed to launch trellis-rescue-tui: {err}")?;
                }
            }
            "3" => match Command::new("trellis-reload").status() {
                Ok(st) => writeln!(out, "trellis-reload exited with: {st}")?,
                Err(err) => writeln!(out, "Failed to run trellis-reload: {err}")?,
            },
            "4" => {
                let _ = run_fallback_locker(None);
            }
            "5" => {
                let shell = std::env::var("SHELL").unwrap_or_else(|_| String::from("/bin/sh"));
                if let Err(err) = Command::new(shell).status() {
                    writeln!(out, "Failed to spawn shell: {err}")?;
                }
            }
            "q" | "Q" | "quit" | "exit" => break,
            "" => {}
            _ => writeln!(out, "Unknown selection.")?,
        }
        print_safe_menu(&mut out)?;
    }
    Ok(())
}

fn print_config_status(out: &mut io::Stdout, cfg_path: &Path) -> io::Result<()> {
    if cfg_path.exists() {
        match validate_config_file(cfg_path) {
            Ok(()) => writeln!(out, "Status     : VALID"),
            Err(err) => writeln!(out, "Status     : INVALID ({err})"),
        }
    } else {
        writeln!(out, "Status     : MISSING (defaults active)")
    }
}

fn print_safe_menu(out: &mut io::Stdout) -> io::Result<()> {
    writeln!(
        out,
        "[1] Reset trellis.toml  [2] trellis-rescue-tui  [3] trellis-reload  [4] Lock screen  [5] $SHELL  [q] Exit"
    )
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let cfg_path = cli.config.unwrap_or_else(default_config_path);

    if cli.lock {
        return run_fallback_locker(cli.wayland_socket.as_deref());
    }

    if cli.rollback_config {
        let mut out = io::stdout();
        let mut err_out = io::stderr();
        return match rollback_config_file(&cfg_path) {
            Ok(Some(backup)) => {
                let _ = writeln!(
                    out,
                    "Backed up broken config to {} and restored defaults",
                    backup.display()
                );
                ExitCode::SUCCESS
            }
            Ok(None) => {
                let _ = writeln!(out, "Wrote default trellis.toml to {}", cfg_path.display());
                ExitCode::SUCCESS
            }
            Err(err) => {
                let _ = writeln!(err_out, "error rolling back config: {err}");
                ExitCode::FAILURE
            }
        };
    }

    if cli.check {
        let mut out = io::stdout();
        let mut err_out = io::stderr();
        if !cfg_path.exists() {
            let _ = writeln!(out, "missing: {}", cfg_path.display());
            return ExitCode::SUCCESS;
        }
        return match validate_config_file(&cfg_path) {
            Ok(()) => {
                let _ = writeln!(out, "valid: {}", cfg_path.display());
                ExitCode::SUCCESS
            }
            Err(err) => {
                let _ = writeln!(err_out, "invalid ({}): {err}", cfg_path.display());
                ExitCode::FAILURE
            }
        };
    }

    match run_interactive_safe_mode(&cfg_path) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            let mut err_out = io::stderr();
            let _ = writeln!(err_out, "trellis-safe-shell error: {err}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    use super::{rollback_config_file, validate_config_file};

    #[test]
    fn rollback_config_file_backs_up_broken_toml_and_writes_valid_default() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir = std::env::temp_dir().join(format!(
            "trellis-safe-shell-test-{}-{nanos}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        assert!(fs::create_dir_all(&dir).is_ok());

        let cfg = dir.join("trellis.toml");
        assert!(fs::write(&cfg, "broken = [").is_ok());
        assert!(validate_config_file(&cfg).is_err());

        let backup = rollback_config_file(&cfg);
        assert!(matches!(backup, Ok(Some(ref p)) if p.is_file()));
        assert!(validate_config_file(&cfg).is_ok());

        let _ = fs::remove_dir_all(&dir);
    }
}
