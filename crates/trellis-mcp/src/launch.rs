//! Starting MCP servers inside `trellis-sandbox` and connecting to them over stdio.
//!
//! Each server gets the sandbox baseline (system libraries and tools read-only, a few safe
//! devices) plus the grants in its `mcp.toml` entry, and a private scratch directory
//! `<sandbox root>/mcp-<name>` as `HOME` and `TMPDIR`. Its stdin and stdout are the MCP
//! channel. Its stderr is logged, one bounded line at a time. Unlike supervisor helpers, an
//! MCP server gets **no** supervisor connection: it talks only to this client.
//!
//! Shutdown follows the stdio transport's advice: close stdin, wait, then `SIGTERM`, then
//! `SIGKILL`. Dropping a [`ServerProcess`] without [`ServerProcess::shutdown`] kills it at once.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use trellis_proto::line_reader::BoundedLineReader;

use tokio::process::{Child, Command};
use trellis_sandbox::{LaunchSpec, SandboxPolicy};

use crate::McpError;
use crate::client::{ClientOptions, McpClient};
use crate::config::{ServerConfig, valid_server_name};
use crate::inside::Inside;

/// How long [`ServerProcess::shutdown`] waits after closing stdin, and again after `SIGTERM`.
pub const SHUTDOWN_GRACE: Duration = Duration::from_secs(2);

/// Longest stderr line logged from a server; longer lines are cut.
pub const MAX_STDERR_LINE: usize = 2048;

/// How much of the computer a server may use. It runs in a transient scope of the user's
/// systemd, so the kernel holds it, and everything it starts, to that.
///
/// The sandbox decides what a server can reach, not how hard it works: a program that a model
/// wrote can loop on every core until the machine shuts down for heat. If the scope cannot be
/// made, the server does not start.
///
/// It also gets a process namespace of its own, so that nothing it started outlives it
/// ([`crate::inside`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Limits {
    /// The `systemd-run` program.
    pub systemd_run: PathBuf,
    /// The `unshare` program of util-linux.
    pub unshare: PathBuf,
    /// Processor time in percent of one core.
    pub cpu_percent: u32,
    /// Memory in MiB. A server that needs more is ended.
    pub memory_mib: u32,
    /// Swap in MiB, on top of that.
    pub swap_mib: u32,
    /// Processes and threads.
    pub tasks: u32,
}

impl Limits {
    /// Arguments for [`Self::systemd_run`], up to where the command starts. With `--scope` it
    /// turns into the command, so the process id and the pipes stay the same. That process is
    /// `unshare`, whose child is the launcher.
    #[must_use]
    pub fn args(&self) -> Vec<String> {
        let property = |name: &str, value: String| format!("--property={name}={value}");
        vec![
            "--user".to_owned(),
            "--scope".to_owned(),
            "--quiet".to_owned(),
            "--collect".to_owned(),
            "--slice=app.slice".to_owned(),
            property("CPUQuota", format!("{}%", self.cpu_percent)),
            property("MemoryMax", format!("{}M", self.memory_mib)),
            property("MemorySwapMax", format!("{}M", self.swap_mib)),
            property("TasksMax", self.tasks.to_string()),
            "--".to_owned(),
            self.unshare.display().to_string(),
            "--user".to_owned(),
            "--map-current-user".to_owned(),
            "--pid".to_owned(),
            "--fork".to_owned(),
            "--kill-child=KILL".to_owned(),
            "--".to_owned(),
        ]
    }
}

/// Starts MCP servers through `trellis-sandbox-exec`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpLauncher {
    limits: Option<Limits>,
    launcher: PathBuf,
    sandbox_root: PathBuf,
    launcher_env: Vec<(OsString, OsString)>,
}

