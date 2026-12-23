//! `trellis-shot`: save a PNG of a window or an output of the running Trellis session.
//!
//! ```text
//! trellis-shot                      # the focused window (asked from trellis-supervisor)
//! trellis-shot --window 42 -o a.png # window id 42 (WindowSummary.id)
//! trellis-shot --output HEADLESS-0  # a whole output, PNG on stdout
//! ```
//!
//! It talks to the compositor's trusted capture socket (see `trellis_shot`), so it works
//! only for the user who owns the session, and the compositor refuses during Privacy
//! Blackout and while the session is locked. Exit codes: `0` success, `1` error, `3` refused
//! (blackout, lock), `4` no Trellis session.

use std::io::Write as _;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use clap::Parser;
use trellis_shot::{CaptureOptions, ShotError, Target};

/// Exit code when the compositor or supervisor refused (Privacy Blackout or a locked session).
const EXIT_REFUSED: u8 = 3;
/// Exit code when no Trellis session is running.
const EXIT_NO_SESSION: u8 = 4;

/// Command-line arguments.
#[derive(Debug, Parser)]
#[command(
    name = "trellis-shot",
    version,
    about = "Capture a window or an output of the Trellis session as PNG"
)]
struct Cli {
    /// Capture the window with this compositor window id.
    #[arg(long, conflicts_with = "output")]
    window: Option<u64>,
    /// Capture the output with this name (for example HEADLESS-0).
    #[arg(long)]
    output: Option<String>,
    /// Draw the pointer into output captures.
    #[arg(long)]
    cursor: bool,
    /// Where to write the PNG (`-` or absent: stdout).
    #[arg(short = 'o', long = "out")]
    out: Option<PathBuf>,
    /// Trusted capture socket (default: derived from `WAYLAND_DISPLAY`).
    #[arg(long)]
    socket: Option<PathBuf>,
    /// Supervisor socket used to find the focused window.
    #[arg(long)]
    supervisor_socket: Option<PathBuf>,
    /// Seconds to wait for the compositor.
    #[arg(long, default_value_t = 5)]
    timeout_secs: u64,
}

/// A failure with its exit code.
struct Failure {
    code: u8,
    message: String,
}

impl From<ShotError> for Failure {
    fn from(err: ShotError) -> Self {
        let code = match err {
            ShotError::Refused => EXIT_REFUSED,
            ShotError::NoCaptureSocket(_) => EXIT_NO_SESSION,
            _ => 1,
        };
        Self {
            code,
            message: err.to_string(),
        }
    }
}

impl From<std::io::Error> for Failure {
    fn from(err: std::io::Error) -> Self {
        Self {
            code: 1,
            message: err.to_string(),
        }
    }
}

/// The focused window's id, from the supervisor.
fn focused_window_id(supervisor_socket: Option<PathBuf>) -> Result<u64, Failure> {
    let socket = match supervisor_socket {
        Some(socket) => socket,
        None => trellis_proto::runtime_paths::default_supervisor_socket_path()?,
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let answer = runtime
        .block_on(trellis_client::query(&socket))
        .map_err(|e| Failure {
            code: 1,
            message: e.to_string(),
        })?;
    match answer {
        trellis_client::Answer::Snapshot(snapshot) => trellis_client::focused_window(&snapshot)
            .map(|w| w.id)
            .ok_or_else(|| Failure {
                code: 1,
                message: "no window is focused".into(),
            }),
        trellis_client::Answer::Blackout => Err(Failure {
            code: EXIT_REFUSED,
            message: "Privacy Blackout is active".into(),
        }),
        trellis_client::Answer::NoSession => Err(Failure {
            code: EXIT_NO_SESSION,
            message: format!("no supervisor at {}", socket.display()),
        }),
    }
}

fn run(cli: Cli) -> Result<(), Failure> {
    let target = match (cli.window, cli.output) {
        (Some(id), _) => Target::Window(id),
        (None, Some(name)) => Target::Output(Some(name)),
        (None, None) => Target::Window(focused_window_id(cli.supervisor_socket)?),
    };
    let socket = match cli.socket {
        Some(socket) => socket,
        None => trellis_shot::default_capture_socket()?,
    };
    let options = CaptureOptions {
        paint_cursor: cli.cursor,
        timeout: Duration::from_secs(cli.timeout_secs.max(1)),
    };
    let image = trellis_shot::capture(&socket, &target, options)?;
    let mut writer: Box<dyn std::io::Write> =
        if let Some(path) = cli.out.filter(|p| p.as_os_str() != "-") {
            Box::new(std::io::BufWriter::new(std::fs::File::create(&path)?))
        } else {
            Box::new(std::io::BufWriter::new(std::io::stdout().lock()))
        };
    trellis_shot::write_png(&image, &mut writer)?;
    writer.flush()?;
    Ok(())
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(failure) => {
            let _ = writeln!(std::io::stderr(), "trellis-shot: {}", failure.message);
            ExitCode::from(failure.code)
        }
    }
}
