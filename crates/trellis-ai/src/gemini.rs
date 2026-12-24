//! The Gemini provider: the Antigravity CLI (`agy`), run headless, with the desktop attached
//! as an MCP server.
//!
//! # Research (2026-12-23, antigravity-cli 1.6.1)
//! Sources: `agy --help`, `agy mcp --help`, `agy mcp add --help`, `agy models`; the docs
//! bundled with the CLI (`~/.gemini/antigravity-cli/builtin/skills/agy-customizations/docs/
//! mcp_servers.md`) and the public pages `antigravity.google/docs/cli/reference.md`,
//! `…/cli/settings.md`, `…/cli/headless.md`, `…/mcp.md` and `…/permissions.md`; and two
//! one-line prompts run by hand in a scratch folder (`Reply with just the word ok.`, then a
//! `--conversation` follow-up asking which MCP servers it had, without calling a tool),
//! which is where the fixtures in the tests come from. What they showed:
//!
//! * **Prompt.** `--print` takes the prompt as its *value* (`--print "text"`); a bare
//!   `--print` swallows the next flag. User text must never reach the command line, so the
//!   prompt goes on stdin with `--input-format stream-json` (one
//!   `{"event":"user","message":{"content":"…"}}` line per turn) and `--print=` (empty).
//! * **Events** (`--output-format stream-json`, one JSON object per line, named by `event`):
//!   `init` (top-level `conversation_id`; `init.tools`, `init.permission_mode`), then
//!   `step_update` (`step_update.{conversation_id, step_index, state: ACTIVE|DONE,
//!   step_type: user_input|agent_response|tool|system_message|checkpoint, text_delta,
//!   tool_name, tool_info.{name, parameters, output, error}}`), and one `result`
//!   (`result.{conversation_id, status: SUCCESS|ERROR|…, response, error, usage}`). Reply
//!   text arrives as `text_delta` pieces of an `agent_response` step; this parser passes
//!   each on as [`BrainEvent::TextDelta`], joins them, and emits the whole block as
//!   [`BrainEvent::Text`] when the step is `DONE`, as the Claude provider does.
//! * **Resume.** `--conversation ID` continues a conversation; each run prints its id.
//! * **MCP for one run.** `--settings` takes inline JSON of `settings.json` keys and is never
//!   saved, but it rejects unknown keys and `mcpServers` is not one (`Error: --settings:
//!   unknown setting "mcpServers"`). MCP servers come from `~/.gemini/config/mcp_config.json`
//!   (global) and `<workspace>/.agents/mcp_config.json` (per workspace), and the workspace is
//!   the working directory. So `trellis-ai` runs `agy` in its own folder
//!   (`$XDG_STATE_HOME/trellis/ai/gemini/`) and writes `.agents/mcp_config.json` there with
//!   only the `trellis` server (`enabledTools` listing its read-only tools). The user's saved
//!   config is never touched. Confirmed by the second prompt: it listed `trellis` alongside
//!   the user's global servers.
//! * **System prompt.** There is no flag for one. `docs/rules.md` in the same bundle says an
//!   `AGENTS.md` in the working directory is always active, so the shared prompt is written
//!   there.
//! * **Permissions.** The global servers still load (no per-run switch exists), so the
//!   `--settings` `permissions` deny them by name (`mcp(NAME/*)`, read from the global
//!   `mcp_config.json`), deny `command(*)`, `unsandboxed(*)`, `write_file(*)`,
//!   `execute_url(*)`, `download_url(*)` and `read_url(*)`, and allow only
//!   `mcp(trellis/desktop_state)` and `mcp(trellis/screenshot)`. `--settings` `permissions` *replaces* the saved rules (seen
//!   in agy's log: only these rules were active), so the user's own allow list does not
//!   leak in. In print mode anything that would need approval is soft-denied, deny beats
//!   allow in every mode, `allowNonWorkspaceAccess: false` keeps file reads inside the
//!   run folder, and `--mode plan` keeps it from editing (plain `-p` defaults to `auto` mode,
//!   which approves on its own). `--dangerously-skip-permissions` is never passed.
//! * **Looking only.** Gemini gets none of the action tools, whatever `[ai.actions]` allows
//!   ([`GeminiProvider::new`]), until a real run has shown that `agy` keeps to these rules
//!   while acting: whether allowed actions run in plan mode, whether it reads `AGENTS.md`, and
//!   whether its web search can be kept from carrying what it saw. So far that is only read in
//!   the documentation. The prompt it gets says that it cannot act.
//!   If the global `mcp_config.json` can't be read or a name in it can't be put in a rule,
//!   its servers can't be denied, so the provider is unavailable rather than open.
//! * **Left open.** The docs name no permission and no setting for `agy`'s built-in web
//!   search (`search_web`), so it may still run, and a search query can carry what a
//!   screenshot showed. Files outside the run folder stay out of reach either way.
//! * **Failures.** A signed-out headless run exits non-zero with "authentication required"
//!   on stderr; quota is reported as "Wait until quota resets"; a failed run's `result` has
//!   `status: "ERROR"` and an `error`. Those read as unavailable to [`crate::chain`] when they
//!   come before any reply.

