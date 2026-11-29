//! # `trellis-supervisor` — State Graph Broker, Config Watcher & Privacy Gate
//!
//! `trellis-supervisor` sits between the minimal Wayland compositor (`trellis-comp`),
//! local shell UI (`trellis-shell`), and future sandboxed AI/MCP clients.
//!
//! ## What This Crate Owns
//! - **Transactional Hot-Reload ([`watcher`]):** Watches `~/.config/trellis/config.toml`
//!   and validates every candidate edit in memory via [`trellis_proto::TrellisConfig`]
//!   *before* applying it. Broken edits never disrupt the running desktop—instead, a
//!   structured warning is pushed into the bounded health buffer.
//! - **Capability Broker & State Graph ([`broker`]):** Maintains the live desktop
//!   snapshot (`config`, `wm`, `privacy`, `ai`, `health`) and enforces role-based access
//!   control so only [`trellis_proto::ClientRole::Compositor`] can mutate Privacy Blackout
//!   or authoritative WM state.
//! - **Bounded Unix Socket Server ([`server`]):** Serves newline-delimited JSON frames
//!   with hard per-frame byte limits enforced *while reading* (preventing memory exhaustion
//!   from runaway clients) and immediately severs AI/MCP sockets when Privacy Blackout
//!   Mode engages.

pub mod broker;
pub mod dbus;
pub mod error;
pub mod pipewire;
pub mod server;
pub mod watcher;

pub use broker::SupervisorBroker;
pub use error::SupervisorError;
