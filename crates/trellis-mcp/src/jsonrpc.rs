//! JSON-RPC 2.0 framing for the MCP stdio transport.
//!
//! MCP over stdio carries one JSON-RPC message per line: "Messages are delimited by newlines,
//! and MUST NOT contain embedded newlines" (MCP 2026-07-28, *Transports → stdio*). Compact
//! `serde_json` output never contains a raw newline (newlines inside strings are escaped), so
//! encoding is a plain `to_string` plus `\n`. Decoding classifies each line as a response, a
//! request from the server, or a notification, and rejects anything that is not JSON-RPC 2.0.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::McpError;

/// The only JSON-RPC version MCP speaks.
pub const JSONRPC_VERSION: &str = "2.0";

/// Largest message accepted from a server, in bytes (excluding the newline).
///
/// Tool results can carry base64 images, so this is generous, but bounded so a hostile server cannot make
/// the client buffer without limit.
pub const MAX_MESSAGE_BYTES: usize = 8 * 1024 * 1024;

/// `Parse error`.
pub const PARSE_ERROR: i64 = -32700;
/// `Invalid Request`.
pub const INVALID_REQUEST: i64 = -32600;
/// `Method not found`.
pub const METHOD_NOT_FOUND: i64 = -32601;
/// `Invalid params` (also "unknown tool" and "resource not found" in MCP).
pub const INVALID_PARAMS: i64 = -32602;
/// `Internal error`.
pub const INTERNAL_ERROR: i64 = -32603;
/// MCP 2026-07-28 `MissingRequiredClientCapabilityError`.
pub const MISSING_CLIENT_CAPABILITY: i64 = -32021;
/// MCP 2026-07-28 `UnsupportedProtocolVersionError`; `data.supported` lists the server's
/// versions.
pub const UNSUPPORTED_PROTOCOL_VERSION: i64 = -32022;

/// A JSON-RPC request id. MCP clients may use numbers or strings; this client only sends
/// numbers but accepts both from servers.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(untagged)]
pub enum RequestId {
    /// A numeric id.
    Number(i64),
    /// A string id.
    String(String),
}

/// A JSON-RPC error object.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RpcError {
    /// The error code.
    pub code: i64,
    /// A short human-readable message.
    pub message: String,
    /// Optional structured detail.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

impl std::fmt::Display for RpcError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} ({})", self.message, self.code)
    }
}

/// One decoded message from the server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Incoming {
    /// A reply to one of our requests.
    Response {
        /// The id of the request it answers.
        id: RequestId,
        /// `result` on success, `error` on failure.
        outcome: Result<Value, RpcError>,
    },
    /// A request the server sends to us (sampling, roots, elicitation, `ping`).
    Request {
        /// The id to answer with.
        id: RequestId,
        /// The method name.
        method: String,
        /// The params, `Value::Null` when absent.
        params: Value,
    },
    /// A notification (no reply expected).
    Notification {
        /// The method name.
        method: String,
        /// The params, `Value::Null` when absent.
        params: Value,
    },
}

/// Encodes a request as one line, newline included.
///
/// # Errors
/// Returns [`McpError::Codec`] if `params` cannot be serialized.
pub fn encode_request(id: &RequestId, method: &str, params: Value) -> Result<String, McpError> {
    let mut msg = Map::new();
    msg.insert("jsonrpc".into(), JSONRPC_VERSION.into());
    msg.insert("id".into(), serde_json::to_value(id)?);
    msg.insert("method".into(), method.into());
    if !params.is_null() {
        msg.insert("params".into(), params);
    }
    line(&Value::Object(msg))
}

/// Encodes a notification as one line, newline included.
///
/// # Errors
/// Returns [`McpError::Codec`] if `params` cannot be serialized.
pub fn encode_notification(method: &str, params: Value) -> Result<String, McpError> {
    let mut msg = Map::new();
    msg.insert("jsonrpc".into(), JSONRPC_VERSION.into());
    msg.insert("method".into(), method.into());
    if !params.is_null() {
        msg.insert("params".into(), params);
    }
    line(&Value::Object(msg))
}

/// Encodes a reply to a server request as one line, newline included.
///
/// # Errors
/// Returns [`McpError::Codec`] if the reply cannot be serialized.
pub fn encode_response(
    id: &RequestId,
    outcome: Result<Value, RpcError>,
) -> Result<String, McpError> {
    let mut msg = Map::new();
    msg.insert("jsonrpc".into(), JSONRPC_VERSION.into());
    msg.insert("id".into(), serde_json::to_value(id)?);
    match outcome {
        Ok(result) => msg.insert("result".into(), result),
        Err(error) => msg.insert("error".into(), serde_json::to_value(error)?),
    };
    line(&Value::Object(msg))
}

fn line(value: &Value) -> Result<String, McpError> {
    let mut text = serde_json::to_string(value)?;
    text.push('\n');
    Ok(text)
}

