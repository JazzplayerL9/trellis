//! The `--mcp-config` that has Claude Code load only one server.
//!
//! It is JSON on the command line, which every program can read. While a question can lead to
//! something the user decides about it holds the chat panel's token as well
//! ([`ServerEntry::question`]), so then it is a file only the user can read, in
//! `$XDG_RUNTIME_DIR/trellis`, for as long as the run lasts. One left behind by a run that was
//! killed goes with the next; its token is worth nothing by then, since the panel ends the
//! question first.
//!
//! # Research
//! - **Claude Code CLI reference**: `--mcp-config` takes JSON strings and files alike; a stdio
//!   server's `env` object is set in that server's environment.

use std::ffi::{OsStr, OsString};
use std::io::{self, Write as _};
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};

use serde_json::json;
use trellis_proto::confirm::QUESTION_ENV;
use trellis_proto::runtime_paths::{ensure_private_dir, runtime_base_dir};

const PREFIX: &str = "ai-mcp-";
const SUFFIX: &str = ".json";

/// The one server Claude Code loads: the desktop's, or a workshop chat's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerEntry {
    /// What Claude Code calls it, and puts in the names of its tools.
    pub name: &'static str,
    /// The executable.
    pub program: PathBuf,
    /// Its arguments.
    pub args: Vec<String>,
    /// The chat panel's token for the question being answered; the server gets it in
    /// [`QUESTION_ENV`].
    pub question: Option<String>,
}

/// The value for `--mcp-config`. Dropping it removes its file.
#[derive(Debug)]
pub struct McpConfig {
    value: OsString,
    file: Option<PathBuf>,
}

impl McpConfig {
    /// The configuration for `server`.
    ///
    /// # Errors
    /// Any I/O error writing the file.
    pub fn new(server: &ServerEntry) -> io::Result<Self> {
        if server.question.is_some() {
            return Self::in_dir(server, &runtime_base_dir()?.join("trellis"));
        }
        Ok(Self {
            value: json_for(server).into(),
            file: None,
        })
    }

    fn in_dir(server: &ServerEntry, dir: &Path) -> io::Result<Self> {
        ensure_private_dir(dir)?;
        remove_stale(dir);
        let path = dir.join(format!("{PREFIX}{}{SUFFIX}", std::process::id()));
        // A process with this number that is gone.
        let _ = std::fs::remove_file(&path);
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)?;
        let config = Self {
            value: path.clone().into(),
            file: Some(path),
        };
        file.write_all(json_for(server).as_bytes())?;
        Ok(config)
    }

    /// What to put after `--mcp-config`.
    #[must_use]
    pub fn value(&self) -> &OsStr {
        &self.value
    }
}

impl Drop for McpConfig {
    fn drop(&mut self) {
        if let Some(file) = &self.file {
            let _ = std::fs::remove_file(file);
        }
    }
}

fn json_for(server: &ServerEntry) -> String {
    let mut entry = json!({
        "type": "stdio",
        "command": server.program,
        "args": server.args,
    });
    if let (Some(question), Some(entry)) = (&server.question, entry.as_object_mut()) {
        entry.insert("env".to_owned(), json!({ QUESTION_ENV: question }));
    }
    json!({ "mcpServers": { server.name: entry } }).to_string()
}

/// Removes the files of processes that no longer run.
fn remove_stale(dir: &Path) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = entry.file_name();
        let owner = name
            .to_str()
            .and_then(|name| name.strip_prefix(PREFIX)?.strip_suffix(SUFFIX))
            .and_then(|pid| pid.parse::<u32>().ok());
        if owner.is_some_and(|pid| !Path::new("/proc").join(pid.to_string()).exists()) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt as _;

    use super::*;

    #[test]
    fn a_token_is_only_in_a_private_file_that_goes_away() -> io::Result<()> {
        let dir = std::env::temp_dir().join(format!("trellis-mcp-config-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut server = ServerEntry {
            name: "trellis",
            program: "server".into(),
            args: Vec::new(),
            question: None,
        };
        let open = McpConfig::new(&server)?;
        assert!(open.file.is_none());
        assert!(!open.value().to_string_lossy().contains(QUESTION_ENV));

        server.question = Some("secret".to_owned());
        ensure_private_dir(&dir)?;
        // Larger than any process number.
        let stale = dir.join("ai-mcp-4294967295.json");
        let (alive, other) = (dir.join("ai-mcp-1.json"), dir.join("supervisor.sock"));
        for path in [&stale, &alive, &other] {
            std::fs::write(path, "")?;
        }
        let config = McpConfig::in_dir(&server, &dir)?;
        assert!(!stale.exists() && alive.exists() && other.exists());
        assert!(!config.value().to_string_lossy().contains("secret"));
        let path = PathBuf::from(config.value());
        assert!(std::fs::read_to_string(&path)?.contains(r#""env":{"TRELLIS_QUESTION":"secret"}"#));
        assert_eq!(
            std::fs::metadata(&path)?.permissions().mode() & 0o777,
            0o600
        );
        drop(config);
        assert!(!path.exists());
        std::fs::remove_dir_all(&dir)
    }
}
