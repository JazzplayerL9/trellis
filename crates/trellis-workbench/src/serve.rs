//! The gateway as an MCP server on stdio.
//!
//! One call runs at a time; more wait in line. While one runs, three things end it at once by
//! dropping it, which also withdraws a card that is waiting:
//! * the client hangs up (Stop, a closed panel, `trellis-ai` ended): the server ends, even if
//!   nobody reads the answer it is writing;
//! * Privacy Blackout or the lock begins: the server ends;
//! * the client cancels this request (`notifications/cancelled`): no answer is owed, and the
//!   next request is served.
//!
//! Both protocol eras are answered, as in `trellis-ai`'s desktop server.

use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt as _};
use tokio::sync::{mpsc, watch};
use trellis_mcp::McpError;
use trellis_mcp::client::read_bounded_line;
use trellis_mcp::jsonrpc::{
    INVALID_PARAMS, Incoming, MAX_MESSAGE_BYTES, METHOD_NOT_FOUND, RequestId, RpcError,
    decode_line, encode_response,
};
use trellis_mcp::protocol::{LEGACY_PROTOCOL_VERSIONS, MODERN_PROTOCOL_VERSION};
use trellis_proto::line_reader::BoundedLineReader;

use crate::approval::Approver;
use crate::gateway::Gateway;

/// The name the server reports; Claude Code puts it in front of its tools
/// (`mcp__workshop__read_file`).
pub const SERVER_NAME: &str = "workshop";

/// Requests that may wait in line.
const QUEUE: usize = 16;

/// Most cancelled requests remembered; older ones have long been answered.
const MAX_CANCELLED: usize = 64;

/// How long a client that hung up may take to read an answer that is on its way.
const LAST_WORDS: Duration = Duration::from_secs(2);

/// Serves `gateway` until the client hangs up or the AI is paused.
///
/// # Errors
/// [`McpError`] if writing an answer fails.
pub async fn serve<A, R, W>(
    mut gateway: Gateway<A>,
    input: R,
    mut output: W,
) -> Result<(), McpError>
where
    A: Approver + Send,
    R: AsyncRead + Send + Unpin + 'static,
    W: AsyncWrite + Send + Unpin,
{
    let (cancelled, mut cancelling) = watch::channel(Vec::new());
    let (requests, mut line) = mpsc::channel(QUEUE);
    let reader = tokio::spawn(read(input, requests, cancelled));
    let guard = gateway.guard().clone();
    let result = loop {
        let Some((id, method, params)) = line.recv().await else {
            break Ok(());
        };
        let outcome = tokio::select! {
            biased;
            // Also ready once the reader is gone, because the client hung up: what is still in
            // line is then dropped, and the loop ends.
            _ = cancelling.wait_for(|cancelled| cancelled.contains(&id)) => continue,
            // Before the pause, so that it is always begun: the user is told about an emergency
            // stop that is cut off. It looks for a pause itself before it does anything.
            outcome = answer(&mut gateway, &method, &params) => outcome,
            () = guard.until_paused(), if method.starts_with("tools/") => break Ok(()),
        };
        let sent = async {
            let reply = encode_response(&id, outcome)?;
            output.write_all(reply.as_bytes()).await?;
            output.flush().await?;
            Ok::<_, McpError>(())
        };
        let unread = async {
            // Only ends when the reader is gone, because the client hung up.
            let _ = cancelling.wait_for(|_| false).await;
            tokio::time::sleep(LAST_WORDS).await;
        };
        tokio::select! {
            sent = sent => if let Err(error) = sent {
                break Err(error);
            },
            () = unread => break Ok(()),
        }
    };
    reader.abort();
    result
}

type Request = (RequestId, String, Value);

/// Reads messages: requests go in line, and cancelled ones are published at once. Returning
/// drops `cancelled`, which tells the server that the client hung up.
async fn read<R: AsyncRead + Send + Unpin>(
    input: R,
    requests: mpsc::Sender<Request>,
    cancelled: watch::Sender<Vec<RequestId>>,
) {
    let mut reader = BoundedLineReader::new(input, MAX_MESSAGE_BYTES);
    loop {
        let line = match read_bounded_line(&mut reader).await {
            Ok(Some(line)) => line,
            Err(McpError::MessageTooLarge { .. } | McpError::Protocol(_)) => {
                tracing::warn!("skipping a message that cannot be read");
                continue;
            }
            Ok(None) | Err(_) => break,
        };
        if line.trim().is_empty() {
            continue;
        }
        match decode_line(&line) {
            // A client that sends more than fits in the line is not one to wait for.
            Ok(Incoming::Request { id, method, params }) => {
                if requests.try_send((id, method, params)).is_err() {
                    break;
                }
            }
            Ok(Incoming::Notification { method, params })
                if method == "notifications/cancelled" =>
            {
                if let Some(id) = params
                    .get("requestId")
                    .and_then(|id| serde_json::from_value::<RequestId>(id.clone()).ok())
                {
                    cancelled.send_modify(|ids| {
                        let extra = (ids.len() + 1).saturating_sub(MAX_CANCELLED);
                        ids.drain(..extra);
                        ids.push(id);
                    });
                }
            }
            Ok(Incoming::Notification { .. } | Incoming::Response { .. }) => {}
            Err(error) => tracing::warn!(%error, "ignoring an undecodable line"),
        }
    }
}

async fn answer<A: Approver + Send>(
    gateway: &mut Gateway<A>,
    method: &str,
    params: &Value,
) -> Result<Value, RpcError> {
    match method {
        "server/discover" => Ok(describe(json!({
            "supportedVersions": [MODERN_PROTOCOL_VERSION]
        }))),
        "initialize" => {
            let asked = params.get("protocolVersion").and_then(Value::as_str);
            let version = LEGACY_PROTOCOL_VERSIONS
                .iter()
                .find(|known| Some(**known) == asked)
                .or_else(|| LEGACY_PROTOCOL_VERSIONS.first());
            Ok(describe(json!({ "protocolVersion": version })))
        }
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({ "tools": gateway.definitions().await })),
        "tools/call" => {
            let name = params
                .get("name")
                .and_then(Value::as_str)
                .ok_or_else(|| invalid("tools/call needs a tool name"))?;
            let arguments = params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            if !arguments.is_object() {
                return Err(invalid("tool arguments must be an object"));
            }
            gateway
                .call(name, arguments)
                .await
                .map(crate::gateway::Reply::into_result)
                .ok_or_else(|| invalid(&format!("unknown tool: {name}")))
        }
        other => Err(RpcError {
            code: METHOD_NOT_FOUND,
            message: format!("method not found: {other}"),
            data: None,
        }),
    }
}

/// `hello` with who this is and what it offers.
fn describe(mut hello: Value) -> Value {
    if let Some(fields) = hello.as_object_mut() {
        fields.insert(
            "capabilities".to_owned(),
            json!({ "tools": { "listChanged": false } }),
        );
        fields.insert(
            "serverInfo".to_owned(),
            json!({
                "name": SERVER_NAME,
                "title": "Trellis workshop",
                "version": env!("CARGO_PKG_VERSION")
            }),
        );
    }
    hello
}

fn invalid(message: &str) -> RpcError {
    RpcError {
        code: INVALID_PARAMS,
        message: message.to_owned(),
        data: None,
    }
}
