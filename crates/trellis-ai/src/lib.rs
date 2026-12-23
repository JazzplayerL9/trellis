//! Trellis's AI loop: Claude as the desktop's brain.
//!
//! * [`mcp_server`]: the desktop served to the model over MCP (`trellis-desktop-mcp`);
//! * [`desktop`]: the live desktop behind it (supervisor state, compositor captures);
//! * [`brain`]: how Claude Code is run headless with that server attached;
//! * [`run`]: one exchange, streamed as events, continuing a remembered conversation;
//! * [`image`]: screenshots scaled and encoded for the model.
//!
//! `trellis-ai ask "what am I looking at?"` is the first user of all of it; the shell's chat
//! panel and voice come next (docs/ARCHITECTURE.md §3.4).

pub mod brain;
pub mod desktop;
pub mod image;
pub mod mcp_server;
pub mod run;
