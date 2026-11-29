//! Reboot Continuation Checkpoints (`pending_reboot.json`).
//!
//! When an update or kernel/driver experiment requires a reboot, Trellis writes a
//! structured [`RebootCheckpoint`] describing what boot entry should come up next,
//! what health assertions must pass before blessing, and what user task to resume.
//!
//! # Security Invariant — No Cross-Reboot Privilege Persistence
//!
//! [`RebootCheckpoint`] deliberately contains **no** Tier-2 elevated capability grants,
//! tokens, or pre-authorized shell actions. After reboot, the user always re-establishes
//! fresh grant boundaries for any privileged follow-up work.

use std::fs::{self, File};
use std::io::Read as _;
use std::path::Path;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use trellis_proto::state::WmState;

use crate::bootloader::normalize_entry_id;
use crate::error::{BootGuardError, Result};

/// Current on-disk JSON schema version for [`RebootCheckpoint`].
pub const CURRENT_CHECKPOINT_SCHEMA_VERSION: u32 = 1;

/// Maximum allowed size of a checkpoint JSON file (256 KiB) to prevent OOM on corrupt files.
pub const MAX_CHECKPOINT_BYTES: usize = 256 * 1024;

/// Declarative post-boot health assertion checked before blessing a candidate boot entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum BootAssertion {
    /// Expects `uname -r` (kernel release string) to equal this exact value.
    ExpectedKernelRelease(String),
    /// Expects a specific `systemd` unit (e.g. `NetworkManager.service`) to be active.
    RequireSystemdUnitActive(String),
    /// Expects the Wayland compositor (`trellis-comp`) to report healthy readiness.
    RequireCompositorHealthy,
}

/// Serializable continuation state persisted across a guarded reboot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RebootCheckpoint {
    /// On-disk schema version (must match [`CURRENT_CHECKPOINT_SCHEMA_VERSION`]).
    pub schema_version: u32,
    /// Action Ledger transaction ID associated with this guarded reboot.
    pub tx_id: String,
    /// Optional conversation/session identifier to resume after login.
    pub conversation_id: Option<String>,
    /// Human-readable description of the goal that triggered the reboot.
    pub task_goal: String,
    /// Human-readable summary of the next step to propose after login.
    pub next_step: String,
    /// Candidate boot entry expected to boot next (UAPI.1 `.conf` or GRUB entry title).
    pub expected_boot_entry: String,
    /// Last-Known-Good fallback boot entry preserved in case the candidate fails.
    pub lkg_boot_entry: String,
    /// Post-boot health assertions that must all pass before blessing the candidate.
    pub assertions: Vec<BootAssertion>,
    /// Optional workspace layout snapshot to offer restoring after login.
    pub wm_restore: Option<WmState>,
    /// UTC timestamp when the checkpoint was created.
    pub created_at: DateTime<Utc>,
}

impl RebootCheckpoint {
    /// Constructs a new validated [`RebootCheckpoint`] stamped with the current schema version.
    #[must_use]
    pub fn new(
        tx_id: impl Into<String>,
        task_goal: impl Into<String>,
        next_step: impl Into<String>,
        expected_boot_entry: impl Into<String>,
        lkg_boot_entry: impl Into<String>,
    ) -> Self {
        Self {
            schema_version: CURRENT_CHECKPOINT_SCHEMA_VERSION,
            tx_id: tx_id.into(),
            conversation_id: None,
            task_goal: task_goal.into(),
            next_step: next_step.into(),
            expected_boot_entry: expected_boot_entry.into(),
            lkg_boot_entry: lkg_boot_entry.into(),
            assertions: vec![BootAssertion::RequireCompositorHealthy],
            wm_restore: None,
            created_at: Utc::now(),
        }
    }

    /// Validates all semantic invariants of the checkpoint.
    ///
    /// # Errors
    ///
    /// Returns [`BootGuardError::InvalidCheckpoint`] if the schema version is unsupported,
    /// required fields are blank, or `expected_boot_entry` collides with `lkg_boot_entry`.
    pub fn validate(&self) -> Result<()> {
        if self.schema_version != CURRENT_CHECKPOINT_SCHEMA_VERSION {
            return Err(BootGuardError::InvalidCheckpoint(format!(
                "unsupported schema_version {} (expected {CURRENT_CHECKPOINT_SCHEMA_VERSION})",
                self.schema_version
            )));
        }
        require_non_blank(&self.tx_id, "tx_id")?;
        require_non_blank(&self.task_goal, "task_goal")?;
        require_non_blank(&self.next_step, "next_step")?;
        require_non_blank(&self.expected_boot_entry, "expected_boot_entry")?;
        require_non_blank(&self.lkg_boot_entry, "lkg_boot_entry")?;

        if normalize_entry_id(&self.expected_boot_entry)
            == normalize_entry_id(&self.lkg_boot_entry)
        {
            return Err(BootGuardError::InvalidCheckpoint(
                "expected_boot_entry and lkg_boot_entry must refer to distinct boot entries"
                    .to_owned(),
            ));
        }

        for assertion in &self.assertions {
            match assertion {
                BootAssertion::ExpectedKernelRelease(rel) => {
                    require_non_blank(rel, "assertion.expected_kernel_release")?;
                }
                BootAssertion::RequireSystemdUnitActive(unit) => {
                    require_non_blank(unit, "assertion.require_systemd_unit_active")?;
                }
                BootAssertion::RequireCompositorHealthy => {}
            }
        }

        Ok(())
    }
}

