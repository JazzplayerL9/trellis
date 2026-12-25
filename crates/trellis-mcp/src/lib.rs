//! # trellis-mcp
//!
//! The Model Context Protocol client for Trellis: the desktop's "hands" for tools that live
//! outside it (printers, CAD, notes, code hosts, anything with an MCP server).
//!
//! * [`jsonrpc`]: JSON-RPC 2.0 line framing for the stdio transport, with bounded messages.
//! * [`protocol`]: version negotiation across the stateless `2026-07-28` protocol and the
//!   handshake-era `2025-*` revisions, plus the tool/resource message shapes.
//! * [`client`]: [`McpClient`], which probes, falls back, paginates and answers server requests.
//! * [`config`]: `mcp.toml` and the per-tool allow/confirm/deny policy.
//! * [`launch`]: [`McpLauncher`] runs each server inside `trellis-sandbox` with only its
//!   declared grants, a private scratch `HOME`, and no supervisor connection.
//!
//! Privacy Blackout gating uses `trellis-client`: callers ask the supervisor before starting
//! servers (the `trellis-mcp` command does so for every command that starts one).
//!
//! The `trellis-mcp` binary is a command-line front end for inspecting and calling servers.
//!
//! ## Without the rest of Trellis
//! The client needs only a Tokio runtime and two streams (`examples/list_tools.rs`):
//! * `default-features = false`: [`jsonrpc`], [`protocol`] and [`client`];
//! * feature `launch`: also [`config`], [`launch`] and [`inside`], which need the
//!   `trellis-sandbox-exec` program next to the running one, and Linux;
//! * feature `desktop` (default): also the Blackout errors and the `trellis-mcp` program. No
//!   Trellis session counts as no Blackout there.
//!
//! It speaks to servers over stdio-like streams only, not over HTTP. The crate is not API-stable:
//! pin the version.
//!
//! ## Research notes (AGENTS.md Rule #5)
//! * **Spec:** MCP `2026-07-28` (stdio transport, `server/discover`, `_meta` per request,
//!   probe-then-fallback rules) and `2025-11-25` (the `initialize` handshake).
//! * **`rmcp`** (official Rust SDK): uses a `TokioChildProcess` transport and a typed service
//!   layer. Trellis does not depend on it. The client needs exact control over the probe and
//!   fallback decision, bounded line reads, refusing all server-initiated capabilities, and the
//!   no-panic rules of this workspace. The protocol subset used here is small enough to own.
//! * **Desktops:** no surveyed desktop (GNOME, KDE, Hyprland, COSMIC, Niri, XFCE, dwl) ships an
//!   MCP client. The sandbox model follows Flatpak's (each program gets only declared
//!   grants), as recorded for `trellis-sandbox`.
//! * **Tool policy:** Claude Code and Claude Desktop treat `readOnlyHint` as advisory. Trellis
//!   does the same: the hint only picks the default, and the user's `mcp.toml` always wins.

pub mod client;
#[cfg(feature = "launch")]
pub mod config;
#[cfg(feature = "launch")]
pub mod inside;
pub mod jsonrpc;
#[cfg(feature = "launch")]
pub mod launch;
pub mod protocol;

pub use client::{ClientOptions, McpClient};
#[cfg(feature = "launch")]
pub use config::{McpConfig, ServerConfig, ToolDecision};
#[cfg(feature = "launch")]
pub use launch::{McpLauncher, ServerProcess};
pub use protocol::{CallToolResult, Era, Resource, Tool};

use std::time::Duration;

/// Everything that can go wrong talking to an MCP server.
#[derive(Debug, thiserror::Error)]
pub enum McpError {
    /// Reading or writing the transport failed.
    #[error("transport I/O: {0}")]
    Io(#[from] std::io::Error),
    /// A message was not valid JSON (or could not be serialized).
    #[error("JSON: {0}")]
    Codec(#[from] serde_json::Error),
    /// A message exceeded the size limit.
    #[error("message of {size} bytes exceeds the {max}-byte limit")]
    MessageTooLarge {
        /// Its size.
        size: usize,
        /// The limit.
        max: usize,
    },
    /// The server broke the protocol.
    #[error("protocol violation: {0}")]
    Protocol(String),
    /// The server closed its output.
    #[error("the server closed the connection")]
    Closed,
    /// A request got no answer in time.
    #[error("{method} got no answer within {after:?}")]
    Timeout {
        /// The method.
        method: String,
        /// The timeout.
        after: Duration,
    },
    /// The server answered with a JSON-RPC error.
    #[error("{method} failed: {error}")]
    Server {
        /// The method.
        method: String,
        /// The error.
        error: jsonrpc::RpcError,
    },
    /// No protocol version in common.
    #[error("no common protocol version (server supports {supported:?})")]
    NoCommonVersion {
        /// What the server supports.
        supported: Vec<String>,
    },
    /// A result asked for user input (elicitation), which this client does not provide.
    #[error("the server asked for user input, which trellis-mcp does not provide")]
    InputRequired,
    /// `mcp.toml` is invalid.
    #[error("mcp.toml: {0}")]
    Config(String),
    /// No enabled server by that name.
    #[error("no enabled MCP server named {0:?}")]
    UnknownServer(String),
    /// The server process could not be started.
    #[error("cannot start the MCP server: {0}")]
    Launch(String),
    /// The supervisor could not be asked about Privacy Blackout.
    #[cfg(feature = "desktop")]
    #[error("cannot confirm Privacy Blackout is off: {0}")]
    Privacy(#[from] trellis_client::ClientError),
    /// Privacy Blackout is active.
    #[cfg(feature = "desktop")]
    #[error("Privacy Blackout is active: MCP servers stay stopped")]
    PrivacyBlackout,
}

#[cfg(feature = "desktop")]
impl From<trellis_client::BlackoutActive> for McpError {
    fn from(_: trellis_client::BlackoutActive) -> Self {
        Self::PrivacyBlackout
    }
}
