//! An MCP client over any byte stream pair (a child's stdio in production, pipes in tests).
//!
//! The client is strictly request/response: it sends one request and reads lines until the
//! matching response arrives. While it waits, it answers server requests: `ping` with `{}`,
//! and anything else (sampling, roots, elicitation) with `Method not found`, because this
//! client declares no capabilities. It ignores notifications and stale responses (for example,
//! a late answer to a probe that already timed out).

use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt, BufReader};

use crate::McpError;
use crate::jsonrpc::{self, Incoming, MAX_MESSAGE_BYTES, METHOD_NOT_FOUND, RequestId, RpcError};
use crate::protocol::{
    self, CallToolResult, Era, ListResourcesPage, ListToolsPage, ProbeOutcome, Resource, Tool,
};

/// Upper bound on pages followed in one listing, so a server that keeps returning cursors
/// cannot loop the client forever.
pub const MAX_LIST_PAGES: usize = 64;

/// Upper bound on messages read while waiting for one response, so a server that floods
/// notifications cannot stall a request indefinitely within its timeout.
pub const MAX_MESSAGES_PER_REQUEST: usize = 10_000;

/// Timeouts for a client.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClientOptions {
    /// How long to wait for an answer to the `server/discover` probe before treating the
    /// server as legacy.
    pub probe_timeout: Duration,
    /// How long to wait for any other response.
    pub request_timeout: Duration,
}

impl Default for ClientOptions {
    fn default() -> Self {
        Self {
            probe_timeout: Duration::from_secs(3),
            request_timeout: Duration::from_secs(60),
        }
    }
}

type Reader = BufReader<Box<dyn tokio::io::AsyncRead + Send + Unpin>>;
type Writer = Box<dyn AsyncWrite + Send + Unpin>;

/// A connected, version-negotiated MCP client.
pub struct McpClient {
    reader: Reader,
    writer: Writer,
    next_id: i64,
    era: Era,
    options: ClientOptions,
    instructions: Option<String>,
}

impl std::fmt::Debug for McpClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("McpClient")
            .field("era", &self.era)
            .field("next_id", &self.next_id)
            .finish_non_exhaustive()
    }
}

impl McpClient {
    /// Negotiates the protocol over `reader`/`writer`: probes with `server/discover` and falls
    /// back to the legacy `initialize` handshake when the spec says to.
    ///
    /// # Errors
    /// Returns an [`McpError`] if the transport fails, the server shares no protocol version,
    /// or the handshake is malformed.
    pub async fn connect<R, W>(
        reader: R,
        writer: W,
        options: ClientOptions,
    ) -> Result<Self, McpError>
    where
        R: tokio::io::AsyncRead + Send + Unpin + 'static,
        W: AsyncWrite + Send + Unpin + 'static,
    {
        let mut client = Self {
            reader: BufReader::new(Box::new(reader)),
            writer: Box::new(writer),
            next_id: 1,
            era: Era::Legacy {
                version: String::new(),
            },
            options,
            instructions: None,
        };
        let probe_params =
            protocol::with_modern_meta(Value::Null, protocol::MODERN_PROTOCOL_VERSION)?;
        let reply = match client
            .exchange("server/discover", probe_params, options.probe_timeout)
            .await
        {
            Ok(outcome) => Some(outcome),
            Err(McpError::Timeout { .. }) => None,
            Err(other) => return Err(other),
        };
        match protocol::classify_probe(reply)? {
            ProbeOutcome::Modern { version, discover } => {
                client.instructions = discover.instructions;
                client.era = Era::Modern { version };
            }
            ProbeOutcome::Legacy => {
                let result = client
                    .exchange(
                        "initialize",
                        protocol::legacy_initialize_params(),
                        options.request_timeout,
                    )
                    .await?
                    .map_err(|e| McpError::Server {
                        method: "initialize".into(),
                        error: e,
                    })?;
                let version = protocol::accept_legacy_initialize(&result)?;
                client.instructions = result
                    .get("instructions")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                client
                    .send(&jsonrpc::encode_notification(
                        "notifications/initialized",
                        Value::Null,
                    )?)
                    .await?;
                client.era = Era::Legacy { version };
            }
        }
        Ok(client)
    }

    /// The negotiated era and version.
    #[must_use]
    pub const fn era(&self) -> &Era {
        &self.era
    }

