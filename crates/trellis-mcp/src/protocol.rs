//! MCP protocol versions, version negotiation, and the message shapes this client uses.
//!
//! # Two eras
//! * **Modern (`2026-07-28`)** is stateless: there is no `initialize` handshake. Every request
//!   carries `params._meta` with `io.modelcontextprotocol/protocolVersion`,
//!   `io.modelcontextprotocol/clientCapabilities` and `io.modelcontextprotocol/clientInfo`.
//!   Servers MUST implement `server/discover`, which lists `supportedVersions`.
//! * **Legacy (`2025-11-25` and earlier)** opens with `initialize`, then the
//!   `notifications/initialized` notification.
//!
//! The spec's rule for a client that speaks both: probe with `server/discover` before any other
//! request. A `DiscoverResult` means modern. `UnsupportedProtocolVersionError` (`-32022`)
//! means modern but with no shared version: do **not** fall back to `initialize`. Any other error,
//! or no answer within a reasonable time, means legacy, and the fallback "MUST NOT be keyed to one
//! specific error code". [`classify_probe`] encodes exactly that decision.
//!
//! # Capabilities
//! This client declares no client capabilities (`{}`): it does not offer sampling, roots or
//! elicitation, so a server that needs them answers `-32021`, and a tool result that asks for
//! input (`resultType: "input_required"`) is reported as [`crate::McpError::InputRequired`].
//! The desktop decides what a model may do; MCP servers do not get to call back into it.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::McpError;
use crate::jsonrpc::{RpcError, UNSUPPORTED_PROTOCOL_VERSION};

/// The modern protocol revision this client speaks.
pub const MODERN_PROTOCOL_VERSION: &str = "2026-07-28";

/// Legacy (handshake-era) revisions this client accepts from `initialize`, newest first. The
/// first one is what the client asks for.
pub const LEGACY_PROTOCOL_VERSIONS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26"];

/// `_meta` key carrying the protocol version on every modern request.
pub const META_PROTOCOL_VERSION: &str = "io.modelcontextprotocol/protocolVersion";
/// `_meta` key carrying the client's capabilities on every modern request.
pub const META_CLIENT_CAPABILITIES: &str = "io.modelcontextprotocol/clientCapabilities";
/// `_meta` key carrying the client's name and version on every modern request.
pub const META_CLIENT_INFO: &str = "io.modelcontextprotocol/clientInfo";
/// `_meta` key a modern server uses for its own name and version on results.
pub const META_SERVER_INFO: &str = "io.modelcontextprotocol/serverInfo";

/// The client identity sent to servers.
#[must_use]
pub fn client_info() -> Value {
    json!({"name": "trellis-mcp", "version": env!("CARGO_PKG_VERSION")})
}

/// Which protocol era a server process speaks, fixed for the life of that process.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Era {
    /// Stateless `2026-07-28`-style protocol; requests carry `_meta`.
    Modern {
        /// The negotiated version.
        version: String,
    },
    /// Handshake-era protocol, already initialized.
    Legacy {
        /// The version the server answered `initialize` with.
        version: String,
    },
}

impl Era {
    /// The negotiated protocol version.
    #[must_use]
    pub fn version(&self) -> &str {
        match self {
            Self::Modern { version } | Self::Legacy { version } => version,
        }
    }
}

/// Adds the modern per-request `_meta` fields to `params` (an object or null).
///
/// # Errors
/// Returns [`McpError::Protocol`] if `params` is neither an object nor null.
pub fn with_modern_meta(params: Value, version: &str) -> Result<Value, McpError> {
    let mut object = match params {
        Value::Null => Map::new(),
        Value::Object(map) => map,
        _ => {
            return Err(McpError::Protocol(
                "request params must be an object".into(),
            ));
        }
    };
    let meta = object
        .entry("_meta")
        .or_insert_with(|| Value::Object(Map::new()));
    let Value::Object(meta) = meta else {
        return Err(McpError::Protocol("_meta must be an object".into()));
    };
    meta.insert(META_PROTOCOL_VERSION.into(), version.into());
    meta.insert(META_CLIENT_CAPABILITIES.into(), json!({}));
    meta.insert(META_CLIENT_INFO.into(), client_info());
    Ok(Value::Object(object))
}

