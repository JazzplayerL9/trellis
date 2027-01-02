//! The desktop server, spoken to as a client: how the local provider calls
//! `trellis-desktop-mcp` itself, since no CLI runs the agent loop for it.
//!
//! The server is spawned exactly as Claude Code and `agy` spawn it (same program, same
//! arguments) and spoken to with [`trellis_mcp::McpClient`], the same client Trellis uses for
//! every other MCP server, so version negotiation, timeouts and message limits are shared. That
//! client is async; [`DesktopSession`] owns a small current-thread runtime and blocks on it,
//! so the rest of the local provider stays plain blocking code. Dropping the session kills the
//! server.

use std::path::PathBuf;

use serde_json::Value;
use trellis_mcp::{CallToolResult, ClientOptions, McpClient, Tool};
use trellis_proto::confirm::QUESTION_ENV;

use crate::provider::{DesktopServer, ProviderError};
use crate::shields::{AiShield, secrets_in_environment};

/// How long one tool call may take: longer than the longest, a web lookup.
const CALL_TIMEOUT: std::time::Duration = std::time::Duration::from_mins(4);

/// A running `trellis-desktop-mcp` and a connected client.
#[derive(Debug)]
pub struct DesktopSession {
    runtime: tokio::runtime::Runtime,
    client: McpClient,
    child: tokio::process::Child,
    /// Its temporary files go with it.
    _shield: AiShield,
}

impl DesktopSession {
    /// Starts `server`, which keeps temporary files in the folder `temporary`, and negotiates
    /// MCP with it.
    ///
    /// # Errors
    /// [`ProviderError::Failed`] if it can't be started or doesn't speak MCP.
    pub fn start(server: &DesktopServer, temporary: PathBuf) -> Result<Self, ProviderError> {
        let failed = |what: &str, e: &dyn std::fmt::Display| {
            ProviderError::Failed(format!("{what} {}: {e}", server.program.display()))
        };
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| failed("starting a runtime for", &e))?;
        let shield = AiShield::tools(server, temporary);
        let mut child = {
            let mut command = tokio::process::Command::new(&server.program);
            for name in secrets_in_environment() {
                command.env_remove(name);
            }
            command.env_remove(QUESTION_ENV);
            if let Some(question) = &server.question {
                command.env(QUESTION_ENV, question);
            }
            command
                .args(server.command_args())
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::null())
                .kill_on_drop(true)
                .envs(shield.env());
            shield
                .start(|| {
                    let _guard = runtime.enter();
                    command.spawn()
                })
                .map_err(|e| failed("cannot run", &e))?
        };
        let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
            return Err(failed("no pipes to", &"stdio was not captured"));
        };
        let options = ClientOptions {
            request_timeout: CALL_TIMEOUT,
            ..ClientOptions::default()
        };
        let client = runtime
            .block_on(McpClient::connect(stdout, stdin, options))
            .map_err(|e| failed("could not connect to", &e))?;
        Ok(Self {
            runtime,
            client,
            child,
            _shield: shield,
        })
    }

    /// Instructions the server offers the model.
    #[must_use]
    pub fn instructions(&self) -> Option<&str> {
        self.client.instructions()
    }

    /// The server's tools.
    ///
    /// # Errors
    /// [`ProviderError::Failed`] if listing fails.
    pub fn tools(&mut self) -> Result<Vec<Tool>, ProviderError> {
        self.runtime
            .block_on(self.client.list_tools())
            .map_err(|e| ProviderError::Failed(format!("listing the desktop's tools: {e}")))
    }

    /// Calls `name` with `arguments`. A protocol failure comes back as a failed result, so
    /// the model reads it like any other tool error.
    pub fn call(&mut self, name: &str, arguments: Value) -> CallToolResult {
        self.runtime
            .block_on(self.client.call_tool(name, arguments))
            .unwrap_or_else(|e| CallToolResult {
                content: vec![serde_json::json!({ "type": "text", "text": format!("The tool call failed: {e}") })],
                structured_content: None,
                is_error: true,
            })
    }
}

impl Drop for DesktopSession {
    fn drop(&mut self) {
        let _ = self.child.start_kill();
        let child = &mut self.child;
        let _ = self.runtime.block_on(async {
            tokio::time::timeout(std::time::Duration::from_secs(2), child.wait()).await
        });
    }
}
