//! `trellis-mcp`: inspect and call the MCP servers configured in `mcp.toml`.
//!
//! ```text
//! trellis-mcp servers                       # configured servers and their grants
//! trellis-mcp tools <server>                # tools, with the policy each gets
//! trellis-mcp call <server> <tool> [JSON]   # call a tool (arguments default to {})
//! trellis-mcp resources <server>            # resources
//! trellis-mcp read <server> <uri>           # read a resource
//! ```
//!
//! Every server runs inside `trellis-sandbox`. Nothing starts while Privacy Blackout is on.
//! `call` refuses tools whose policy is `deny`, and asks on the terminal for `confirm` tools
//! unless `--yes` is given. This front end is for the user; the AI daemon applies the same
//! policy through its own confirmation UI.

use std::io::{BufRead, IsTerminal, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use serde_json::Value;
use trellis_mcp::config::{self, McpConfig, tool_decision};
use trellis_mcp::{ClientOptions, McpError, McpLauncher, ServerProcess, ToolDecision};

#[derive(Debug, Parser)]
#[command(
    name = "trellis-mcp",
    version,
    about = "Inspect and call sandboxed MCP servers"
)]
struct Cli {
    /// Path to `mcp.toml` (default: `$XDG_CONFIG_HOME/trellis/mcp.toml`).
    #[arg(long, global = true)]
    config: Option<PathBuf>,
    /// The sandbox launcher (default: trellis-sandbox-exec next to this binary).
    #[arg(long, global = true)]
    launcher: Option<PathBuf>,
    /// The supervisor socket to ask about Privacy Blackout (default: the session's socket).
    #[arg(long, global = true)]
    supervisor_socket: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// List configured servers.
    Servers,
    /// List a server's tools and their policy.
    Tools {
        /// Server name.
        server: String,
    },
    /// Call a tool.
    Call {
        /// Server name.
        server: String,
        /// Tool name.
        tool: String,
        /// Arguments as a JSON object.
        #[arg(default_value = "{}")]
        arguments: String,
        /// Run a `confirm` tool without asking.
        #[arg(long)]
        yes: bool,
    },
    /// List a server's resources.
    Resources {
        /// Server name.
        server: String,
    },
    /// Read a resource.
    Read {
        /// Server name.
        server: String,
        /// Resource URI.
        uri: String,
    },
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("warn")),
        )
        .with_writer(std::io::stderr)
        .init();
    match run(Cli::parse()).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            let _ = writeln!(std::io::stderr(), "trellis-mcp: {error}");
            ExitCode::FAILURE
        }
    }
}

async fn run(cli: Cli) -> Result<(), McpError> {
    let config_path = cli
        .config
        .clone()
        .or_else(config::default_config_path)
        .ok_or_else(|| McpError::Config("cannot find mcp.toml: set --config or $HOME".into()))?;
    let config = McpConfig::load(&config_path)?;
    let mut out = std::io::stdout();
    match &cli.command {
        Command::Servers => {
            if config.servers.is_empty() {
                writeln!(out, "no servers in {}", config_path.display())?;
            }
            for (name, server) in &config.servers {
                writeln!(
                    out,
                    "{name}{}  {}  network={}  privacy={:?}",
                    if server.enabled { "" } else { " (disabled)" },
                    server.command.display(),
                    server.network.to_wire(),
                    server.privacy,
                )?;
            }
            Ok(())
        }
        Command::Tools { server } => {
            let (cfg, mut process) = start(&cli, &config, server).await?;
            let tools = process.client.list_tools().await?;
            for tool in &tools {
                let decision = tool_decision(cfg, tool);
                writeln!(
                    out,
                    "{:<8} {}  {}",
                    format!("{decision:?}").to_lowercase(),
                    tool.name,
                    tool.description
                        .as_deref()
                        .unwrap_or("")
                        .lines()
                        .next()
                        .unwrap_or(""),
                )?;
            }
            finish(process).await
        }
        Command::Call {
            server,
            tool,
            arguments,
            yes,
        } => call(&cli, &config, server, tool, arguments, *yes).await,
        Command::Resources { server } => {
            let (_, mut process) = start(&cli, &config, server).await?;
            for resource in process.client.list_resources().await? {
                writeln!(out, "{}  {}", resource.uri, resource.name)?;
            }
            finish(process).await
        }
        Command::Read { server, uri } => {
            let (_, mut process) = start(&cli, &config, server).await?;
            for block in process.client.read_resource(uri).await? {
                match block.get("text").and_then(Value::as_str) {
                    Some(text) => writeln!(out, "{text}")?,
                    None => writeln!(out, "{block}")?,
                }
            }
            finish(process).await
        }
    }
}

async fn call(
    cli: &Cli,
    config: &McpConfig,
    server: &str,
    tool: &str,
    arguments: &str,
    yes: bool,
) -> Result<(), McpError> {
    let arguments: Value = serde_json::from_str(arguments)?;
    if !arguments.is_object() {
        return Err(McpError::Config(
            "tool arguments must be a JSON object".into(),
        ));
    }
    let (cfg, mut process) = start(cli, config, server).await?;
    let tools = process.client.list_tools().await?;
    let found = tools
        .iter()
        .find(|t| t.name == tool)
        .ok_or_else(|| McpError::Config(format!("{server} has no tool named {tool:?}")))?;
    match tool_decision(cfg, found) {
        ToolDecision::Deny => {
            return Err(McpError::Config(format!(
                "{server}.{tool} is denied by mcp.toml"
            )));
        }
        ToolDecision::Confirm
            if !yes && !confirm(&format!("Run {server}.{tool} {arguments}?"))? =>
        {
            return Err(McpError::Config("not confirmed".into()));
        }
        ToolDecision::Allow | ToolDecision::Confirm => {}
    }
    let result = process.client.call_tool(tool, arguments).await?;
    writeln!(std::io::stdout(), "{}", result.text())?;
    finish(process).await?;
    if result.is_error {
        return Err(McpError::Config(format!(
            "{server}.{tool} reported an error"
        )));
    }
    Ok(())
}

async fn start<'c>(
    cli: &Cli,
    config: &'c McpConfig,
    name: &str,
) -> Result<(&'c trellis_mcp::ServerConfig, ServerProcess), McpError> {
    let server = config.server(name)?;
    let socket = match &cli.supervisor_socket {
        Some(path) => path.clone(),
        None => trellis_proto::runtime_paths::default_supervisor_socket_path()?,
    };
    trellis_client::require_clear(&trellis_client::query(&socket).await?)?;
    let launcher = match &cli.launcher {
        Some(path) => McpLauncher::with_launcher(path)?,
        None => McpLauncher::installed()?,
    };
    let process = launcher
        .spawn(name, server, ClientOptions::default())
        .await?;
    Ok((server, process))
}

async fn finish(process: ServerProcess) -> Result<(), McpError> {
    process.shutdown().await.map(drop)
}

fn confirm(question: &str) -> Result<bool, McpError> {
    let stdin = std::io::stdin();
    if !stdin.is_terminal() {
        return Ok(false);
    }
    let mut err = std::io::stderr().lock();
    write!(err, "{question} [y/N] ")?;
    err.flush()?;
    let mut answer = String::new();
    stdin.lock().read_line(&mut answer)?;
    Ok(matches!(answer.trim(), "y" | "Y" | "yes"))
}