impl McpLauncher {
    /// The installed launcher: `trellis-sandbox-exec` next to the running binary, with scratch
    /// directories under `$XDG_STATE_HOME/trellis/sandboxes`.
    ///
    /// # Errors
    /// Returns [`McpError::Launch`] if the executable path or home directory is unknown.
    pub fn installed() -> Result<Self, McpError> {
        let exe = std::env::current_exe().map_err(|e| McpError::Launch(e.to_string()))?;
        let dir = exe
            .parent()
            .ok_or_else(|| McpError::Launch("running binary has no parent directory".into()))?;
        Self::with_launcher(dir.join(trellis_sandbox::LAUNCHER_BINARY))
    }

    /// A specific launcher binary, with the default scratch root.
    ///
    /// # Errors
    /// Returns [`McpError::Launch`] if the home directory is unknown.
    pub fn with_launcher(launcher: impl Into<PathBuf>) -> Result<Self, McpError> {
        let host =
            trellis_sandbox::HostLayout::from_env().map_err(|e| McpError::Launch(e.to_string()))?;
        Ok(Self::new(launcher, host.sandbox_root))
    }

    /// An explicit launcher and scratch root (used by tests).
    #[must_use]
    pub fn new(launcher: impl Into<PathBuf>, sandbox_root: impl Into<PathBuf>) -> Self {
        Self {
            launcher: launcher.into(),
            sandbox_root: sandbox_root.into(),
            launcher_env: Vec::new(),
            limits: None,
        }
    }

    /// Holds every server started from here to `limits`.
    #[must_use]
    pub fn with_limits(mut self, limits: Limits) -> Self {
        self.limits = Some(limits);
        self
    }

    /// What servers started from here are held to.
    #[must_use]
    pub const fn limits(&self) -> Option<&Limits> {
        self.limits.as_ref()
    }

    /// The command that ends up as the launcher.
    fn command(&self) -> Command {
        let Some(limits) = &self.limits else {
            return Command::new(&self.launcher);
        };
        let mut command = Command::new(&limits.systemd_run);
        command.args(limits.args()).arg(&self.launcher);
        // Where systemd listens. The one who started this may have left it out.
        if std::env::var_os("XDG_RUNTIME_DIR").is_none()
            && let Ok(uid) = trellis_proto::runtime_paths::current_euid()
        {
            command.env("XDG_RUNTIME_DIR", format!("/run/user/{uid}"));
        }
        command
    }

    /// Extra environment for the *launcher* process (not the server, whose environment the
    /// launcher rebuilds from scratch). Tests use it to point `HOME`, `XDG_STATE_HOME` and
    /// `XDG_RUNTIME_DIR` at a throwaway directory so the sandbox policy is checked against it.
    #[must_use]
    pub fn with_launcher_env(
        mut self,
        vars: impl IntoIterator<Item = (OsString, OsString)>,
    ) -> Self {
        self.launcher_env.extend(vars);
        self
    }

    /// The launcher binary.
    #[must_use]
    pub fn launcher(&self) -> &Path {
        &self.launcher
    }

    /// The scratch directory server `name` gets.
    #[must_use]
    pub fn scratch_dir(&self, name: &str) -> PathBuf {
        self.sandbox_root.join(format!("mcp-{name}"))
    }

    /// The launcher contract for server `name`.
    ///
    /// # Errors
    /// Returns [`McpError::Config`] for an invalid server name.
    pub fn launch_spec(&self, name: &str, server: &ServerConfig) -> Result<LaunchSpec, McpError> {
        if !valid_server_name(name) {
            return Err(McpError::Config(format!("invalid server name {name:?}")));
        }
        let scratch = self.scratch_dir(name);
        let mut policy = SandboxPolicy::baseline(&scratch);
        policy.read_exec.extend(server.read_exec.iter().cloned());
        policy.read_only.extend(server.read_only.iter().cloned());
        policy.network = server.network;
        Ok(LaunchSpec {
            policy,
            scratch: Some(scratch),
            env_passthrough: server.env.clone(),
            ipc_stdin: false,
            report: false,
            program: server.command.clone().into_os_string(),
            args: server.args.iter().map(Into::into).collect(),
        })
    }

