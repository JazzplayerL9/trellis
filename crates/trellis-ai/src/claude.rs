//! The Claude provider: Claude Code, run headless, with the desktop attached as an MCP server.
//!
//! # Why Claude Code and not the Messages API directly
//! The user's machine has a Claude subscription through Claude Code and no API key, and
//! Claude Code already brings the agent loop, tool permissions, session persistence and
//! image handling. `trellis-ai` therefore drives `claude --print` the way the workshop's
//! worker does (`trellis-workshop`'s `worker.rs`), with `--output-format stream-json` so text
//! and tool calls arrive as they happen (Claude Code CLI reference: `--print`,
//! `--output-format stream-json` needs `--verbose`, `--include-partial-messages` adds the
//! text as it is generated in `stream_event` lines, `--mcp-config`, `--strict-mcp-config`,
//! `--resume`).
//!
//! # What the brain may do
//! Only the `trellis` MCP server is loaded (`--strict-mcp-config` ignores the user's other
//! servers), and the allow list names only its read-only tools. All of Claude Code's own tools
//! are off ([`ISOLATION_ARGS`]). Checked on 2026-12-23 with the real CLI (2.1.357, empty MCP
//! config): its `init` event listed 23 built-in tools before these flags and none with them,
//! and it still signed in and answered.
//!
//! # Unavailable vs failed
//! A missing `claude` program, or a run that ends before saying anything with a sign-in or
//! usage-limit message ("Invalid API key · Please run /login", "usage limit reached"), is
//! unavailable, so the chain may try the next provider; see [`crate::chain`].

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::mcp_server::SERVER_NAME;
use crate::provider::{
    AiProvider, BrainEvent, DesktopServer, Outcome, Provider, ProviderError, SYSTEM_PROMPT,
    SessionStore,
};
use crate::run::{ProcessRun, ask_resuming, no_result, outcome_of, stream_process};
use crate::watch::Watch;

/// Tools the brain may use: the desktop's read-only tools, nothing else.
///
/// File reading plus any way of sending text out (a fetched URL, a search query) would let
/// text on the screen steer the model into leaking a private file.
pub const DEFAULT_ALLOWED_TOOLS: &[&str] =
    &["mcp__trellis__desktop_state", "mcp__trellis__screenshot"];

/// Flags that keep everything but the desktop server out.
///
/// `--allowedTools` alone only decides what runs without asking, and the user's own settings
/// could allow more:
/// * `--strict-mcp-config`: no other MCP servers;
/// * `--setting-sources ""`: no user, project or local settings (permission rules, hooks,
///   plugins, `model`); sign-in is not a setting and still works;
/// * `--settings`: hooks and the built-in artifacts server off;
/// * `--tools ""`: no built-in tools (MCP tools are unaffected);
/// * `--permission-mode dontAsk`: whatever is not allowed is refused.
///
/// Source: the CLI reference (`code.claude.com/docs/en/cli-reference`), Claude Code 2.1.357.
pub const ISOLATION_ARGS: &[&str] = &[
    "--strict-mcp-config",
    "--setting-sources",
    "",
    "--settings",
    r#"{"disableAllHooks":true,"enableArtifact":false}"#,
    "--tools",
    "",
    "--permission-mode",
    "dontAsk",
    "--disable-slash-commands",
];

/// Built-in tools denied by name on top of [`ISOLATION_ARGS`], should a default change.
pub const DISALLOWED_TOOLS: &[&str] = &[
    "Bash",
    "Edit",
    "Write",
    "NotebookEdit",
    "Read",
    "Glob",
    "Grep",
    "WebFetch",
    "WebSearch",
    "Artifact",
];

/// How to run Claude Code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaudeProvider {
    /// The `claude` executable.
    pub claude: PathBuf,
    /// The desktop server it attaches.
    pub desktop: DesktopServer,
    /// Model alias or id, or `None` for Claude Code's default.
    pub model: Option<String>,
    /// Tools allowed without asking.
    pub allowed_tools: Vec<String>,
}

