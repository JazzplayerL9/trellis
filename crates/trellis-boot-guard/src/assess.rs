//! Post-boot assessment logic and swappable [`BootGuardBackend`] trait.
//!
//! After a reboot, Trellis compares the pending [`RebootCheckpoint`] (if any) against
//! the [`ObservedBootState`] and any [`ForensicReport`] collected from `pstore`:
//!
//! - No checkpoint → [`BootAssessment::NormalBoot`]
//! - Booted entry matches expected candidate & all assertions pass → [`BootAssessment::CandidateReadyToBless`]
//! - Booted entry matches expected candidate & an assertion failed → [`BootAssessment::CandidateAssertionsFailed`]
//! - Booted entry does NOT match expected candidate (automatic fallback!) → [`BootAssessment::FellBackToLkg`]

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::bootloader::{
    BootloaderKind, bless_entry_name, normalize_entry_id, parse_boot_entry_name,
    stage_candidate_name,
};
use crate::checkpoint::{BootAssertion, RebootCheckpoint};
use crate::error::{BootGuardError, Result};
use crate::forensics::ForensicReport;

/// Runtime boot telemetry observed after login or during early startup.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ObservedBootState {
    /// Detected bootloader family.
    pub bootloader: BootloaderKind,
    /// Boot entry currently running (UAPI.1 `.conf` filename or GRUB title).
    pub current_boot_entry: String,
    /// Currently running kernel release (`uname -r`), if available.
    pub current_kernel_release: Option<String>,
    /// Whether `trellis-comp` reported healthy startup.
    pub compositor_healthy: bool,
    /// Active systemd unit names observed on the host (used for `RequireSystemdUnitActive`).
    pub active_units: Vec<String>,
}

/// Detailed reason a [`BootAssertion`] failed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssertionFailure {
    /// The assertion that failed.
    pub assertion: BootAssertion,
    /// Human-readable diagnostic message.
    pub reason: String,
}

/// Outcome of comparing a [`RebootCheckpoint`] against the actual booted system.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum BootAssessment {
    /// No pending guarded-reboot checkpoint exists.
    NormalBoot,
    /// The candidate booted and passed all health assertions; safe to bless permanently.
    CandidateReadyToBless {
        /// Transaction ID from the checkpoint.
        tx_id: String,
        /// The currently running candidate boot entry.
        entry: String,
    },
    /// The candidate booted, but one or more health assertions failed (do NOT bless!).
    CandidateAssertionsFailed {
        /// Transaction ID from the checkpoint.
        tx_id: String,
        /// The currently running candidate boot entry.
        entry: String,
        /// List of failed assertions with diagnostics.
        failures: Vec<AssertionFailure>,
    },
    /// The system did not boot the expected candidate and fell back to LKG (or another entry).
    FellBackToLkg {
        /// Transaction ID from the checkpoint.
        tx_id: String,
        /// Entry that the checkpoint expected to boot.
        expected_entry: String,
        /// Entry that actually booted.
        actual_entry: String,
        /// Bounded `pstore`/`ramoops` forensics collected to explain the failure.
        forensics: ForensicReport,
    },
}

/// Evaluates whether the current boot represents a normal boot, a blessable candidate,
/// a candidate with failing health checks, or an automatic fallback to LKG.
#[must_use]
pub fn assess_boot(
    checkpoint: Option<&RebootCheckpoint>,
    observed: &ObservedBootState,
    forensics: ForensicReport,
) -> BootAssessment {
    let Some(cp) = checkpoint else {
        return BootAssessment::NormalBoot;
    };

    let expected_norm = normalize_entry_id(&cp.expected_boot_entry);
    let actual_norm = normalize_entry_id(&observed.current_boot_entry);

    if expected_norm != actual_norm {
        return BootAssessment::FellBackToLkg {
            tx_id: cp.tx_id.clone(),
            expected_entry: cp.expected_boot_entry.clone(),
            actual_entry: observed.current_boot_entry.clone(),
            forensics,
        };
    }

    let failures = evaluate_assertions(&cp.assertions, observed);
    if failures.is_empty() {
        BootAssessment::CandidateReadyToBless {
            tx_id: cp.tx_id.clone(),
            entry: observed.current_boot_entry.clone(),
        }
    } else {
        BootAssessment::CandidateAssertionsFailed {
            tx_id: cp.tx_id.clone(),
            entry: observed.current_boot_entry.clone(),
            failures,
        }
    }
}

