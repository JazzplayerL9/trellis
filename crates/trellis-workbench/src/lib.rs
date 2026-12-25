//! # trellis-workbench
//!
//! The tools of a **workshop chat**: a conversation in which the AI works on one project folder
//! and has nothing else, neither the web nor the desktop.
//!
//! `trellis-workbench-mcp` is an MCP server that `trellis-ai ask --workshop FOLDER` gives to the
//! AI as its only server. It decides about every call.
//!
//! * [`project`]: which folders can be a project;
//! * [`confined`]: files reached through one directory handle that cannot be left;
//! * [`trust`]: which of them the user has to agree to first;
//! * [`names`]: what is kept from the AI inside the folder;
//! * [`runnable`]: new files that other programs would run by themselves;
//! * [`files`]: the file tools;
//! * [`change`]: what a new version changes, for the card;
//! * [`kept`]: copies of what was replaced or deleted;
//! * [`solidcraft`]: the CAD program in a sandbox;
//! * [`written`]: which files the AI wrote;
//! * [`printers`]: the user's 3D printers, through `trellis-printer-link`;
//! * [`approval`]: asking the user, and what an approval is good for;
//! * [`gateway`]: the list of tools and the decision about a call;
//! * [`guard`]: Privacy Blackout and the lock;
//! * [`parent`]: the end of the program that started the server;
//! * [`mod@serve`]: MCP on stdio.
//!
//! It does **not** own the conversation (`trellis-ai`), the approval cards (`trellis-shell` and
//! `trellis-supervisor`), or the background fixes of `trellis-workshop`, which share only the
//! word.
//!
//! The threats, the tool lists and what is not covered are in
//! `docs/research/workshop-chats.md` and `docs/research/workshop-printers.md`.
//!
//! ## Research notes (AGENTS.md Rule #5)
//! * **Flatpak document portal** (LGPL-2.1-or-later, behaviour only): a confined program gets
//!   single files, carried by something trusted, instead of a folder.
//! * **`openat2(2)`**: see [`confined`].
//! * **MCP specification, *Tools***: a server's annotations are hints and decide nothing here.

use std::path::PathBuf;

pub mod approval;
pub mod change;
pub mod confined;
pub mod files;
pub mod gateway;
pub mod guard;
pub mod kept;
pub mod names;
pub mod parent;
pub mod printers;
pub mod project;
pub mod runnable;
pub mod serve;
pub mod solidcraft;
pub mod trust;
pub mod written;

pub use approval::{Cards, NoCards};
pub use gateway::Gateway;
pub use guard::Guard;
pub use kept::Kept;
pub use parent::Parent;
pub use project::{Project, Surroundings};
pub use serve::{SERVER_NAME, serve};

use trellis_mcp::McpLauncher;
use trellis_mcp::config::{McpConfig, ServerConfig};

/// The `SolidCraft` entry of the user's `mcp.toml`, or of the file at `path`. No file, or no
/// entry with `workshop = "solidcraft"`, means a workshop chat without it.
///
/// # Errors
/// A sentence if the file is invalid.
pub fn cad_server(path: Option<PathBuf>) -> Result<Option<ServerConfig>, String> {
    let Some(path) = path.or_else(trellis_mcp::config::default_config_path) else {
        return Ok(None);
    };
    let config = McpConfig::load(&path).map_err(|e| e.to_string())?;
    solidcraft::configured(&config)
}

/// The tools a workshop chat offers, with `SolidCraft`'s if `cad` is there.
#[must_use]
pub fn tool_names(cad: Option<&ServerConfig>) -> Vec<String> {
    let files = files::TOOLS.iter().map(|&name| name.to_owned());
    files
        .chain(cad.map(solidcraft::tool_names).unwrap_or_default())
        .collect()
}

/// Starts `SolidCraft` from the installed programs, held to [`solidcraft::limits`].
///
/// # Errors
/// A sentence if they cannot be found.
pub fn cad_launcher() -> Result<McpLauncher, String> {
    McpLauncher::installed()
        .map(|launcher| launcher.with_limits(solidcraft::limits()))
        .map_err(|e| e.to_string())
}

/// Starts `project`'s next conversation with an empty design; the old one is kept once
/// ([`solidcraft::put_design_away`]).
///
/// # Errors
/// A sentence if the design is in use or cannot be moved.
pub fn start_afresh(project: &Project) -> Result<(), String> {
    solidcraft::put_design_away(&cad_launcher()?, project)
}
