//! Error types for `trellis-boot-guard`.
//!
//! Every failure mode—from malformed UAPI.1 boot-counting filenames to oversized
//! checkpoint files or colliding LKG/candidate entries—is typed explicitly so
//! callers and recovery UIs can present actionable diagnostics without panicking.

use std::path::PathBuf;
use thiserror::Error;

/// Errors returned by `trellis-boot-guard` operations.
#[derive(Debug, Error)]
pub enum BootGuardError {
    /// A boot entry filename failed validation (e.g. path traversal, invalid suffix, or wrong extension).
    #[error("invalid boot entry name '{name}': {reason}")]
    InvalidEntryName {
        /// The offending entry name.
        name: String,
        /// Explanation of why validation failed.
        reason: String,
    },

    /// Attempted to stage a candidate entry with zero tries remaining.
    #[error("candidate boot entry requires at least 1 try (got 0)")]
    ZeroTriesRequested,

    /// Attempted to decrement a boot entry that is not counted or already exhausted.
    #[error("cannot record boot attempt for '{name}': {reason}")]
    CannotDecrementEntry {
        /// The entry that could not be decremented.
        name: String,
        /// Explanation of the invalid state transition.
        reason: String,
    },

    /// A GRUB one-shot fallback plan had invalid or colliding entries.
    #[error("invalid GRUB fallback plan: {0}")]
    InvalidGrubPlan(String),

    /// A [`crate::checkpoint::RebootCheckpoint`] failed semantic validation.
    #[error("invalid reboot checkpoint: {0}")]
    InvalidCheckpoint(String),

    /// A checkpoint file exceeded the safety size cap.
    #[error("checkpoint file '{path}' exceeds maximum allowed size of {max_bytes} bytes")]
    CheckpointTooLarge {
        /// Path of the oversized checkpoint file.
        path: PathBuf,
        /// Configured byte cap.
        max_bytes: usize,
    },

    /// A target boot entry already exists and would risk clobbering an LKG entry.
    #[error("refusing to overwrite existing boot entry '{path}'")]
    EntryAlreadyExists {
        /// Path of the existing boot entry.
        path: PathBuf,
    },

    /// A required boot entry was not found on disk.
    #[error("boot entry not found: '{path}'")]
    EntryNotFound {
        /// Path of the missing boot entry.
        path: PathBuf,
    },

    /// JSON serialization or deserialization failed.
    #[error("JSON codec error: {0}")]
    Json(#[from] serde_json::Error),

    /// Underlying filesystem I/O error.
    #[error("filesystem I/O error on '{path}': {source}")]
    Io {
        /// Path associated with the I/O failure.
        path: PathBuf,
        /// Underlying OS error.
        #[source]
        source: std::io::Error,
    },
}

/// Convenience result alias for `trellis-boot-guard`.
pub type Result<T> = std::result::Result<T, BootGuardError>;