fn require_non_blank(value: &str, field: &str) -> Result<()> {
    if value.trim().is_empty() {
        return Err(BootGuardError::InvalidCheckpoint(format!(
            "{field} cannot be empty or whitespace"
        )));
    }
    Ok(())
}

/// Atomically validates and writes a [`RebootCheckpoint`] to `path`.
///
/// Writes to a sibling temporary file and renames into place so a sudden power
/// loss or kernel panic can never leave a half-written JSON checkpoint on disk.
///
/// # Errors
///
/// Returns [`BootGuardError::InvalidCheckpoint`], [`BootGuardError::CheckpointTooLarge`],
/// [`BootGuardError::Json`], or [`BootGuardError::Io`].
pub fn save_checkpoint(path: &Path, checkpoint: &RebootCheckpoint) -> Result<()> {
    save_checkpoint_with_limit(path, checkpoint, MAX_CHECKPOINT_BYTES)
}

/// Internal/testable atomic writer with an explicit byte ceiling.
///
/// # Errors
///
/// Same as [`save_checkpoint`].
pub fn save_checkpoint_with_limit(
    path: &Path,
    checkpoint: &RebootCheckpoint,
    max_bytes: usize,
) -> Result<()> {
    checkpoint.validate()?;
    let bytes = serde_json::to_vec_pretty(checkpoint)?;
    if bytes.len() > max_bytes {
        return Err(BootGuardError::CheckpointTooLarge {
            path: path.to_path_buf(),
            max_bytes,
        });
    }

    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|source| BootGuardError::Io {
            path: parent.to_path_buf(),
            source,
        })?;
    }

    let tmp_path = path.with_extension("json.tmp");
    fs::write(&tmp_path, &bytes).map_err(|source| BootGuardError::Io {
        path: tmp_path.clone(),
        source,
    })?;
    fs::rename(&tmp_path, path).map_err(|source| BootGuardError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    Ok(())
}

/// Loads and validates a [`RebootCheckpoint`] from `path` with a strict memory cap.
///
/// Returns `Ok(None)` if `path` does not exist.
///
/// # Errors
///
/// Returns [`BootGuardError::CheckpointTooLarge`], [`BootGuardError::Json`],
/// [`BootGuardError::InvalidCheckpoint`], or [`BootGuardError::Io`].
pub fn load_checkpoint(path: &Path) -> Result<Option<RebootCheckpoint>> {
    load_checkpoint_with_limit(path, MAX_CHECKPOINT_BYTES)
}

/// Internal/testable loader with an explicit byte limit (keeps Miri/unit tests fast).
///
/// # Errors
///
/// Same as [`load_checkpoint`].
pub fn load_checkpoint_with_limit(
    path: &Path,
    max_bytes: usize,
) -> Result<Option<RebootCheckpoint>> {
    let file = match File::open(path) {
        Ok(f) => f,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(source) => {
            return Err(BootGuardError::Io {
                path: path.to_path_buf(),
                source,
            });
        }
    };

    let limit = max_bytes.saturating_add(1) as u64;
    let mut buf = Vec::new();
    file.take(limit)
        .read_to_end(&mut buf)
        .map_err(|source| BootGuardError::Io {
            path: path.to_path_buf(),
            source,
        })?;

    if buf.len() > max_bytes {
        return Err(BootGuardError::CheckpointTooLarge {
            path: path.to_path_buf(),
            max_bytes,
        });
    }

    let checkpoint: RebootCheckpoint = serde_json::from_slice(&buf)?;
    checkpoint.validate()?;
    Ok(Some(checkpoint))
}

/// Removes a checkpoint file if it exists.
///
/// Returns `Ok(true)` if a checkpoint was removed, or `Ok(false)` if none existed.
///
/// # Errors
///
/// Returns [`BootGuardError::Io`] on unexpected filesystem errors.
pub fn clear_checkpoint(path: &Path) -> Result<bool> {
    match fs::remove_file(path) {
        Ok(()) => Ok(true),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(source) => Err(BootGuardError::Io {
            path: path.to_path_buf(),
            source,
        }),
    }
}