use std::collections::BTreeMap;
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

/// Permission rules denied on every run, whatever the user's settings allow.
pub const DENIED_ACTIONS: &[&str] = &[
    "command(*)",
    "write_file(*)",
    "execute_url(*)",
    "download_url(*)",
    "read_url(*)",
    "unsandboxed(*)",
];

/// The folder `agy` runs in (its workspace), under the conversation store.
pub const WORKSPACE_DIR: &str = "gemini";

/// The rules file `agy` reads from its workspace: how it gets the shared system prompt, for
/// which it has no flag.
pub const RULES_FILE: &str = "AGENTS.md";

/// How to run `agy`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GeminiProvider {
    /// The `agy` executable.
    pub agy: PathBuf,
    /// The desktop server it attaches.
    pub desktop: DesktopServer,
    /// Model id (`agy models`), or `None` for the user's default.
    pub model: Option<String>,
    /// The user's global MCP config, read only to deny its servers by name.
    pub global_mcp_config: Option<PathBuf>,
}

impl GeminiProvider {
    /// The defaults with these executables; the global MCP config is
    /// `~/.gemini/config/mcp_config.json`. Any actions in `desktop` are dropped: see "Looking
    /// only" in the [module docs](self).
    #[must_use]
    pub fn new(agy: PathBuf, mut desktop: DesktopServer) -> Self {
        desktop.actions.clear();
        Self {
            agy,
            desktop,
            model: None,
            global_mcp_config: std::env::var_os("HOME")
                .map(|home| PathBuf::from(home).join(".gemini/config/mcp_config.json")),
        }
    }

    /// The `--settings` JSON for one run: permissions that replace the saved ones and allow
    /// only the desktop tools the server offers.
    #[must_use]
    pub fn settings(&self, other_servers: &[String]) -> String {
        let allow: Vec<String> = self
            .desktop
            .tool_names()
            .iter()
            .map(|tool| format!("mcp({SERVER_NAME}/{tool})"))
            .collect();
        let deny: Vec<String> = DENIED_ACTIONS
            .iter()
            .map(|rule| (*rule).to_owned())
            .chain(other_servers.iter().map(|name| format!("mcp({name}/*)")))
            .collect();
        json!({
            "toolPermission": "request-review",
            "allowNonWorkspaceAccess": false,
            "permissions": { "allow": allow, "ask": [], "deny": deny },
        })
        .to_string()
    }

