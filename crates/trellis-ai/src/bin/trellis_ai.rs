//! `trellis-ai`: talk to the desktop's brain.
//!
//! `trellis-ai ask what am I looking at?` streams the reply to stdout, with a short line on
//! stderr for each thing the model looks at. Providers are tried in the `[ai] providers`
//! order of the Trellis config (default: claude, gemini, local); one that is unavailable
//! before it says anything is skipped with a line on stderr saying why, and the last stderr
//! line names the provider that answered. `--provider NAME` asks only that one. Each provider
//! continues its own conversation until `trellis-ai new` (or `ask --new`) forgets them all.
//! Nothing runs during Privacy Blackout or while its state cannot be read, and an answer under
//! way when blackout or the screen lock begins is stopped.
//!
//! `ask --events` writes the exchange to stdout as versioned JSON lines instead
//! ([`trellis_proto::ai_events`]), for programs such as the shell's chat panel. It then also
//! stops itself and the provider if whoever was reading goes away.
//!
//! `ask --workshop FOLDER` is a separate kind of conversation ([`trellis_ai::workshop`]): Claude
//! gets the tools for that one project folder and nothing of the desktop.
//!
//! What the AI may do on the desktop is the user's `[ai.actions]`. `trellis-ai log` shows what
//! it did, and `trellis-ai undo` puts the last reversible action back.
//!
//! Exit status: 0 answered, 1 failed, 3 paused (Privacy Blackout, lock), 4 no provider available.

use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use trellis_ai::action_log;
use trellis_ai::chain::{ChainError, ChainObserver, ask_chain};
use trellis_ai::claude::ClaudeProvider;
use trellis_ai::events::{EventStream, outcome_event, stop_when_reader_leaves};
use trellis_ai::gemini::GeminiProvider;
use trellis_ai::local::LocalProvider;
use trellis_ai::provider::{AiProvider, BrainEvent, DesktopServer, Provider, describe_tool};
use trellis_ai::run::SessionStore;
use trellis_ai::watch::{POLL, Paused, Watch, supervisor_check};
use trellis_ai::workshop::{self, WorkshopServer};
use trellis_proto::ai_actions::ACTION_LOG_DIR;
use trellis_proto::ai_events::{AiErrorKind, AiEvent};
use trellis_proto::config::AiConfig;
use trellis_proto::{ActionErrorCode, AiActionsConfig};

/// Exit status when Privacy Blackout refuses the request.
const EXIT_BLACKOUT: u8 = 3;

/// Exit status when every provider was unavailable.
const EXIT_UNAVAILABLE: u8 = 4;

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
        /// Start new conversations instead of continuing the last ones.
        #[arg(long)]
        new: bool,
        /// A workshop chat about this project folder, apart from the normal conversation.
        #[arg(long, value_name = "FOLDER")]
        workshop: Option<PathBuf>,
        /// Write the exchange as JSON lines (see `trellis_proto::ai_events`) instead of text.
        #[arg(long)]
        events: bool,
        /// Ask only this provider (claude, gemini or local), ignoring the configured chain.
        #[arg(long)]
        provider: Option<AiProvider>,
        /// Model for `--provider` (default: the configured one, else the provider's own).
        #[arg(long, requires = "provider")]
        model: Option<String>,
        /// The `claude` executable.
        #[arg(long, default_value = "claude")]
        claude: PathBuf,
        /// The `agy` (Antigravity CLI) executable.
        #[arg(long, default_value = "agy")]
        agy: PathBuf,
        /// The supervisor's socket (default: the session's).
        #[arg(long)]
        supervisor_socket: Option<PathBuf>,
        /// The compositor's capture socket (default: the one for `$WAYLAND_DISPLAY`).
        #[arg(long)]
        capture_socket: Option<PathBuf>,
        /// What to ask.
        words: Vec<String>,
    },
    /// Forget every provider's conversation; the next ask starts fresh.
    New {
        /// Forget only the workshop chat about this project folder.
        #[arg(long, value_name = "FOLDER")]
        workshop: Option<PathBuf>,
    },
    /// Show what the AI did on the desktop, newest last.
    Log {
        /// How many actions to show.
        #[arg(short = 'n', long, default_value_t = 20)]
        lines: usize,
    },
    /// Put the AI's last reversible action back (window moves, focus, tags, layout, volume).
    Undo {
        /// The supervisor's socket (default: the session's).
        #[arg(long)]
        supervisor_socket: Option<PathBuf>,
    },
}

fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("warn")),
        )
        .init();
    let cli = Cli::parse();
    let events = matches!(cli.command, Command::Ask { events: true, .. });
    match run(cli) {
        Ok(code) => code,
        Err(error) if events => {
            EventStream::new(std::io::stdout()).emit(&AiEvent::Error {
                kind: AiErrorKind::Failed,
                provider: None,
                message: error,
            });
            ExitCode::FAILURE
        }
        Err(error) => {
            let _ = writeln!(std::io::stderr(), "trellis-ai: {error}");
            ExitCode::FAILURE
        }
    }
}

fn state_dir(folder: &str) -> Result<PathBuf, String> {
    trellis_proto::xdg::trellis_path(trellis_proto::xdg::BaseDir::State, folder)
        .ok_or_else(|| "cannot find a state directory (is HOME set?)".to_owned())
}

fn store() -> Result<SessionStore, String> {
    state_dir("ai").map(SessionStore::new)
}

fn supervisor_path(given: Option<PathBuf>) -> Result<PathBuf, String> {
    given.map_or_else(
        || {
            trellis_proto::runtime_paths::default_supervisor_socket_path()
                .map_err(|e| e.to_string())
        },
        Ok,
    )
}

fn runtime() -> Result<tokio::runtime::Runtime, String> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())
}

fn show_log(lines: usize) -> Result<ExitCode, String> {
    let entries =
        action_log::last_entries(&state_dir(ACTION_LOG_DIR)?, lines).map_err(|e| e.to_string())?;
    let mut out = std::io::stdout();
    if entries.is_empty() {
        let _ = writeln!(out, "The AI has not done anything on the desktop.");
    }
    for entry in &entries {
        let _ = writeln!(out, "{}", action_log::render(entry));
    }
    Ok(ExitCode::SUCCESS)
}

fn undo(supervisor: &Path) -> Result<ExitCode, String> {
    match runtime()?.block_on(trellis_client::undo(supervisor)) {
        Ok(report) => {
            let _ = writeln!(std::io::stdout(), "Undone: {}", report.summary);
            Ok(ExitCode::SUCCESS)
        }
        Err(error) if error.code == ActionErrorCode::PrivacyBlackout => {
            let _ = writeln!(std::io::stderr(), "trellis-ai: {error}");
            Ok(ExitCode::from(EXIT_BLACKOUT))
        }
        Err(error) => Err(error.message),
    }
}

/// The Trellis program `name` next to this executable, else from `$PATH`.
fn own_program(name: &str) -> PathBuf {
    std::env::current_exe()
        .ok()
        .map(|exe| exe.with_file_name(name))
        .filter(|path| path.is_file())
        .unwrap_or_else(|| PathBuf::from(name))
}

/// The configured `[ai]` section; on a bad section, a warning and the defaults without any
/// desktop actions, since what the user meant to allow is unknown.
fn ai_config() -> AiConfig {
    let Some(path) = trellis_ai::settings::user_config_path() else {
        return AiConfig::default();
    };
    trellis_ai::settings::load_ai_config(&path).unwrap_or_else(|error| {
        let _ = writeln!(
            std::io::stderr(),
            "trellis-ai: ignoring the [ai] config, and not acting on the desktop: {error}"
        );
        AiConfig {
            actions: AiActionsConfig { allow: Vec::new() },
            ..AiConfig::default()
        }
    })
}

/// The question: `words`, or stdin if there are none or only `-`.
fn question(words: &[String]) -> Result<String, String> {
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
    Ok(prompt)
}

