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
//! `trellis-ai memory` shows and changes what the AI remembers about the user across
//! conversations ([`trellis_ai::memory`]). `ask` reads the user's message for "remember ..."
//! and "forget ..." before any provider runs, and gives the approved memory to whichever
//! provider answers. `--origin` is believed only when the chat panel's own program started
//! this one (`MessageOrigin::believed`); it is how the chat panel says that a message was typed on its
//! keyboard; without it a "remember" waits for approval.
//!
//! Exit status: 0 answered, 1 failed, 3 paused (Privacy Blackout, lock), 4 no provider available.

use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use clap::{Parser, Subcommand};
use trellis_ai::action_log;
use trellis_ai::chain::{ChainError, ChainObserver, ask_chain};
use trellis_ai::claude::ClaudeProvider;
use trellis_ai::conversations::{self, InUse, Noting, Which};
use trellis_ai::events::{EventStream, outcome_event, stop_when_reader_leaves};
use trellis_ai::folder_consent;
use trellis_ai::gemini::{GeminiProvider, WebServer};
use trellis_ai::local::LocalProvider;
use trellis_ai::memory::cli::{CliError, MemoryCommand};
use trellis_ai::memory::labels::{AskLedger, Labelling, Labels};
use trellis_ai::memory::turn::{MemorySession, MessageOrigin, Route, Turn, answer_when_off};
use trellis_ai::outside;
use trellis_ai::provider::{
    AiProvider, AtTime, BrainEvent, DesktopServer, Provider, describe_tool,
};
use trellis_ai::run::SessionStore;
use trellis_ai::search_worker::SearchWorker;
use trellis_ai::terminal::{Flow, columns, say, wrap_row};
use trellis_ai::watch::{POLL, Paused, Watch, supervisor_check};
use trellis_ai::workshop::{self, WorkshopServer};
use trellis_proto::ai_actions::ACTION_LOG_DIR;
use trellis_proto::ai_events::{AiErrorKind, AiEvent};
use trellis_proto::ai_web_config::AiWebConfig;
use trellis_proto::config::AiConfig;
use trellis_proto::confirm::{QUESTION_ENV, is_question_token};
use trellis_proto::web::{WorkerInput, WorkerLine};
use trellis_proto::{ActionErrorCode, ActionGroup, AiActionsConfig};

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
        #[command(flatten)]
        conversation: ConversationArgs,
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
        /// How the message was entered: panel-typed, panel-pasted or other. Only a message
        /// typed in the chat panel is taken as the user's own words by memory.
        #[arg(long, default_value = "other")]
        origin: MessageOrigin,
        /// What to ask.
        words: Vec<String>,
    },
    /// Connects its input and output to a server; started by the program that uses it.
    #[command(hide = true)]
    Relay {
        /// The server's socket.
        socket: PathBuf,
    },
    /// Forget the conversations, the one before included; the next ask starts fresh.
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
    /// Show or change what the AI remembers about you (default: list it).
    Memory {
        /// The supervisor's socket (default: the session's).
        #[arg(long)]
        supervisor_socket: Option<PathBuf>,
        #[command(subcommand)]
        command: Option<MemoryCommand>,
    },
    /// Put the AI's last reversible action back (window moves, focus, tags, layout, volume).
    Undo {
        /// The supervisor's socket (default: the session's).
        #[arg(long)]
        supervisor_socket: Option<PathBuf>,
    },
    /// Search the web once, for `trellis-supervisor` (see `trellis_ai::search_worker`).
    #[command(hide = true)]
    SearchWorker {
        /// The `claude` executable.
        #[arg(long, default_value = "claude")]
        claude: PathBuf,
        /// The supervisor's socket (default: the session's).
        #[arg(long)]
        supervisor_socket: Option<PathBuf>,
    },
}