fn evaluate_assertions(
    assertions: &[BootAssertion],
    observed: &ObservedBootState,
) -> Vec<AssertionFailure> {
    let mut failures = Vec::new();
    for assertion in assertions {
        match assertion {
            BootAssertion::ExpectedKernelRelease(expected) => {
                match observed.current_kernel_release.as_deref() {
                    Some(actual) if actual == expected => {}
                    Some(actual) => failures.push(AssertionFailure {
                        assertion: assertion.clone(),
                        reason: format!("expected kernel '{expected}', observed '{actual}'"),
                    }),
                    None => failures.push(AssertionFailure {
                        assertion: assertion.clone(),
                        reason: format!(
                            "expected kernel '{expected}', but kernel release was unavailable"
                        ),
                    }),
                }
            }
            BootAssertion::RequireSystemdUnitActive(unit) => {
                if !observed.active_units.iter().any(|active| active == unit) {
                    failures.push(AssertionFailure {
                        assertion: assertion.clone(),
                        reason: format!("required systemd unit '{unit}' is not active"),
                    });
                }
            }
            BootAssertion::RequireCompositorHealthy => {
                if !observed.compositor_healthy {
                    failures.push(AssertionFailure {
                        assertion: assertion.clone(),
                        reason: "Wayland compositor did not report healthy readiness".to_owned(),
                    });
                }
            }
        }
    }
    failures
}

/// Swappable contract for bootloader-specific A/B candidate staging and blessing.
///
/// Implementing this trait lets `trellis-supervisor` or `trellis-rescue-tui` target
/// `systemd-boot`, GRUB, or an isolated in-memory/tempdir test backend interchangeably
/// (Rule #6).
pub trait BootGuardBackend {
    /// Returns the bootloader family managed by this backend.
    fn bootloader_kind(&self) -> BootloaderKind;

    /// Lists all boot entry identifiers currently visible in the backend.
    ///
    /// # Errors
    ///
    /// Returns [`BootGuardError`] if the entry store cannot be read.
    fn list_entries(&self) -> Result<Vec<String>>;

    /// Stages a new candidate entry with `tries` allowed boot attempts without
    /// modifying or overwriting any existing LKG entry.
    ///
    /// Returns the newly staged candidate filename/identifier.
    ///
    /// # Errors
    ///
    /// Returns [`BootGuardError`] on invalid names, zero tries, collisions, or I/O errors.
    fn stage_candidate(&self, base_name: &str, contents: &str, tries: u32) -> Result<String>;

    /// Blesses a counted candidate entry permanently (removing boot-counting suffixes).
    ///
    /// Returns the blessed filename/identifier.
    ///
    /// # Errors
    ///
    /// Returns [`BootGuardError`] if the entry is missing, malformed, or would collide.
    fn bless_entry(&self, current_entry: &str) -> Result<String>;
}

/// Filesystem-backed `systemd-boot` UAPI.1 backend operating on an injectable `entries/` dir.
///
/// In production this points at `/boot/loader/entries` (or `/efi/loader/entries`); in
/// tests it points at an isolated `/tmp/.../loader/entries` directory.
#[derive(Debug, Clone)]
pub struct FsSystemdBootBackend {
    entries_dir: PathBuf,
}

impl FsSystemdBootBackend {
    /// Creates a new `systemd-boot` backend rooted at `entries_dir`.
    #[must_use]
    pub const fn new(entries_dir: PathBuf) -> Self {
        Self { entries_dir }
    }