    /// Arguments for `agy`. The prompt goes on stdin (see [`stdin_line`]).
    #[must_use]
    pub fn args(&self, resume: Option<&str>, other_servers: &[String]) -> Vec<OsString> {
        let mut args: Vec<OsString> = vec![
            "--output-format".into(),
            "stream-json".into(),
            "--input-format".into(),
            "stream-json".into(),
            "--settings".into(),
            self.settings(other_servers).into(),
            "--mode".into(),
            "plan".into(),
        ];
        if let Some(conversation) = resume {
            args.extend(["--conversation".into(), conversation.into()]);
        }
        if let Some(model) = &self.model {
            args.extend(["--model".into(), model.into()]);
        }
        // Last: `--print` takes a value, and the empty one means "the prompt is on stdin".
        args.push("--print=".into());
        args
    }

    /// The user's other global MCP servers, to deny. None if there is no global config.
    fn other_servers(&self) -> Result<Vec<String>, ProviderError> {
        let Some(path) = self.global_mcp_config.as_deref() else {
            return Ok(Vec::new());
        };
        let names = match std::fs::read_to_string(path) {
            Ok(text) => server_names(&text),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => Err(e.to_string()),
        };
        names.map_err(|why| {
            ProviderError::Unavailable(format!(
                "cannot keep your other MCP servers away from the AI: {}: {why}",
                path.display()
            ))
        })
    }
}

/// Server names in an `mcp_config.json` (`mcpServers` keys) other than `trellis`.
///
/// # Errors
/// Why some server could not be named in a permission rule: the text isn't plain JSON (agy
/// also accepts comments and trailing commas), has another shape, or has an unusual name.
pub fn server_names(text: &str) -> Result<Vec<String>, String> {
    let config: Value = serde_json::from_str(text).map_err(|e| format!("not plain JSON ({e})"))?;
    let config = config.as_object().ok_or("not a JSON object")?;
    let Some(servers) = config.get("mcpServers") else {
        return Ok(Vec::new());
    };
    let servers = servers.as_object().ok_or("`mcpServers` is not an object")?;
    servers
        .keys()
        .filter(|name| name.as_str() != SERVER_NAME)
        .map(|name| {
            let plain = |c: char| c.is_ascii_alphanumeric() || "-_.".contains(c);
            if !name.is_empty() && name.chars().all(plain) {
                Ok(name.clone())
            } else {
                Err(format!("the server name {name:?} has unusual characters"))
            }
        })
        .collect()
}

/// The workspace `.agents/mcp_config.json` that adds only the desktop server.
#[must_use]
pub fn workspace_mcp_config(desktop: &DesktopServer) -> String {
    json!({
        "mcpServers": {
            SERVER_NAME: {
                "command": desktop.program,
                "args": desktop.command_args(),
                "enabledTools": desktop.tool_names(),
            }
        }
    })
    .to_string()
}

/// The stdin line carrying `prompt` (`--input-format stream-json`).
#[must_use]
pub fn stdin_line(prompt: &str) -> String {
    let mut line = json!({ "event": "user", "message": { "content": prompt } }).to_string();
    line.push('\n');
    line
}

fn write_workspace(dir: &Path, desktop: &DesktopServer) -> std::io::Result<()> {
    let agents = dir.join(".agents");
    std::fs::create_dir_all(&agents)?;
    let replace = |path: PathBuf, text: String| {
        let tmp = path.with_extension("tmp");
        std::fs::write(&tmp, text)?;
        std::fs::rename(tmp, path)
    };
    replace(
        agents.join("mcp_config.json"),
        workspace_mcp_config(desktop),
    )?;
    replace(dir.join(RULES_FILE), system_prompt(&desktop.actions))
}

impl Provider for GeminiProvider {
    fn kind(&self) -> AiProvider {
        AiProvider::Gemini
    }