    /// Instructions the server offered for the model, if any.
    #[must_use]
    pub fn instructions(&self) -> Option<&str> {
        self.instructions.as_deref()
    }

    /// Sends `method` and returns its result.
    ///
    /// # Errors
    /// Returns [`McpError::Server`] for a JSON-RPC error reply, [`McpError::InputRequired`] for
    /// a modern result that needs elicitation, and transport/timeout errors otherwise.
    pub async fn request(&mut self, method: &str, params: Value) -> Result<Value, McpError> {
        let params = match &self.era {
            Era::Modern { version } => protocol::with_modern_meta(params, version)?,
            Era::Legacy { .. } => params,
        };
        let result = self
            .exchange(method, params, self.options.request_timeout)
            .await?
            .map_err(|error| McpError::Server {
                method: method.to_owned(),
                error,
            })?;
        protocol::require_complete(&result)?;
        Ok(result)
    }

    /// Lists every tool, following pagination cursors.
    ///
    /// # Errors
    /// See [`Self::request`]; also [`McpError::Protocol`] for a malformed page or more than
    /// [`MAX_LIST_PAGES`] pages.
    pub async fn list_tools(&mut self) -> Result<Vec<Tool>, McpError> {
        let mut tools = Vec::new();
        let mut cursor: Option<String> = None;
        for _ in 0..MAX_LIST_PAGES {
            let params = cursor
                .take()
                .map_or_else(|| json!({}), |c| json!({"cursor": c}));
            let page: ListToolsPage =
                parse(self.request("tools/list", params).await?, "tools/list")?;
            tools.extend(page.tools);
            match page.next_cursor {
                Some(next) => cursor = Some(next),
                None => return Ok(tools),
            }
        }
        Err(McpError::Protocol(format!(
            "tools/list did not finish within {MAX_LIST_PAGES} pages"
        )))
    }

    /// Calls a tool.
    ///
    /// # Errors
    /// See [`Self::request`]. A tool that *fails* is not an error here: it is a result with
    /// `is_error` set.
    pub async fn call_tool(
        &mut self,
        name: &str,
        arguments: Value,
    ) -> Result<CallToolResult, McpError> {
        let result = self
            .request("tools/call", json!({"name": name, "arguments": arguments}))
            .await?;
        parse(result, "tools/call")
    }

    /// Lists every resource, following pagination cursors.
    ///
    /// # Errors
    /// See [`Self::list_tools`].
    pub async fn list_resources(&mut self) -> Result<Vec<Resource>, McpError> {
        let mut resources = Vec::new();
        let mut cursor: Option<String> = None;
        for _ in 0..MAX_LIST_PAGES {
            let params = cursor
                .take()
                .map_or_else(|| json!({}), |c| json!({"cursor": c}));
            let page: ListResourcesPage = parse(
                self.request("resources/list", params).await?,
                "resources/list",
            )?;
            resources.extend(page.resources);
            match page.next_cursor {
                Some(next) => cursor = Some(next),
                None => return Ok(resources),
            }
        }
        Err(McpError::Protocol(format!(
            "resources/list did not finish within {MAX_LIST_PAGES} pages"
        )))
    }

    /// Reads a resource and returns its raw `contents` blocks.
    ///
    /// # Errors
    /// See [`Self::request`].
    pub async fn read_resource(&mut self, uri: &str) -> Result<Vec<Value>, McpError> {
        let result = self.request("resources/read", json!({"uri": uri})).await?;
        match result.get("contents") {
            Some(Value::Array(contents)) => Ok(contents.clone()),
            _ => Err(McpError::Protocol(
                "resources/read result has no contents array".into(),
            )),
        }
    }