    /// Returns the configured entries directory path.
    #[must_use]
    pub fn entries_dir(&self) -> &Path {
        &self.entries_dir
    }
}

impl BootGuardBackend for FsSystemdBootBackend {
    fn bootloader_kind(&self) -> BootloaderKind {
        BootloaderKind::SystemdBoot
    }

    fn list_entries(&self) -> Result<Vec<String>> {
        let mut names = Vec::new();
        let read_dir = fs::read_dir(&self.entries_dir).map_err(|source| BootGuardError::Io {
            path: self.entries_dir.clone(),
            source,
        })?;
        for entry in read_dir {
            let entry = entry.map_err(|source| BootGuardError::Io {
                path: self.entries_dir.clone(),
                source,
            })?;
            let path = entry.path();
            let meta = fs::symlink_metadata(&path).map_err(|source| BootGuardError::Io {
                path: path.clone(),
                source,
            })?;
            if !meta.file_type().is_file() {
                continue;
            }
            if let Some(name) = path.file_name().and_then(|n| n.to_str())
                && parse_boot_entry_name(name).is_ok()
            {
                names.push(name.to_owned());
            }
        }
        names.sort();
        Ok(names)
    }

    fn stage_candidate(&self, base_name: &str, contents: &str, tries: u32) -> Result<String> {
        let staged_name = stage_candidate_name(base_name, tries)?;
        let blessed_equivalent = bless_entry_name(base_name)?;

        // Never allow staging a candidate whose stem collides with an existing entry
        // (protects preserved LKG entries from accidental overwrite).
        let blessed_path = self.entries_dir.join(&blessed_equivalent);
        if blessed_path.exists() {
            return Err(BootGuardError::EntryAlreadyExists { path: blessed_path });
        }
        let target_path = self.entries_dir.join(&staged_name);
        if target_path.exists() {
            return Err(BootGuardError::EntryAlreadyExists { path: target_path });
        }
        // Counted variants of the same stem (`stem+1-1.conf`, `stem+0-2.conf`, ...) are the
        // same logical entry: compare normalized stems across every existing entry.
        let new_stem = parse_boot_entry_name(&staged_name)?.stem;
        let existing = match self.list_entries() {
            Ok(names) => names,
            Err(BootGuardError::Io { source, .. })
                if source.kind() == std::io::ErrorKind::NotFound =>
            {
                Vec::new()
            }
            Err(err) => return Err(err),
        };
        for name in existing {
            if parse_boot_entry_name(&name).is_ok_and(|parsed| parsed.stem == new_stem) {
                return Err(BootGuardError::EntryAlreadyExists {
                    path: self.entries_dir.join(name),
                });
            }
        }

        fs::create_dir_all(&self.entries_dir).map_err(|source| BootGuardError::Io {
            path: self.entries_dir.clone(),
            source,
        })?;
        let tmp_path = self.entries_dir.join(format!(".{staged_name}.tmp"));
        crate::durable::write_atomic(&target_path, &tmp_path, contents.as_bytes())?;
        Ok(staged_name)
    }

    fn bless_entry(&self, current_entry: &str) -> Result<String> {
        let parsed = parse_boot_entry_name(current_entry)?;
        let source_path = self.entries_dir.join(current_entry);
        if !source_path.is_file() {
            return Err(BootGuardError::EntryNotFound { path: source_path });
        }
        let blessed_name = bless_entry_name(current_entry)?;
        if !parsed.is_counted() {
            return Ok(blessed_name);
        }
        let target_path = self.entries_dir.join(&blessed_name);
        if target_path.exists() {
            return Err(BootGuardError::EntryAlreadyExists { path: target_path });
        }
        fs::rename(&source_path, &target_path).map_err(|source| BootGuardError::Io {
            path: target_path.clone(),
            source,
        })?;
        crate::durable::sync_parent_dir(&target_path)?;
        Ok(blessed_name)
    }
}
