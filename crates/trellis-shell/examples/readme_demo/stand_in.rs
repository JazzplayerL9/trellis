//! Plays Claude Code in a rehearsal, so that trying out the storyboard asks no real AI, and in
//! the clip of the card, which says so.
//!
//! It is started by `trellis-ai` in place of `claude`, with the same arguments, and uses the
//! real `trellis-desktop-mcp`. Never for a published recording that does
//! not say it.

use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::process::{Command, Stdio};
use std::thread;
use std::time::Duration;

use serde_json::{Value, json};

use crate::{AnyError, storyboard};

const FOCUS: &str = include_str!("../../../trellis-rhai-host/examples/widgets/focus.rhai");
const SYSTEM: &str = include_str!("../../../trellis-rhai-host/examples/widgets/system.rhai");

/// Answers the question on stdin. `args` are those `claude` would have got.
///
/// # Errors
/// If the desktop's server cannot be used.
pub fn answer(args: &[String]) -> Result<(), AnyError> {
    let mut question = String::new();
    std::io::stdin().read_to_string(&mut question)?;
    let (tool, input, reply) = if question.contains(storyboard::DUE) {
        let input = json!({ "command": storyboard::DUE_COMMAND });
        ("run_in_terminal", input, "This looks it up in your list.")
    } else if question.contains("orange") {
        let script = FOCUS.replace("\"accent\"", "\"warning\"");
        let input = json!({ "name": "Focus", "script": script });
        ("update_widget", input, "Your timer is **orange** now.")
    } else if question.contains("countdown") {
        let input = json!({ "name": "Focus", "script": FOCUS, "place": "top-left" });
        ("create_widget", input, "Your timer is at the top left.")
    } else {
        let input = json!({ "name": "System", "script": SYSTEM });
        (
            "create_widget",
            input,
            "Your system monitor is at the top right.",
        )
    };
    say(&json!({ "type": "system", "subtype": "init", "session_id": "rehearsal", "tools": [] }))?;
    thread::sleep(Duration::from_secs(3));
    say(&json!({ "type": "assistant", "message": { "content": [
        { "type": "tool_use", "name": format!("mcp__trellis__{tool}"), "input": input } ] } }))?;
    call(args, tool, &input)?;
    thread::sleep(Duration::from_secs(1));
    for word in reply.split_inclusive(' ') {
        say(
            &json!({ "type": "stream_event", "event": { "type": "content_block_delta",
            "delta": { "type": "text_delta", "text": word } } }),
        )?;
        thread::sleep(Duration::from_millis(80));
    }
    say(
        &json!({ "type": "assistant", "message": { "content": [{ "type": "text", "text": reply }] } }),
    )?;
    say(
        &json!({ "type": "result", "subtype": "success", "is_error": false, "result": reply,
        "session_id": "rehearsal" }),
    )
}

fn say(line: &Value) -> Result<(), AnyError> {
    let mut out = std::io::stdout();
    writeln!(out, "{line}")?;
    out.flush()?;
    Ok(())
}

/// Calls `tool` of the server in `--mcp-config`, which is JSON or a file with it.
fn call(args: &[String], tool: &str, input: &Value) -> Result<(), AnyError> {
    let at = args.iter().position(|a| a == "--mcp-config");
    let config = at.and_then(|at| args.get(at + 1)).ok_or("no server")?;
    let config: Value = match serde_json::from_str(config) {
        Ok(config) => config,
        Err(_) => serde_json::from_str(&std::fs::read_to_string(config)?)?,
    };
    let server = config.pointer("/mcpServers/trellis").ok_or("no trellis")?;
    let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
    let mut command = Command::new(server.get("command").map(text).unwrap_or_default());
    for arg in server
        .get("args")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        command.arg(text(arg));
    }
    for (name, value) in server
        .get("env")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
    {
        command.env(name, text(value));
    }
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let request = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                          "params": { "name": tool, "arguments": input } });
    writeln!(child.stdin.take().ok_or("no stdin")?, "{request}")?;
    let mut reply = String::new();
    BufReader::new(child.stdout.take().ok_or("no stdout")?).read_line(&mut reply)?;
    child.wait()?;
    let reply: Value = serde_json::from_str(&reply)?;
    // Left out when all is well, as MCP allows.
    let failed = reply.pointer("/result/isError") == Some(&json!(true));
    if reply.get("result").is_some() && !failed {
        Ok(())
    } else {
        Err(format!("{tool} failed: {reply}").into())
    }
}
