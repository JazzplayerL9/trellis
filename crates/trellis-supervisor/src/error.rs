//! Typed errors for `trellis-supervisor`.

use std::path::PathBuf;

use thiserror::Error;
use trellis_proto::ProtoError;

/// Errors produced by `trellis-supervisor` during config loading, watching, or IPC serving.
#[derive(Debug, Error)]
pub enum SupervisorError {
    /// Filesystem or Unix socket I/O error.
    #[error("I/O error at `{path}`: {source}")]
    Io {
        /// Path associated with the failed operation.
        path: PathBuf,
        /// Underlying OS error.
        #[source]
        source: std::io::Error,
    },

    /// Protocol, TOML parsing, or validation error from `trellis-proto`.
    #[error(transparent)]
    Proto(#[from] ProtoError),

    /// Filesystem watcher initialization error.
    #[error("failed to start config file watcher: {0}")]
    Watcher(#[from] notify::Error),
}
