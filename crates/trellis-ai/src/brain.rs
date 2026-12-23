//! The brain: Claude Code, run headless, with the desktop attached as an MCP server.
//!
//! # Why Claude Code and not the Messages API directly
//! The user's machine has a Claude subscription through Claude Code and no API key, and
//! Claude Code already brings the agent loop, tool permissions, session persistence and
//! image handling. `trellis-ai` therefore drives `claude --print` the way the workshop's
//! worker does (`trellis-workshop`'s `worker.rs`), with `--output-format stream-json` so text
//! and tool calls arrive as they happen (Claude Code CLI reference: `--print`,
//! `--output-format stream-json` needs `--verbose`, `--mcp-config`, `--strict-mcp-config`,
//! `--resume`). A direct API provider and a local llama.cpp fallback can sit behind the same
//! [`BrainEvent`] stream later.
//!
//! # What the brain may do
//! Only the `trellis` MCP server is loaded (`--strict-mcp-config` ignores the user's other
//! servers), and the allow list names its read-only tools plus read-only file and web tools.
//! Shell and file-editing tools are disallowed outright: in `--print` mode anything not
//! allowed is denied rather than prompted, and naming them in `--disallowedTools` makes that
//! explicit and robust to future defaults.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::mcp_server::SERVER_NAME;

/// Tools the brain may use without asking: the desktop's read-only tools and read-only file
/// and web tools.
pub const DEFAULT_ALLOWED_TOOLS: &[&str] = &[
    "mcp__trellis__desktop_state",
    "mcp__trellis__screenshot",
    "Read",
    "Glob",
    "Grep",
    "WebSearch",
    "WebFetch",
];

/// Tools the brain never gets, whatever the allow list says.
pub const DISALLOWED_TOOLS: &[&str] = &["Bash", "Edit", "Write", "NotebookEdit"];

/// Appended to Claude Code's system prompt.
pub const SYSTEM_PROMPT: &str = "You are the brain of the user's Trellis desktop (a Wayland \
desktop they are building), talking to them through `trellis-ai`. When a question is about \
what they are doing or looking at, call the trellis desktop_state tool and, if it helps, the \
screenshot tool, instead of guessing. Keep replies short and plain: they appear in a small \
panel and may be read aloud. You can see the desktop but cannot act on it yet (focus, \
launch, type, move windows); if asked to, say so plainly and say what you would do.";

/// How to run the brain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrainConfig {
    /// The `claude` executable.
    pub claude: PathBuf,
    /// The `trellis-desktop-mcp` executable.
    pub desktop_mcp: PathBuf,
    /// Arguments for `trellis-desktop-mcp` (its sockets).
    pub desktop_mcp_args: Vec<String>,
    /// Model alias or id, or `None` for Claude Code's default.
    pub model: Option<String>,
    /// Tools allowed without asking.
    pub allowed_tools: Vec<String>,
}

impl BrainConfig {
    /// The defaults with these executables.
    #[must_use]
    pub fn new(claude: PathBuf, desktop_mcp: PathBuf) -> Self {
        Self {
            claude,
            desktop_mcp,
            desktop_mcp_args: Vec::new(),
            model: None,
            allowed_tools: DEFAULT_ALLOWED_TOOLS
                .iter()
                .map(|t| (*t).to_owned())
                .collect(),
        }
    }
}

/// The `--mcp-config` JSON that loads only the desktop server.
#[must_use]
pub fn mcp_config(desktop_mcp: &Path, args: &[String]) -> String {
    json!({
        "mcpServers": {
            SERVER_NAME: {
                "type": "stdio",
                "command": desktop_mcp,
                "args": args,
            }
        }
    })
    .to_string()
}

