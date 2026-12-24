//! `trellis-workbench-mcp`: the tools of one workshop chat as an MCP server on stdio.
//!
//! Started by the AI's client on behalf of `trellis-ai ask --workshop FOLDER`, never by hand.
//! Messages go over stdin and stdout, logs to stderr.

use std::io::Write as _;
use std::path::PathBuf;
use std::process::ExitCode;

use clap::Parser;
use trellis_workbench::{Gateway, Guard, NoCards, Project, Surroundings, serve};

/// Serve one project folder to an AI model over MCP (stdio).
#[derive(Debug, Parser)]
#[command(version)]
struct Cli {
    /// The project folder.
    #[arg(long)]
    project: PathBuf,
    /// The supervisor's socket.
    #[arg(long)]
    supervisor_socket: PathBuf,
    /// There has to be a supervisor: without one, refuse to work.
    #[arg(long)]
    in_session: bool,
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
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            let _ = writeln!(std::io::stderr(), "trellis-workbench-mcp: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run(cli: Cli) -> Result<(), String> {
    let project = Project::at(
        &cli.project,
        &Surroundings::from(|name| std::env::var_os(name))?,
    )?;
    let guard = Guard::new(cli.supervisor_socket, cli.in_session);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    let served = runtime.block_on(async {
        let gateway = Gateway::new(&project, NoCards, guard)?;
        serve(gateway, tokio::io::stdin(), tokio::io::stdout())
            .await
            .map_err(|e| e.to_string())
    });
    // A read of stdin may still be blocked on its thread; it must not keep the process alive.
    runtime.shutdown_background();
    served
}
