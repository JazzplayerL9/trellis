//! Trellis's AI loop: an AI model as the desktop's brain.
//!
//! * [`mcp_server`]: the desktop served to the model over MCP (`trellis-desktop-mcp`);
//! * [`desktop`]: the live desktop behind it (supervisor state, compositor captures);
//! * [`provider`]: the provider-neutral [`provider::BrainEvent`] stream and the
//!   [`provider::Provider`] trait every caller uses;
//! * [`claude`], [`gemini`], [`local`]: the providers (Claude Code, the Antigravity CLI, and
//!   a llama.cpp server with Trellis's own agent loop over [`desktop_client`]);
//! * [`chain`]: the fallback chain, in `[ai] providers` order ([`settings`]);
//! * [`events`]: the chain as versioned JSON lines (`ask --events`), for the chat panel;
//! * [`watch`]: stops a running provider when the user locks or turns on Privacy Blackout;
//! * [`run`]: remembered conversations, one per provider, and running CLI providers;
//! * [`image`]: screenshots scaled and encoded for the model.
//!
//! It owns talking to models and showing them the desktop. It does not own *acting* on the
//! desktop (the tools are read-only for now) or any UI beyond the `trellis-ai` command: the
//! shell's chat panel (`trellis-shell --chat`) runs `trellis-ai ask --events` and shows and
//! speaks the stream (docs/ARCHITECTURE.md §3.4). Privacy Blackout stops
//! every provider, before it starts and while it answers.

pub mod chain;
pub mod claude;
pub mod desktop;
pub mod desktop_client;
pub mod events;
pub mod gemini;
pub mod image;
pub mod local;
pub mod mcp_server;
pub mod provider;
pub mod run;
pub mod settings;
pub mod watch;