    /// Starts server `name` and negotiates the protocol with it.
    ///
    /// The caller decides whether starting is allowed at all, and must refuse during Privacy
    /// Blackout before this is reached (`trellis_client::query` + `require_clear`).
    ///
    /// # Errors
    /// Returns [`McpError::Config`] for an invalid name, [`McpError::Launch`] if the scratch
    /// directory or process cannot be created, and any negotiation error from
    /// [`McpClient::connect`] (after killing the process). A sandbox the kernel cannot enforce
    /// makes the launcher exit with status 125, which surfaces here as [`McpError::Closed`].
    pub async fn spawn(
        &self,
        name: &str,
        server: &ServerConfig,
        options: ClientOptions,
    ) -> Result<ServerProcess, McpError> {
        let spec = self.launch_spec(name, server)?;
        let scratch = self.scratch_dir(name);
        trellis_proto::runtime_paths::ensure_private_dir(&scratch)
            .map_err(|e| McpError::Launch(format!("scratch {}: {e}", scratch.display())))?;
        let mut child = self
            .command()
            .args(spec.to_args())
            .envs(self.launcher_env.iter().map(|(k, v)| (k, v)))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| McpError::Launch(format!("{}: {e}", self.launcher.display())))?;
        let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
            return Err(McpError::Launch("child stdio was not captured".into()));
        };
        if let Some(stderr) = child.stderr.take() {
            let server_name = name.to_owned();
            tokio::spawn(async move { log_stderr(server_name, stderr).await });
        }
        match McpClient::connect(stdout, stdin, options).await {
            Ok(client) => {
                tracing::info!(server = %name, era = ?client.era(), pid = child.id(), "MCP server ready");
                let inside = match (&self.limits, child.id()) {
                    (None, _) => None,
                    (Some(_), Some(outside)) => Some(Inside::of(outside)?),
                    (Some(_), None) => return Err(McpError::Closed),
                };
                Ok(ServerProcess {
                    child,
                    inside,
                    client,
                })
            }
            Err(error) => {
                let _ = child.start_kill();
                let status = child.wait().await.ok();
                tracing::warn!(server = %name, ?status, %error, "MCP server failed to start");
                Err(error)
            }
        }
    }
}

async fn log_stderr(server: String, stderr: tokio::process::ChildStderr) {
    let mut reader = BoundedLineReader::new(stderr, MAX_STDERR_LINE);
    // A long line is rejected chunk by chunk; report it once, not once per chunk.
    let mut dropping = false;
    loop {
        match crate::client::read_bounded_line(&mut reader).await {
            Ok(Some(line)) => {
                if !dropping {
                    tracing::info!(server = %server, "stderr: {line}");
                }
                dropping = false;
            }
            Err(crate::McpError::MessageTooLarge { .. }) => {
                if !dropping {
                    tracing::info!(server = %server, "stderr: [line longer than {MAX_STDERR_LINE} bytes dropped]");
                }
                dropping = true;
            }
            Ok(None) | Err(_) => return,
        }
    }
}

/// A running, connected MCP server. Dropping it kills the process.
#[derive(Debug)]
pub struct ServerProcess {
    child: Child,
    /// After `child`, so that it waits for the end of what that ends.
    inside: Option<Inside>,
    /// The negotiated client.
    pub client: McpClient,
}

impl ServerProcess {
    /// The server's process id, while it runs.
    #[must_use]
    pub fn pid(&self) -> Option<u32> {
        self.child.id()
    }

    /// Kills the server and waits until it is gone, so that it changes nothing any more.
    ///
    /// # Errors
    /// Returns [`McpError::Io`] if the process cannot be killed or waited for, and
    /// [`McpError::Launch`] if something it started is still there.
    pub async fn kill(mut self) -> Result<(), McpError> {
        self.child.kill().await?;
        self.inside.take().map_or(Ok(()), |inside| inside.gone())
    }

