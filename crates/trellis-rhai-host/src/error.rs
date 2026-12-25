//! Error types for `trellis-rhai-host`.

use std::path::PathBuf;
use thiserror::Error;

/// Errors returned by the sandboxed Rhai sprout runtime or SQLite Quiet Tool Archive.
#[derive(Debug, Error)]
pub enum RhaiHostError {
    /// Operation refused because Privacy Blackout is on or the screen is locked.
    #[error("blocked: Privacy Blackout Mode is active or the screen is locked")]
    BlockedByPrivacyBlackout,

    /// Rhai script failed to parse or compile.
    #[error("Rhai compile error: {0}")]
    ScriptCompile(String),

    /// Rhai script exceeded its per-frame operation ceiling (e.g., infinite loop).
    #[error("Rhai script exceeded maximum operation limit ({limit})")]
    OperationLimitExceeded {
        /// Configured operation cap.
        limit: u64,
    },

    /// Rhai script ran for too long.
    #[error("the script took longer than {} ms", limit.as_millis())]
    TimeLimitExceeded {
        /// Configured time limit.
        limit: std::time::Duration,
    },

    /// The contents hold too much text. Laying text out costs far more than writing it.
    #[error("a widget can show at most {limit} bytes of text in all, not {found}")]
    TextLimitExceeded {
        /// Most bytes allowed, over all elements.
        limit: usize,
        /// Bytes found.
        found: usize,
    },

    /// Trying one of the widget's buttons or checkboxes failed.
    #[error("pressing \"{label}\": {source}")]
    InControl {
        /// The control's label.
        label: String,
        /// What went wrong.
        source: Box<Self>,
    },

    /// A widget limit was reached.
    #[error("{0}")]
    WidgetLimit(String),

    /// Rhai script failed during runtime evaluation or panicked inside the sandbox.
    #[error("Rhai runtime error: {0}")]
    ScriptRuntime(String),

    /// Declarative UI tree returned by a sprout violated node-count, text-length, or numeric bounds.
    #[error("invalid sprout UI tree: {0}")]
    InvalidUiTree(String),

    /// Tool slug or display name failed validation.
    #[error("invalid tool identifier: {0}")]
    InvalidIdentifier(String),

    /// Another active tool already owns this slug.
    #[error(
        "active tool slug '{slug}' already exists (move it to cold storage or forget it first)"
    )]
    ActiveSlugCollision {
        /// Conflicting active slug.
        slug: String,
    },

    /// Requested tool could not be found in the requested lifecycle stage.
    #[error("tool not found: {0}")]
    ToolNotFound(String),

    /// Attempted an invalid tool lifecycle transition.
    #[error("invalid lifecycle transition: {0}")]
    InvalidTransition(String),

    /// Target graduation directory already exists and is non-empty.
    #[error("refusing to overwrite non-empty graduation directory '{path}'")]
    TargetDirNotEmpty {
        /// Target path.
        path: PathBuf,
    },

    /// Underlying SQLite database error.
    #[error("SQLite archive error: {0}")]
    Sqlite(#[from] rusqlite::Error),

    /// JSON serialization or deserialization error.
    #[error("JSON codec error: {0}")]
    Json(#[from] serde_json::Error),

    /// Underlying filesystem I/O error.
    #[error("filesystem I/O error on '{path}': {source}")]
    Io {
        /// Path associated with the failure.
        path: PathBuf,
        /// Underlying OS error.
        #[source]
        source: std::io::Error,
    },
}

/// Convenience result alias for `trellis-rhai-host`.
pub type Result<T> = std::result::Result<T, RhaiHostError>;
