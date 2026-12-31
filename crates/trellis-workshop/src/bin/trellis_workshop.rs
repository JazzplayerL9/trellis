//! `trellis-workshop`: the co-developer loop's command line.
//!
//! ```text
//! trellis-workshop note [--keep] [--ask] [--window-id ID] [--project PATH] -- TEXT...
//!                                                                     queue or keep a remark
//! trellis-workshop run [--once]                                       work queued remarks
//! trellis-workshop status                                             what is queued and done
//! trellis-workshop end PROJECT                                        finish a session
//! ```
//!
//! `note` is what the `Super+N` popup calls. Its first stdout line is `queued for ...`,
//! `noted in ...`, `kept as unsorted ...` or, with `--ask`, `which project?` (the popup reads that
//! line, and after the last one a project on each line that follows). When the user turned
//! pictures on for the project (`[worker] picture_projects`) a later line says `picture attached` or
//! `no picture: <why>`. `run` is the long-running worker: it polls every few seconds, works on
//! one project batch at a time, and sends a desktop notification (`notify-send`) when a batch
//! finishes. `status` marks notes that carry a picture with `[picture]`.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use clap::{Parser, Subcommand};
use trellis_workshop::capture::{self, CaptureRequest, Captured};
use trellis_workshop::config::{self, WorkshopConfig};
use trellis_workshop::store::{NoteKind, Store};
use trellis_workshop::{WorkshopError, worker};

/// How often `run` looks for new notes.
const POLL: Duration = Duration::from_secs(3);

#[derive(Debug, Parser)]
#[command(
    name = "trellis-workshop",
    version,
    about = "Turn remarks into background fixes in the right project"
)]
struct Cli {
    /// The supervisor socket (default: the session's socket).
    #[arg(long, global = true)]
    supervisor_socket: Option<PathBuf>,
    /// Path to `workshop.toml` (default: `$XDG_CONFIG_HOME/trellis/workshop.toml`).
    #[arg(long, global = true)]
    config: Option<PathBuf>,
    /// The compositor's trusted capture socket, for notes' pictures (default: the one for
    /// `$WAYLAND_DISPLAY` in `$XDG_RUNTIME_DIR`).
    #[arg(long, global = true)]
    capture_socket: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Queue a remark about the focused (or a given) window.
    Note {
        /// The window the remark is about (default: the focused window).
        #[arg(long)]
        window_id: Option<u64>,
        /// Name the project explicitly; remembered for the window's application.
        #[arg(long)]
        project: Option<PathBuf>,
        /// Only a note: write it into the project's TRELLIS-NOTES.md; nothing works on it.
        #[arg(long)]
        keep: bool,
        /// If no project can be found, keep nothing and name some that may be meant.
        #[arg(long)]
        ask: bool,
        /// The remark.
        #[arg(required = true, trailing_var_arg = true)]
        text: Vec<String>,
    },
    /// Work on queued remarks.
    Run {
        /// Work through what is queued now, then exit.
        #[arg(long)]
        once: bool,
    },
    /// Show unsorted remarks, then queued and finished remarks per project.
    Status,
    /// File unsorted remarks (those no project could be found for) under a project.
    Assign {
        /// The project directory.
        project: PathBuf,
        /// Which unsorted remarks (default: all of them).
        ids: Vec<String>,
        /// Also remember the project for these remarks' applications, so their next remarks
        /// go there directly. Leave it off for shared tools such as terminals.
        #[arg(long)]
        remember: bool,
    },
    /// End a project's session: the next remark starts a new branch and conversation.
    End {
        /// The project directory.
        project: PathBuf,
    },
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .with_writer(std::io::stderr)
        .init();
    match run(Cli::parse()).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            let _ = writeln!(std::io::stderr(), "trellis-workshop: {error}");
            ExitCode::FAILURE
        }
    }
}

async fn run(cli: Cli) -> Result<(), WorkshopError> {
    let store = Store::from_env()?;
    let socket = match &cli.supervisor_socket {
        Some(path) => path.clone(),
        None => trellis_proto::runtime_paths::default_supervisor_socket_path()
            .map_err(|e| WorkshopError::Store(e.to_string()))?,
    };
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let mut out = std::io::stdout();
    let io = |e: std::io::Error| WorkshopError::Store(e.to_string());
    let config_path = cli.config.clone().or_else(config::default_config_path);
    let load_config = || {
        config_path
            .as_deref()
            .map_or_else(|| Ok(WorkshopConfig::default()), WorkshopConfig::load)
    };
    match cli.command {
        Command::Note {
            window_id,
            project,
            keep,
            ask,
            text,
        } => {
            let pictures = pictures(load_config(), cli.capture_socket);
            let (captured, picture) = capture::capture(
                &store,
                &socket,
                CaptureRequest {
                    text: text.join(" "),
                    window_id,
                    project,
                    kind: if keep {
                        NoteKind::Keep
                    } else {
                        NoteKind::Remark
                    },
                    ask,
                },
                home.as_deref(),
                &pictures,
            )
            .await?;
            // The first line is the popup's contract; the picture line always comes later.
            match captured {
                Captured::Queued(note) => writeln!(
                    out,
                    "queued for {} ({:?})",
                    note.project.root.display(),
                    note.project.evidence
                ),
                Captured::Kept(path) => writeln!(out, "noted in {}", path.display()),
                Captured::Asked(projects) => {
                    writeln!(out, "which project?").and_then(|()| {
                        projects
                            .iter()
                            .try_for_each(|root| writeln!(out, "{}", root.display()))
                    })
                }
                Captured::Unsorted { note, window } => writeln!(
                    out,
                    "kept as unsorted: no project found for {window}\nfile it with: trellis-workshop assign <PROJECT> {}",
                    note.id
                ),
            }
            .map_err(io)?;
            picture
                .line()
                .map_or(Ok(()), |line| writeln!(out, "{line}"))
                .map_err(io)
        }
        Command::Assign {
            project,
            ids,
            remember,
        } => assign(&store, &project, &ids, remember, home.as_deref(), &mut out),
        Command::Run { once } => work_loop(&store, &load_config()?, &socket, once).await,
        Command::Status => status(&store, &mut out),
        Command::End { project } => {
            let root = capture::explicit_root(&project, home.as_deref())?;
            store.end_session(&root)?;
            writeln!(
                out,
                "session ended for {}; its branch stays until you merge or delete it",
                root.display()
            )
            .map_err(io)
        }
    }
}