    /// Stops the server: closes its stdin, waits [`SHUTDOWN_GRACE`], sends `SIGTERM`, waits
    /// again, then kills it.
    ///
    /// # Errors
    /// Returns [`McpError::Io`] if the process cannot be waited for.
    pub async fn shutdown(self) -> Result<std::process::ExitStatus, McpError> {
        let Self {
            mut child,
            client,
            inside: _inside,
        } = self;
        drop(client); // closes stdin and stdout
        if let Ok(status) = tokio::time::timeout(SHUTDOWN_GRACE, child.wait()).await {
            return Ok(status?);
        }
        if let Some(pid) = child
            .id()
            .and_then(|p| rustix::process::Pid::from_raw(p.try_into().unwrap_or(0)))
        {
            let _ = rustix::process::kill_process(pid, rustix::process::Signal::TERM);
        }
        if let Ok(status) = tokio::time::timeout(SHUTDOWN_GRACE, child.wait()).await {
            return Ok(status?);
        }
        child.start_kill()?;
        Ok(child.wait().await?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::McpConfig;
    use trellis_sandbox::NetworkAccess;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn limits_come_before_the_launcher_and_its_arguments() {
        let limits = Limits {
            systemd_run: "/x/systemd-run".into(),
            unshare: "/x/unshare".into(),
            cpu_percent: 200,
            memory_mib: 4096,
            swap_mib: 0,
            tasks: 256,
        };
        let launcher = McpLauncher::new("/x/exec", "/state").with_limits(limits);
        let command = launcher.command();
        let command = command.as_std();
        assert_eq!(command.get_program(), "/x/systemd-run");
        let args: Vec<_> = command.get_args().filter_map(|arg| arg.to_str()).collect();
        for wanted in [
            "--scope",
            "--property=CPUQuota=200%",
            "--property=MemoryMax=4096M",
            "--property=MemorySwapMax=0M",
            "--property=TasksMax=256",
        ] {
            assert!(args.contains(&wanted), "{args:?}");
        }
        assert!(args.ends_with(&["--", "/x/exec"]), "{args:?}");
        let scope = args.iter().position(|arg| *arg == "--");
        let namespace = args.iter().position(|arg| *arg == "/x/unshare");
        assert_eq!(scope.map(|at| at + 1), namespace, "{args:?}");
        assert!(args.contains(&"--pid") && args.contains(&"--kill-child=KILL"));
        let free = McpLauncher::new("/x/exec", "/state").command();
        assert_eq!(free.as_std().get_program(), "/x/exec");
    }

    #[test]
    fn launch_spec_confines_the_server_to_its_grants() -> TestResult {
        let config = McpConfig::parse(
            "[servers.notes]\ncommand = \"/usr/bin/notes\"\nargs = [\"--stdio\"]\nread_only = [\"/srv/notes\"]\nread_exec = [\"/opt/n\"]\nenv = [\"NOTES_KEY\"]\nnetwork = \"allowed\"\n",
        )?;
        let launcher = McpLauncher::new("/x/trellis-sandbox-exec", "/state/sandboxes");
        let spec = launcher.launch_spec("notes", config.server("notes")?)?;
        assert_eq!(
            launcher.scratch_dir("notes"),
            PathBuf::from("/state/sandboxes/mcp-notes")
        );
        assert_eq!(
            spec.scratch.as_deref(),
            Some(Path::new("/state/sandboxes/mcp-notes"))
        );
        assert!(
            spec.policy
                .read_write
                .contains(&PathBuf::from("/state/sandboxes/mcp-notes"))
        );
        assert!(spec.policy.read_only.contains(&PathBuf::from("/srv/notes")));
        assert!(spec.policy.read_exec.contains(&PathBuf::from("/opt/n")));
        assert_eq!(spec.policy.network, NetworkAccess::Allowed);
        assert!(!spec.ipc_stdin, "MCP servers get no supervisor socket");
        assert_eq!(spec.env_passthrough, ["NOTES_KEY"]);
        assert_eq!(spec.program, "/usr/bin/notes");
        assert_eq!(spec.args, ["--stdio"]);
        // The contract round-trips through the launcher's own parser.
        assert_eq!(LaunchSpec::parse(spec.to_args())?, spec);
        assert!(
            launcher
                .launch_spec("Bad Name", config.server("notes")?)
                .is_err()
        );
        Ok(())
    }
}
