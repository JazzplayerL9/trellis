//! `trellis-ai`: talk to the desktop's brain.
//!
//! `trellis-ai ask what am I looking at?` streams Claude's reply to stdout, with a short line
//! on stderr for each thing it looks at. The conversation continues across asks until
//! `trellis-ai new` (or `ask --new`). Nothing runs during Privacy Blackout.

use std::io::{Read as _, Write as _};
use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use trellis_ai::brain::{BrainConfig, BrainEvent, describe_tool};
use trellis_ai::run::{SessionStore, ask};
use trellis_client::Answer;

/// Exit status when Privacy Blackout refuses the request.
const EXIT_BLACKOUT: u8 = 3;

/// Talk to the Trellis desktop's AI.
#[derive(Debug, Parser)]
#[command(version)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Ask something; the reply streams to stdout. With no words (or `-`), reads stdin.
    Ask {
        /// Start a new conversation instead of continuing the last one.
        #[arg(long)]
        new: bool,
        /// Model alias or id (default: Claude Code's).
        #[arg(long)]
        model: Option<String>,
        /// The `claude` executable.
        #[arg(long, default_value = "claude")]
        claude: PathBuf,
        /// The supervisor's socket (default: the session's).
        #[arg(long)]
        supervisor_socket: Option<PathBuf>,
        /// The compositor's capture socket (default: the one for `$WAYLAND_DISPLAY`).
        #[arg(long)]
        capture_socket: Option<PathBuf>,
        /// What to ask.
        words: Vec<String>,
    },
    /// Forget the conversation; the next ask starts fresh.
    New,
}

fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("warn")),
        )
        .init();
    match run(Cli::parse()) {
        Ok(code) => code,
        Err(error) => {
            let _ = writeln!(std::io::stderr(), "trellis-ai: {error}");
            ExitCode::FAILURE
        }
    }
}

fn store() -> Result<SessionStore, String> {
    trellis_proto::xdg::trellis_path(trellis_proto::xdg::BaseDir::State, "ai")
        .map(SessionStore::new)
        .ok_or_else(|| "cannot find a state directory (is HOME set?)".to_owned())
}

/// `trellis-desktop-mcp` next to this executable, else from `$PATH`.
fn desktop_mcp_path() -> PathBuf {
    std::env::current_exe()
        .ok()
        .map(|exe| exe.with_file_name("trellis-desktop-mcp"))
        .filter(|path| path.is_file())
        .unwrap_or_else(|| PathBuf::from("trellis-desktop-mcp"))
}

fn run(cli: Cli) -> Result<ExitCode, String> {
    match cli.command {
        Command::New => {
            store()?.forget().map_err(|e| e.to_string())?;
            Ok(ExitCode::SUCCESS)
        }
        Command::Ask {
            new,
            model,
            claude,
            supervisor_socket,
            capture_socket,
            words,
        } => {
            let prompt = if words.is_empty() || words == ["-"] {
                let mut text = String::new();
                std::io::stdin()
                    .read_to_string(&mut text)
                    .map_err(|e| e.to_string())?;
                text
            } else {
                words.join(" ")
            };
            if prompt.trim().is_empty() {
                return Err("nothing to ask".to_owned());
            }
            let supervisor = match supervisor_socket {
                Some(path) => path,
                None => trellis_proto::runtime_paths::default_supervisor_socket_path()
                    .map_err(|e| e.to_string())?,
            };
            if blacked_out(&supervisor)? {
                let _ = writeln!(
                    std::io::stderr(),
                    "trellis-ai: Privacy Blackout is on; the AI is paused."
                );
                return Ok(ExitCode::from(EXIT_BLACKOUT));
            }
            let store = store()?;
            if new {
                store.forget().map_err(|e| e.to_string())?;
            }
            let mut config = BrainConfig::new(claude, desktop_mcp_path());
            config.model = model;
            config.desktop_mcp_args = vec![
                "--supervisor-socket".to_owned(),
                supervisor.display().to_string(),
            ];
            if let Some(socket) =
                capture_socket.or_else(|| trellis_shot::default_capture_socket().ok())
            {
                config
                    .desktop_mcp_args
                    .extend(["--capture-socket".to_owned(), socket.display().to_string()]);
            }
            converse(&config, &store, &prompt)
        }
    }
}

fn blacked_out(supervisor: &std::path::Path) -> Result<bool, String> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    // An unreachable supervisor is not blackout: the AI also works outside a session.
    Ok(matches!(
        runtime.block_on(trellis_client::query(supervisor)),
        Ok(Answer::Blackout)
    ))
}

fn converse(config: &BrainConfig, store: &SessionStore, prompt: &str) -> Result<ExitCode, String> {
    let mut out = std::io::stdout();
    let mut err = std::io::stderr();
    let mut printed_text = false;
    let outcome = ask(config, store, prompt, |event| match event {
        BrainEvent::Text(text) => {
            let _ = writeln!(out, "{text}");
            let _ = out.flush();
            printed_text = true;
        }
        BrainEvent::ToolUse { name, input } => {
            let _ = writeln!(err, "  · {}", describe_tool(name, input));
        }
        BrainEvent::Started { .. } | BrainEvent::Done { .. } => {}
    })
    .map_err(|e| e.to_string())?;
    if outcome.is_error {
        let _ = writeln!(err, "trellis-ai: the brain failed: {}", outcome.result);
        return Ok(ExitCode::FAILURE);
    }
    if !printed_text && !outcome.result.is_empty() {
        let _ = writeln!(out, "{}", outcome.result);
    }
    Ok(ExitCode::SUCCESS)
}
