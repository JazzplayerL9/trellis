//! Trellis's AI loop: an AI model as the desktop's brain.
//!
//! * [`mcp_server`]: the desktop served to the model over MCP (`trellis-desktop-mcp`);
//! * [`desktop`]: the live desktop behind it (supervisor state, compositor captures);
//! * [`provider`]: the provider-neutral [`provider::BrainEvent`] stream and the
//!   [`provider::Provider`] trait every caller uses;
//! * [`claude`], [`gemini`], [`local`]: the providers (Claude Code, the Antigravity CLI, and
//!   a llama.cpp server with Trellis's own agent loop over [`desktop_client`]);
//! * [`chain`]: the fallback chain, in `[ai] providers` order ([`settings`]);
//! * [`run`]: remembered conversations, one per provider, and running CLI providers;
//! * [`image`]: screenshots scaled and encoded for the model.
//!
//! It owns talking to models and showing them the desktop. It does not own *acting* on the
//! desktop (the tools are read-only for now) or any UI beyond the `trellis-ai` command:
//! the shell's chat panel and voice consume the same event stream next
//! (docs/ARCHITECTURE.md §3.4). Privacy Blackout stops every provider before it starts.

pub mod chain;
pub mod claude;
pub mod desktop;
pub mod desktop_client;
pub mod gemini;
pub mod image;
pub mod local;
pub mod mcp_server;
pub mod provider;
pub mod run;
pub mod settings;
