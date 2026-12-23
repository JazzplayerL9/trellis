//! A scriptable MCP server over stdio, used by `trellis-mcp`'s integration tests.
//!
//! `fake_mcp_server <mode> [probe-file] [probe-socket]`, where `mode` is one of:
//! * `modern`: answers `server/discover`, requires `_meta.protocolVersion` on every request,
//!   pages `tools/list` in two pages, and sends a notification, a `sampling/createMessage`
//!   request (which the client must refuse) and a `ping` before answering `tools/call`. The
//!   `audit` tool reports whether the client refused sampling and answered the ping.
//! * `legacy`: answers `server/discover` with `-32601`, then does the `initialize` handshake and
//!   refuses `tools/list` until `notifications/initialized` arrives.
//! * `legacy-silent`: never answers `server/discover`.
//! * `legacy-late`: answers `server/discover` only after `initialize` arrives (a stale reply).
//! * `no-common`: answers `server/discover` with `-32022`, and exits with status 3 if it then
//!   receives `initialize` (the client must not fall back).
//! * `input-required`: modern, but every `tools/call` asks for input.
//! * `endless`: modern, and `tools/list` always returns another cursor.
//! * `huge`: modern, and `tools/call` returns a line over the 8 MiB limit.
//! * `exit-7`: modern, and exits with status 7 when stdin closes.
//! * `stubborn`: modern, and ignores stdin closing (it must be sent `SIGTERM`).
//! * `probe`: modern, and the `probe` tool tries to read `probe-file` and connect to
//!   `probe-socket`, reporting `read=ok|denied` and `connect=ok|denied`.
//!
//! Lines go to stdout only as JSON-RPC; diagnostics go to stderr. (`legacy` answers
//! `server/discover` through the catch-all `Method not found` arm.)

// Test scaffolding: one flat dispatch table reads better than splitting it, and the reply
// helpers take owned JSON because every call site builds it inline.
#![allow(clippy::too_many_lines, clippy::needless_pass_by_value)]

use std::io::{BufRead, Write};

use serde_json::{Value, json};

const MODERN: &str = "2026-07-28";

fn main() -> std::process::ExitCode {
    let args: Vec<String> = std::env::args().collect();
    let mode = args.get(1).cloned().unwrap_or_default();
    let probe_file = args.get(2).cloned().unwrap_or_default();
    let probe_socket = args.get(3).cloned().unwrap_or_default();
    let mut server = Server {
        mode,
        probe_file,
        probe_socket,
        initialized: false,
        pending_discover: None,
        sampling_refused: false,
        ping_answered: false,
        out: std::io::stdout(),
    };
    let stdin = std::io::stdin();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        let Ok(msg) = serde_json::from_str::<Value>(&line) else {
            let _ = writeln!(std::io::stderr(), "fake: bad line {line:?}");
            continue;
        };
        match server.handle(&msg) {
            Ok(true) => {}
            Ok(false) => return std::process::ExitCode::from(3),
            Err(e) => {
                let _ = writeln!(std::io::stderr(), "fake: {e}");
                return std::process::ExitCode::FAILURE;
            }
        }
    }
    match server.mode.as_str() {
        "exit-7" => std::process::ExitCode::from(7),
        "stubborn" => loop {
            std::thread::sleep(std::time::Duration::from_secs(60));
        },
        _ => std::process::ExitCode::SUCCESS,
    }
}

struct Server {
    mode: String,
    probe_file: String,
    probe_socket: String,
    initialized: bool,
    pending_discover: Option<Value>,
    sampling_refused: bool,
    ping_answered: bool,
    out: std::io::Stdout,
}

impl Server {
    fn send(&mut self, value: &Value) -> std::io::Result<()> {
        let mut text = value.to_string();
        text.push('\n');
        self.out.write_all(text.as_bytes())?;
        self.out.flush()
    }

    fn reply(&mut self, id: &Value, result: Value) -> std::io::Result<()> {
        self.send(&json!({"jsonrpc": "2.0", "id": id, "result": result}))
    }

