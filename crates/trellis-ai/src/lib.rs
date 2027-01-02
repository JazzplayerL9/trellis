//! Trellis's AI loop: an AI model as the desktop's brain.
//!
//! * [`mcp_server`]: the desktop served to the model over MCP (`trellis-desktop-mcp`);
//! * [`desktop`]: the live desktop behind it (supervisor state, compositor captures);
//! * [`action_tools`]: the tools that change the desktop, as far as `[ai.actions]` allows;
//! * [`conjure_tools`], [`conjure_cli`]: desktop widgets, for the model and for `trellis-conjure`;
//! * [`action_log`]: reading the audit log of those changes;
//! * [`provider`]: the provider-neutral [`provider::BrainEvent`] stream and the
//!   [`provider::Provider`] trait every caller uses;
//! * [`claude`], [`gemini`], [`local`]: the providers (Claude Code, the Antigravity CLI, and
//!   a llama.cpp server with Trellis's own agent loop over [`desktop_client`]);
//! * [`chain`]: the fallback chain, in `[ai] providers` order ([`settings`]);
//! * [`events`]: the chain as versioned JSON lines (`ask --events`), for the chat panel;
//! * [`watch`]: stops a running provider when the user locks or turns on Privacy Blackout;
//! * [`run`]: remembered conversations, one per provider, and running CLI providers;
//! * [`workshop`]: the separate chat about one project folder, without the desktop or memory;
//! * [`web_tool`]: `web_lookup`, the one way to the web, whose words are the user's;
//! * [`search_worker`]: the separate Claude run that searches, started by the supervisor;
//! * [`image`]: screenshots scaled and encoded for the model;
//! * [`memory`]: what it knows about the user across conversations, whichever provider
//!   answers, and the rules that keep a fooled model from writing it.
//!
//! It owns talking to models, showing them the desktop and offering them its actions. It does
//! not own carrying those out (the supervisor decides and logs, the compositor acts; see
//! [`trellis_proto::ai_actions`]) or any UI beyond the `trellis-ai` command: the shell's chat
//! panel (`trellis-shell --chat`) runs `trellis-ai ask --events` and shows and speaks the
//! stream (docs/ARCHITECTURE.md §3.4). Privacy Blackout stops every provider, before it starts
//! and while it answers.

pub mod action_log;
pub mod action_tools;
pub mod chain;
pub mod claude;
pub mod claude_sign_in;
pub mod conjure_cli;
pub mod conjure_tools;
pub mod conversations;
pub mod desktop;
pub mod desktop_client;
pub mod events;
pub mod folder_consent;
pub mod gemini;
pub mod guard;
pub mod image;
pub mod local;
pub mod mcp_config;
pub mod mcp_server;
pub mod memory;
pub mod outside;
pub mod provider;
pub mod run;
pub mod search_worker;
pub mod settings;
pub mod shields;
pub mod terminal;
pub mod watch;
pub mod web_tool;
pub mod workshop;