/// Which conversation the question belongs to. Without one of these it is the last one, or, after
/// `[ai] idle_minutes` without a question or an answer, a new one. The chat panel always gives
/// one, because it has told the user beforehand.
#[derive(Debug, clap::Args)]
#[group(multiple = false)]
#[allow(clippy::struct_excessive_bools)] // clap's flags; `which` makes one value of them
struct ConversationArgs {
    /// Start a new conversation and forget all earlier ones.
    #[arg(long)]
    new: bool,
    /// Go on with the last conversation, however long ago it was.
    #[arg(long = "continue")]
    same: bool,
    /// Start a new conversation; `--previous` goes back to the last one.
    #[arg(long)]
    fresh: bool,
    /// Go back to the conversation before this one, for a day after it ended.
    #[arg(long)]
    previous: bool,
}

impl ConversationArgs {
    const fn which(&self) -> Which {
        if self.new {
            Which::New
        } else if self.fresh {
            Which::Fresh
        } else if self.previous {
            Which::Previous
        } else if self.same {
            Which::Continue
        } else {
            Which::Auto
        }
    }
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
            say(std::io::stderr(), &format!("trellis-ai: {error}"), 0);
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
        action_log::last_lines(&state_dir(ACTION_LOG_DIR)?, lines).map_err(|e| e.to_string())?;
    let mut out = std::io::stdout();
    if entries.is_empty() {
        say(&out, "The AI has not done anything on the desktop.", 0);
    }
    // One line each, never wrapped: they hold commands, paths and arguments to copy.
    for entry in &entries {
        let _ = writeln!(out, "{entry}");
    }
    Ok(ExitCode::SUCCESS)
}

