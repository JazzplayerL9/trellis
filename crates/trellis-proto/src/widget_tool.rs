//! What `trellis-desktop-mcp` and `trellis-shell --widget-tool` say to each other: one JSON
//! [`WidgetRequest`] on stdin, one JSON [`WidgetReply`] on stdout.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::StateSnapshot;

/// One widget tool call of the desktop's AI.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WidgetRequest {
    /// The tool's name.
    pub tool: String,
    /// Its arguments, as the model gave them.
    pub args: Value,
    /// The desktop as the supervisor reports it.
    pub snapshot: Box<StateSnapshot>,
}

/// What the model gets back.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WidgetReply {
    /// The answer.
    pub text: String,
    /// A PNG of the widget, in base64.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub png: Option<String>,
    /// Whether the call failed; `text` then says why.
    #[serde(default)]
    pub is_error: bool,
}
