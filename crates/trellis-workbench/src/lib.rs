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
//! * [`names`]: what is kept from the AI inside the folder;
//! * [`files`]: the file tools;
//! * [`approval`]: asking the user, and what an approval is good for;
//! * [`gateway`]: the list of tools and the decision about a call;
//! * [`guard`]: Privacy Blackout and the lock;
//! * [`serve`]: MCP on stdio.
//!
//! It does **not** own the conversation (`trellis-ai`), the approval cards (`trellis-shell` and
//! `trellis-supervisor`), or the background fixes of `trellis-workshop`, which share only the
//! word.
//!
//! The threats, the tool lists and what is not covered are in
//! `docs/research/workshop-chats.md`.
//!
//! ## Research notes (AGENTS.md Rule #5)
//! * **Flatpak document portal** (LGPL-2.1-or-later, behaviour only): a confined program gets
//!   single files, carried by something trusted, instead of a folder.
//! * **`openat2(2)`**: see [`confined`].
//! * **MCP specification, *Tools***: a server's annotations are hints and decide nothing here.

pub mod approval;
pub mod confined;
pub mod files;
pub mod gateway;
pub mod guard;
pub mod names;
pub mod project;
pub mod serve;

pub use approval::NoCards;
pub use gateway::Gateway;
pub use guard::Guard;
pub use project::{Project, Surroundings};
pub use serve::{SERVER_NAME, serve};

/// The tools a workshop chat offers.
#[must_use]
pub fn tool_names() -> Vec<String> {
    files::TOOLS.iter().map(|&name| name.to_owned()).collect()
}