impl ClaudeProvider {
    /// The defaults with these executables.
    #[must_use]
    pub fn new(claude: PathBuf, desktop: DesktopServer) -> Self {
        Self {
            claude,
            desktop,
            model: None,
            allowed_tools: DEFAULT_ALLOWED_TOOLS
                .iter()
                .map(|t| (*t).to_owned())
                .collect(),
        }
    }

    /// Arguments for `claude`. The prompt goes on stdin, so no user text is ever parsed as a
    /// flag.
    #[must_use]
    pub fn args(&self, resume: Option<&str>) -> Vec<OsString> {
        let mut args: Vec<OsString> = vec![
            "--print".into(),
            "--output-format".into(),
            "stream-json".into(),
            "--verbose".into(),
            "--include-partial-messages".into(),
            "--mcp-config".into(),
            mcp_config(&self.desktop.program, &self.desktop.args).into(),
            "--allowedTools".into(),
            self.allowed_tools.join(",").into(),
            "--disallowedTools".into(),
            DISALLOWED_TOOLS.join(",").into(),
            "--append-system-prompt".into(),
            SYSTEM_PROMPT.into(),
        ];
        args.extend(ISOLATION_ARGS.iter().map(Into::into));
        if let Some(session) = resume {
            args.extend(["--resume".into(), session.into()]);
        }
        if let Some(model) = &self.model {
            args.extend(["--model".into(), model.into()]);
        }
        args
    }
}

impl Provider for ClaudeProvider {
    fn kind(&self) -> AiProvider {
        AiProvider::Claude
    }