/// Arguments for `claude`. The prompt goes on stdin, so no user text is ever parsed as a flag.
#[must_use]
pub fn claude_args(config: &BrainConfig, resume: Option<&str>) -> Vec<OsString> {
    let mut args: Vec<OsString> = vec![
        "--print".into(),
        "--output-format".into(),
        "stream-json".into(),
        "--verbose".into(),
        "--mcp-config".into(),
        mcp_config(&config.desktop_mcp, &config.desktop_mcp_args).into(),
        "--strict-mcp-config".into(),
        "--allowedTools".into(),
        config.allowed_tools.join(",").into(),
        "--disallowedTools".into(),
        DISALLOWED_TOOLS.join(",").into(),
        "--append-system-prompt".into(),
        SYSTEM_PROMPT.into(),
    ];
    if let Some(session) = resume {
        args.extend(["--resume".into(), session.into()]);
    }
    if let Some(model) = &config.model {
        args.extend(["--model".into(), model.into()]);
    }
    args
}

/// Something the brain did, in order.
#[derive(Debug, Clone, PartialEq)]
pub enum BrainEvent {
    /// The session started (or resumed) with this id.
    Started {
        /// Claude Code's session id, for `--resume` next time.
        session_id: String,
    },
    /// Reply text.
    Text(String),
    /// It called a tool.
    ToolUse {
        /// The tool's name (`mcp__trellis__screenshot`).
        name: String,
        /// Its arguments.
        input: Value,
    },
    /// It finished.
    Done {
        /// The session id, for `--resume`.
        session_id: Option<String>,
        /// Whether the run failed.
        is_error: bool,
        /// The final reply, or the failure.
        result: String,
        /// What the run cost, when reported.
        cost_usd: Option<f64>,
    },
}

/// The events in one line of `stream-json` output. Lines it does not understand (hooks,
/// partial messages, tool results, rate-limit notices) yield nothing.
#[must_use]
pub fn parse_line(line: &str) -> Vec<BrainEvent> {
    let Ok(value) = serde_json::from_str::<Value>(line.trim()) else {
        return Vec::new();
    };
    let str_at = |pointer: &str| {
        value
            .pointer(pointer)
            .and_then(Value::as_str)
            .map(str::to_owned)
    };
    match value.get("type").and_then(Value::as_str) {
        Some("system") if str_at("/subtype").as_deref() == Some("init") => str_at("/session_id")
            .map(|session_id| BrainEvent::Started { session_id })
            .into_iter()
            .collect(),
        Some("assistant") => value
            .pointer("/message/content")
            .and_then(Value::as_array)
            .map(|blocks| blocks.iter().filter_map(content_event).collect())
            .unwrap_or_default(),
        Some("result") => vec![BrainEvent::Done {
            session_id: str_at("/session_id"),
            is_error: value
                .get("is_error")
                .and_then(Value::as_bool)
                .unwrap_or(false)
                || str_at("/subtype").is_some_and(|s| s != "success"),
            result: str_at("/result").unwrap_or_default(),
            cost_usd: value.get("total_cost_usd").and_then(Value::as_f64),
        }],
        _ => Vec::new(),
    }
}

fn content_event(block: &Value) -> Option<BrainEvent> {
    match block.get("type").and_then(Value::as_str)? {
        "text" => {
            let text = block.get("text").and_then(Value::as_str)?;
            (!text.is_empty()).then(|| BrainEvent::Text(text.to_owned()))
        }
        "tool_use" => Some(BrainEvent::ToolUse {
            name: block.get("name").and_then(Value::as_str)?.to_owned(),
            input: block.get("input").cloned().unwrap_or(Value::Null),
        }),
        _ => None,
    }
}