fn undo(supervisor: &Path) -> Result<ExitCode, String> {
    match runtime()?.block_on(trellis_client::undo(supervisor)) {
        Ok(report) => {
            say(std::io::stdout(), &format!("Undone: {}", report.summary), 0);
            Ok(ExitCode::SUCCESS)
        }
        Err(error) if error.code == ActionErrorCode::PrivacyBlackout => {
            say(std::io::stderr(), &format!("trellis-ai: {error}"), 0);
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

/// The token of the question the chat panel is showing, if it asked this one.
fn panel_question() -> Option<String> {
    std::env::var(QUESTION_ENV)
        .ok()
        .filter(|q| is_question_token(q))
}

/// The desktop server to attach. The user can only be asked (about a command, or a document) for
/// a question the chat panel is showing, which it names in [`QUESTION_ENV`]. Without that the
/// model is not offered commands, nor web lookups, which are for what was typed there.
fn desktop_server(
    supervisor: &Path,
    capture_socket: Option<PathBuf>,
    config: &AiConfig,
) -> DesktopServer {
    let mut actions = config.actions.allow.clone();
    let question = panel_question().filter(|_| {
        config.web.is_on()
            || actions.contains(&ActionGroup::Terminal)
            || actions.contains(&ActionGroup::Open)
            || actions.contains(&ActionGroup::System)
    });
    if question.is_none() {
        actions.retain(|group| !matches!(group, ActionGroup::Terminal | ActionGroup::System));
    }
    let mut args = vec![
        "--supervisor-socket".to_owned(),
        supervisor.display().to_string(),
    ];
    if let Some(socket) = capture_socket.or_else(|| trellis_shot::default_capture_socket().ok()) {
        args.extend(["--capture-socket".to_owned(), socket.display().to_string()]);
    }
    DesktopServer {
        program: own_program("trellis-desktop-mcp"),
        args,
        web: config.web.is_on() && question.is_some(),
        question,
        actions,
    }
}

/// The configured `[ai]` section; on a bad section, a warning and the defaults without any
/// desktop actions, since what the user meant to allow is unknown.
fn ai_config() -> AiConfig {
    let Some(path) = trellis_ai::settings::user_config_path() else {
        return AiConfig::default();
    };
    trellis_ai::settings::load_ai_config(&path).unwrap_or_else(|error| {
        say(
            std::io::stderr(),
            &format!(
                "trellis-ai: ignoring the [ai] config, and not acting on the desktop: {error}"
            ),
            0,
        );
        AiConfig {
            actions: AiActionsConfig { allow: Vec::new() },
            memory: trellis_proto::ai_memory_config::AiMemoryConfig::off(),
            web: AiWebConfig::default(),
            ..AiConfig::default()
        }
    })
}

/// The tone the user switched on for replies in the voice settings, with its limits. A voices
/// file with a mistake in it means none.
fn tone() -> Option<String> {
    let store = trellis_speak::store::Store::new(trellis_speak::store::Places::standard());
    trellis_speak::style::for_ai(&store.voices().ok()?)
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

/// The server for a workshop chat about `project`.
fn workshop_server(
    project: &trellis_workbench::Project,
    supervisor: &Path,
    in_session: bool,
) -> Result<WorkshopServer, String> {
    let program = own_program("trellis-workbench-mcp");
    let cad = trellis_workbench::cad_server(None)?;
    let printers = trellis_workbench::printers::configured()?;
    let mut server = WorkshopServer::new(program, project, cad.as_ref(), supervisor, in_session)
        .with_printers(!printers.is_empty());
    server.question = panel_question();
    Ok(server)
}

/// Where the workshop chat about `project` is kept. There is one for each folder, and it goes on
/// until the user ends it.
fn workshop_store(
    normal: &SessionStore,
    project: &trellis_workbench::Project,
    which: Which,
) -> Result<SessionStore, String> {
    let store = workshop::store(normal, project);
    match which {
        Which::Auto | Which::Continue => {}
        Which::New => {
            // First, so that no old conversation goes on about a design that is gone. A question
            // that is still being answered does not hold it up: in a workshop chat it has no lock.
            forget(&store)?;
            trellis_workbench::start_afresh(project)?;
        }
        Which::Fresh | Which::Previous => {
            let why = "a project folder has one workshop chat; --new starts it afresh";
            return Err(why.to_owned());
        }
    }
    Ok(store)
}

/// Where `config` has the model of `provider`.
const fn model_of(config: &mut AiConfig, provider: AiProvider) -> &mut Option<String> {
    match provider {
        AiProvider::Claude => &mut config.claude.model,
        AiProvider::Gemini => &mut config.gemini.model,
        AiProvider::Local => &mut config.local.model,
    }
}

/// Ends the conversation kept in `store`.
fn forget(store: &SessionStore) -> Result<(), String> {
    store.forget_all().map_err(|e| e.to_string())?;
    folder_consent::forget(store).map_err(|e| e.to_string())?;
    AskLedger::forget(store.dir()).map_err(|e| e.to_string())
}

/// Asks the user about the folder of a workshop chat, if they have to agree. Nothing is asked
/// while the AI is paused; the providers then say so.
fn agree_to(
    project: &trellis_workbench::Project,
    store: &SessionStore,
    supervisor: &Path,
    watch: &Watch,
) -> Result<(), String> {
    if watch.check().is_err() {
        return Ok(());
    }
    let around = workshop::surroundings()?;
    let asked = folder_consent::ensure(project, &around, store, supervisor, panel_question());
    runtime()?.block_on(asked)
}

/// Forgets the conversations, or that of the workshop chat about a folder.
fn start_afresh(workshop: Option<&Path>) -> Result<ExitCode, String> {
    let store = store()?;
    if let Some(folder) = workshop {
        let project = workshop::project(folder)?;
        forget(&workshop::store(&store, &project))?;
        trellis_workbench::start_afresh(&project)?;
    } else {
        forget(&store)?;
    }
    Ok(ExitCode::SUCCESS)
}

fn run(cli: Cli) -> Result<ExitCode, String> {
    match cli.command {
        Command::Relay { socket } => outside::relay(&socket)
            .map(|()| ExitCode::SUCCESS)
            .map_err(|e| e.to_string()),
        Command::New { workshop } => start_afresh(workshop.as_deref()),
        Command::Memory {
            supervisor_socket,
            command,
        } => memory_command(
            command.unwrap_or(MemoryCommand::List),
            supervisor_path(supervisor_socket)?,
        ),
        Command::Log { lines } => show_log(lines),
        Command::SearchWorker {
            claude,
            supervisor_socket,
        } => search_worker(claude, supervisor_path(supervisor_socket)?),
        Command::Undo { supervisor_socket } => undo(&supervisor_path(supervisor_socket)?),
        Command::Ask {
            conversation,
            workshop,
            events,
            provider,
            model,
            claude,
            agy,
            supervisor_socket,
            capture_socket,
            origin,
            words,
        } => {
            // `--origin` is believed only from the chat panel itself.
            let origin = believed(origin);
            let prompt = question(&words)?;
            if let Some(model) = &model {
                trellis_proto::config::validate_ai_model(model)
                    .map_err(|e| format!("--model: {e}"))?;
            }
            let supervisor = supervisor_path(supervisor_socket)?;
            let mut config = ai_config();
            let desktop = desktop_server(&supervisor, capture_socket, &config);
            let mut chain = provider.map_or_else(|| config.providers.clone(), |p| vec![p]);
            if let (Some(p), Some(m)) = (provider, model) {
                *model_of(&mut config, p) = Some(m);
            }
            // The chat panel runs in a session, where there is always a supervisor.
            let in_session = events && std::env::var_os("WAYLAND_DISPLAY").is_some();
            let mut providers = Providers::new(&config, &desktop, claude, agy);
            let mut store = store()?;
            let which = conversation.which();
            let mut in_workshop = None;
            if let Some(folder) = workshop {
                if provider.is_some_and(|p| p != AiProvider::Claude) {
                    return Err("only claude can be asked in a workshop chat".to_owned());
                }
                let project = workshop::project(&folder)?;
                store = workshop_store(&store, &project, which)?;
                let server = workshop_server(&project, &supervisor, in_session)?;
                providers.claude.workshop = Some(server);
                providers.claude.relay = std::env::current_exe().map_err(|e| e.to_string())?;
                in_workshop = Some(project);
                chain = vec![AiProvider::Claude];
            }
            let chain = providers.now(&chain);
            let chain: Vec<&dyn Provider> = chain.iter().map(|p| p as &dyn Provider).collect();

            let check =
                supervisor_check(supervisor.clone(), in_session).map_err(|e| e.to_string())?;
            let watch = Watch::new(POLL, check);
            watch.end_on_signals().map_err(|e| e.to_string())?;
            if events {
                stop_when_reader_leaves(std::io::stdout());
            }
            let conversation = match in_workshop {
                Some(_) => None,
                None => conversation_for(&store, which, config.idle_minutes, &watch, events)?,
            };
            let asked = Asked {
                chain: &chain,
                store: &store,
                prompt: &prompt,
                watch: &watch,
                ledger: &ledger(&store),
                conversation: conversation.as_ref(),
            };
            if let Some(project) = in_workshop {
                agree_to(&project, &store, &supervisor, &watch)?;
                // Without memory: nothing about the user goes in, nothing from here is kept.
                return Ok(have_answered(&asked, events));
            }
            let answered = ask_with_memory(&config, &asked, origin, events);
            if let Some(conversation) = &conversation {
                conversation.note();
            }
            answered
        }
    }
}

/// Finds the conversation the question belongs to. `None` while the AI is paused: nothing will be
/// asked, so none is put away or counts as used. Only `--new` forgets even then.
fn conversation_for(
    store: &SessionStore,
    which: Which,
    idle_minutes: u16,
    watch: &Watch,
    events: bool,
) -> Result<Option<InUse>, String> {
    if watch.check().is_err() {
        if which == Which::New {
            store.forget_all().map_err(|e| e.to_string())?;
        }
        return Ok(None);
    }
    let limit = trellis_proto::ai_conversation::limit(idle_minutes);
    let now = std::time::SystemTime::now();
    let used = conversations::begin(store.dir(), which, limit, now).map_err(|e| e.to_string())?;
    if events {
        // Read afterwards from the folder it could be another one already.
        EventStream::new(std::io::stdout()).emit(&AiEvent::Conversation { id: used.id() });
    }
    if which == Which::Auto && used.put_away {
        let what = format!(
            "trellis-ai: more than {idle_minutes} idle minutes have passed, so this is a new \
             conversation. `trellis-ai ask --previous ...` goes back to the last one."
        );
        say(std::io::stderr(), &what, 0);
    }
    Ok(Some(used))
}

/// One exchange: memory looks at the message first, then Trellis or the providers answer.
fn ask_with_memory(
    config: &AiConfig,
    asked: &Asked<'_>,
    origin: MessageOrigin,
    events: bool,
) -> Result<ExitCode, String> {
    let (watch, ledger, prompt) = (asked.watch, asked.ledger, asked.prompt);
    if watch.check().is_ok() {
        // What is known before any provider runs: a message that was not typed in the
        // panel is someone else's text, and may hold private text copied from elsewhere.
        // Nothing is noted while the AI is paused.
        ledger.add(if origin == MessageOrigin::PanelTyped {
            Labels::NONE
        } else {
            Labels::OUTSIDE
        });
    }
    let session = MemorySession::begin(
        &config.memory,
        &config.local.endpoint,
        state_dir("memory")?,
        ledger,
        watch,
    );
    let turn = session
        .as_ref()
        .map(|s| s.turn(prompt, origin, chrono::Utc::now()));
    if let Some(turn) = &turn {
        show_memory_events(turn, events);
    }
    let answer = match &turn {
        Some(Turn {
            route: Route::Answer(text),
            ..
        }) => Some(text.clone()),
        Some(_) => None,
        // Memory is off, or the AI is paused (the chain then says so itself).
        None => answer_when_off(prompt).filter(|_| watch.check().is_ok()),
    };
    if let Some(answer) = answer {
        return Ok(answer_locally(&answer, events));
    }
    let wrapped: Vec<_> = match (&session, &turn) {
        (Some(session), Some(turn)) => asked
            .chain
            .iter()
            .map(|p| session.provider(*p, turn))
            .collect(),
        _ => Vec::new(),
    };
    let chain: Vec<&dyn Provider> = if wrapped.is_empty() {
        asked.chain.to_vec()
    } else {
        wrapped.iter().map(|p| p as &dyn Provider).collect()
    };
    let asked = Asked {
        chain: &chain,
        ..*asked
    };
    Ok(have_answered(&asked, events))
}

/// Has the providers answer.
fn have_answered(asked: &Asked<'_>, events: bool) -> ExitCode {
    if events {
        converse_events(asked)
    } else {
        converse(asked)
    }
}

/// The stand-in conversation ledger for this ask.
fn ledger(store: &SessionStore) -> AskLedger {
    let under_way = AiProvider::ALL.iter().any(|p| store.file(*p).exists());
    AskLedger::new(store.dir(), under_way)
}

/// Shows what memory did with the message: as events, or as lines on stderr.
fn show_memory_events(turn: &Turn, events: bool) {
    let mut stream = EventStream::new(std::io::stdout());
    for event in &turn.events {
        if events {
            stream.emit(event);
        } else if let AiEvent::Memory { op, text, .. } = event {
            let what = trellis_ai::memory::turn::describe(*op, text);
            say(std::io::stderr(), &format!("trellis-ai: {what}"), 0);
        }
    }
}

/// Trellis's own answer to a memory command; no provider was asked.
fn answer_locally(answer: &str, events: bool) -> ExitCode {
    if events {
        EventStream::new(std::io::stdout()).emit(&AiEvent::Done {
            provider: None,
            result: answer.to_owned(),
            cost_usd: None,
        });
    } else {
        Terminal::default().block(answer);
    }
    ExitCode::SUCCESS
}

/// Asks a yes/no question on the terminal; `None` when stdin is not one.
fn confirm(question: &str) -> Option<bool> {
    use std::io::IsTerminal as _;
    if !std::io::stdin().is_terminal() {
        return None;
    }
    let mut err = std::io::stderr();
    // The space after the question is for the answer.
    let question = wrap_row(question, 0, columns(&err));
    let _ = write!(err, "{question} ");
    let _ = err.flush();
    let mut line = String::new();
    std::io::stdin().read_line(&mut line).ok()?;
    Some(matches!(line.trim().to_lowercase().as_str(), "y" | "yes"))
}

/// Opens `path` in `$VISUAL`, else `$EDITOR`, else `nano`; no shell is involved.
fn edit_in_editor(path: &Path) -> Result<(), String> {
    let editor = ["VISUAL", "EDITOR"]
        .iter()
        .find_map(|name| std::env::var(name).ok().filter(|v| !v.trim().is_empty()))
        .unwrap_or_else(|| "nano".to_owned());
    let mut words = editor.split_whitespace();
    let program = words.next().ok_or("no editor is set")?;
    let status = std::process::Command::new(program)
        .args(words)
        .arg(path)
        .status()
        .map_err(|e| format!("cannot run {program}: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("{program} ended with {status}"))
    }
}

/// `origin` as far as it is believed: only when the chat panel's own program started this
/// one ([`MessageOrigin::believed`]).
fn believed(origin: MessageOrigin) -> MessageOrigin {
    origin.believed(
        std::env::current_exe().ok().as_deref(),
        std::fs::read_link(format!("/proc/{}/exe", std::os::unix::process::parent_id()))
            .ok()
            .as_deref(),
    )
}

/// The most the chat panel sends as the text it showed; no entry is near this long.
const MAX_SHOWN_BYTES: u64 = 64 * 1024;

/// For `memory accept` and `memory share`: the entry text the chat panel showed, read from
/// stdin, and only when the chat panel started this program.
fn panel_shown(command: &MemoryCommand) -> Option<String> {
    if !matches!(
        command,
        MemoryCommand::Accept { .. } | MemoryCommand::Share { .. }
    ) || believed(MessageOrigin::PanelTyped) != MessageOrigin::PanelTyped
    {
        return None;
    }
    let mut shown = String::new();
    std::io::stdin()
        .take(MAX_SHOWN_BYTES)
        .read_to_string(&mut shown)
        .ok()?;
    Some(shown)
}

fn memory_command(command: MemoryCommand, supervisor: PathBuf) -> Result<ExitCode, String> {
    let config = ai_config();
    let store = trellis_ai::memory::turn::store_for(&config.memory, state_dir("memory")?);
    let check = supervisor_check(supervisor, false).map_err(|e| e.to_string())?;
    let watch = Watch::new(POLL, check);
    let panel_shown = panel_shown(&command);
    let mut out = std::io::stdout();
    let mut term = trellis_ai::memory::cli::Terminal {
        columns: columns(std::io::stdout()),
        out: &mut out,
        confirm: &mut confirm,
        edit: &mut edit_in_editor,
        local_here: trellis_proto::config::ai_endpoint_is_this_machine(&config.local.endpoint),
        panel_shown,
    };
    match trellis_ai::memory::cli::run(command, &store, &watch, &mut term, chrono::Utc::now()) {
        Ok(()) => Ok(ExitCode::SUCCESS),
        Err(error @ CliError::Paused(_)) => {
            say(std::io::stderr(), &format!("trellis-ai: {error}."), 0);
            Ok(ExitCode::from(EXIT_BLACKOUT))
        }
        Err(CliError::Failed(error)) => Err(error),
    }
}

/// Longest input of a search, in bytes; the messages in it are a few hundred characters.
const MAX_SEARCH_INPUT_BYTES: u64 = 64 * 1024;

/// Longest search. The supervisor ends it a little later, if this did not.
const SEARCH_LIMIT: Duration = Duration::from_secs(90);

/// `trellis-ai search-worker`.
fn search_worker(claude: PathBuf, supervisor: PathBuf) -> Result<ExitCode, String> {
    let watch = Watch::with_limit(
        POLL,
        SEARCH_LIMIT,
        supervisor_check(supervisor, true).map_err(|e| e.to_string())?,
    );
    watch.end_on_signals().map_err(|e| e.to_string())?;
    stop_when_reader_leaves(std::io::stdout());
    let mut input = Vec::new();
    std::io::stdin()
        .take(MAX_SEARCH_INPUT_BYTES)
        .read_to_end(&mut input)
        .map_err(|e| e.to_string())?;
    let input: WorkerInput = serde_json::from_slice(&input).map_err(|e| e.to_string())?;
    let mut say = |line: &WorkerLine| {
        if let Ok(line) = serde_json::to_string(line) {
            let mut out = std::io::stdout();
            let _ = writeln!(out, "{line}");
            let _ = out.flush();
        }
    };
    let worker = SearchWorker {
        claude,
        model: ai_config().claude.model,
    };
    // Claude Code tells the model where it runs, so the name says nothing.
    let cwd = trellis_proto::runtime_paths::runtime_base_dir()
        .map_err(|e| e.to_string())?
        .join("trellis/web-search");
    let last = if let Err(why) = watch.check() {
        WorkerLine::Failed {
            why: why.to_string(),
        }
    } else {
        watch.during(|| worker.run(&input, &cwd, &watch, &mut say))
    };
    say(&last);
    Ok(match last {
        WorkerLine::Done(_) => ExitCode::SUCCESS,
        _ => ExitCode::FAILURE,
    })
}

/// Everything one exchange needs.
struct Asked<'a> {
    chain: &'a [&'a dyn Provider],
    store: &'a SessionStore,
    prompt: &'a str,
    watch: &'a Watch,
    ledger: &'a AskLedger,
    conversation: Option<&'a InUse>,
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
        claude.accept_tools.clone_from(&config.claude.accept_tools);
        let mut gemini = GeminiProvider::new(agy);
        gemini.model.clone_from(&config.gemini.model);
        gemini.web = WebServer::for_desktop(desktop);
        let mut local = LocalProvider::new(config.local.endpoint.clone(), desktop.clone());
        local.model.clone_from(&config.local.model);
        local.max_tool_rounds = config.local.max_tool_rounds;
        let tone = tone();
        claude.tone.clone_from(&tone);
        gemini.tone.clone_from(&tone);
        local.tone = tone;
        Self {
            claude,
            gemini,
            local,
        }
    }

    /// The providers of `chain`, each told what time it is now.
    fn now(&self, chain: &[AiProvider]) -> Vec<AtTime<'_>> {
        let now = chrono::Local::now().naive_local();
        let told = chain.iter().map(|p| AtTime::new(self.get(*p), now));
        told.collect()
    }

    fn get(&self, provider: AiProvider) -> &dyn Provider {
        match provider {
            AiProvider::Claude => &self.claude,
            AiProvider::Gemini => &self.gemini,
            AiProvider::Local => &self.local,
        }
    }
}

/// Prints events as they come. On a terminal the reply appears while it is being written;
/// anywhere else it comes in complete blocks, exactly as the provider wrote them.
#[derive(Default)]
struct Terminal {
    /// Whether any text reached stdout, so a reply that came only as the final result is
    /// still printed once.
    printed: bool,
    /// What the terminal has of a block that is not complete yet.
    shown: String,
    /// Wraps that block.
    flow: Flow,
}

impl Terminal {
    /// The next piece of a block, as it is generated.
    fn piece(&mut self, piece: &str) {
        let mut out = std::io::stdout();
        let Some(width) = columns(&out) else {
            return;
        };
        let piece = if self.shown.is_empty() {
            piece.trim_start()
        } else {
            piece
        };
        if piece.is_empty() {
            return;
        }
        self.printed = true;
        self.shown.push_str(piece);
        let _ = write!(out, "{}", self.flow.push(piece, Some(width)));
        let _ = out.flush();
    }

    /// A complete block, of which some may be on the terminal already.
    fn block(&mut self, text: &str) {
        self.printed = true;
        let missing = if self.shown.is_empty() {
            text
        } else if let Some(missing) = missing(&self.shown, text) {
            missing
        } else {
            // What was shown is not how it ended up, so all of it is shown again.
            self.end_block();
            text
        };
        let mut out = std::io::stdout();
        let _ = write!(out, "{}", self.flow.push(missing, columns(&out)));
        self.shown.push_str(missing);
        self.end_line();
    }

    /// Ends a block that will not be completed, if there is one.
    fn end_block(&mut self) {
        if !self.shown.is_empty() {
            self.end_line();
        }
    }

    fn end_line(&mut self) {
        let mut out = std::io::stdout();
        let width = columns(&out);
        let ended = width.is_some() && self.shown.ends_with('\n');
        let end = if ended { "" } else { "\n" };
        let _ = write!(out, "{}{end}", self.flow.finish(width));
        let _ = out.flush();
        self.shown.clear();
        self.flow = Flow::default();
    }
}

/// What of `text` is missing after `shown`; `None` if that is not how it begins.
fn missing<'a>(shown: &str, text: &'a str) -> Option<&'a str> {
    text.trim_start()
        .strip_prefix(shown)
        .or_else(|| (shown.trim_end() == text.trim()).then_some(""))
}