    fn ask(
        &self,
        store: &SessionStore,
        prompt: &str,
        watch: &Watch,
        on_event: &mut dyn FnMut(&BrainEvent),
    ) -> Result<Outcome, ProviderError> {
        let others = self.other_servers()?;
        let workspace = store.dir().join(WORKSPACE_DIR);
        write_workspace(&workspace, &self.desktop)
            .map_err(|e| ProviderError::Failed(format!("writing {}: {e}", workspace.display())))?;
        let stdin = stdin_line(prompt);
        ask_resuming(store, self.kind(), watch, on_event, |resume, on_event| {
            let mut stream = GeminiStream::default();
            let mut outcome = None;
            let run = ProcessRun {
                program: &self.agy,
                args: self.args(resume, &others),
                cwd: &workspace,
                stdin: stdin.as_bytes(),
            };
            let end = stream_process(&run, watch, |line| {
                for event in stream.parse_line(line) {
                    on_event(&event);
                    outcome = outcome_of(&event).or_else(|| outcome.take());
                }
                Ok(())
            })?;
            outcome.ok_or_else(|| no_result("agy", &end))
        })
    }
}

/// Turns `agy`'s `stream-json` lines into events. Stateful: reply text arrives in pieces.
#[derive(Debug, Default)]
pub struct GeminiStream {
    /// Text gathered per `agent_response` step, until the step is done.
    pending: BTreeMap<i64, String>,
    /// Tool steps already reported.
    tools_seen: Vec<i64>,
    /// The conversation id, once known.
    conversation: Option<String>,
}

impl GeminiStream {
    /// The events in one line. Lines it does not understand yield nothing.
    pub fn parse_line(&mut self, line: &str) -> Vec<BrainEvent> {
        let Ok(value) = serde_json::from_str::<Value>(line.trim()) else {
            return Vec::new();
        };
        match value.get("event").and_then(Value::as_str) {
            Some("init") => {
                let id = value
                    .get("conversation_id")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                self.conversation.clone_from(&id);
                id.map(|session_id| BrainEvent::Started {
                    provider: AiProvider::Gemini,
                    session_id,
                })
                .into_iter()
                .collect()
            }
            Some("step_update") => value
                .get("step_update")
                .map(|step| self.step(step))
                .unwrap_or_default(),
            Some("result") => {
                let result = value.get("result").cloned().unwrap_or(Value::Null);
                let mut events = self.flush_all();
                events.push(self.done(&result));
                events
            }
            _ => Vec::new(),
        }
    }

    fn step(&mut self, step: &Value) -> Vec<BrainEvent> {
        let index = step.get("step_index").and_then(Value::as_i64).unwrap_or(-1);
        let done = step.get("state").and_then(Value::as_str) == Some("DONE");
        match step.get("step_type").and_then(Value::as_str) {
            Some("agent_response") => {
                let mut events = Vec::new();
                if let Some(delta) = step.get("text_delta").and_then(Value::as_str)
                    && !delta.is_empty()
                {
                    self.pending.entry(index).or_default().push_str(delta);
                    events.push(BrainEvent::TextDelta(delta.to_owned()));
                }
                if done {
                    events.extend(self.flush(index));
                }
                events
            }
            Some("tool") if !self.tools_seen.contains(&index) => {
                let name = step
                    .get("tool_name")
                    .or_else(|| step.pointer("/tool_info/name"))
                    .and_then(Value::as_str);
                let Some(name) = name else {
                    return Vec::new();
                };
                self.tools_seen.push(index);
                vec![BrainEvent::ToolUse {
                    name: name.to_owned(),
                    input: step
                        .pointer("/tool_info/parameters")
                        .cloned()
                        .unwrap_or(Value::Null),
                }]
            }
            _ => Vec::new(),
        }
    }

    fn flush(&mut self, index: i64) -> Option<BrainEvent> {
        let text = self.pending.remove(&index)?;
        let text = text.trim();
        (!text.is_empty()).then(|| BrainEvent::Text(text.to_owned()))
    }

    fn flush_all(&mut self) -> Vec<BrainEvent> {
        std::mem::take(&mut self.pending)
            .into_values()
            .filter_map(|text| {
                let text = text.trim();
                (!text.is_empty()).then(|| BrainEvent::Text(text.to_owned()))
            })
            .collect()
    }