/// Which notes get a picture, and from where. An unreadable `workshop.toml` means none: it is
/// not known which projects the user turned them on for.
fn pictures(
    config: Result<WorkshopConfig, WorkshopError>,
    explicit: Option<PathBuf>,
) -> capture::Pictures {
    use capture::{PictureSource, Pictures};
    match config {
        Err(error) => Pictures {
            source: PictureSource::Unavailable(error.to_string()),
            config: None,
        },
        Ok(config) => Pictures {
            source: explicit
                .map_or_else(trellis_shot::default_capture_socket, Ok)
                .map_or_else(
                    |e| PictureSource::Unavailable(e.to_string()),
                    PictureSource::Socket,
                ),
            config: Some(config.worker),
        },
    }
}

/// `  [picture]` for a note that carries one, else nothing.
const fn picture_mark(image: Option<&Path>) -> &'static str {
    if image.is_some() { "  [picture]" } else { "" }
}

async fn work_loop(
    store: &Store,
    config: &WorkshopConfig,
    socket: &Path,
    once: bool,
) -> Result<(), WorkshopError> {
    loop {
        let answer = trellis_client::query(socket).await;
        let clear = matches!(&answer, Ok(a) if trellis_client::require_clear(a).is_ok());
        if clear {
            for root in store.projects()? {
                match worker::work_project(store, &config.worker, socket, &root).await {
                    Ok(Some(outcome)) => {
                        let line = worker::notification(&root, &outcome);
                        tracing::info!("{line}");
                        if config.worker.notify {
                            notify(&line).await;
                        }
                    }
                    Ok(None) => {}
                    Err(error) => tracing::warn!(project = %root.display(), %error, "batch failed"),
                }
            }
        } else if once {
            return Err(answer
                .err()
                .map_or(WorkshopError::PrivacyBlackout, WorkshopError::from));
        }
        if once {
            return Ok(());
        }
        tokio::time::sleep(POLL).await;
    }
}

async fn notify(line: &str) {
    let _ = tokio::process::Command::new("notify-send")
        .args(["--app-name=Trellis Workshop", "Workshop", line])
        .status()
        .await;
}

/// `trellis-workshop status`.
fn status(store: &Store, out: &mut impl Write) -> Result<(), WorkshopError> {
    let io = |e: std::io::Error| WorkshopError::Store(e.to_string());
    let unsorted = store.unsorted()?;
    if !unsorted.is_empty() {
        writeln!(
            out,
            "unsorted  {} remark(s) with no project (trellis-workshop assign <PROJECT> [ID...])",
            unsorted.len()
        )
        .map_err(io)?;
        for note in &unsorted {
            let from = note
                .window
                .as_ref()
                .map_or_else(String::new, |w| format!("  [{}]", w.app_id));
            writeln!(
                out,
                "  {}  {}{from}{}",
                note.id,
                first_line(&note.text),
                picture_mark(note.image.as_deref())
            )
            .map_err(io)?;
        }
    }
    for root in store.projects()? {
        let pending = store.pending(&root)?;
        let done = store.done(&root)?;
        let branch = store
            .session(&root)
            .map_or_else(|| "no session".to_owned(), |s| s.branch);
        writeln!(
            out,
            "{}  [{branch}]  {} queued",
            root.display(),
            pending.len()
        )
        .map_err(io)?;
        for note in &pending {
            writeln!(
                out,
                "  queued  {}{}",
                first_line(&note.text),
                picture_mark(note.image.as_deref())
            )
            .map_err(io)?;
        }
        for finished in done.iter().rev().take(5) {
            writeln!(
                out,
                "  {:<9} {}  ({}){}",
                format!("{:?}", finished.outcome.status).to_lowercase(),
                finished.outcome.summary,
                first_line(&finished.note.text),
                picture_mark(finished.note.image.as_deref())
            )
            .map_err(io)?;
        }
    }
    Ok(())
}

/// `trellis-workshop assign`.
fn assign(
    store: &Store,
    project: &Path,
    ids: &[String],
    remember: bool,
    home: Option<&Path>,
    out: &mut impl Write,
) -> Result<(), WorkshopError> {
    let io = |e: std::io::Error| WorkshopError::Store(e.to_string());
    let root = capture::explicit_root(project, home)?;
    let assigned = store.assign(ids, &root)?;
    if remember {
        for app_id in assigned
            .iter()
            .filter_map(|n| n.window.as_ref().map(|w| w.app_id.as_str()))
            .filter(|a| !a.is_empty())
        {
            store.learn(app_id, &root)?;
        }
    }
    writeln!(
        out,
        "filed {} remark(s) under {}",
        assigned.len(),
        root.display()
    )
    .map_err(io)
}

fn first_line(text: &str) -> &str {
    text.lines().next().unwrap_or_default()
}
