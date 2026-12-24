//! What every AI provider looks like to the rest of Trellis.
//!
//! A [`Provider`] takes a prompt and the remembered conversation ([`SessionStore`]) and
//! streams [`BrainEvent`]s as it works, ending in an [`Outcome`]. Callers (`trellis-ai ask`
//! today; the chat panel and voice next) never see which CLI or HTTP API is behind it, except
//! through the `provider` field the events carry.
//!
//! A provider that cannot even start (program missing, server not running, signed out, out
//! of quota) says so with [`ProviderError::Unavailable`], which is what lets
//! [`crate::chain`] move on to the next one; anything else is [`ProviderError::Failed`].

use std::path::PathBuf;

use serde_json::Value;

use crate::watch::Watch;
pub use trellis_proto::config::AiProvider;

pub use crate::run::SessionStore;

/// Appended to (or used as) every provider's system prompt.
pub const SYSTEM_PROMPT: &str = "You are the brain of the user's Trellis desktop (a Wayland \
desktop they are building), talking to them through `trellis-ai`. When a question is about \
what they are doing or looking at, call the trellis desktop_state tool and, if it helps, the \
screenshot tool, instead of guessing. Keep replies short and plain: they appear in a small \
panel and may be read aloud. You can see the desktop but cannot act on it yet (focus, \
launch, type, move windows); if asked to, say so plainly and say what you would do.";

/// Something the brain did, in order. Provider-neutral: every provider maps its own stream
/// onto these.
#[derive(Debug, Clone, PartialEq)]
pub enum BrainEvent {
    /// The provider no longer has the remembered conversation; what follows is a new one.
    ConversationLost {
        /// Which provider.
        provider: AiProvider,
    },
    /// The conversation started (or resumed) with this id.
    Started {
        /// Which provider is answering.
        provider: AiProvider,
        /// The provider's conversation id, kept to continue next time.
        session_id: String,
    },
    /// A piece of reply text as it is generated. The whole block still comes as
    /// [`Self::Text`], so callers that only want complete blocks ignore this.
    TextDelta(String),
    /// A complete block of reply text, replacing the deltas before it.
    Text(String),
    /// It called a tool.
    ToolUse {
        /// The tool's name (`mcp__trellis__screenshot`, `screenshot`, `call_mcp_tool`).
        name: String,
        /// Its arguments.
        input: Value,
    },
    /// It finished.
    Done {
        /// Which provider answered.
        provider: AiProvider,
        /// The conversation id, to continue next time.
        session_id: Option<String>,
        /// Whether the run failed.
        is_error: bool,
        /// The final reply, or the failure.
        result: String,
        /// What the run cost, when reported.
        cost_usd: Option<f64>,
    },
}

impl BrainEvent {
    /// The provider's id for the conversation, when the event carries one.
    #[must_use]
    pub fn conversation_id(&self) -> Option<&str> {
        match self {
            Self::Started { session_id, .. } => Some(session_id),
            Self::Done { session_id, .. } => session_id.as_deref(),
            _ => None,
        }
    }

    /// Whether it shows that a reply is under way: text or a tool call.
    #[must_use]
    pub const fn is_reply(&self) -> bool {
        matches!(
            self,
            Self::TextDelta(_) | Self::Text(_) | Self::ToolUse { .. }
        )
    }
}

/// How an exchange ended.
#[derive(Debug, Clone, PartialEq)]
pub struct Outcome {
    /// Which provider answered.
    pub provider: AiProvider,
    /// The final reply (or the failure message).
    pub result: String,
    /// Whether the provider reported a failure.
    pub is_error: bool,
    /// What it cost, when reported.
    pub cost_usd: Option<f64>,
}

/// Why a provider gave no outcome.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ProviderError {
    /// It could not start: not installed, not running, signed out or out of quota. The
    /// chain may try the next provider if nothing was said yet.
    #[error("{0}")]
    Unavailable(String),
    /// It started and then broke. Never retried elsewhere.
    #[error("{0}")]
    Failed(String),
}

/// What every provider needs besides its own settings: the desktop server to attach and the
/// conversation store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesktopServer {
    /// The `trellis-desktop-mcp` executable.
    pub program: PathBuf,
    /// Its arguments (the sockets it reads).
    pub args: Vec<String>,
}