/// The result of `server/discover`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscoverResult {
    /// Protocol versions the server supports.
    pub supported_versions: Vec<String>,
    /// The server's capabilities (kept raw; this client only reads what it needs).
    #[serde(default)]
    pub capabilities: Value,
    /// Optional instructions the server offers to the model.
    #[serde(default)]
    pub instructions: Option<String>,
}

/// What the `server/discover` probe tells the client to do next.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProbeOutcome {
    /// Use the modern protocol at this version.
    Modern {
        /// The chosen version.
        version: String,
        /// The discover result.
        discover: DiscoverResult,
    },
    /// The server predates `server/discover`: run the legacy `initialize` handshake.
    Legacy,
}

/// Decides the era from the probe's reply: `None` means the probe timed out.
///
/// # Errors
/// Returns [`McpError::NoCommonVersion`] when the server is modern but shares no version with
/// this client (no `initialize` fallback in that case), and [`McpError::Protocol`] for a
/// `server/discover` result that does not have the required shape.
pub fn classify_probe(reply: Option<Result<Value, RpcError>>) -> Result<ProbeOutcome, McpError> {
    match reply {
        Some(Ok(result)) => {
            let discover: DiscoverResult = serde_json::from_value(result).map_err(|e| {
                McpError::Protocol(format!("malformed server/discover result: {e}"))
            })?;
            if discover
                .supported_versions
                .iter()
                .any(|v| v == MODERN_PROTOCOL_VERSION)
            {
                Ok(ProbeOutcome::Modern {
                    version: MODERN_PROTOCOL_VERSION.to_owned(),
                    discover,
                })
            } else {
                Err(McpError::NoCommonVersion {
                    supported: discover.supported_versions,
                })
            }
        }
        Some(Err(error)) if error.code == UNSUPPORTED_PROTOCOL_VERSION => {
            let supported = error
                .data
                .as_ref()
                .and_then(|d| d.get("supported"))
                .and_then(Value::as_array)
                .map(|list| {
                    list.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default();
            Err(McpError::NoCommonVersion { supported })
        }
        None | Some(Err(_)) => Ok(ProbeOutcome::Legacy),
    }
}

/// `initialize` params for the legacy handshake.
#[must_use]
pub fn legacy_initialize_params() -> Value {
    json!({
        "protocolVersion": LEGACY_PROTOCOL_VERSIONS.first().copied().unwrap_or("2025-11-25"),
        "capabilities": {},
        "clientInfo": client_info(),
    })
}

/// Checks the legacy `initialize` result and returns the version the server chose.
///
/// # Errors
/// Returns [`McpError::NoCommonVersion`] if the server answered with a version this client
/// does not speak, or [`McpError::Protocol`] if `protocolVersion` is missing.
pub fn accept_legacy_initialize(result: &Value) -> Result<String, McpError> {
    let version = result
        .get("protocolVersion")
        .and_then(Value::as_str)
        .ok_or_else(|| McpError::Protocol("initialize result has no protocolVersion".into()))?;
    if LEGACY_PROTOCOL_VERSIONS.contains(&version) {
        Ok(version.to_owned())
    } else {
        Err(McpError::NoCommonVersion {
            supported: vec![version.to_owned()],
        })
    }
}

/// Rejects a modern result that needs more input (elicitation): this client cannot provide it.
///
/// # Errors
/// Returns [`McpError::InputRequired`] when `resultType` is `"input_required"`.
pub fn require_complete(result: &Value) -> Result<(), McpError> {
    match result.get("resultType").and_then(Value::as_str) {
        Some("input_required") => Err(McpError::InputRequired),
        _ => Ok(()),
    }
}

/// Behavior hints a server attaches to a tool. They are hints from an untrusted party:
/// [`crate::config::tool_decision`] uses them only to pick the *default* policy.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolAnnotations {
    /// The tool does not modify its environment.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read_only_hint: Option<bool>,
    /// The tool may perform destructive updates.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub destructive_hint: Option<bool>,
    /// The tool talks to an open world of external entities.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub open_world_hint: Option<bool>,
    /// A display title.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
}

/// A tool a server offers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Tool {
    /// The tool's name, unique per server.
    pub name: String,
    /// A display title.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// What the tool does, for the model.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// JSON Schema for the arguments.
    #[serde(default = "empty_object_schema")]
    pub input_schema: Value,
    /// Behavior hints.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub annotations: Option<ToolAnnotations>,
}

