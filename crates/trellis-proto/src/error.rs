//! Typed error definitions for configuration parsing, validation, and IPC framing.

use thiserror::Error;

/// Errors produced by `trellis-proto` when parsing configs, validating invariants,
/// or encoding/decoding IPC frames.
#[derive(Debug, Error)]
pub enum ProtoError {
    /// Raw TOML syntax or type deserialization failed.
    #[error("failed to parse TOML configuration: {0}")]
    TomlParse(#[from] toml::de::Error),

    /// Serializing a configuration struct back to TOML failed.
    #[error("failed to serialize TOML configuration: {0}")]
    TomlSerialize(#[from] toml::ser::Error),

    /// A parsed configuration violated one or more semantic invariants.
    ///
    /// Semantic validation runs *before* any live configuration swap so invalid ranges,
    /// malformed regexes, or unparseable colors are rejected cleanly without disrupting
    /// the running desktop.
    #[error("configuration validation failed at `{field}`: {reason}")]
    Validation {
        /// Dotted TOML field path (for example, `tiling.mfact` or `rules[0].app_id_regex`).
        field: String,
        /// Human- and AI-readable explanation of why the value was rejected.
        reason: String,
    },

    /// An IPC payload exceeded [`crate::ipc::MAX_IPC_FRAME_BYTES`].
    #[error("IPC frame size {size} bytes exceeds maximum allowed {max} bytes")]
    FrameTooLarge {
        /// Actual byte length observed.
        size: usize,
        /// Configured hard maximum byte length.
        max: usize,
    },

    /// An incoming IPC line was empty or contained only whitespace.
    #[error("IPC frame is empty")]
    EmptyFrame,

    /// JSON serialization or deserialization failed for an IPC message.
    #[error("IPC JSON codec error: {0}")]
    JsonCodec(#[from] serde_json::Error),
}
