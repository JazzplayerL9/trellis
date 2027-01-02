//! # `trellis-supervisor` — State Graph Broker, Config Watcher & Privacy Gate
//!
//! `trellis-supervisor` sits between the minimal Wayland compositor (`trellis-comp`),
//! local shell UI (`trellis-shell`), and future sandboxed AI/MCP clients.
//!
//! ## What This Crate Owns
//! - **Transactional Hot-Reload ([`watcher`]):** Watches `~/.config/trellis/trellis.toml`
//!   (or `config.toml` beside it) and validates every candidate edit in memory via
//!   [`trellis_proto::TrellisConfig`] *before* applying it. Broken edits never disrupt the
//!   running desktop—instead, a structured warning is pushed into the bounded health buffer.
//! - **Capability Broker & State Graph ([`broker`]):** Maintains the live desktop
//!   snapshot (`config`, `wm`, `privacy`, `ai`, `health`) and enforces role-based access
//!   control so only [`trellis_proto::ClientRole::Compositor`] can mutate Privacy Blackout
//!   or authoritative WM state.
//! - **AI label ([`ai_status`]):** Names the AI provider that would answer, for the bar.
//! - **Bounded Unix Socket Server ([`server`]):** Serves newline-delimited JSON frames
//!   with hard per-frame byte limits enforced *while reading* (preventing memory exhaustion
//!   from runaway clients) and immediately severs AI/MCP sockets when Privacy Blackout
//!   Mode engages.
//! - **Role-claim verification ([`role_verify`]):** Checks privileged `Hello` role claims
//!   against the peer executable (`SO_PEERCRED` + `/proc/<pid>/exe`). This raises the bar
//!   for casual spoofing but is not a security boundary against same-UID processes.
//! - **AI actions ([`actions`]):** passes the AI's desktop actions to the compositor after
//!   checking role, blackout and the user's `[ai.actions]`; keeps the audit log and undo.
//! - **Proposals ([`confirm`]):** holds the one thing (a terminal command) the AI has proposed
//!   until the user decides about it in the chat panel.
//! - **Web lookups ([`web`]):** searches for what the user typed, and fetches pages they typed
//!   the address of; the AI only says when. Any [`web::search::SearchProvider`] can do it.
//! - **Sandboxed helpers ([`helpers`]):** Starts AI/MCP helpers through
//!   `trellis-sandbox-exec` (Landlock + seccomp) and hands each one a pre-connected socket
//!   whose role the supervisor fixes ([`server::ConnectionBinding::Assigned`]). This, not
//!   the role check above, is the boundary for model-written code: a helper cannot reach the
//!   public socket at all, so it can never claim a role.

pub mod action_limits;
pub mod actions;
pub mod ai_status;
pub mod broker;
pub mod confirm;
pub mod consent;
pub mod dbus;
pub mod devices;
pub mod ending;
pub mod error;
pub mod helpers;
pub mod masks;
pub mod pipewire;
pub mod report;
pub mod role_verify;
pub mod server;
pub mod services;
pub mod stalls;
pub mod watcher;
pub mod web;

pub use broker::SupervisorBroker;
pub use error::SupervisorError;
