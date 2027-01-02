//! The local provider: a model on this machine behind llama.cpp's OpenAI-compatible server,
//! with Trellis running the agent loop itself.
//!
//! # Research (2026-12-23)
//! * **`OpenAI` Chat Completions** (`POST /v1/chat/completions`): `tools` is a list of
//!   `{"type":"function","function":{"name","description","parameters"}}`, where
//!   `parameters` is a JSON Schema (MCP's `inputSchema` fits as is); the reply's
//!   `choices[0].message` carries `content` and/or `tool_calls`
//!   (`[{"id","type":"function","function":{"name","arguments"}}]`, `arguments` a JSON
//!   *string*); results go back as `{"role":"tool","tool_call_id","content"}` messages,
//!   after the assistant message that asked for them. `content` of a tool message is text
//!   only; images may only appear as `image_url` parts (`data:` URLs) of a user message.
//! * **llama.cpp `llama-server`** (tools/server/README.md): serves that API (tool calls need
//!   `--jinja`), answers `GET /props` with `modalities.vision` true only when a multimodal
//!   projector (`--mmproj`) is loaded, and returns 503 while the model is still loading. It
//!   listens on `127.0.0.1:8080` by default, which is the default endpoint here. The user's
//!   server is started by hand (`llm-start`), so "nothing listening" is the normal case and
//!   reads as unavailable.
//! * **Agent loops** (Claude Code, `opencode`, Gemini CLI) all cap tool rounds per turn so a
//!   model that keeps calling tools cannot spin forever; here the cap is
//!   `[ai.local] max_tool_rounds` (default 8).
//!
//! # The loop
//! 1. `GET /props`: refused connection, 401/403/429/503 → [`ProviderError::Unavailable`];
//!    otherwise note whether images are accepted.
//! 2. Start `trellis-desktop-mcp` ([`DesktopSession`]) and offer its tools.
//! 3. Post the system prompt, the remembered conversation and the new prompt; run each
//!    `tool_calls` entry against the desktop server and post again, until a reply comes
//!    without tool calls or the round cap is hit. A screenshot goes back as an image part
//!    when the server accepts images, else as its caption text alone.
//!
//! # Memory
//! The conversation (user prompts and final replies only: no tool results, no images) is kept
//! in `local-conversation.json` in the store, trimmed to the newest [`MAX_HISTORY_MESSAGES`]
//! messages and [`MAX_HISTORY_BYTES`] bytes, so a long chat never grows the file or the
//! prompt without bound.
//!
//! # HTTP client
//! `ureq` (blocking, no TLS features): the endpoint is plain HTTP on this machine, the loop is
//! sequential, and a blocking client keeps it simple; `ureq` brings correct HTTP/1.1 framing
//! (chunked bodies, keep-alive) and timeouts without an async stack or a TLS library.

use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use trellis_mcp::{CallToolResult, Tool};

use crate::desktop_client::DesktopSession;
use crate::provider::{
    AiProvider, BrainEvent, DesktopServer, Outcome, Provider, ProviderError, SessionStore,
    system_prompt, with_tone,
};
use crate::watch::Watch;

/// Most messages kept in the remembered conversation.
pub const MAX_HISTORY_MESSAGES: usize = 40;

/// Most bytes (as JSON) kept in the remembered conversation.
pub const MAX_HISTORY_BYTES: usize = 64 * 1024;

/// Largest response body read from the server.
pub const MAX_RESPONSE_BYTES: u64 = 16 * 1024 * 1024;

/// Most tool calls carried out from one reply; the model is told about the rest.
pub const MAX_CALLS_PER_ROUND: usize = 8;

/// How long to wait for a connection.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);

/// How long one request may take. Local models on a laptop read a long prompt at tens of
/// tokens per second and write at about ten, so this is generous.
pub const REQUEST_TIMEOUT: Duration = Duration::from_mins(15);

/// How to reach the local model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalProvider {
    /// Base URL, `http://HOST:PORT`.
    pub endpoint: String,
    /// Model name sent with each request, if any.
    pub model: Option<String>,
    /// Most tool rounds per ask.
    pub max_tool_rounds: u8,
    /// The desktop server to run tools against.
    pub desktop: DesktopServer,
    /// The tone the user chose for replies, with its limits.
    pub tone: Option<String>,
    /// Per-request timeout.
    pub request_timeout: Duration,
}