fn run(cli: Cli) -> Result<ExitCode, String> {
    match cli.command {
        Command::New { workshop } => {
            let mut store = store()?;
            if let Some(folder) = workshop {
                let project = workshop::project(&folder)?;
                trellis_workbench::start_afresh(&project)?;
                store = workshop::store(&store, &project);
            }
            store.forget_all().map_err(|e| e.to_string())?;
            Ok(ExitCode::SUCCESS)
        }
        Command::Log { lines } => show_log(lines),
        Command::Undo { supervisor_socket } => undo(&supervisor_path(supervisor_socket)?),
        Command::Ask {
            new,
            workshop,
            events,
            provider,
            model,
            claude,
            agy,
            supervisor_socket,
            capture_socket,
            words,
        } => {
            let prompt = question(&words)?;
            if let Some(model) = &model {
                trellis_proto::config::validate_ai_model(model)
                    .map_err(|e| format!("--model: {e}"))?;
            }
            let supervisor = supervisor_path(supervisor_socket)?;
            let mut config = ai_config();
            let mut desktop = DesktopServer {
                program: own_program("trellis-desktop-mcp"),
                args: vec![
                    "--supervisor-socket".to_owned(),
                    supervisor.display().to_string(),
                ],
                actions: config.actions.allow.clone(),
            };
            if let Some(socket) =
                capture_socket.or_else(|| trellis_shot::default_capture_socket().ok())
            {
                desktop
                    .args
                    .extend(["--capture-socket".to_owned(), socket.display().to_string()]);
            }
            let mut chain = provider.map_or_else(|| config.providers.clone(), |p| vec![p]);
            if let (Some(p), Some(m)) = (provider, model) {
                match p {
                    AiProvider::Claude => config.claude.model = Some(m),
                    AiProvider::Gemini => config.gemini.model = Some(m),
                    AiProvider::Local => config.local.model = Some(m),
                }
            }
            // The chat panel runs in a session, where there is always a supervisor.
            let in_session = events && std::env::var_os("WAYLAND_DISPLAY").is_some();
            let mut providers = Providers::new(&config, &desktop, claude, agy);
            let mut store = store()?;
            if let Some(folder) = workshop {
                if provider.is_some_and(|p| p != AiProvider::Claude) {
                    return Err("only claude can be asked in a workshop chat".to_owned());
                }
                let project = workshop::project(&folder)?;
                store = workshop::store(&store, &project);
                let server = own_program("trellis-workbench-mcp");
                let cad = trellis_workbench::cad_server(None)?;
                let cad = cad.as_ref();
                let server = WorkshopServer::new(server, &project, cad, &supervisor, in_session);
                if new {
                    trellis_workbench::start_afresh(&project)?;
                }
                providers.claude.workshop = Some(server);
                chain = vec![AiProvider::Claude];
            }
            let chain: Vec<&dyn Provider> = chain.iter().map(|p| providers.get(*p)).collect();

            if new {
                store.forget_all().map_err(|e| e.to_string())?;
            }
            let check = supervisor_check(supervisor, in_session).map_err(|e| e.to_string())?;
            let watch = Watch::new(POLL, check);
            watch.end_on_signals().map_err(|e| e.to_string())?;
            if events {
                stop_when_reader_leaves(std::io::stdout());
                Ok(converse_events(&chain, &store, &prompt, &watch))
            } else {
                Ok(converse(&chain, &store, &prompt, &watch))
            }
        }
    }
}

/// One of each provider, configured.
struct Providers {
    claude: ClaudeProvider,
    gemini: GeminiProvider,
    local: LocalProvider,
}

impl Providers {
    fn new(config: &AiConfig, desktop: &DesktopServer, claude: PathBuf, agy: PathBuf) -> Self {
        let mut claude = ClaudeProvider::new(claude, desktop.clone());
        claude.model.clone_from(&config.claude.model);
        let mut gemini = GeminiProvider::new(agy, desktop.clone());
        gemini.model.clone_from(&config.gemini.model);
        let mut local = LocalProvider::new(config.local.endpoint.clone(), desktop.clone());
        local.model.clone_from(&config.local.model);
        local.max_tool_rounds = config.local.max_tool_rounds;
        Self {
            claude,
            gemini,
            local,
        }
    }