/// Decodes one line (with or without its trailing newline).
///
/// # Errors
/// Returns [`McpError::MessageTooLarge`] above [`MAX_MESSAGE_BYTES`], [`McpError::Codec`]
/// for invalid JSON, and [`McpError::Protocol`] for JSON that is not a JSON-RPC 2.0 message.
pub fn decode_line(raw: &str) -> Result<Incoming, McpError> {
    let text = raw.trim_end_matches(['\r', '\n']);
    if text.len() > MAX_MESSAGE_BYTES {
        return Err(McpError::MessageTooLarge {
            size: text.len(),
            max: MAX_MESSAGE_BYTES,
        });
    }
    let Value::Object(mut msg) = serde_json::from_str::<Value>(text)? else {
        return Err(McpError::Protocol("message is not a JSON object".into()));
    };
    if msg.get("jsonrpc").and_then(Value::as_str) != Some(JSONRPC_VERSION) {
        return Err(McpError::Protocol(
            "missing or wrong \"jsonrpc\" version".into(),
        ));
    }
    let id = match msg.remove("id") {
        None | Some(Value::Null) => None,
        Some(raw_id) => Some(
            serde_json::from_value::<RequestId>(raw_id)
                .map_err(|_| McpError::Protocol("id must be a number or a string".into()))?,
        ),
    };
    let params = msg.remove("params").unwrap_or(Value::Null);
    if let Some(method) = msg.remove("method") {
        let Value::String(method) = method else {
            return Err(McpError::Protocol("method must be a string".into()));
        };
        return Ok(match id {
            Some(id) => Incoming::Request { id, method, params },
            None => Incoming::Notification { method, params },
        });
    }
    let id = id.ok_or_else(|| McpError::Protocol("response without an id".into()))?;
    let outcome = match (msg.remove("result"), msg.remove("error")) {
        (Some(result), None) => Ok(result),
        (None, Some(error)) => Err(serde_json::from_value::<RpcError>(error)
            .map_err(|_| McpError::Protocol("malformed error object".into()))?),
        _ => {
            return Err(McpError::Protocol(
                "response must carry exactly one of result or error".into(),
            ));
        }
    };
    Ok(Incoming::Response { id, outcome })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn encoded_messages_are_single_lines() -> TestResult {
        let text = encode_request(
            &RequestId::Number(7),
            "tools/call",
            json!({"name": "echo", "arguments": {"text": "two\nlines"}}),
        )?;
        assert!(text.ends_with('\n'));
        assert_eq!(text.matches('\n').count(), 1, "{text}");
        assert_eq!(
            decode_line(&text)?,
            Incoming::Request {
                id: RequestId::Number(7),
                method: "tools/call".into(),
                params: json!({"name": "echo", "arguments": {"text": "two\nlines"}}),
            }
        );
        let note = encode_notification("notifications/initialized", Value::Null)?;
        assert_eq!(
            note,
            "{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n"
        );
        Ok(())
    }

    #[test]
    fn responses_round_trip() -> TestResult {
        let ok = encode_response(&RequestId::String("a".into()), Ok(json!({"x": 1})))?;
        assert_eq!(
            decode_line(&ok)?,
            Incoming::Response {
                id: RequestId::String("a".into()),
                outcome: Ok(json!({"x": 1})),
            }
        );
        let err = RpcError {
            code: METHOD_NOT_FOUND,
            message: "nope".into(),
            data: None,
        };
        let line = encode_response(&RequestId::Number(1), Err(err.clone()))?;
        assert_eq!(
            decode_line(&line)?,
            Incoming::Response {
                id: RequestId::Number(1),
                outcome: Err(err),
            }
        );
        Ok(())
    }

    #[test]
    fn decoding_rejects_non_jsonrpc_input() {
        for bad in [
            "",
            "not json",
            "[1,2]",
            r#"{"id":1,"result":{}}"#,
            r#"{"jsonrpc":"1.0","id":1,"result":{}}"#,
            r#"{"jsonrpc":"2.0","result":{}}"#,
            r#"{"jsonrpc":"2.0","id":1}"#,
            r#"{"jsonrpc":"2.0","id":1,"result":{},"error":{"code":1,"message":"x"}}"#,
            r#"{"jsonrpc":"2.0","id":1,"error":"boom"}"#,
            r#"{"jsonrpc":"2.0","id":true,"result":{}}"#,
            r#"{"jsonrpc":"2.0","method":5}"#,
        ] {
            assert!(decode_line(bad).is_err(), "accepted {bad:?}");
        }
    }

    #[test]
    fn notifications_have_no_id_and_null_id_counts_as_none() -> TestResult {
        assert_eq!(
            decode_line(r#"{"jsonrpc":"2.0","method":"notifications/message","id":null}"#)?,
            Incoming::Notification {
                method: "notifications/message".into(),
                params: Value::Null,
            }
        );
        Ok(())
    }

    #[test]
    fn error_codes_match_the_specifications() {
        // JSON-RPC 2.0 §5.1 and MCP 2026-07-28's schema.
        assert_eq!(
            [
                PARSE_ERROR,
                INVALID_REQUEST,
                METHOD_NOT_FOUND,
                INVALID_PARAMS,
                INTERNAL_ERROR
            ],
            [-32700, -32600, -32601, -32602, -32603]
        );
        assert_eq!(
            [MISSING_CLIENT_CAPABILITY, UNSUPPORTED_PROTOCOL_VERSION],
            [-32021, -32022]
        );
        assert_eq!(MAX_MESSAGE_BYTES, 8_388_608);
        let error = RpcError {
            code: -32601,
            message: "Method not found".into(),
            data: None,
        };
        assert_eq!(error.to_string(), "Method not found (-32601)");
    }

    #[test]
    fn oversized_lines_are_refused_before_parsing() {
        let huge = format!("\"{}\"", "a".repeat(MAX_MESSAGE_BYTES));
        assert!(matches!(
            decode_line(&huge),
            Err(McpError::MessageTooLarge { .. })
        ));
        let exact = "a".repeat(MAX_MESSAGE_BYTES);
        // At the limit the size check passes and the JSON parser rejects it instead.
        assert!(matches!(decode_line(&exact), Err(McpError::Codec(_))));
    }
}
