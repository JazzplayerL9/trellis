//! Versioned module contracts and trait boundaries for swappable Trellis subsystems.
//!
//! Every major subsystem in Trellis communicates across a well-defined, semantically
//! versioned interface so implementations can be swapped, mocked in tests, or upgraded
//! independently without cascading rewrites.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::config::TrellisConfig;
use crate::error::ProtoError;
use crate::state::{PrivacyState, WmState};

/// Current wire and trait contract version for `trellis-proto`.
///
/// 0.2.0: [`crate::state::OutputState::layout`] is an open [`crate::LayoutId`] instead of one of
/// three names, so a client built for 0.1 could meet a name it cannot read. Pre-1.0 the minor
/// number says so and the handshake refuses the pair.
///
/// 0.2.1: [`crate::state::WmState::layout_keys`]; empty from older compositors.
///
/// 0.2.2: [`crate::state::WmState::hidden_tabs`]; empty from older compositors.
///
/// 0.2.3: [`crate::state::WmState::scene_quiet`]; `false` from older compositors.
pub const CURRENT_PROTOCOL_VERSION: ProtocolVersion = ProtocolVersion {
    major: 0,
    minor: 2,
    patch: 3,
};

/// Semantic version negotiated during [`crate::ipc::IpcRequest::Hello`] handshakes.
///
/// Compatibility rule:
/// - For `major == 0` (pre-1.0 development), both `major` and `minor` must match so
///   breaking schema iterations are caught immediately rather than silently misparsed.
/// - For `major >= 1`, `major` must match and the client's `minor` must not exceed the
///   server's `minor`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub struct ProtocolVersion {
    /// Breaking protocol revision.
    pub major: u16,
    /// Backwards-compatible feature revision (breaking when `major == 0`).
    pub minor: u16,
    /// Bug-fix revision (always compatible within matching `major`/`minor`).
    pub patch: u16,
}

impl ProtocolVersion {
    /// Returns `true` if a client speaking `client` is compatible with a server speaking
    /// `self`.
    #[must_use]
    pub const fn accepts_client(self, client: Self) -> bool {
        if self.major != client.major {
            return false;
        }
        if self.major == 0 {
            self.minor == client.minor
        } else {
            client.minor <= self.minor
        }
    }
}

impl Default for ProtocolVersion {
    fn default() -> Self {
        CURRENT_PROTOCOL_VERSION
    }
}

impl std::fmt::Display for ProtocolVersion {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

/// Swappable backend trait for loading and persisting validated [`TrellisConfig`] documents.
pub trait ConfigStore: Send + Sync {
    /// Loads and semantically validates the active configuration.
    ///
    /// # Errors
    /// Returns [`ProtoError`] if reading, parsing, or validating fails.
    fn load(&self) -> Result<TrellisConfig, ProtoError>;

    /// Persists a validated configuration atomically.
    ///
    /// # Errors
    /// Returns [`ProtoError`] if validation or serialization fails.
    fn save(&self, config: &TrellisConfig) -> Result<(), ProtoError>;
}

/// Swappable authoritative window-manager backend contract (`trellis-comp` or a mock/headless
/// test harness).
pub trait CompositorBackend {
    /// Exports a consistent snapshot of the window-manager State Graph (`wm.*`).
    fn export_wm_state(&self) -> WmState;

    /// Exports the authoritative Privacy Blackout state.
    fn export_privacy_state(&self) -> PrivacyState;

    /// Applies a validated configuration update without dropping mapped client windows.
    ///
    /// # Errors
    /// Returns [`ProtoError`] if compiling dynamic rules or applying settings fails.
    fn apply_config(&mut self, config: TrellisConfig) -> Result<(), ProtoError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protocol_version_compatibility_enforces_pre_1_and_post_1_semver() {
        let srv_0_1 = ProtocolVersion {
            major: 0,
            minor: 1,
            patch: 2,
        };
        assert_eq!(srv_0_1.to_string(), "0.1.2");
        assert!(srv_0_1.accepts_client(ProtocolVersion {
            major: 0,
            minor: 1,
            patch: 0
        }));
        assert!(srv_0_1.accepts_client(ProtocolVersion {
            major: 0,
            minor: 1,
            patch: 99
        }));
        assert!(!srv_0_1.accepts_client(ProtocolVersion {
            major: 0,
            minor: 2,
            patch: 0
        }));
        assert!(!srv_0_1.accepts_client(ProtocolVersion {
            major: 1,
            minor: 1,
            patch: 0
        }));

        let srv_1_3 = ProtocolVersion {
            major: 1,
            minor: 3,
            patch: 0,
        };
        assert!(srv_1_3.accepts_client(ProtocolVersion {
            major: 1,
            minor: 0,
            patch: 0
        }));
        assert!(srv_1_3.accepts_client(ProtocolVersion {
            major: 1,
            minor: 3,
            patch: 5
        }));
        assert!(!srv_1_3.accepts_client(ProtocolVersion {
            major: 1,
            minor: 4,
            patch: 0
        }));
        assert!(!srv_1_3.accepts_client(ProtocolVersion {
            major: 2,
            minor: 0,
            patch: 0
        }));
    }
}
