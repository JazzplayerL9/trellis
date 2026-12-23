//! `mcp.toml`: which MCP servers exist, what each may touch, and which of its tools a model
//! may run unasked.
//!
//! ```toml
//! [servers.notes]
//! command = "/usr/bin/notes-mcp"      # absolute, or a name found on the sandbox PATH
//! args = ["--stdio"]
//! network = "denied"                  # or "allowed"
//! read_exec = ["/opt/notes"]          # extra read+execute grants (beyond /usr, /lib, ...)
//! read_only = ["/srv/notes"]          # extra read-only grants
//! env = ["NOTES_API_KEY"]             # environment variables passed through by name
//! privacy = "ai_only"                 # or "local_ui": may also feed status-bar widgets
//!
//! [servers.notes.tools]
//! delete_note = "deny"                # "allow" | "confirm" | "deny"
//! search = "allow"
//! ```
//!
//! Every server runs inside `trellis-sandbox` with its own scratch directory as `HOME`, so the
//! grants above are the whole of what it can see. Grants inside the user's home directory
//! other than the scratch root are refused by the sandbox policy itself.
//!
//! # Tool policy
//! An explicit `[servers.<name>.tools]` entry wins. Otherwise a tool that declares
//! `readOnlyHint: true` defaults to [`ToolDecision::Allow`] and anything else to
//! [`ToolDecision::Confirm`] (ARCHITECTURE.md §3.5.4: read-only is Tier 0, mutating is Tier 2).
//! The hint comes from the server, which is not trusted, so it can only ever *raise* a tool to
//! "allow" by default; the user's table always overrides it.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use trellis_sandbox::NetworkAccess;

use crate::McpError;
use crate::protocol::Tool;

/// The file name inside the Trellis config directory.
pub const CONFIG_FILE_NAME: &str = "mcp.toml";

/// Longest server name. The scratch directory is `mcp-<name>`, which keeps it within the
/// supervisor's 64-byte helper-name limit.
pub const MAX_SERVER_NAME_LEN: usize = 48;

/// Whether a tool may run without asking.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolDecision {
    /// Run when the model asks (Tier 0).
    Allow,
    /// Ask the user each time (Tier 2).
    Confirm,
    /// Never run, and do not offer it to the model.
    Deny,
}

/// Where a server's data may flow (ARCHITECTURE.md §3.5.3).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PrivacyScope {
    /// Only the AI sees this server; it stops completely during Privacy Blackout.
    #[default]
    AiOnly,
    /// Local UI (widgets, status bar) may also show its resources.
    LocalUi,
}

const fn default_true() -> bool {
    true
}

const fn network_denied() -> NetworkAccess {
    NetworkAccess::Denied
}

/// One `[servers.<name>]` table.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServerConfig {
    /// The program to run.
    pub command: PathBuf,
    /// Its arguments.
    #[serde(default)]
    pub args: Vec<String>,
    /// Network access (`"denied"` unless set).
    #[serde(default = "network_denied", with = "network_serde")]
    pub network: NetworkAccess,
    /// Extra read+execute grants.
    #[serde(default)]
    pub read_exec: Vec<PathBuf>,
    /// Extra read-only grants.
    #[serde(default)]
    pub read_only: Vec<PathBuf>,
    /// Environment variable names passed through.
    #[serde(default)]
    pub env: Vec<String>,
    /// Data-flow scope.
    #[serde(default)]
    pub privacy: PrivacyScope,
    /// Set `false` to keep the entry without running it.
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Per-tool overrides.
    #[serde(default)]
    pub tools: BTreeMap<String, ToolDecision>,
}

mod network_serde {
    use serde::{Deserialize, Deserializer};
    use trellis_sandbox::NetworkAccess;

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<NetworkAccess, D::Error> {
        let text = String::deserialize(d)?;
        NetworkAccess::parse(&text).ok_or_else(|| {
            serde::de::Error::custom(format!(
                "network must be \"denied\" or \"allowed\", not {text:?}"
            ))
        })
    }
}

/// The whole `mcp.toml`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct McpConfig {
    /// Servers by name.
    #[serde(default)]
    pub servers: BTreeMap<String, ServerConfig>,
}

