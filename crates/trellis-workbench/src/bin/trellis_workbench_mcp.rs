//! `trellis-workbench-mcp`: the tools of one workshop chat as an MCP server on stdio.
//!
//! Started by the AI's client on behalf of `trellis-ai ask --workshop FOLDER`, never by hand.
//! Messages go over stdin and stdout, logs to stderr. The chat panel's token comes in
//! `TRELLIS_QUESTION`, never as an argument, where every process could read it.

use std::io::Write as _;
use std::path::PathBuf;
use std::process::ExitCode;

use clap::Parser;
use tokio::signal::unix::{SignalKind, signal};
use trellis_proto::confirm::{QUESTION_ENV, is_question_token};
use trellis_proto::xdg::{BaseDir, trellis_path};
use trellis_workbench::kept::KEPT_DIR;
use trellis_workbench::printers::tell::Teller;
use trellis_workbench::printers::{self, LINK_PROGRAM, Printers, lock};
use trellis_workbench::solidcraft::SolidCraft;
use trellis_workbench::written::{WRITTEN_DIR, Written};
use trellis_workbench::{
    Cards, Gateway, Guard, Kept, NoCards, Parent, Project, Surroundings, serve,
};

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
    /// Show notifications with this program, which takes what `notify-send` takes. In a session
    /// that is `notify-send`, otherwise none are shown.
    #[arg(long)]
    notifier: Option<PathBuf>,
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

/// `SolidCraft`, if `mcp.toml` has it.
fn cad(project: &Project) -> Result<Option<SolidCraft>, String> {
    let Some(config) = trellis_workbench::cad_server(None)? else {
        return Ok(None);
    };
    SolidCraft::new(trellis_workbench::cad_launcher()?, config, project).map(Some)
}

/// Where old versions go. Without it the cards say that none are kept.
fn kept(project: &Project) -> Option<Kept> {
    let root = trellis_path(BaseDir::State, KEPT_DIR)?;
    Kept::open(&root, project)
        .inspect_err(|error| tracing::warn!(%error, "no copies of old versions in this chat"))
        .ok()
}

/// What the AI wrote in this project before.
fn written(project: &Project) -> Written {
    trellis_path(BaseDir::State, WRITTEN_DIR)
        .map(|root| Written::open(&root, project))
        .unwrap_or_default()
}

/// Shows notifications. Without being told how, only in the user's session: a gateway without one
/// is a test's.
fn teller(notifier: Option<PathBuf>, in_session: bool) -> Teller {
    Teller::new(notifier.or_else(|| in_session.then(|| PathBuf::from("/usr/bin/notify-send"))))
}

/// The user's printers, reached through the program next to this one.
fn printers() -> Option<Printers> {
    let list = printers::configured()
        .inspect_err(|error| tracing::warn!(%error, "no printers in this chat"))
        .ok()?;
    let link = std::env::current_exe().ok()?.with_file_name(LINK_PROGRAM);
    Some(Printers::new(list, link))
}

/// Returns once the client asks for the end with a signal instead of closing the input.
async fn told_to_end() {
    match signal(SignalKind::terminate()) {
        Ok(mut end) => {
            end.recv().await;
        }
        Err(error) => {
            tracing::warn!(%error, "SIGTERM will end this at once");
            std::future::pending::<()>().await;
        }
    }
}

fn run(cli: Cli) -> Result<(), String> {
    // It reads the printers' keys.
    lock::no_core_dump()?;
    let parent = Parent::now();
    let project = Project::at(
        &cli.project,
        &Surroundings::from(|name| std::env::var_os(name))?,
    )?;
    let question = std::env::var(QUESTION_ENV)
        .ok()
        .filter(|q| is_question_token(q));
    let (teller, written) = (teller(cli.notifier, cli.in_session), written(&project));
    let printers = printers().filter(|printers| match printers.seal() {
        Ok(()) => true,
        Err(error) => {
            tracing::warn!(%error, "no printers in this chat");
            false
        }
    });
    let guard = Guard::new(cli.supervisor_socket.clone(), cli.in_session);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    let served = async {
        // Without SolidCraft the files are still useful, so this is not the end.
        let cad = cad(&project).unwrap_or_else(|error| {
            tracing::warn!(%error, "no SolidCraft in this chat");
            None
        });
        let kept = kept(&project);
        let (input, output) = (tokio::io::stdin(), tokio::io::stdout());
        let ended = if let Some(question) = question {
            let socket = cli.supervisor_socket;
            let cards = Cards { socket, question };
            serve(
                Gateway::new(&project, cad, kept, cards, guard)?
                    .with_printers(printers)
                    .telling(teller)
                    .noting(written),
                input,
                output,
            )
            .await
        } else {
            serve(
                Gateway::new(&project, cad, kept, NoCards, guard)?
                    .with_printers(printers)
                    .telling(teller)
                    .noting(written),
                input,
                output,
            )
            .await
        };
        ended.map_err(|e| e.to_string())
    };
    // Dropping the server is an orderly end: it withdraws a waiting card, ends SolidCraft, and
    // tells the user about an emergency stop that is on its way.
    let served = runtime.block_on(async {
        tokio::select! {
            served = served => served,
            () = parent.ended() => Ok(()),
            () = told_to_end() => Ok(()),
        }
    });
    // A read of stdin may still be blocked on its thread; it must not keep the process alive.
    runtime.shutdown_background();
    served
}