impl ChainObserver for Terminal {
    fn skipped(&mut self, provider: AiProvider, reason: &str) {
        self.end_block();
        say(
            std::io::stderr(),
            &format!("trellis-ai: skipped {provider}: {reason}"),
            0,
        );
    }

    fn event(&mut self, event: &BrainEvent) {
        match event {
            BrainEvent::TextDelta(piece) => self.piece(piece),
            BrainEvent::Text(text) => self.block(text),
            BrainEvent::ToolUse { name, input } => {
                self.end_block();
                let what = describe_tool(name, input);
                say(std::io::stderr(), &format!("  · {what}"), 4);
            }
            BrainEvent::ConversationLost { provider } => {
                self.end_block();
                say(
                    std::io::stderr(),
                    &format!(
                        "trellis-ai: {provider} no longer has the last conversation; starting a \
                         new one"
                    ),
                    0,
                );
            }
            BrainEvent::Started { .. } | BrainEvent::Done { .. } => {}
        }
    }
}

/// `ask --events`: the same exchange as JSON lines, with the same exit statuses.
fn converse_events(asked: &Asked<'_>) -> ExitCode {
    let mut stream = EventStream::new(std::io::stdout());
    let answer = ask_chain(
        asked.chain,
        asked.store,
        asked.prompt,
        asked.watch,
        &mut Labelling {
            inner: &mut Noting {
                inner: &mut stream,
                conversation: asked.conversation,
            },
            ledger: asked.ledger,
        },
    );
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

fn converse(asked: &Asked<'_>) -> ExitCode {
    let mut terminal = Terminal::default();
    let tell = |what: &str| say(std::io::stderr(), &format!("trellis-ai: {what}"), 0);
    let answer = ask_chain(
        asked.chain,
        asked.store,
        asked.prompt,
        asked.watch,
        &mut Labelling {
            inner: &mut Noting {
                inner: &mut terminal,
                conversation: asked.conversation,
            },
            ledger: asked.ledger,
        },
    );
    terminal.end_block();
    match answer {
        Ok(outcome) if outcome.is_error => {
            tell(&format!("{} failed: {}", outcome.provider, outcome.result));
            ExitCode::FAILURE
        }
        Ok(outcome) => {
            if !terminal.printed && !outcome.result.is_empty() {
                terminal.block(&outcome.result);
            }
            let limits = if outcome.provider.sees_desktop() {
                ""
            } else {
                " (a plain chat: it can't see or control the desktop)"
            };
            tell(&format!("answered by {}{limits}", outcome.provider));
            ExitCode::SUCCESS
        }
        Err(ChainError::Paused(why @ (Paused::Blackout | Paused::Unreadable))) => {
            tell(&format!("{why}."));
            ExitCode::from(EXIT_BLACKOUT)
        }
        Err(error @ ChainError::NoneAvailable(_)) => {
            tell(&error.to_string());
            ExitCode::from(EXIT_UNAVAILABLE)
        }
        Err(error @ (ChainError::Paused(_) | ChainError::Failed { .. })) => {
            tell(&error.to_string());
            ExitCode::FAILURE
        }
    }
}