    fn get(&self, provider: AiProvider) -> &dyn Provider {
        match provider {
            AiProvider::Claude => &self.claude,
            AiProvider::Gemini => &self.gemini,
            AiProvider::Local => &self.local,
        }
    }
}

/// Prints events as they come.
struct Terminal {
    /// Whether any text reached stdout, so a reply that came only as the final result is
    /// still printed once.
    printed: bool,
}

impl ChainObserver for Terminal {
    fn skipped(&mut self, provider: AiProvider, reason: &str) {
        let _ = writeln!(
            std::io::stderr(),
            "trellis-ai: skipped {provider}: {reason}"
        );
    }

    fn event(&mut self, event: &BrainEvent) {
        match event {
            BrainEvent::Text(text) => {
                self.printed = true;
                let mut out = std::io::stdout();
                let _ = writeln!(out, "{text}");
                let _ = out.flush();
            }
            BrainEvent::ToolUse { name, input } => {
                let _ = writeln!(std::io::stderr(), "  · {}", describe_tool(name, input));
            }
            BrainEvent::ConversationLost { provider } => {
                let _ = writeln!(
                    std::io::stderr(),
                    "trellis-ai: {provider} no longer has the last conversation; starting a new one"
                );
            }
            BrainEvent::Started { .. } | BrainEvent::TextDelta(_) | BrainEvent::Done { .. } => {}
        }
    }
}

/// `ask --events`: the same exchange as JSON lines, with the same exit statuses.
fn converse_events(
    chain: &[&dyn Provider],
    store: &SessionStore,
    prompt: &str,
    watch: &Watch,
) -> ExitCode {
    let mut stream = EventStream::new(std::io::stdout());
    let answer = ask_chain(chain, store, prompt, watch, &mut stream);
    let last = outcome_event(&answer);
    stream.emit(&last);
    match last {
        AiEvent::Error {
            kind: AiErrorKind::Blackout,
            ..
        } => ExitCode::from(EXIT_BLACKOUT),
        AiEvent::Error {
            kind: AiErrorKind::Unavailable,
            ..
        } => ExitCode::from(EXIT_UNAVAILABLE),
        AiEvent::Error { .. } => ExitCode::FAILURE,
        _ => ExitCode::SUCCESS,
    }
}

fn converse(
    chain: &[&dyn Provider],
    store: &SessionStore,
    prompt: &str,
    watch: &Watch,
) -> ExitCode {
    let mut terminal = Terminal { printed: false };
    let mut err = std::io::stderr();
    match ask_chain(chain, store, prompt, watch, &mut terminal) {
        Ok(outcome) if outcome.is_error => {
            let _ = writeln!(
                err,
                "trellis-ai: {} failed: {}",
                outcome.provider, outcome.result
            );
            ExitCode::FAILURE
        }
        Ok(outcome) => {
            if !terminal.printed && !outcome.result.is_empty() {
                let _ = writeln!(std::io::stdout(), "{}", outcome.result);
            }
            let _ = writeln!(err, "trellis-ai: answered by {}", outcome.provider);
            ExitCode::SUCCESS
        }
        Err(ChainError::Paused(why @ (Paused::Blackout | Paused::Unreadable))) => {
            let _ = writeln!(err, "trellis-ai: {why}.");
            ExitCode::from(EXIT_BLACKOUT)
        }
        Err(error @ ChainError::NoneAvailable(_)) => {
            let _ = writeln!(err, "trellis-ai: {error}");
            ExitCode::from(EXIT_UNAVAILABLE)
        }
        Err(error @ (ChainError::Paused(_) | ChainError::Failed { .. })) => {
            let _ = writeln!(err, "trellis-ai: {error}");
            ExitCode::FAILURE
        }
    }
}