impl McpConfig {
    /// Parses and validates `mcp.toml` text.
    ///
    /// # Errors
    /// Returns [`McpError::Config`] for invalid TOML, unknown keys, bad server names,
    /// relative grant paths, or environment names the sandbox would refuse.
    pub fn parse(text: &str) -> Result<Self, McpError> {
        let config: Self = toml::from_str(text).map_err(|e| McpError::Config(e.to_string()))?;
        for (name, server) in &config.servers {
            if !valid_server_name(name) {
                return Err(McpError::Config(format!(
                    "server name {name:?} must be 1-{MAX_SERVER_NAME_LEN} lowercase letters, digits or '-', starting with a letter or digit"
                )));
            }
            for path in server.read_exec.iter().chain(&server.read_only) {
                if !path.is_absolute() {
                    return Err(McpError::Config(format!(
                        "servers.{name}: grant {} must be an absolute path",
                        path.display()
                    )));
                }
            }
            if server.command.as_os_str().is_empty() {
                return Err(McpError::Config(format!(
                    "servers.{name}: command is empty"
                )));
            }
            if let Some(bad) = server
                .env
                .iter()
                .find(|e| !trellis_sandbox::args::env_name_allowed(e))
            {
                return Err(McpError::Config(format!(
                    "servers.{name}: environment variable {bad:?} cannot be passed into a sandbox"
                )));
            }
        }
        Ok(config)
    }

    /// Loads `path`; a missing file is an empty configuration.
    ///
    /// # Errors
    /// Returns [`McpError::Config`] for an unreadable or invalid file.
    pub fn load(path: &Path) -> Result<Self, McpError> {
        match std::fs::read_to_string(path) {
            Ok(text) => {
                Self::parse(&text).map_err(|e| McpError::Config(format!("{}: {e}", path.display())))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(McpError::Config(format!("{}: {e}", path.display()))),
        }
    }

    /// The enabled server called `name`.
    ///
    /// # Errors
    /// Returns [`McpError::UnknownServer`] if there is none or it is disabled.
    pub fn server(&self, name: &str) -> Result<&ServerConfig, McpError> {
        self.servers
            .get(name)
            .filter(|s| s.enabled)
            .ok_or_else(|| McpError::UnknownServer(name.to_owned()))
    }
}

/// `$XDG_CONFIG_HOME/trellis/mcp.toml`, else `$HOME/.config/trellis/mcp.toml`.
#[must_use]
pub fn default_config_path() -> Option<PathBuf> {
    config_path_from(
        std::env::var_os("XDG_CONFIG_HOME"),
        std::env::var_os("HOME"),
    )
}

/// [`default_config_path`] from explicit values: a relative `XDG_CONFIG_HOME` is ignored, as
/// the XDG Base Directory specification requires.
#[must_use]
pub fn config_path_from(
    xdg_config_home: Option<std::ffi::OsString>,
    home: Option<std::ffi::OsString>,
) -> Option<PathBuf> {
    let base = xdg_config_home
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| home.map(|h| PathBuf::from(h).join(".config")))?;
    Some(base.join("trellis").join(CONFIG_FILE_NAME))
}

/// Whether `name` is a valid server name.
#[must_use]
pub fn valid_server_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= MAX_SERVER_NAME_LEN
        && bytes
            .first()
            .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        && bytes
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
}