    fn ask(
        &self,
        store: &SessionStore,
        prompt: &str,
        watch: &Watch,
        on_event: &mut dyn FnMut(&BrainEvent),
    ) -> Result<Outcome, ProviderError> {
        ask_resuming(store, self.kind(), watch, on_event, |resume, on_event| {
            let mut outcome = None;
            let run = ProcessRun {
                program: &self.claude,
                args: self.args(resume),
                cwd: store.dir(),
                stdin: prompt.as_bytes(),
            };
            let end = stream_process(&run, watch, |line| {
                for event in parse_line(line) {
                    on_event(&event);
                    outcome = outcome_of(&event).or(outcome.take());
                }
                Ok(())
            })?;
            outcome.ok_or_else(|| no_result("claude", &end))
        })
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

/// The events in one line of Claude Code's `stream-json` output. Lines it does not
/// understand (hooks, tool input pieces, tool results, rate-limit notices) yield nothing.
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
            .map(|session_id| BrainEvent::Started {
                provider: AiProvider::Claude,
                session_id,
            })
            .into_iter()
            .collect(),
        Some("assistant") => value
            .pointer("/message/content")
            .and_then(Value::as_array)
            .map(|blocks| blocks.iter().filter_map(content_event).collect())
            .unwrap_or_default(),
        // Raw API events, for the main conversation only; the complete block still follows in
        // an `assistant` line.
        Some("stream_event")
            if str_at("/event/type").as_deref() == Some("content_block_delta")
                && str_at("/event/delta/type").as_deref() == Some("text_delta") =>
        {
            str_at("/event/delta/text")
                .filter(|text| !text.is_empty())
                .map(BrainEvent::TextDelta)
                .into_iter()
                .collect()
        }
        Some("result") => vec![BrainEvent::Done {
            provider: AiProvider::Claude,
            session_id: str_at("/session_id"),
            is_error: value
                .get("is_error")
                .and_then(Value::as_bool)
                .unwrap_or(false)
                || str_at("/subtype").is_some_and(|s| s != "success"),
            // A run that never got to the model says why in `errors` instead.
            result: str_at("/result").unwrap_or_else(|| {
                value
                    .get("errors")
                    .and_then(Value::as_array)
                    .map(|errors| {
                        let texts: Vec<&str> = errors.iter().filter_map(Value::as_str).collect();
                        texts.join("; ")
                    })
                    .unwrap_or_default()
            }),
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

#[cfg(test)]
mod tests {
    use super::*;

    fn args_of(provider: &ClaudeProvider, resume: Option<&str>) -> Vec<String> {
        provider
            .args(resume)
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
        let mut provider = ClaudeProvider::new(
            "claude".into(),
            DesktopServer {
                program: "/usr/bin/trellis-desktop-mcp".into(),
                args: vec!["--capture-socket".into(), "/run/x".into()],
            },
        );
        let args = args_of(&provider, None);
        assert!(args.contains(&"--strict-mcp-config".to_owned()));
        assert_eq!(after(&args, "--output-format"), Some("stream-json"));
        assert!(
            args.contains(&"--verbose".to_owned()),
            "stream-json needs --verbose"
        );
        assert!(args.contains(&"--include-partial-messages".to_owned()));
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
        // Exactly the desktop's tools: no file or web tool may come back by default.
        assert_eq!(
            after(&args, "--allowedTools"),
            Some("mcp__trellis__desktop_state,mcp__trellis__screenshot")
        );
        assert_eq!(after(&args, "--tools"), Some(""));
        assert_eq!(after(&args, "--setting-sources"), Some(""));
        assert_eq!(after(&args, "--permission-mode"), Some("dontAsk"));
        assert_eq!(
            after(&args, "--disallowedTools"),
            Some("Bash,Edit,Write,NotebookEdit,Read,Glob,Grep,WebFetch,WebSearch,Artifact")
        );
        assert_eq!(after(&args, "--resume"), None);
        assert_eq!(after(&args, "--model"), None);

        provider.model = Some("opus".into());
        let args = args_of(&provider, Some("abc"));
        assert_eq!(after(&args, "--resume"), Some("abc"));
        assert_eq!(after(&args, "--model"), Some("opus"));
        Ok(())
    }

    #[test]
    fn stream_lines_become_events() {
        assert_eq!(
            parse_line(r#"{"type":"system","subtype":"init","session_id":"s1","tools":[]}"#),
            [BrainEvent::Started {
                provider: AiProvider::Claude,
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
        let delta = |kind: &str| {
            format!(
                r#"{{"type":"stream_event","event":{{"type":"content_block_delta","index":0,"delta":{{"type":"{kind}","text":"Loo"}}}}}}"#
            )
        };
        assert_eq!(
            parse_line(&delta("text_delta")),
            [BrainEvent::TextDelta("Loo".into())]
        );
        assert_eq!(parse_line(&delta("thinking_delta")), []);
        assert_eq!(
            parse_line(r#"{"type":"stream_event","event":{"type":"message_stop"}}"#),
            []
        );
        assert_eq!(
            parse_line(
                r#"{"type":"result","subtype":"success","is_error":false,"result":"Done.","session_id":"s1","total_cost_usd":0.01}"#
            ),
            [BrainEvent::Done {
                provider: AiProvider::Claude,
                session_id: Some("s1".into()),
                is_error: false,
                result: "Done.".into(),
                cost_usd: Some(0.01)
            }]
        );
        assert_eq!(
            parse_line(r#"{"type":"result","subtype":"error_max_turns","session_id":"s1"}"#),
            [BrainEvent::Done {
                provider: AiProvider::Claude,
                session_id: Some("s1".into()),
                is_error: true,
                result: String::new(),
                cost_usd: None
            }]
        );
        // As seen when resuming a conversation that does not exist.
        assert!(matches!(
            parse_line(r#"{"type":"result","subtype":"error_during_execution","is_error":true,"session_id":"s1","errors":["No conversation found with session ID: s1"]}"#).as_slice(),
            [BrainEvent::Done { is_error: true, result, .. }]
                if result == "No conversation found with session ID: s1"
        ));
        assert_eq!(
            parse_line(r#"{"type":"user","message":{"content":[]}}"#),
            []
        );
        assert_eq!(parse_line("not json"), []);
    }
}