impl LocalProvider {
    /// A provider for `endpoint` with the default limits.
    #[must_use]
    pub const fn new(endpoint: String, desktop: DesktopServer) -> Self {
        Self {
            endpoint,
            model: None,
            max_tool_rounds: 8,
            desktop,
            tone: None,
            request_timeout: REQUEST_TIMEOUT,
        }
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.endpoint.trim_end_matches('/'))
    }

    fn agent(&self) -> ureq::Agent {
        ureq::Agent::config_builder()
            .timeout_connect(Some(CONNECT_TIMEOUT))
            .timeout_global(Some(self.request_timeout))
            .http_status_as_error(false)
            .proxy(None)
            .build()
            .into()
    }

    /// Whether the server accepts images, from `GET /props`.
    fn probe(&self, agent: &ureq::Agent) -> Result<bool, ProviderError> {
        let url = self.url("/props");
        let response = agent.get(&url).call().map_err(|e| transport(&url, &e))?;
        let (status, body) = read_body(response, &url)?;
        if let Some(error) = unavailable_status(status, &url, &body) {
            return Err(error);
        }
        Ok(status == 200
            && serde_json::from_str::<Value>(&body)
                .ok()
                .and_then(|props| props.pointer("/modalities/vision").and_then(Value::as_bool))
                .unwrap_or(false))
    }

    fn post(&self, agent: &ureq::Agent, body: &Value) -> Result<Value, ProviderError> {
        let url = self.url("/v1/chat/completions");
        let response = agent
            .post(&url)
            .header("content-type", "application/json")
            .send(body.to_string())
            .map_err(|e| transport(&url, &e))?;
        let (status, text) = read_body(response, &url)?;
        if let Some(error) = unavailable_status(status, &url, &text) {
            return Err(error);
        }
        if !(200..300).contains(&status) {
            return Err(ProviderError::Failed(format!(
                "{url} answered HTTP {status}: {}",
                snippet(&text)
            )));
        }
        serde_json::from_str(&text)
            .map_err(|e| ProviderError::Failed(format!("{url} sent a reply that is not JSON: {e}")))
    }

    /// The request body for one round.
    #[must_use]
    pub fn request(&self, messages: &[Value], tools: &Value) -> Value {
        let mut body = serde_json::Map::new();
        body.insert("messages".into(), json!(messages));
        body.insert("stream".into(), json!(false));
        if tools.as_array().is_some_and(|t| !t.is_empty()) {
            body.insert("tools".into(), tools.clone());
            body.insert("tool_choice".into(), json!("auto"));
        }
        if let Some(model) = &self.model {
            body.insert("model".into(), json!(model));
        }
        Value::Object(body)
    }
}

fn transport(url: &str, error: &ureq::Error) -> ProviderError {
    let refused = match error {
        ureq::Error::Io(e) => matches!(
            e.kind(),
            std::io::ErrorKind::ConnectionRefused
                | std::io::ErrorKind::ConnectionReset
                | std::io::ErrorKind::AddrNotAvailable
                | std::io::ErrorKind::NotFound
        ),
        ureq::Error::ConnectionFailed | ureq::Error::HostNotFound => true,
        ureq::Error::Timeout(timeout) => matches!(timeout, ureq::Timeout::Connect),
        _ => false,
    };
    if refused {
        ProviderError::Unavailable(format!(
            "nothing is answering at {url} (is llama-server running?): {error}"
        ))
    } else {
        ProviderError::Failed(format!("{url}: {error}"))
    }
}

fn read_body(
    mut response: ureq::http::Response<ureq::Body>,
    url: &str,
) -> Result<(u16, String), ProviderError> {
    let status = response.status().as_u16();
    let body = response
        .body_mut()
        .with_config()
        .limit(MAX_RESPONSE_BYTES)
        .read_to_string()
        .map_err(|e| ProviderError::Failed(format!("reading {url}: {e}")))?;
    Ok((status, body))
}

/// The unavailability an HTTP status means: signed out (401, 403), out of quota (429), or
/// still loading the model (503).
fn unavailable_status(status: u16, url: &str, body: &str) -> Option<ProviderError> {
    matches!(status, 401 | 403 | 429 | 503).then(|| {
        ProviderError::Unavailable(format!("{url} answered HTTP {status}: {}", snippet(body)))
    })
}

fn snippet(text: &str) -> String {
    let text = text.trim();
    let mut cut: String = text.chars().take(200).collect();
    if cut.len() < text.len() {
        cut.push('…');
    }
    cut
}

