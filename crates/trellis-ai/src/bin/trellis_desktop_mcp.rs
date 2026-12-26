//! `trellis-desktop-mcp`: the Trellis desktop as an MCP server on stdio.
//!
//! Started by the model's client (Claude Code or `agy` run by `trellis-ai`, or `trellis-ai`'s
//! own local loop), never by hand. Reads one JSON-RPC message per line on stdin and answers on
//! stdout; logs go to stderr. The chat panel's token for the question being answered, needed to
//! propose commands, comes in [`QUESTION_ENV`]: arguments can be read by every program.

use std::io::{BufRead as _, Read as _, Write as _};
use std::path::PathBuf;
use std::process::ExitCode;

use clap::Parser;
use trellis_ai::desktop::LiveDesktop;
use trellis_ai::mcp_server::McpServer;
use trellis_ai::web_tool::WebOffer;
use trellis_mcp::jsonrpc::MAX_MESSAGE_BYTES;
use trellis_proto::ActionGroup;
use trellis_proto::confirm::QUESTION_ENV;

/// Serve the Trellis desktop to an AI model over MCP (stdio).
#[derive(Debug, Parser)]
#[command(version)]
struct Cli {
    /// The supervisor's socket (default: the session's).
    #[arg(long)]
    supervisor_socket: Option<PathBuf>,
    /// The compositor's capture socket (default: the one for `$WAYLAND_DISPLAY`).
    #[arg(long)]
    capture_socket: Option<PathBuf>,
    /// The `trellis-shell` that carries out the widget tools (default: the one next to this
    /// program, else from `$PATH`).
    #[arg(long)]
    widget_program: Option<PathBuf>,
    /// How long a screenshot may take, in milliseconds.
    #[arg(long, default_value_t = 3000)]
    capture_timeout_ms: u64,
    /// Also offer the tools of these action groups, comma-separated (`focus,move,tags,arrange,
    /// launch,volume,brightness,conjure,close,terminal`). Without it the server is read-only. The
    /// supervisor still refuses whatever the user's `[ai.actions]` leaves out.
    #[arg(long, value_delimiter = ',')]
    allow_actions: Vec<ActionGroup>,
    /// Also offer `web_lookup`, which searches the web for what the user typed.
    #[arg(long)]
    web_lookup: bool,
    /// Offer `web_lookup` and nothing else, not even looking at the desktop.
    #[arg(long, conflicts_with_all = ["allow_actions", "web_lookup"])]
    web_only: bool,
}

fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("warn")),
        )
        .init();
    match serve(&Cli::parse()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            let _ = writeln!(std::io::stderr(), "trellis-desktop-mcp: {error}");
            ExitCode::FAILURE
        }
    }
}

fn serve(cli: &Cli) -> std::io::Result<()> {
    let supervisor = match &cli.supervisor_socket {
        Some(path) => path.clone(),
        None => trellis_proto::runtime_paths::default_supervisor_socket_path()?,
    };
    let capture = cli
        .capture_socket
        .clone()
        .or_else(|| trellis_shot::default_capture_socket().ok());
    let mut desktop = LiveDesktop::new(supervisor, capture)?
        .with_capture_timeout(std::time::Duration::from_millis(cli.capture_timeout_ms))
        .with_question(std::env::var(QUESTION_ENV).ok());
    if let Some(program) = &cli.widget_program {
        desktop = desktop.with_widget_program(program.clone());
    }
    let web = match (cli.web_only, cli.web_lookup) {
        (true, _) => WebOffer::Only,
        (false, true) => WebOffer::On,
        (false, false) => WebOffer::Off,
    };
    let mut server = McpServer::with_actions(cli.allow_actions.clone()).with_web(web);
    let limit = u64::try_from(MAX_MESSAGE_BYTES)
        .unwrap_or(u64::MAX)
        .saturating_add(1);
    // Its buffer outlives each lock.
    let input = std::io::stdin();
    let mut out = std::io::stdout().lock();
    loop {
        let mut bytes = Vec::new();
        if input.lock().take(limit).read_until(b'\n', &mut bytes)? == 0 {
            return Ok(());
        }
        if bytes.last() != Some(&b'\n') && u64::try_from(bytes.len()).is_ok_and(|n| n >= limit) {
            tracing::warn!("skipping an oversized message");
            let _ = input.lock().read_until(b'\n', &mut Vec::new())?;
            continue;
        }
        let line = String::from_utf8_lossy(&bytes);
        if let Some(reply) = server.handle_line(&line, &mut desktop) {
            out.write_all(reply.as_bytes())?;
            out.flush()?;
        }
    }
}