/// A short human label for a tool call (`screenshot of window 4`).
#[must_use]
pub fn describe_tool(name: &str, input: &Value) -> String {
    let short = name
        .strip_prefix(&format!("mcp__{SERVER_NAME}__"))
        .unwrap_or(name);
    match (short, input.get("window_id").and_then(Value::as_u64)) {
        ("screenshot", Some(id)) => format!("screenshot of window {id}"),
        ("screenshot", None) => "screenshot of the screen".to_owned(),
        ("desktop_state", _) => "looking at the desktop".to_owned(),
        _ => short.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args_of(config: &BrainConfig, resume: Option<&str>) -> Vec<String> {
        claude_args(config, resume)
            .into_iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect()
    }

    fn after<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
        let at = args.iter().position(|a| a == flag)?;
        args.get(at + 1).map(String::as_str)
    }

    #[test]
    fn claude_gets_only_the_desktop_server_and_read_only_tools() -> Result<(), String> {
        let mut config = BrainConfig::new("claude".into(), "/usr/bin/trellis-desktop-mcp".into());
        config.desktop_mcp_args = vec!["--capture-socket".into(), "/run/x".into()];
        let args = args_of(&config, None);
        assert!(args.contains(&"--strict-mcp-config".to_owned()));
        assert_eq!(after(&args, "--output-format"), Some("stream-json"));
        assert!(
            args.contains(&"--verbose".to_owned()),
            "stream-json needs --verbose"
        );
        let mcp: Value = serde_json::from_str(after(&args, "--mcp-config").ok_or("no mcp")?)
            .map_err(|e| e.to_string())?;
        assert_eq!(
            mcp.pointer("/mcpServers/trellis/command"),
            Some(&json!("/usr/bin/trellis-desktop-mcp"))
        );
        assert_eq!(
            mcp.pointer("/mcpServers/trellis/args"),
            Some(&json!(["--capture-socket", "/run/x"]))
        );
        let allowed = after(&args, "--allowedTools").ok_or("no allow list")?;
        assert!(allowed.contains("mcp__trellis__screenshot"));
        assert!(!allowed.contains("Bash") && !allowed.contains("Edit"));
        assert_eq!(
            after(&args, "--disallowedTools"),
            Some("Bash,Edit,Write,NotebookEdit")
        );
        assert_eq!(after(&args, "--resume"), None);
        assert_eq!(after(&args, "--model"), None);

        config.model = Some("opus".into());
        let args = args_of(&config, Some("abc"));
        assert_eq!(after(&args, "--resume"), Some("abc"));
        assert_eq!(after(&args, "--model"), Some("opus"));
        Ok(())
    }

    #[test]
    fn stream_lines_become_events() {
        assert_eq!(
            parse_line(r#"{"type":"system","subtype":"init","session_id":"s1","tools":[]}"#),
            [BrainEvent::Started {
                session_id: "s1".into()
            }]
        );
        assert_eq!(
            parse_line(
                r#"{"type":"assistant","message":{"content":[{"type":"text","text":"Looking."},{"type":"tool_use","id":"t","name":"mcp__trellis__screenshot","input":{"window_id":4}}]}}"#
            ),
            [
                BrainEvent::Text("Looking.".into()),
                BrainEvent::ToolUse {
                    name: "mcp__trellis__screenshot".into(),
                    input: json!({ "window_id": 4 })
                }
            ]
        );
        assert_eq!(
            parse_line(
                r#"{"type":"result","subtype":"success","is_error":false,"result":"Done.","session_id":"s1","total_cost_usd":0.01}"#
            ),
            [BrainEvent::Done {
                session_id: Some("s1".into()),
                is_error: false,
                result: "Done.".into(),
                cost_usd: Some(0.01)
            }]
        );
        assert_eq!(
            parse_line(r#"{"type":"result","subtype":"error_max_turns","session_id":"s1"}"#),
            [BrainEvent::Done {
                session_id: Some("s1".into()),
                is_error: true,
                result: String::new(),
                cost_usd: None
            }]
        );
        assert_eq!(
            parse_line(r#"{"type":"user","message":{"content":[]}}"#),
            []
        );
        assert_eq!(parse_line("not json"), []);
    }

    #[test]
    fn tool_calls_get_human_labels() {
        assert_eq!(
            describe_tool("mcp__trellis__screenshot", &json!({ "window_id": 4 })),
            "screenshot of window 4"
        );
        assert_eq!(
            describe_tool("mcp__trellis__desktop_state", &json!({})),
            "looking at the desktop"
        );
        assert_eq!(describe_tool("WebSearch", &json!({})), "WebSearch");
    }
}