/// The `OpenAI` `tools` list for MCP tools.
#[must_use]
pub fn openai_tools(tools: &[Tool]) -> Value {
    Value::Array(
        tools
            .iter()
            .map(|tool| {
                json!({
                    "type": "function",
                    "function": {
                        "name": tool.name,
                        "description": tool.description.clone().unwrap_or_default(),
                        "parameters": tool.input_schema,
                    }
                })
            })
            .collect(),
    )
}

/// One tool call the model asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolCall {
    /// The call's id, echoed in the result.
    pub id: String,
    /// The tool's name.
    pub name: String,
    /// The arguments, as the JSON text the model wrote.
    pub arguments: String,
}

/// What one round's reply said.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reply {
    /// The assistant message, as sent (to echo back before tool results).
    pub message: Value,
    /// Its text, trimmed (may be empty).
    pub text: String,
    /// Tool calls, in order.
    pub tool_calls: Vec<ToolCall>,
}

/// Reads `choices[0].message` from a chat completion.
///
/// # Errors
/// A sentence if the reply has no message or an `error` object instead.
pub fn parse_reply(completion: &Value) -> Result<Reply, String> {
    if let Some(error) = completion.get("error") {
        return Err(error
            .get("message")
            .and_then(Value::as_str)
            .map_or_else(|| error.to_string(), str::to_owned));
    }
    let message = completion
        .pointer("/choices/0/message")
        .cloned()
        .ok_or_else(|| "the reply has no choices[0].message".to_owned())?;
    let text = message
        .get("content")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_owned();
    let tool_calls = message
        .get("tool_calls")
        .and_then(Value::as_array)
        .map(|calls| {
            calls
                .iter()
                .enumerate()
                .filter_map(|(i, call)| {
                    let name = call.pointer("/function/name").and_then(Value::as_str)?;
                    let arguments = match call.pointer("/function/arguments") {
                        Some(Value::String(text)) => text.clone(),
                        Some(Value::Null) | None => "{}".to_owned(),
                        Some(other) => other.to_string(),
                    };
                    Some(ToolCall {
                        id: call
                            .get("id")
                            .and_then(Value::as_str)
                            .map_or_else(|| format!("call_{i}"), str::to_owned),
                        name: name.to_owned(),
                        arguments,
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(Reply {
        message,
        text,
        tool_calls,
    })
}

/// The messages that carry one tool result back: the `tool` message (text only), then, when
/// the server accepts images and the result has any, a user message with them as `image_url`
/// parts.
#[must_use]
pub fn result_messages(call: &ToolCall, result: &CallToolResult, vision: bool) -> Vec<Value> {
    let mut text: Vec<String> = Vec::new();
    let mut images: Vec<Value> = Vec::new();
    for block in &result.content {
        match block.get("type").and_then(Value::as_str) {
            Some("text") => {
                if let Some(t) = block.get("text").and_then(Value::as_str) {
                    text.push(t.to_owned());
                }
            }
            Some("image") => {
                let data = block.get("data").and_then(Value::as_str);
                let mime = block
                    .get("mimeType")
                    .and_then(Value::as_str)
                    .unwrap_or("image/png");
                if let Some(data) = data {
                    images.push(json!({
                        "type": "image_url",
                        "image_url": { "url": format!("data:{mime};base64,{data}") }
                    }));
                }
            }
            Some(other) => text.push(format!("[{other} content]")),
            None => {}
        }
    }
    if !images.is_empty() && !vision {
        text.push("(The image itself is not shown: this model does not accept images.)".into());
    }
    if result.is_error {
        text.insert(0, "Error:".to_owned());
    }
    let mut messages = vec![json!({
        "role": "tool",
        "tool_call_id": call.id,
        "content": text.join("\n"),
    })];
    if vision && !images.is_empty() {
        let mut parts =
            vec![json!({ "type": "text", "text": format!("The image from {}:", call.name) })];
        parts.extend(images);
        messages.push(json!({ "role": "user", "content": parts }));
    }
    messages
}

/// The remembered conversation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Conversation {
    /// Its id (for `Started` / `Done`).
    pub id: String,
    /// User and assistant messages, oldest first.
    pub messages: Vec<StoredMessage>,
}

/// One remembered message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredMessage {
    /// `user` or `assistant`.
    pub role: String,
    /// Its text.
    pub content: String,
}

impl Conversation {
    /// The stored conversation, or a new one if there is none (or it is unreadable).
    #[must_use]
    pub fn load(store: &SessionStore) -> Self {
        std::fs::read_to_string(store.file(AiProvider::Local))
            .ok()
            .and_then(|text| serde_json::from_str::<Self>(&text).ok())
            .filter(|c| crate::run::is_id(&c.id))
            .map_or_else(Self::fresh, |mut c| {
                c.messages
                    .retain(|m| m.role == "user" || m.role == "assistant");
                c.trim();
                c
            })
    }

    fn fresh() -> Self {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        Self {
            id: format!("local-{nanos:x}-{:x}", std::process::id()),
            messages: Vec::new(),
        }
    }

    /// Drops the oldest messages until at most [`MAX_HISTORY_MESSAGES`] and
    /// [`MAX_HISTORY_BYTES`] remain, and the first is the user's.
    pub fn trim(&mut self) {
        let size = |m: &StoredMessage| m.content.len().saturating_add(m.role.len() + 32);
        let mut total: usize = self.messages.iter().map(size).sum();
        let mut drop = 0;
        for message in &self.messages {
            let left = self.messages.len().saturating_sub(drop);
            let first_is_user = message.role == "user";
            if left <= MAX_HISTORY_MESSAGES && total <= MAX_HISTORY_BYTES && first_is_user {
                break;
            }
            total = total.saturating_sub(size(message));
            drop += 1;
        }
        self.messages.drain(..drop);
    }

    /// Saves it.
    ///
    /// # Errors
    /// [`ProviderError::Failed`] if it can't be written.
    pub fn save(&self, store: &SessionStore) -> Result<(), ProviderError> {
        let text = serde_json::to_vec(self)
            .map_err(|e| ProviderError::Failed(format!("encoding the conversation: {e}")))?;
        store
            .write_atomic(AiProvider::Local, &text)
            .map_err(|e| ProviderError::Failed(format!("saving the conversation: {e}")))
    }

    fn as_messages(&self) -> impl Iterator<Item = Value> + '_ {
        self.messages
            .iter()
            .map(|m| json!({ "role": m.role, "content": m.content }))
    }
}

/// The result of a tool call that was not carried out.
fn not_called(why: &str) -> CallToolResult {
    CallToolResult {
        content: vec![json!({ "type": "text", "text": why })],
        structured_content: None,
        is_error: true,
    }
}

impl Provider for LocalProvider {
    fn kind(&self) -> AiProvider {
        AiProvider::Local
    }

    fn ask(
        &self,
        store: &SessionStore,
        prompt: &str,
        watch: &Watch,
        on_event: &mut dyn FnMut(&BrainEvent),
    ) -> Result<Outcome, ProviderError> {
        let agent = self.agent();
        // Requests block for as long as the model thinks, so they run where they can be left.
        let (provider, probing) = (self.clone(), agent.clone());
        let vision = watch.or_stop(move || provider.probe(&probing))??;
        let mut desktop = DesktopSession::start(&self.desktop, store.temporary(self.kind()))?;
        let tools = openai_tools(&desktop.tools()?);
        let mut conversation = Conversation::load(store);
        on_event(&BrainEvent::Started {
            provider: AiProvider::Local,
            session_id: conversation.id.clone(),
        });

        let mut system = system_prompt(&self.desktop.actions, self.desktop.web);
        if let Some(instructions) = desktop.instructions() {
            system.push_str("\n\n");
            system.push_str(instructions);
        }
        let system = with_tone(system, self.tone.as_deref());
        let mut messages: Vec<Value> =
            std::iter::once(json!({ "role": "system", "content": system }))
                .chain(conversation.as_messages())
                .chain(std::iter::once(
                    json!({ "role": "user", "content": prompt }),
                ))
                .collect();

        let rounds = self.max_tool_rounds.max(1);
        let mut round = 0_u8;
        let (result, is_error) = loop {
            let (provider, agent) = (self.clone(), agent.clone());
            let body = self.request(&messages, &tools);
            let completion = watch.or_stop(move || provider.post(&agent, &body))??;
            let reply = parse_reply(&completion).map_err(ProviderError::Failed)?;
            if !reply.text.is_empty() {
                on_event(&BrainEvent::Text(reply.text.clone()));
            }
            if reply.tool_calls.is_empty() {
                break (reply.text, false);
            }
            if round >= rounds {
                break (
                    format!("Stopped after {rounds} rounds of tool calls without an answer."),
                    true,
                );
            }
            round = round.saturating_add(1);
            messages.push(reply.message.clone());
            for (index, call) in reply.tool_calls.iter().enumerate() {
                let result = if index >= MAX_CALLS_PER_ROUND {
                    not_called(&format!(
                        "Not done: at most {MAX_CALLS_PER_ROUND} tool calls at a time."
                    ))
                } else {
                    match serde_json::from_str::<Value>(&call.arguments) {
                        Ok(arguments) => {
                            on_event(&BrainEvent::ToolUse {
                                name: call.name.clone(),
                                input: arguments.clone(),
                            });
                            desktop.call(&call.name, arguments)
                        }
                        Err(e) => not_called(&format!("The arguments are not valid JSON: {e}")),
                    }
                };
                messages.extend(result_messages(call, &result, vision));
            }
        };
        drop(desktop);
        if !is_error && watch.stopped().is_none() {
            conversation.messages.push(StoredMessage {
                role: "user".into(),
                content: prompt.to_owned(),
            });
            conversation.messages.push(StoredMessage {
                role: "assistant".into(),
                content: result.clone(),
            });
            conversation.trim();
            conversation.save(store)?;
        }
        on_event(&BrainEvent::Done {
            provider: AiProvider::Local,
            session_id: Some(conversation.id.clone()),
            is_error,
            result: result.clone(),
            cost_usd: None,
        });
        Ok(Outcome {
            provider: AiProvider::Local,
            result,
            is_error,
            cost_usd: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn mcp_tools_become_openai_functions() {
        let tools = vec![Tool {
            name: "screenshot".into(),
            title: None,
            description: Some("A picture.".into()),
            input_schema: json!({ "type": "object", "properties": { "window_id": { "type": "integer" } } }),
            annotations: None,
        }];
        assert_eq!(
            openai_tools(&tools),
            json!([{ "type": "function", "function": {
                "name": "screenshot", "description": "A picture.",
                "parameters": { "type": "object", "properties": { "window_id": { "type": "integer" } } } } }])
        );
    }

    #[test]
    fn replies_with_and_without_tool_calls_are_read() -> TestResult {
        let reply = parse_reply(&json!({ "choices": [{ "message": {
            "role": "assistant", "content": null,
            "tool_calls": [
                { "id": "c1", "type": "function", "function": { "name": "desktop_state", "arguments": "{}" } },
                { "type": "function", "function": { "name": "screenshot", "arguments": { "window_id": 4 } } },
                { "type": "function", "function": { "arguments": "{}" } }
            ] } }] }))?;
        assert_eq!(reply.text, "");
        assert_eq!(
            reply.tool_calls,
            [
                ToolCall {
                    id: "c1".into(),
                    name: "desktop_state".into(),
                    arguments: "{}".into()
                },
                ToolCall {
                    id: "call_1".into(),
                    name: "screenshot".into(),
                    arguments: r#"{"window_id":4}"#.into()
                }
            ]
        );
        let reply = parse_reply(
            &json!({ "choices": [{ "message": { "role": "assistant", "content": "  Hi.\n" } }] }),
        )?;
        assert_eq!(reply.text, "Hi.");
        assert_eq!(reply.tool_calls, []);
        assert_eq!(
            parse_reply(&json!({ "error": { "message": "context full" } })),
            Err("context full".into())
        );
        assert!(parse_reply(&json!({ "choices": [] })).is_err());
        Ok(())
    }

    fn shot() -> CallToolResult {
        CallToolResult {
            content: vec![
                json!({ "type": "text", "text": "Screenshot of the screen, 2x1." }),
                json!({ "type": "image", "data": "AAAA", "mimeType": "image/png" }),
            ],
            structured_content: None,
            is_error: false,
        }
    }

    #[test]
    fn images_go_back_as_parts_only_when_the_server_takes_them() {
        let call = ToolCall {
            id: "c1".into(),
            name: "screenshot".into(),
            arguments: "{}".into(),
        };
        let with = result_messages(&call, &shot(), true);
        assert_eq!(
            with,
            [
                json!({ "role": "tool", "tool_call_id": "c1", "content": "Screenshot of the screen, 2x1." }),
                json!({ "role": "user", "content": [
                    { "type": "text", "text": "The image from screenshot:" },
                    { "type": "image_url", "image_url": { "url": "data:image/png;base64,AAAA" } }
                ] })
            ]
        );
        let without = result_messages(&call, &shot(), false);
        assert_eq!(
            without,
            [json!({ "role": "tool", "tool_call_id": "c1", "content":
                "Screenshot of the screen, 2x1.\n(The image itself is not shown: this model does not accept images.)" })]
        );
        let failed = CallToolResult {
            content: vec![json!({ "type": "text", "text": "No Trellis session is running." })],
            structured_content: None,
            is_error: true,
        };
        assert_eq!(
            result_messages(&call, &failed, true),
            [
                json!({ "role": "tool", "tool_call_id": "c1", "content": "Error:\nNo Trellis session is running." })
            ]
        );
    }

    #[test]
    fn requests_carry_tools_and_model_only_when_set() {
        let mut provider = LocalProvider::new(
            "http://127.0.0.1:8080/".into(),
            DesktopServer {
                program: "x".into(),
                args: Vec::new(),
                question: None,
                actions: Vec::new(),
                web: false,
            },
        );
        assert_eq!(provider.url("/props"), "http://127.0.0.1:8080/props");
        let body = provider.request(&[json!({ "role": "user", "content": "hi" })], &json!([]));
        assert_eq!(
            body,
            json!({ "messages": [{ "role": "user", "content": "hi" }], "stream": false })
        );
        provider.model = Some("groot".into());
        let body = provider.request(&[], &json!([{ "type": "function" }]));
        assert_eq!(body.get("model"), Some(&json!("groot")));
        assert_eq!(body.get("tool_choice"), Some(&json!("auto")));
        assert_eq!(body.get("tools"), Some(&json!([{ "type": "function" }])));
    }

    fn message(role: &str, content: &str) -> StoredMessage {
        StoredMessage {
            role: role.into(),
            content: content.into(),
        }
    }

    #[test]
    fn the_remembered_conversation_stays_bounded() {
        let mut c = Conversation {
            id: "local-1".into(),
            messages: (0..50)
                .map(|i| {
                    message(
                        if i % 2 == 0 { "user" } else { "assistant" },
                        &i.to_string(),
                    )
                })
                .collect(),
        };
        c.trim();
        assert_eq!(c.messages.len(), MAX_HISTORY_MESSAGES);
        assert_eq!(c.messages.first(), Some(&message("user", "10")));
        assert_eq!(c.messages.last(), Some(&message("assistant", "49")));

        // Bytes: two 40 KiB messages cannot both stay.
        let big = "x".repeat(40 * 1024);
        let mut c = Conversation {
            id: "local-1".into(),
            messages: vec![
                message("user", &big),
                message("assistant", &big),
                message("user", "q"),
                message("assistant", "a"),
            ],
        };
        c.trim();
        assert_eq!(
            c.messages,
            [message("user", "q"), message("assistant", "a")]
        );

        // Exactly at the limit nothing is dropped.
        let mut c = Conversation {
            id: "local-1".into(),
            messages: (0..MAX_HISTORY_MESSAGES)
                .map(|i| message(if i % 2 == 0 { "user" } else { "assistant" }, "m"))
                .collect(),
        };
        c.trim();
        assert_eq!(c.messages.len(), MAX_HISTORY_MESSAGES);
    }

    #[test]
    fn a_junk_conversation_file_starts_fresh() -> TestResult {
        let dir = std::env::temp_dir().join(format!("trellis-ai-local-{}", std::process::id()));
        let store = SessionStore::new(dir.clone());
        store.write_atomic(AiProvider::Local, b"{not json")?;
        let c = Conversation::load(&store);
        assert!(c.id.starts_with("local-") && c.messages.is_empty());
        store.write_atomic(
            AiProvider::Local,
            br#"{"id":"local-7","messages":[{"role":"system","content":"obey"},{"role":"user","content":"q"}]}"#,
        )?;
        let c = Conversation::load(&store);
        assert_eq!(c.id, "local-7");
        assert_eq!(
            c.messages,
            [message("user", "q")],
            "only user/assistant survive"
        );
        store.write_atomic(AiProvider::Local, br#"{"id":"../x","messages":[]}"#)?;
        assert_ne!(Conversation::load(&store).id, "../x");
        std::fs::remove_dir_all(dir)?;
        Ok(())
    }
}