    /// Sends a request and waits for its reply (or `timeout`).
    async fn exchange(
        &mut self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Result<Value, RpcError>, McpError> {
        let id = RequestId::Number(self.next_id);
        self.next_id = self.next_id.saturating_add(1);
        self.send(&jsonrpc::encode_request(&id, method, params)?)
            .await?;
        tokio::time::timeout(timeout, self.await_response(&id))
            .await
            .map_err(|_| McpError::Timeout {
                method: method.to_owned(),
                after: timeout,
            })?
    }

    async fn await_response(
        &mut self,
        id: &RequestId,
    ) -> Result<Result<Value, RpcError>, McpError> {
        for _ in 0..MAX_MESSAGES_PER_REQUEST {
            let line = read_bounded_line(&mut self.reader, MAX_MESSAGE_BYTES)
                .await?
                .ok_or(McpError::Closed)?;
            if line.trim().is_empty() {
                continue;
            }
            match jsonrpc::decode_line(&line)? {
                Incoming::Response { id: got, outcome } if &got == id => return Ok(outcome),
                Incoming::Response { id: stale, .. } => {
                    tracing::debug!(?stale, "ignoring response to an earlier request");
                }
                Incoming::Request {
                    id: their_id,
                    method,
                    ..
                } => {
                    let reply = if method == "ping" {
                        Ok(json!({}))
                    } else {
                        Err(RpcError {
                            code: METHOD_NOT_FOUND,
                            message: format!("trellis-mcp does not offer {method}"),
                            data: None,
                        })
                    };
                    self.send(&jsonrpc::encode_response(&their_id, reply)?)
                        .await?;
                }
                Incoming::Notification { method, .. } => {
                    tracing::trace!(%method, "ignoring server notification");
                }
            }
        }
        Err(McpError::Protocol(format!(
            "no response within {MAX_MESSAGES_PER_REQUEST} messages"
        )))
    }

    async fn send(&mut self, line: &str) -> Result<(), McpError> {
        self.writer.write_all(line.as_bytes()).await?;
        self.writer.flush().await?;
        Ok(())
    }
}

fn parse<T: serde::de::DeserializeOwned>(value: Value, method: &str) -> Result<T, McpError> {
    serde_json::from_value(value)
        .map_err(|e| McpError::Protocol(format!("malformed {method} result: {e}")))
}

/// Reads one `\n`-terminated line of at most `max` bytes (newline excluded). Returns `None` at
/// end of stream with nothing buffered; a final unterminated line is returned as is.
///
/// # Errors
/// Returns [`McpError::MessageTooLarge`] for a longer line (without buffering it all),
/// [`McpError::Io`] for transport errors, and [`McpError::Protocol`]
/// for invalid UTF-8.
pub async fn read_bounded_line<R: AsyncBufRead + Unpin>(
    reader: &mut R,
    max: usize,
) -> Result<Option<String>, McpError> {
    let mut line = Vec::new();
    loop {
        let available = reader.fill_buf().await?;
        if available.is_empty() {
            if line.is_empty() {
                return Ok(None);
            }
            break;
        }
        let (chunk, done) = available
            .iter()
            .position(|b| *b == b'\n')
            .map_or((available.len(), false), |i| (i + 1, true));
        let body = if done { chunk - 1 } else { chunk };
        if line.len().saturating_add(body) > max {
            return Err(McpError::MessageTooLarge {
                size: line.len().saturating_add(body),
                max,
            });
        }
        line.extend_from_slice(available.get(..body).unwrap_or_default());
        reader.consume(chunk);
        if done {
            break;
        }
    }
    String::from_utf8(line)
        .map(Some)
        .map_err(|_| McpError::Protocol("message is not valid UTF-8".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[tokio::test]
    async fn bounded_lines_split_and_cap() -> TestResult {
        let mut input = BufReader::with_capacity(4, &b"ab\ncdef\n\nlast"[..]);
        assert_eq!(
            read_bounded_line(&mut input, 4).await?.as_deref(),
            Some("ab")
        );
        assert_eq!(
            read_bounded_line(&mut input, 4).await?.as_deref(),
            Some("cdef")
        );
        assert_eq!(read_bounded_line(&mut input, 4).await?.as_deref(), Some(""));
        assert_eq!(
            read_bounded_line(&mut input, 4).await?.as_deref(),
            Some("last")
        );
        assert_eq!(read_bounded_line(&mut input, 4).await?, None);

        let mut long = BufReader::with_capacity(2, &b"abcde\n"[..]);
        assert!(matches!(
            read_bounded_line(&mut long, 4).await,
            Err(McpError::MessageTooLarge { max: 4, .. })
        ));
        let mut bad = BufReader::new(&[0xff_u8, b'\n'][..]);
        assert!(matches!(
            read_bounded_line(&mut bad, 4).await,
            Err(McpError::Protocol(_))
        ));
        Ok(())
    }
}