fn empty_object_schema() -> Value {
    json!({"type": "object"})
}

/// One page of `tools/list`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListToolsPage {
    /// The tools on this page.
    pub tools: Vec<Tool>,
    /// Cursor for the next page, if any.
    #[serde(default)]
    pub next_cursor: Option<String>,
}

/// The result of `tools/call`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CallToolResult {
    /// Content blocks (`text`, `image`, `resource`, ...), kept raw.
    #[serde(default)]
    pub content: Vec<Value>,
    /// Structured output, if the tool declares an output schema.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub structured_content: Option<Value>,
    /// Whether the tool reported a failure (as opposed to a protocol error).
    #[serde(default)]
    pub is_error: bool,
}

impl CallToolResult {
    /// The text blocks joined by newlines; other block types are summarized by type.
    #[must_use]
    pub fn text(&self) -> String {
        self.content
            .iter()
            .map(|block| match block.get("type").and_then(Value::as_str) {
                Some("text") => block
                    .get("text")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                Some(other) => format!("[{other} content]"),
                None => "[untyped content]".to_owned(),
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
}

/// A resource a server offers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Resource {
    /// The resource URI.
    pub uri: String,
    /// A short name.
    pub name: String,
    /// What it is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Its MIME type.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mime_type: Option<String>,
}

/// One page of `resources/list`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListResourcesPage {
    /// The resources on this page.
    pub resources: Vec<Resource>,
    /// Cursor for the next page, if any.
    #[serde(default)]
    pub next_cursor: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn rpc(code: i64, data: Option<Value>) -> RpcError {
        RpcError {
            code,
            message: "x".into(),
            data,
        }
    }

    #[test]
    fn probe_classification_follows_the_spec() -> TestResult {
        // Silence and any error other than -32022 mean legacy, whatever the code.
        assert_eq!(classify_probe(None)?, ProbeOutcome::Legacy);
        for code in [-32601, -32602, -32600, -32603, -32000, 0, 42] {
            assert_eq!(
                classify_probe(Some(Err(rpc(code, None))))?,
                ProbeOutcome::Legacy
            );
        }
        // A discover result naming our version is modern.
        let modern = classify_probe(Some(Ok(json!({
            "resultType": "complete",
            "supportedVersions": ["2027-01-01", MODERN_PROTOCOL_VERSION],
            "capabilities": {"tools": {}},
            "ttlMs": 0,
            "cacheScope": "private",
        }))))?;
        assert!(
            matches!(modern, ProbeOutcome::Modern { ref version, .. } if version == MODERN_PROTOCOL_VERSION)
        );
        // Modern without a shared version: an error, never a legacy fallback.
        assert!(matches!(
            classify_probe(Some(Ok(json!({"supportedVersions": ["2027-01-01"]})))),
            Err(McpError::NoCommonVersion { supported }) if supported == ["2027-01-01"]
        ));
        assert!(matches!(
            classify_probe(Some(Err(rpc(UNSUPPORTED_PROTOCOL_VERSION, Some(json!({"supported": ["2027-01-01"], "requested": MODERN_PROTOCOL_VERSION})))))),
            Err(McpError::NoCommonVersion { supported }) if supported == ["2027-01-01"]
        ));
        assert!(matches!(
            classify_probe(Some(Ok(json!({"tools": []})))),
            Err(McpError::Protocol(_))
        ));
        Ok(())
    }

    #[test]
    fn modern_meta_is_added_without_clobbering_params() -> TestResult {
        let params = with_modern_meta(
            json!({"name": "echo", "_meta": {"progressToken": 3}}),
            MODERN_PROTOCOL_VERSION,
        )?;
        let meta = |key: &str| params.get("_meta").and_then(|m| m.get(key)).cloned();
        assert_eq!(params.get("name"), Some(&json!("echo")));
        assert_eq!(meta("progressToken"), Some(json!(3)));
        assert_eq!(
            meta(META_PROTOCOL_VERSION),
            Some(json!(MODERN_PROTOCOL_VERSION))
        );
        assert_eq!(meta(META_CLIENT_CAPABILITIES), Some(json!({})));
        assert_eq!(meta(META_CLIENT_INFO), Some(client_info()));
        let bare = with_modern_meta(Value::Null, "v")?;
        assert_eq!(
            bare.get("_meta").and_then(|m| m.get(META_PROTOCOL_VERSION)),
            Some(&json!("v"))
        );
        assert!(with_modern_meta(json!([1]), "v").is_err());
        assert!(with_modern_meta(json!({"_meta": 1}), "v").is_err());
        Ok(())
    }

    #[test]
    fn legacy_handshake_accepts_only_known_versions() -> TestResult {
        assert_eq!(
            legacy_initialize_params().get("protocolVersion"),
            Some(&json!("2025-11-25"))
        );
        for v in LEGACY_PROTOCOL_VERSIONS {
            assert_eq!(
                accept_legacy_initialize(&json!({"protocolVersion": v}))?,
                *v
            );
        }
        assert!(accept_legacy_initialize(&json!({"protocolVersion": "2024-11-05"})).is_err());
        assert!(
            accept_legacy_initialize(&json!({"protocolVersion": MODERN_PROTOCOL_VERSION})).is_err()
        );
        assert!(accept_legacy_initialize(&json!({})).is_err());
        Ok(())
    }

    #[test]
    fn identity_and_era_accessors() {
        assert_eq!(
            client_info(),
            json!({"name": "trellis-mcp", "version": env!("CARGO_PKG_VERSION")})
        );
        assert_eq!(
            Era::Modern {
                version: "m".into()
            }
            .version(),
            "m"
        );
        assert_eq!(
            Era::Legacy {
                version: "l".into()
            }
            .version(),
            "l"
        );
    }

    #[test]
    fn input_required_results_are_refused() {
        assert!(require_complete(&json!({"resultType": "complete"})).is_ok());
        assert!(require_complete(&json!({"content": []})).is_ok());
        assert!(matches!(
            require_complete(&json!({"resultType": "input_required"})),
            Err(McpError::InputRequired)
        ));
    }

    #[test]
    fn tool_shapes_are_lenient_and_text_is_flattened() -> TestResult {
        let tool: Tool = serde_json::from_value(json!({"name": "t", "extra": 1}))?;
        assert_eq!(tool.input_schema, json!({"type": "object"}));
        assert_eq!(tool.annotations, None);
        let result: CallToolResult = serde_json::from_value(json!({
            "content": [
                {"type": "text", "text": "a"},
                {"type": "image", "data": "..", "mimeType": "image/png"},
                {"type": "text", "text": "b"},
                {"nope": true},
            ],
        }))?;
        assert!(!result.is_error);
        assert_eq!(result.text(), "a\n[image content]\nb\n[untyped content]");
        Ok(())
    }
}