/// The policy for `tool` on `server` (see the module docs).
#[must_use]
pub fn tool_decision(server: &ServerConfig, tool: &Tool) -> ToolDecision {
    if let Some(explicit) = server.tools.get(&tool.name) {
        return *explicit;
    }
    let read_only = tool
        .annotations
        .as_ref()
        .and_then(|a| a.read_only_hint)
        .unwrap_or(false);
    if read_only {
        ToolDecision::Allow
    } else {
        ToolDecision::Confirm
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::ToolAnnotations;
    use serde_json::json;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const SAMPLE: &str = r#"
        [servers.notes]
        command = "/usr/bin/notes-mcp"
        args = ["--stdio"]
        network = "allowed"
        read_exec = ["/opt/notes"]
        read_only = ["/srv/notes"]
        env = ["NOTES_API_KEY"]
        privacy = "local_ui"
        [servers.notes.tools]
        delete_note = "deny"
        search = "allow"

        [servers.off]
        command = "x"
        enabled = false
    "#;

    fn tool(name: &str, read_only: Option<bool>) -> Tool {
        Tool {
            name: name.into(),
            title: None,
            description: None,
            input_schema: json!({"type": "object"}),
            annotations: read_only.map(|r| ToolAnnotations {
                read_only_hint: Some(r),
                ..ToolAnnotations::default()
            }),
        }
    }

    #[test]
    fn sample_config_parses() -> TestResult {
        let config = McpConfig::parse(SAMPLE)?;
        let notes = config.server("notes")?;
        assert_eq!(notes.command, PathBuf::from("/usr/bin/notes-mcp"));
        assert_eq!(notes.network, NetworkAccess::Allowed);
        assert_eq!(notes.privacy, PrivacyScope::LocalUi);
        assert_eq!(notes.env, ["NOTES_API_KEY"]);
        assert!(matches!(
            config.server("off"),
            Err(McpError::UnknownServer(_))
        ));
        assert!(matches!(
            config.server("nope"),
            Err(McpError::UnknownServer(_))
        ));
        let minimal = McpConfig::parse("[servers.a]\ncommand = \"a\"\n")?;
        let a = minimal.server("a")?;
        assert_eq!(a.network, NetworkAccess::Denied);
        assert_eq!(a.privacy, PrivacyScope::AiOnly);
        assert!(a.enabled);
        Ok(())
    }

    #[test]
    fn invalid_configs_are_refused() {
        for bad in [
            "[servers.a]\ncommand = \"a\"\nnetwrok = \"allowed\"\n",
            "[servers.a]\ncommand = \"a\"\nnetwork = \"sometimes\"\n",
            "[servers.Caps]\ncommand = \"a\"\n",
            "[servers.-a]\ncommand = \"a\"\n",
            "[servers.a]\ncommand = \"\"\n",
            "[servers.a]\ncommand = \"a\"\nread_only = [\"relative/path\"]\n",
            "[servers.a]\ncommand = \"a\"\nenv = [\"LD_PRELOAD\"]\n",
            "[servers.a]\ncommand = \"a\"\nenv = [\"HOME\"]\n",
            "[servers.a]\ncommand = \"a\"\n[servers.a.tools]\nx = \"maybe\"\n",
            "[server.a]\ncommand = \"a\"\n",
        ] {
            assert!(McpConfig::parse(bad).is_err(), "accepted {bad:?}");
        }
        assert!(
            McpConfig::parse(&format!(
                "[servers.{}]\ncommand = \"a\"\n",
                "a".repeat(MAX_SERVER_NAME_LEN + 1)
            ))
            .is_err()
        );
    }

    #[test]
    fn missing_file_is_empty_but_unreadable_is_an_error() -> TestResult {
        let dir = std::env::temp_dir().join(format!("trellis-mcp-config-{}", std::process::id()));
        std::fs::create_dir_all(&dir)?;
        assert_eq!(
            McpConfig::load(&dir.join("absent.toml"))?,
            McpConfig::default()
        );
        // A directory where the file should be cannot be read.
        assert!(McpConfig::load(&dir).is_err());
        std::fs::remove_dir_all(&dir)?;
        Ok(())
    }

    #[test]
    fn tool_policy_defaults_follow_hints_and_overrides_win() -> TestResult {
        let config = McpConfig::parse(SAMPLE)?;
        let notes = config.server("notes")?;
        assert_eq!(
            tool_decision(notes, &tool("search", Some(false))),
            ToolDecision::Allow
        );
        assert_eq!(
            tool_decision(notes, &tool("delete_note", Some(true))),
            ToolDecision::Deny
        );
        assert_eq!(
            tool_decision(notes, &tool("list", Some(true))),
            ToolDecision::Allow
        );
        assert_eq!(
            tool_decision(notes, &tool("write", Some(false))),
            ToolDecision::Confirm
        );
        assert_eq!(
            tool_decision(notes, &tool("write", None)),
            ToolDecision::Confirm
        );
        Ok(())
    }

    #[test]
    fn config_path_follows_xdg() {
        let p = |x: Option<&str>, h: Option<&str>| {
            config_path_from(x.map(Into::into), h.map(Into::into))
        };
        assert_eq!(
            p(Some("/x"), Some("/h")),
            Some(PathBuf::from("/x/trellis/mcp.toml"))
        );
        assert_eq!(
            p(Some("rel"), Some("/h")),
            Some(PathBuf::from("/h/.config/trellis/mcp.toml"))
        );
        assert_eq!(
            p(None, Some("/h")),
            Some(PathBuf::from("/h/.config/trellis/mcp.toml"))
        );
        assert_eq!(p(None, None), None);
    }

    #[test]
    fn server_names_are_slugs() {
        for good in ["a", "0", "git-hub", &"a".repeat(MAX_SERVER_NAME_LEN)] {
            assert!(valid_server_name(good), "{good}");
        }
        for bad in ["", "-a", "A", "a_b", "a.b", "a/b", "é"] {
            assert!(!valid_server_name(bad), "{bad}");
        }
    }
}