/// An AI that can answer one prompt, continuing its own remembered conversation.
pub trait Provider {
    /// Which provider this is.
    fn kind(&self) -> AiProvider;

    /// Asks `prompt`, continuing the conversation in `store`, calling `on_event` as things
    /// happen. The conversation id is saved as soon as it is known. It runs its process
    /// through `watch`, which ends it when the AI may no longer run.
    ///
    /// # Errors
    /// [`ProviderError::Unavailable`] when it could not start, [`ProviderError::Failed`]
    /// otherwise. A reply that is itself an error is an `Ok` [`Outcome`] with `is_error`.
    fn ask(
        &self,
        store: &SessionStore,
        prompt: &str,
        watch: &Watch,
        on_event: &mut dyn FnMut(&BrainEvent),
    ) -> Result<Outcome, ProviderError>;
}

/// Whether a failure message reads like "not signed in" or "out of quota".
///
/// Those are the failures that mean *this provider can't answer right now* rather than
/// *this question broke it*. Matched case-insensitively against phrases the providers are known to use (Claude
/// Code: "Invalid API key · Please run /login", "usage limit reached"; Antigravity:
/// "authentication required", "You are not logged into Antigravity", "Wait until quota
/// resets"; HTTP APIs: 401, 403, 429, `RESOURCE_EXHAUSTED`).
#[must_use]
pub fn reads_as_unavailable(message: &str) -> bool {
    const PHRASES: &[&str] = &[
        "/login",
        "not logged in",
        "not logged into",
        "please log in",
        "please sign in",
        "not signed in",
        "sign in again",
        "authentication required",
        "authentication failed",
        "invalid api key",
        "oauth token",
        "credentials",
        "unauthorized",
        "quota",
        "usage limit",
        "rate limit",
        "limit reached",
        "resource_exhausted",
        "out of credits",
        "insufficient credits",
        "http 401",
        "http 403",
        "http 429",
    ];
    let lower = message.to_lowercase();
    PHRASES.iter().any(|phrase| lower.contains(phrase))
}

/// A short human label for a tool call (`screenshot of window 4`).
///
/// Works whichever provider made the call: Claude Code prefixes MCP tools (`mcp__trellis__screenshot`), the local loop does not,
/// and Antigravity routes them through `call_mcp_tool`.
#[must_use]
pub fn describe_tool(name: &str, input: &Value) -> String {
    let short = name
        .strip_prefix(&format!("mcp__{}__", crate::mcp_server::SERVER_NAME))
        .unwrap_or(name);
    let window = input.get("window_id").and_then(Value::as_u64);
    match (short, window) {
        ("screenshot", Some(id)) => format!("screenshot of window {id}"),
        ("screenshot", None) => "screenshot of the screen".to_owned(),
        ("desktop_state", _) => "looking at the desktop".to_owned(),
        _ => short.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn unavailability_is_recognised_from_known_wording() {
        for message in [
            "Invalid API key · Please run /login",
            "Claude AI usage limit reached|1766500000",
            "Error: authentication required; run agy interactively first",
            "You are not logged into Antigravity.",
            "Wait until quota resets",
            "HTTP 429 Too Many Requests",
            "http 401: no",
            "RESOURCE_EXHAUSTED",
        ] {
            assert!(reads_as_unavailable(message), "{message}");
        }
        for message in [
            "",
            "the brain exited without an answer (exit status: 1)",
            "Error: tool screenshot failed",
            "HTTP 500 internal error",
            "context length exceeded",
        ] {
            assert!(!reads_as_unavailable(message), "{message}");
        }
    }

    #[test]
    fn tool_calls_get_human_labels() {
        assert_eq!(
            describe_tool("mcp__trellis__screenshot", &json!({ "window_id": 4 })),
            "screenshot of window 4"
        );
        assert_eq!(
            describe_tool("screenshot", &json!({})),
            "screenshot of the screen"
        );
        assert_eq!(
            describe_tool("mcp__trellis__desktop_state", &json!({})),
            "looking at the desktop"
        );
        assert_eq!(describe_tool("WebSearch", &json!({})), "WebSearch");
    }
}
