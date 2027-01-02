//! What every headless Claude Code run of Trellis has in common.
//!
//! Two parts of Trellis run the `claude` program: `trellis-ai` (the desktop's brain) and
//! `trellis-workshop` (fixes in the background). Both need the same things kept out, so the
//! environment that keeps them out lives here, once.
//!
//! # Research (2026-12-24, Claude Code 2.1.357)
//! `code.claude.com/docs/en/env-vars` and `…/memory`, checked by running the installed CLI
//! against a scripted API in a network namespace, with a throwaway home that held marked files:
//! * **Auto memory** loaded in Trellis's runs: `MEMORY.md` from
//!   `~/.claude/projects/<folder>/memory/` was in the request, whatever `--setting-sources` said.
//!   Anything running as the user can write that file, and it would steer every conversation.
//! * **`CLAUDE.md`** did not load with `--setting-sources ""`: neither `~/.claude/CLAUDE.md` nor
//!   one in a folder above the run's. The documentation doesn't promise that, so it is turned
//!   off by name as well.
//! * **The advisor** is a tool that runs on Anthropic's servers and gets the whole
//!   conversation. It was offered in real runs without Trellis asking for it.
//!
//! # Checking what a run really got
//! Flags say what Trellis wants; [`ToolCheck`] compares it with what the run reports, so a
//! Claude Code update that adds a tool is noticed. What there is to compare (same version):
//! * the `init` line that starts the output lists the tools Claude Code itself runs. An extra
//!   one there is found before the model is asked, and the run can start again without it;
//! * tools that run on the provider's servers, and inert stand-ins (`DeferredToolPlaceholder`),
//!   are in the *request* but not in `init`. Claude Code writes the request's outline to its
//!   transcript (`api-request` and `api-request-shape` lines in
//!   `projects/<folder>/<session>.jsonl`). That is not documented, so when it is missing the
//!   check is skipped, not failed. It is read at the first output and again at the end;
//! * a call shows as a `tool_use` or `server_tool_use` block, whoever runs the tool, and web
//!   searches and fetches are counted in the `result` line.
//!
//! What it cannot do: see a server-side tool that is neither called nor in the transcript, or
//! take back a call. A server-side call has happened by the time it is reported; stopping keeps
//! the run from doing anything with it.

use std::ffi::OsString;
use std::fs::File;
use std::io::{BufRead as _, BufReader};
use std::path::{Path, PathBuf};

use serde_json::Value;

/// Environment variables set for every run: no auto memory, no `CLAUDE.md` files, no advisor.
pub const ISOLATION_ENV: [(&str, &str); 3] = [
    ("CLAUDE_CODE_DISABLE_AUTO_MEMORY", "1"),
    ("CLAUDE_CODE_DISABLE_CLAUDE_MDS", "1"),
    ("CLAUDE_CODE_DISABLE_ADVISOR_TOOL", "1"),
];

/// Names in a request that are known to do nothing: Claude Code's stand-in that keeps deferred
/// tool loading working ("Reserved placeholder …; never call this tool").
const INERT_TOOLS: [&str; 1] = ["DeferredToolPlaceholder"];

/// Longest transcript line that is parsed, in bytes. The lines looked for are a few KB.
const MAX_SHAPE_BYTES: usize = 1024 * 1024;

/// How a tool Trellis did not allow showed up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Found {
    /// Claude Code lists it as available.
    Offered,
    /// It is in the request as a tool that runs on the provider's servers.
    ServerSide,
    /// The model called it.
    Used,
}

/// Tools in a run that are not on Trellis's list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnexpectedTools {
    /// Their names.
    pub names: Vec<String>,
    /// How they showed up.
    pub found: Found,
    /// Whether that was before the model's first output, so that nothing has happened yet.
    pub early: bool,
}

impl UnexpectedTools {
    /// Whether to start the run once more with these tools denied by name: nothing has
    /// happened yet, and every name can be passed in a list on the command line.
    #[must_use]
    pub fn can_retry_without(&self) -> bool {
        self.early && self.found != Found::Used && self.names.iter().all(|n| is_tool_name(n))
    }
}

impl std::error::Error for UnexpectedTools {}

impl std::fmt::Display for UnexpectedTools {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let names: String = self.names.join(", ").chars().take(200).collect();
        let names: String = names.chars().filter(|c| !c.is_control()).collect();
        match self.found {
            Found::Offered => write!(
                f,
                "stopped: Claude Code offers a tool Trellis did not allow"
            ),
            Found::ServerSide => write!(
                f,
                "stopped: Claude was given a tool that runs on Anthropic's servers and that Trellis did not allow"
            ),
            Found::Used => write!(f, "stopped: Claude used a tool Trellis did not allow"),
        }?;
        write!(
            f,
            " ({names}). A Claude Code update may have added it. If you want to accept it, add it to accept_tools"
        )
    }
}