    fn done(&self, result: &Value) -> BrainEvent {
        let str_at = |key: &str| result.get(key).and_then(Value::as_str);
        let status = str_at("status").unwrap_or("ERROR");
        let is_error = status != "SUCCESS";
        let error = result.get("error").map(|error| {
            error
                .get("message")
                .and_then(Value::as_str)
                .or_else(|| error.as_str())
                .map_or_else(|| error.to_string(), str::to_owned)
        });
        let response = str_at("response").unwrap_or_default().trim().to_owned();
        BrainEvent::Done {
            provider: AiProvider::Gemini,
            session_id: str_at("conversation_id")
                .map(str::to_owned)
                .or_else(|| self.conversation.clone()),
            is_error,
            result: match (is_error, error) {
                (true, Some(error)) => error,
                (true, None) if response.is_empty() => format!("agy finished with {status}"),
                _ => response,
            },
            cost_usd: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "96a7ef21-fbb6-40e7-9fc9-9fa506540122";

    fn desktop() -> DesktopServer {
        DesktopServer {
            program: "/usr/bin/trellis-desktop-mcp".into(),
            args: vec!["--capture-socket".into(), "/run/x".into()],
            actions: Vec::new(),
        }
    }

    fn args_of(provider: &GeminiProvider, resume: Option<&str>, others: &[String]) -> Vec<String> {
        provider
            .args(resume, others)
            .into_iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect()
    }

    fn after<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
        let at = args.iter().position(|a| a == flag)?;
        args.get(at + 1).map(String::as_str)
    }

    #[test]
    fn agy_gets_the_prompt_on_stdin_and_read_only_permissions() -> Result<(), String> {
        let mut provider = GeminiProvider::new("agy".into(), desktop());
        let others = vec!["solidcraft".to_owned(), "voron-02".to_owned()];
        let args = args_of(&provider, None, &others);
        assert_eq!(args.last().map(String::as_str), Some("--print="));
        assert_eq!(after(&args, "--output-format"), Some("stream-json"));
        assert_eq!(after(&args, "--input-format"), Some("stream-json"));
        assert_eq!(after(&args, "--mode"), Some("plan"));
        assert!(!args.iter().any(|a| a.contains("dangerously")));
        assert_eq!(after(&args, "--conversation"), None);
        assert_eq!(after(&args, "--model"), None);
        let settings: Value =
            serde_json::from_str(after(&args, "--settings").ok_or("no settings")?)
                .map_err(|e| e.to_string())?;
        assert_eq!(
            settings.pointer("/permissions/allow"),
            Some(&json!([
                "mcp(trellis/desktop_state)",
                "mcp(trellis/screenshot)"
            ]))
        );
        assert_eq!(
            settings.pointer("/permissions/deny"),
            Some(&json!([
                "command(*)",
                "write_file(*)",
                "execute_url(*)",
                "download_url(*)",
                "read_url(*)",
                "unsandboxed(*)",
                "mcp(solidcraft/*)",
                "mcp(voron-02/*)"
            ]))
        );
        assert_eq!(settings.get("allowNonWorkspaceAccess"), Some(&json!(false)));

        provider.model = Some("gemini-4-neon-high".into());
        let args = args_of(&provider, Some(ID), &[]);
        assert_eq!(after(&args, "--conversation"), Some(ID));
        assert_eq!(after(&args, "--model"), Some("gemini-4-neon-high"));
        assert_eq!(args.last().map(String::as_str), Some("--print="));

        let line: Value =
            serde_json::from_str(&stdin_line("--model x\n/login")).map_err(|e| e.to_string())?;
        assert_eq!(
            line,
            json!({ "event": "user", "message": { "content": "--model x\n/login" } })
        );
        Ok(())
    }

    #[test]
    fn the_workspace_config_adds_only_the_desktop_server() -> Result<(), String> {
        let config: Value =
            serde_json::from_str(&workspace_mcp_config(&desktop())).map_err(|e| e.to_string())?;
        let servers = config
            .get("mcpServers")
            .and_then(Value::as_object)
            .ok_or("no servers")?;
        assert_eq!(servers.keys().collect::<Vec<_>>(), ["trellis"]);
        assert_eq!(
            config.pointer("/mcpServers/trellis/command"),
            Some(&json!("/usr/bin/trellis-desktop-mcp"))
        );
        assert_eq!(
            config.pointer("/mcpServers/trellis/enabledTools"),
            Some(&json!(["desktop_state", "screenshot"]))
        );
        Ok(())
    }

    #[test]
    fn a_server_that_cannot_be_denied_stops_the_provider() -> Result<(), String> {
        assert_eq!(
            server_names(r#"{"mcpServers":{"solidcraft":{},"voron-02":{},"trellis":{}}}"#)?,
            ["solidcraft", "voron-02"]
        );
        assert_eq!(server_names("{}")?, Vec::<String>::new());
        for bad in [
            "",
            "{ // comment\n }",
            "[]",
            r#"{"mcpServers":[]}"#,
            r#"{"mcpServers":{"ok":{},"bad)name":{}}}"#,
            r#"{"mcpServers":{"a/b":{}}}"#,
            r#"{"mcpServers":{"":{}}}"#,
        ] {
            assert!(server_names(bad).is_err(), "{bad}");
        }
        let mut provider = GeminiProvider::new("agy".into(), desktop());
        let dir = std::env::temp_dir().join(format!("trellis-ai-agymcp-{}", std::process::id()));
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let path = dir.join("mcp_config.json");
        provider.global_mcp_config = Some(path.clone());
        assert_eq!(provider.other_servers(), Ok(Vec::new()), "no global config");
        // Not plain JSON, and not even text.
        for bad in [&br#"{"mcpServers":{"x":{}},}"#[..], b"\xff\xfe"] {
            std::fs::write(&path, bad).map_err(|e| e.to_string())?;
            assert!(matches!(
                provider.other_servers(),
                Err(ProviderError::Unavailable(_))
            ));
        }
        std::fs::remove_dir_all(&dir).map_err(|e| e.to_string())
    }

    /// The first real run, verbatim apart from the shortened tool list.
    #[test]
    fn an_observed_run_becomes_events() {
        let mut stream = GeminiStream::default();
        let lines = [
            r#"{"event":"init","conversation_id":"96a7ef21-fbb6-40e7-9fc9-9fa506540122","init":{"cwd":"/tmp/agy-probe","tools":["ask_permission","call_mcp_tool"],"permission_mode":"request-review"}}"#,
            r#"{"event":"step_update","step_update":{"conversation_id":"96a7ef21-fbb6-40e7-9fc9-9fa506540122","step_index":0,"state":"DONE","step_type":"user_input"}}"#,
            r#"{"event":"step_update","step_update":{"conversation_id":"96a7ef21-fbb6-40e7-9fc9-9fa506540122","step_index":1,"state":"ACTIVE","step_type":"agent_response","text_delta":"ok"}}"#,
            r#"{"event":"step_update","step_update":{"conversation_id":"96a7ef21-fbb6-40e7-9fc9-9fa506540122","step_index":1,"state":"DONE","step_type":"agent_response","text_delta":"\n","duration_seconds":4.422346968,"usage":{"input_tokens":14404,"output_tokens":336}}}"#,
            r#"{"event":"result","result":{"conversation_id":"96a7ef21-fbb6-40e7-9fc9-9fa506540122","status":"SUCCESS","response":"ok\n","duration_seconds":7.861131881,"num_turns":1}}"#,
        ];
        let events: Vec<BrainEvent> = lines.iter().flat_map(|l| stream.parse_line(l)).collect();
        assert_eq!(
            events,
            [
                BrainEvent::Started {
                    provider: AiProvider::Gemini,
                    session_id: ID.into()
                },
                BrainEvent::TextDelta("ok".into()),
                BrainEvent::TextDelta("\n".into()),
                BrainEvent::Text("ok".into()),
                BrainEvent::Done {
                    provider: AiProvider::Gemini,
                    session_id: Some(ID.into()),
                    is_error: false,
                    result: "ok".into(),
                    cost_usd: None
                }
            ]
        );
    }

    /// The resumed run: several deltas in one step, and a `system_message` step.
    #[test]
    fn deltas_join_into_one_block() {
        let mut stream = GeminiStream::default();
        let step = |index: i64, state: &str, kind: &str, delta: &str| {
            json!({ "event": "step_update", "step_update": {
                "conversation_id": ID, "step_index": index, "state": state,
                "step_type": kind, "text_delta": delta } })
            .to_string()
        };
        let mut events = Vec::new();
        for line in [
            step(3, "DONE", "system_message", ""),
            step(4, "ACTIVE", "agent_response", "Last reply: "),
            step(4, "ACTIVE", "agent_response", "ok; configured MCP serve"),
            step(4, "ACTIVE", "agent_response", "rs: solidcraft, trellis."),
            step(4, "DONE", "agent_response", "\n"),
        ] {
            events.extend(stream.parse_line(&line));
        }
        let deltas: String = events
            .iter()
            .filter_map(|e| match e {
                BrainEvent::TextDelta(text) => Some(text.as_str()),
                _ => None,
            })
            .collect();
        let whole = "Last reply: ok; configured MCP servers: solidcraft, trellis.";
        assert_eq!(deltas.trim_end(), whole);
        assert_eq!(
            events.len(),
            5,
            "four deltas (the empty one is dropped), one block"
        );
        assert_eq!(events.last(), Some(&BrainEvent::Text(whole.into())));
    }

    #[test]
    fn tool_steps_are_reported_once_and_failures_carry_their_reason() {
        let mut stream = GeminiStream::default();
        let tool = |state: &str| {
            json!({ "event": "step_update", "step_update": {
                "conversation_id": ID, "step_index": 2, "state": state, "step_type": "tool",
                "tool_name": "call_mcp_tool",
                "tool_info": { "name": "call_mcp_tool", "parameters": { "ToolName": "screenshot" } } } })
            .to_string()
        };
        assert_eq!(
            stream.parse_line(&tool("ACTIVE")),
            [BrainEvent::ToolUse {
                name: "call_mcp_tool".into(),
                input: json!({ "ToolName": "screenshot" })
            }]
        );
        assert_eq!(stream.parse_line(&tool("DONE")), []);

        // Text still pending when the result arrives is not lost.
        let partial = json!({ "event": "step_update", "step_update": {
            "step_index": 5, "state": "ACTIVE", "step_type": "agent_response",
            "text_delta": "Half" } })
        .to_string();
        assert_eq!(
            stream.parse_line(&partial),
            [BrainEvent::TextDelta("Half".into())]
        );
        let failed = json!({ "event": "result", "result": {
            "status": "ERROR", "error": { "type": "QUOTA", "message": "Wait until quota resets" } } })
        .to_string();
        assert_eq!(
            stream.parse_line(&failed),
            [
                BrainEvent::Text("Half".into()),
                BrainEvent::Done {
                    provider: AiProvider::Gemini,
                    session_id: None,
                    is_error: true,
                    result: "Wait until quota resets".into(),
                    cost_usd: None
                }
            ]
        );
        let bare = json!({ "event": "result", "result": { "status": "CANCELED" } }).to_string();
        assert!(matches!(
            stream.parse_line(&bare).as_slice(),
            [BrainEvent::Done { is_error: true, result, .. }] if result == "agy finished with CANCELED"
        ));
        let string_error =
            json!({ "event": "result", "result": { "status": "ERROR", "error": "authentication required" } })
                .to_string();
        assert!(matches!(
            stream.parse_line(&string_error).as_slice(),
            [BrainEvent::Done { result, .. }] if result == "authentication required"
        ));
        assert_eq!(stream.parse_line("not json"), []);
        assert_eq!(stream.parse_line(r#"{"event":"mystery"}"#), []);
    }
}