    fn fail(&mut self, id: &Value, code: i64, message: &str, data: Value) -> std::io::Result<()> {
        self.send(&json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message, "data": data}}))
    }

    fn modern(&self) -> bool {
        matches!(
            self.mode.as_str(),
            "modern" | "input-required" | "endless" | "huge" | "probe" | "exit-7" | "stubborn"
        )
    }

    /// Returns `Ok(false)` to exit with status 3 (a forbidden fallback happened).
    fn handle(&mut self, msg: &Value) -> std::io::Result<bool> {
        let method = msg
            .get("method")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let Some(id) = msg.get("id").cloned() else {
            if method == "notifications/initialized" {
                self.initialized = true;
            }
            return Ok(true);
        };
        if method.is_empty() {
            // A reply to one of our own requests.
            if id == json!("s1") {
                self.sampling_refused =
                    msg.pointer("/error/code").and_then(Value::as_i64) == Some(-32601);
            } else if id == json!("p1") {
                self.ping_answered = msg.get("result") == Some(&json!({}));
            }
            return Ok(true);
        }
        if self.modern() && method != "server/discover" {
            let version = msg.pointer("/params/_meta/io.modelcontextprotocol~1protocolVersion");
            if version.and_then(Value::as_str) != Some(MODERN) {
                self.fail(&id, -32602, "missing _meta protocolVersion", Value::Null)?;
                return Ok(true);
            }
        }
        match (self.mode.as_str(), method.as_str()) {
            (_, "server/discover") if self.modern() => self.reply(
                &id,
                json!({
                    "resultType": "complete",
                    "supportedVersions": [MODERN],
                    "capabilities": {"tools": {}, "resources": {}},
                    "instructions": "fake server",
                    "ttlMs": 0,
                    "cacheScope": "private",
                }),
            )?,
            ("legacy-silent", "server/discover") => {}
            ("legacy-late", "server/discover") => self.pending_discover = Some(id),
            ("no-common", "server/discover") => self.fail(
                &id,
                -32022,
                "Unsupported protocol version",
                json!({"supported": ["2027-01-01"], "requested": MODERN}),
            )?,
            ("no-common", "initialize") => return Ok(false),
            (_, "initialize") => {
                if let Some(stale) = self.pending_discover.take() {
                    self.fail(&stale, -32601, "late", Value::Null)?;
                }
                self.reply(
                    &id,
                    json!({
                        "protocolVersion": "2025-11-25",
                        "capabilities": {"tools": {}},
                        "serverInfo": {"name": "fake", "version": "0"},
                        "instructions": "legacy fake",
                    }),
                )?;
            }
            (_, "tools/list") => self.tools_list(&id, msg)?,
            ("input-required", "tools/call") => self.reply(
                &id,
                json!({"resultType": "input_required", "inputRequests": {}}),
            )?,
            ("huge", "tools/call") => self.reply(
                &id,
                json!({"content": [{"type": "text", "text": "x".repeat(9 * 1024 * 1024)}]}),
            )?,
            ("probe", "tools/call") => {
                let read = if std::fs::read(&self.probe_file).is_ok() { "ok" } else { "denied" };
                let connect = if std::os::unix::net::UnixStream::connect(&self.probe_socket).is_ok() {
                    "ok"
                } else {
                    "denied"
                };
                let home = std::env::var("HOME").unwrap_or_default();
                self.reply(
                    &id,
                    json!({"content": [{"type": "text", "text": format!("read={read} connect={connect} home={home}")}]}),
                )?;
            }
            ("modern", "tools/call")
                if msg.pointer("/params/name").and_then(Value::as_str) == Some("audit") =>
            {
                let text = format!(
                    "sampling_refused={} ping_answered={}",
                    self.sampling_refused, self.ping_answered
                );
                self.reply(&id, json!({"content": [{"type": "text", "text": text}]}))?;
            }
            ("modern", "tools/call") => {
                self.send(&json!({"jsonrpc": "2.0", "method": "notifications/progress", "params": {}}))?;
                self.send(&json!({"jsonrpc": "2.0", "id": "s1", "method": "sampling/createMessage", "params": {}}))?;
                self.send(&json!({"jsonrpc": "2.0", "id": "p1", "method": "ping"}))?;
                let text = msg
                    .pointer("/params/arguments/text")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                self.reply(&id, json!({"content": [{"type": "text", "text": text}], "isError": false}))?;
            }
            (_, "tools/call") => self.reply(&id, json!({"content": [{"type": "text", "text": "legacy-ok"}]}))?,
            (_, "resources/list") => self.reply(
                &id,
                json!({"resources": [{"uri": "fake://a", "name": "a"}], "ttlMs": 0, "cacheScope": "private"}),
            )?,
            (_, "resources/read") => self.reply(
                &id,
                json!({"contents": [{"uri": "fake://a", "text": "hello"}], "ttlMs": 0, "cacheScope": "private"}),
            )?,
            _ => self.fail(&id, -32601, "Method not found", Value::Null)?,
        }
        Ok(true)
    }

    fn tools_list(&mut self, id: &Value, msg: &Value) -> std::io::Result<()> {
        if !self.modern() && !self.initialized {
            return self.fail(id, -32600, "not initialized", Value::Null);
        }
        let cursor = msg.pointer("/params/cursor").and_then(Value::as_str);
        let tool = |name: &str, read_only: bool| json!({"name": name, "description": format!("{name} tool"), "inputSchema": {"type": "object"}, "annotations": {"readOnlyHint": read_only}});
        let page = match (self.mode.as_str(), cursor) {
            ("endless", _) => json!({"tools": [], "nextCursor": "again"}),
            (_, None) => json!({"tools": [tool("echo", true)], "nextCursor": "page-2"}),
            (_, Some("page-2")) => json!({"tools": [tool("probe", false)]}),
            (_, Some(_)) => return self.fail(id, -32602, "bad cursor", Value::Null),
        };
        self.reply(id, page)
    }
}