/// Whether `name` can be a tool's name: 1 to 128 ASCII letters, digits, `_` and `-`, not
/// starting with `-`.
#[must_use]
pub fn is_tool_name(name: &str) -> bool {
    (1..=128).contains(&name.len())
        && !name.starts_with('-')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

/// Where Claude Code keeps its files: `$CLAUDE_CONFIG_DIR`, else `~/.claude`.
#[must_use]
pub fn config_dir(lookup: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    lookup("CLAUDE_CONFIG_DIR")
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
        .or_else(|| Some(PathBuf::from(lookup("HOME")?).join(".claude")))
}

/// Where in `config_dir` Claude Code keeps the conversations it has while working in `cwd`.
#[must_use]
pub fn conversations_dir(config_dir: &Path, cwd: &str) -> PathBuf {
    let plain = |c: char| if c.is_ascii_alphanumeric() { c } else { '-' };
    config_dir
        .join("projects")
        .join(cwd.chars().map(plain).collect::<String>())
}

/// Compares the tools of one run with the list Trellis allows, line by line of its
/// `stream-json` output. See the [module docs](self) for what it can and cannot see.
#[derive(Debug, Clone)]
pub struct ToolCheck {
    allowed: Vec<String>,
    config_dir: Option<PathBuf>,
    transcript: Option<PathBuf>,
    /// The transcript's length when the run began; requests before that are older runs'.
    old: u64,
    replied: bool,
}

impl ToolCheck {
    /// Allows exactly `allowed`. Transcripts are looked for in `config_dir` ([`config_dir`]).
    #[must_use]
    pub const fn new(allowed: Vec<String>, config_dir: Option<PathBuf>) -> Self {
        Self {
            allowed,
            config_dir,
            transcript: None,
            old: 0,
            replied: false,
        }
    }

    fn is_allowed(&self, name: &str) -> bool {
        self.allowed.iter().any(|allowed| allowed == name)
    }

    fn judge(&self, names: Vec<String>, found: Found) -> Result<(), UnexpectedTools> {
        if names.is_empty() {
            return Ok(());
        }
        Err(UnexpectedTools {
            names,
            found,
            early: !self.replied,
        })
    }

    /// Looks at one line, before anything in it is passed on.
    ///
    /// # Errors
    /// [`UnexpectedTools`] if the run has a tool that is not allowed: stop it.
    pub fn line(&mut self, line: &Value) -> Result<(), UnexpectedTools> {
        let kind = line.get("type").and_then(Value::as_str);
        match kind {
            Some("system") if line.get("subtype").and_then(Value::as_str) == Some("init") => {
                self.transcript = self
                    .config_dir
                    .as_deref()
                    .and_then(|dir| transcript_path(dir, line));
                self.old = self
                    .transcript
                    .as_deref()
                    .and_then(|path| std::fs::metadata(path).ok())
                    .map_or(0, |meta| meta.len());
                let names = strings(line.get("tools"))
                    .filter(|name| !self.is_allowed(name))
                    .map(str::to_owned)
                    .collect();
                self.judge(names, Found::Offered)
            }
            Some("assistant" | "stream_event") => {
                if !self.replied {
                    self.request()?;
                }
                self.replied = true;
                let whole = line.pointer("/message/content").and_then(Value::as_array);
                let started = line.pointer("/event/content_block");
                let used = whole
                    .into_iter()
                    .flatten()
                    .chain(started)
                    .filter_map(called_tool)
                    .filter(|name| !self.is_allowed(name))
                    .map(str::to_owned)
                    .collect();
                self.judge(used, Found::Used)
            }
            Some("result") => {
                let used = line
                    .pointer("/usage/server_tool_use")
                    .and_then(Value::as_object)
                    .into_iter()
                    .flatten()
                    .filter(|(_, count)| count.as_u64().is_some_and(|n| n > 0))
                    .map(|(name, _)| name.trim_end_matches("_requests"))
                    .filter(|name| !self.is_allowed(name))
                    .map(str::to_owned)
                    .collect();
                self.judge(used, Found::Used)?;
                // Again: the tools can change during a run.
                self.request()
            }
            _ => Ok(()),
        }
    }

    /// Checks the transcript's record of the last request. No record is not a failure: the
    /// format is not documented and may go away.
    fn request(&self) -> Result<(), UnexpectedTools> {
        let names = self
            .transcript
            .as_deref()
            .and_then(|path| last_request_tools(path, self.old))
            .unwrap_or_default()
            .into_iter()
            .filter(|name| !INERT_TOOLS.contains(&name.as_str()) && !self.is_allowed(name))
            .collect();
        self.judge(names, Found::ServerSide)
    }
}

fn strings(array: Option<&Value>) -> impl Iterator<Item = &str> {
    array
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
}

/// The tool a content block calls, whoever runs it (`tool_use`, `server_tool_use`,
/// `mcp_tool_use`).
fn called_tool(block: &Value) -> Option<&str> {
    let kind = block.get("type").and_then(Value::as_str)?;
    kind.ends_with("tool_use")
        .then(|| block.get("name").and_then(Value::as_str).unwrap_or(kind))
}

/// The transcript of the run that `init` describes.
fn transcript_path(config_dir: &Path, init: &Value) -> Option<PathBuf> {
    let session = init.get("session_id").and_then(Value::as_str)?;
    let folder = conversations_dir(config_dir, init.get("cwd").and_then(Value::as_str)?);
    is_tool_name(session).then(|| folder.join(format!("{session}.jsonl")))
}

/// The tools of the last request in `transcript` that run on the provider's servers: those with
/// a `type` of their own. The others are the client's; Claude Code refuses a call to one that
/// is not on the allow list, and [`ToolCheck::line`] stops a run that makes one. Requests in the
/// first `old` bytes don't count, but their outline does: it is written only when it changes.
fn last_request_tools(transcript: &Path, old: u64) -> Option<Vec<String>> {
    let mut reader = BufReader::new(File::open(transcript).ok()?);
    let mut shapes: Vec<(String, Vec<String>)> = Vec::new();
    let mut last = None;
    let mut line = Vec::new();
    let mut at = 0_u64;
    loop {
        line.clear();
        let read = reader.read_until(b'\n', &mut line).ok()?;
        if read == 0 {
            break;
        }
        let begins = at;
        at = at.saturating_add(u64::try_from(read).unwrap_or(u64::MAX));
        // Most lines are the conversation, some with pictures: skip them without parsing.
        if line.len() > MAX_SHAPE_BYTES || !contains(&line, b"\"api-request") {
            continue;
        }
        let Ok(entry) = serde_json::from_slice::<Value>(&line) else {
            continue;
        };
        let Some(hash) = entry.get("shapeHash").and_then(Value::as_str) else {
            continue;
        };
        match entry.get("type").and_then(Value::as_str) {
            Some("api-request") if begins >= old => last = Some(hash.to_owned()),
            Some("api-request-shape") => {
                let tools = entry.pointer("/shape/tools").and_then(Value::as_array)?;
                let on_server = tools
                    .iter()
                    .filter(|tool| {
                        tool.get("type")
                            .and_then(Value::as_str)
                            .is_some_and(|kind| kind != "custom")
                    })
                    .filter_map(|tool| tool.get("name").and_then(Value::as_str))
                    .map(str::to_owned)
                    .collect();
                shapes.push((hash.to_owned(), on_server));
            }
            _ => {}
        }
    }
    let last = last?;
    shapes
        .into_iter()
        .rev()
        .find(|(hash, _)| *hash == last)
        .map(|(_, tools)| tools)
}

fn contains(line: &[u8], word: &[u8]) -> bool {
    line.windows(word.len()).any(|part| part == word)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn check(config_dir: Option<PathBuf>) -> ToolCheck {
        ToolCheck::new(vec!["mcp__trellis__screenshot".into()], config_dir)
    }

    fn init(tools: &[&str]) -> Value {
        json!({ "type": "system", "subtype": "init", "session_id": "s-1", "cwd": "/a b/.c",
            "tools": tools })
    }

    fn block(kind: &str, name: &str) -> Value {
        json!({ "type": "assistant", "message": { "content": [{ "type": kind, "name": name }] } })
    }

    fn text() -> Value {
        json!({ "type": "assistant", "message": { "content": [{ "type": "text", "text": "Hi" }] } })
    }

    #[test]
    fn an_extra_tool_is_found_before_anything_is_said() {
        let mut run = check(None);
        assert_eq!(run.line(&init(&["mcp__trellis__screenshot"])), Ok(()));
        assert_eq!(run.line(&init(&[])), Ok(()), "fewer is fine");
        let wrong = run.line(&init(&["mcp__trellis__screenshot", "NewThing"]));
        assert_eq!(
            wrong,
            Err(UnexpectedTools {
                names: vec!["NewThing".into()],
                found: Found::Offered,
                early: true
            })
        );
        assert!(wrong.is_err_and(|w| w.can_retry_without() && w.to_string().contains("NewThing")));
        // A name that would not survive a comma-separated list is not passed on.
        for odd in ["Bash,Read", "--x", "", "a b"] {
            assert!(
                run.line(&init(&[odd]))
                    .is_err_and(|w| !w.can_retry_without())
            );
        }
    }

    #[test]
    fn a_call_to_another_tool_is_found_whoever_runs_it() {
        let mut run = check(None);
        assert_eq!(run.line(&text()), Ok(()));
        assert_eq!(
            run.line(&block("tool_use", "mcp__trellis__screenshot")),
            Ok(())
        );
        for (kind, name) in [
            ("tool_use", "Bash"),
            ("server_tool_use", "web_search"),
            ("mcp_tool_use", "files"),
        ] {
            let wrong = run.line(&block(kind, name));
            assert!(
                wrong.is_err_and(|w| w.found == Found::Used && !w.can_retry_without()),
                "{kind}"
            );
        }
        let streamed = json!({ "type": "stream_event", "event": { "type": "content_block_start",
            "content_block": { "type": "server_tool_use", "name": "advisor" } } });
        assert!(run.line(&streamed).is_err());
        let counted = |n: u64| {
            json!({ "type": "result",
                "usage": { "server_tool_use": { "web_search_requests": n } } })
        };
        assert_eq!(run.line(&counted(0)), Ok(()));
        assert!(
            run.line(&counted(1))
                .is_err_and(|w| w.names == ["web_search"])
        );
    }

    #[test]
    fn a_server_side_tool_is_found_in_the_transcript_of_this_run_only() -> TestResult {
        let dir = std::env::temp_dir().join(format!("trellis-toolcheck-{}", std::process::id()));
        let folder = dir.join("projects/-a-b--c");
        std::fs::create_dir_all(&folder)?;
        let transcript = folder.join("s-1.jsonl");
        let request =
            |hash: &str| format!("{}\n", json!({ "type": "api-request", "shapeHash": hash }));
        let shape = |hash: &str, tools: Value| {
            let shape = json!({ "type": "api-request-shape", "shapeHash": hash,
                "shape": { "tools": tools } });
            format!("{shape}\n")
        };
        let ours = json!([{ "name": "mcp__trellis__screenshot" }, { "name": "DeferredToolPlaceholder" },
            { "name": "NewClientTool", "type": "custom" }]);
        let advisor = json!([{ "name": "mcp__trellis__screenshot" },
            { "name": "advisor", "type": "advisor_20260301" }]);
        // An older run of this conversation had the advisor; this one has not asked yet.
        let mut log = shape("old", advisor) + &request("old");
        std::fs::write(&transcript, &log)?;
        let mut run = check(Some(dir.clone()));
        run.line(&init(&[]))?;
        assert_eq!(run.clone().line(&text()), Ok(()), "an older run's request");

        log += &(shape("new", ours) + &request("new"));
        std::fs::write(&transcript, &log)?;
        assert_eq!(run.clone().line(&text()), Ok(()));

        // Its outline was written before, so only the request names it.
        std::fs::write(&transcript, log.clone() + &request("old"))?;
        let wrong = run.clone().line(&text());
        assert!(wrong.is_err_and(|w| w.names == ["advisor"]
            && w.found == Found::ServerSide
            && w.can_retry_without()));
        // Accepted by the user.
        let mut accepting = ToolCheck::new(vec!["advisor".into()], Some(dir.clone()));
        accepting.line(&init(&[]))?;
        assert_eq!(accepting.line(&text()), Ok(()));

        // Added during the run: found at the end.
        std::fs::write(&transcript, &log)?;
        run.line(&text())?;
        std::fs::write(&transcript, log + &request("old"))?;
        let wrong = run.line(&json!({ "type": "result" }));
        assert!(wrong.is_err_and(|w| !w.early));
        std::fs::remove_dir_all(&dir)?;
        assert_eq!(
            run.line(&json!({ "type": "result" })),
            Ok(()),
            "no transcript"
        );
        Ok(())
    }

    #[test]
    fn claude_codes_folder_follows_its_variable() {
        let vars = |dir: Option<&'static str>| {
            move |name: &str| match name {
                "CLAUDE_CONFIG_DIR" => dir.map(OsString::from),
                "HOME" => Some("/home/me".into()),
                _ => None,
            }
        };
        assert_eq!(config_dir(vars(None)), Some("/home/me/.claude".into()));
        assert_eq!(config_dir(vars(Some(""))), Some("/home/me/.claude".into()));
        assert_eq!(config_dir(vars(Some("/x"))), Some("/x".into()));
        assert_eq!(config_dir(|_| None), None);
    }
}
