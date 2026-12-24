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
//! servers), and the allow list names its tools one by one, only those the user's
//! `[ai.actions]` allows. Claude Code's own tools are all off. Text on the screen can try to
//! steer the model, and reading files together with any way of sending text out (a fetched
//! URL, a search query, a published artifact) would let it leak a private file; even a search
//! query alone can carry what a screenshot showed. So neither is offered, by default or by
//! configuration.
//!
//! In a workshop chat ([`crate::workshop`]) the workshop's server takes the place of the
//! desktop's; everything else here is the same.
//!
//! `--allowedTools` only decides what runs without asking: it does not take tools away, and
//! the user's own settings can allow more. What closes the set is ([`ISOLATION_ARGS`]):
//! * `--tools ""`: no built-in tools (MCP tools are unaffected);
//! * `--setting-sources ""`: no user, project or local settings, so none of their permission
//!   rules, hooks or plugins. Sign-in is not a setting and still works. The user's `model`
//!   setting is not read either; `[ai.claude] model` replaces it;
//! * `--strict-mcp-config`: no other MCP servers. The docs exempt the built-in artifacts
//!   server, which `enableArtifact: false` turns off;
//! * `--permission-mode dontAsk`: anything not on the allow list is refused;
//! * `--disallowedTools`: names the dangerous tools once more, should a default change.
//!
//! Checked on 2026-12-23 against Claude Code 2.1.357 in a network namespace, with a mock API,
//! a made-up login, and settings that allowed `Read`, `Bash` and `WebFetch`, ran a hook and
//! added a server: without these flags the hook ran and 20 built-in tools were on; with them
//! only the desktop's tool was sent to the API and the login was still used. The flags are
//! described in the CLI reference (`code.claude.com/docs/en/cli-reference`).
//!
//! `--max-turns` is not in `claude --help` of 2.1.357 but in the CLI reference, and that
//! version accepts it (it asks for the missing number, where an unknown flag is an error).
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
    AiProvider, BrainEvent, DesktopServer, Outcome, Provider, ProviderError, SessionStore,
    system_prompt,
};
use crate::run::{ProcessRun, ask_resuming, no_result, outcome_of, stream_process};
use crate::watch::Watch;
use crate::workshop::WorkshopServer;

/// Flags that keep everything but the desktop server out (see the module docs).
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

/// Most model turns in one ask (`--max-turns`), so a loop ends by itself. A turn can hold
/// several tool calls, and a request of many steps takes about ten.
pub const MAX_TURNS: &str = "40";

/// Built-in tools denied by name on top of [`ISOLATION_ARGS`].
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
    /// The server it attaches instead, in a workshop chat.
    pub workshop: Option<WorkshopServer>,
    /// Model alias or id, or `None` for Claude Code's default.
    pub model: Option<String>,
}

impl ClaudeProvider {
    /// The defaults with these executables.
    #[must_use]
    pub const fn new(claude: PathBuf, desktop: DesktopServer) -> Self {
        Self {
            claude,
            desktop,
            workshop: None,
            model: None,
        }
    }

    /// `--allowedTools`: the one server's tools by name, never a wildcard.
    fn allow_list(&self) -> String {
        if let Some(workshop) = &self.workshop {
            return workshop.allow_list().join(",");
        }
        self.desktop
            .tool_names()
            .iter()
            .map(|tool| format!("mcp__{SERVER_NAME}__{tool}"))
            .collect::<Vec<_>>()
            .join(",")
    }

    /// The `--mcp-config` with the one server of this chat, and what the model is told.
    fn server(&self) -> (String, String) {
        self.workshop.as_ref().map_or_else(
            || {
                (
                    mcp_config(
                        SERVER_NAME,
                        &self.desktop.program,
                        &self.desktop.command_args(),
                    ),
                    system_prompt(&self.desktop.actions),
                )
            },
            |workshop| {
                (
                    mcp_config(
                        trellis_workbench::SERVER_NAME,
                        &workshop.program,
                        &workshop.args,
                    ),
                    workshop.prompt().to_owned(),
                )
            },
        )
    }

    /// Arguments for `claude`. The prompt goes on stdin, so no user text is ever parsed as a
    /// flag.
    #[must_use]
    pub fn args(&self, resume: Option<&str>) -> Vec<OsString> {
        let (mcp_config, prompt) = self.server();
        let mut args: Vec<OsString> = vec![
            "--print".into(),
            "--output-format".into(),
            "stream-json".into(),
            "--verbose".into(),
            "--include-partial-messages".into(),
            "--mcp-config".into(),
            mcp_config.into(),
            "--allowedTools".into(),
            self.allow_list().into(),
            "--disallowedTools".into(),
            DISALLOWED_TOOLS.join(",").into(),
            "--append-system-prompt".into(),
            prompt.into(),
            "--max-turns".into(),
            MAX_TURNS.into(),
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
                    outcome = outcome_of(&event).or_else(|| outcome.take());
                }
                Ok(())
            })?;
            outcome.ok_or_else(|| no_result("claude", &end))
        })
    }
}

/// The `--mcp-config` JSON that loads only the server `program`, called `name`.
#[must_use]
pub fn mcp_config(name: &str, program: &Path, args: &[String]) -> String {
    json!({
        "mcpServers": {
            name: {
                "type": "stdio",
                "command": program,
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
            // A run that never got to the model says why in `errors`; one cut short
            // (`error_max_turns`) has only the reason's name.
            result: str_at("/result")
                .or_else(|| {
                    let errors = value.get("errors")?.as_array()?;
                    let texts: Vec<&str> = errors.iter().filter_map(Value::as_str).collect();
                    Some(texts.join("; ")).filter(|text| !text.is_empty())
                })
                .or_else(|| {
                    str_at("/subtype")
                        .filter(|s| s != "success")
                        .map(|why| format!("Claude stopped before it was done ({why})."))
                })
                .unwrap_or_default(),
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
    use trellis_proto::ActionGroup;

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
    fn claude_gets_only_the_desktop_server_and_its_tools() -> Result<(), String> {
        let mut provider = ClaudeProvider::new(
            "claude".into(),
            DesktopServer {
                program: "/usr/bin/trellis-desktop-mcp".into(),
                args: vec!["--capture-socket".into(), "/run/x".into()],
                actions: Vec::new(),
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
        assert_eq!(after(&args, "--max-turns"), Some("40"));
        assert_eq!(
            after(&args, "--settings"),
            Some(r#"{"disableAllHooks":true,"enableArtifact":false}"#)
        );
        for flag in ["--tools", "--allowedTools", "--settings", "--mcp-config"] {
            assert_eq!(args.iter().filter(|a| *a == flag).count(), 1, "{flag}");
        }
        provider.desktop.actions = vec![ActionGroup::Move];
        let acting = args_of(&provider, None);
        let allowed: Vec<&str> = after(&acting, "--allowedTools")
            .ok_or("no allow list")?
            .split(',')
            .collect();
        assert_eq!(
            allowed,
            [
                "mcp__trellis__desktop_state",
                "mcp__trellis__screenshot",
                "mcp__trellis__move_window"
            ]
        );
        assert!(
            after(&acting, "--mcp-config")
                .is_some_and(|c| c.contains(r#""--allow-actions","move""#))
        );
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
                result: "Claude stopped before it was done (error_max_turns).".into(),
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
