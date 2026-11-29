//! Bootloader detection, UAPI.1 `systemd-boot` counting, and GRUB one-shot fallback planning.
//!
//! # UAPI.1 Automatic Boot Assessment (`systemd-boot`)
//!
//! Per the UAPI Group Boot Loader Specification, boot-entry filenames inside
//! `$BOOT/loader/entries/` carry optional attempt counters before `.conf`:
//!
//! - `trellis-cand+2.conf` → staged candidate with 2 tries left, 0 tries done.
//! - `trellis-cand+1-1.conf` → after first boot attempt (1 left, 1 done).
//! - `trellis-cand+0-2.conf` → exhausted candidate (0 left, 2 done); `systemd-boot`
//!   automatically sorts this entry behind the untouched Last-Known-Good (LKG) entry.
//! - `trellis-cand.conf` → blessed entry (counter suffix stripped after healthy boot).
//!
//! # GRUB One-Shot Fallback
//!
//! On GRUB systems with `GRUB_DEFAULT=saved`, `trellis-boot-guard` pins the permanent
//! default to the LKG entry via `grub-set-default <lkg>` and schedules a single test
//! boot via `grub-reboot <candidate>`. If the candidate crashes or hangs, the next
//! reboot automatically falls back to `<lkg>`.

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::error::{BootGuardError, Result};

/// Supported bootloader families detected on a GNU/Linux system.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BootloaderKind {
    /// `systemd-boot` (UAPI.1 Boot Loader Specification entries in `loader/entries/`).
    SystemdBoot,
    /// GNU GRUB (`grub/grub.cfg` or `grub2/grub.cfg` with `grub-reboot` support).
    Grub,
    /// No supported bootloader structure was detected under the inspected root.
    Unknown,
}

/// Detects the active bootloader layout beneath an injectable boot root directory.
///
/// Inspects `boot_root/loader/entries` first (for `systemd-boot`), then
/// `boot_root/grub/grub.cfg` and `boot_root/grub2/grub.cfg` (for GRUB).
/// Passing a temporary directory makes detection 100% testable without touching `/boot`.
#[must_use]
pub fn detect_bootloader_in_root(boot_root: &Path) -> BootloaderKind {
    if boot_root.join("loader").join("entries").is_dir() {
        return BootloaderKind::SystemdBoot;
    }
    if boot_root.join("grub").join("grub.cfg").is_file()
        || boot_root.join("grub2").join("grub.cfg").is_file()
    {
        return BootloaderKind::Grub;
    }
    BootloaderKind::Unknown
}

/// Parsed representation of a UAPI.1 `systemd-boot` `.conf` filename.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BootEntryName {
    /// Entry base stem without any `+tries[-done]` suffix or `.conf` extension.
    pub stem: String,
    /// Remaining tries before automatic fallback (`None` if uncounted/blessed).
    pub tries_left: Option<u32>,
    /// Number of boot attempts already executed (`None` if freshly staged or uncounted).
    pub tries_done: Option<u32>,
}

impl BootEntryName {
    /// Formats this parsed entry back into its canonical UAPI.1 `.conf` filename.
    #[must_use]
    pub fn format_filename(&self) -> String {
        match (self.tries_left, self.tries_done) {
            (Some(left), Some(done)) => format!("{}+{left}-{done}.conf", self.stem),
            (Some(left), None) => format!("{}+{left}.conf", self.stem),
            (None, _) => format!("{}.conf", self.stem),
        }
    }

    /// Returns `true` if this entry currently carries UAPI.1 boot-counting metadata.
    #[must_use]
    pub const fn is_counted(&self) -> bool {
        self.tries_left.is_some()
    }

    /// Returns `true` if this entry has exhausted all boot tries (`tries_left == Some(0)`).
    #[must_use]
    pub const fn is_exhausted(&self) -> bool {
        matches!(self.tries_left, Some(0))
    }
}

/// Validates and parses a UAPI.1 `systemd-boot` entry filename (basename only, no path).
///
/// Rejects path separators (`/` or `\`), parent traversal (`..`), null/control
/// bytes, missing `.conf` extension, empty stems, and malformed `+tries[-done]` suffixes.
///
/// # Errors
///
/// Returns [`BootGuardError::InvalidEntryName`] if `name` violates any UAPI.1 or
/// path-safety invariant.
pub fn parse_boot_entry_name(name: &str) -> Result<BootEntryName> {
    if name.is_empty() {
        return Err(invalid_entry(name, "entry name cannot be empty"));
    }
    if name.contains('/') || name.contains('\\') || name.contains("..") {
        return Err(invalid_entry(
            name,
            "entry name must be a plain filename without path separators or '..'",
        ));
    }
    if name.chars().any(char::is_control) {
        return Err(invalid_entry(
            name,
            "entry name cannot contain control characters",
        ));
    }

    let Some(without_ext) = name.strip_suffix(".conf") else {
        return Err(invalid_entry(name, "entry name must end with '.conf'"));
    };

    if without_ext.is_empty() {
        return Err(invalid_entry(name, "entry stem before '.conf' is empty"));
    }

    if let Some((stem, counter)) = without_ext.rsplit_once('+') {
        if stem.is_empty() {
            return Err(invalid_entry(
                name,
                "entry stem before '+' boot counter cannot be empty",
            ));
        }
        let (tries_left, tries_done) = parse_counter_suffix(name, counter)?;
        return Ok(BootEntryName {
            stem: stem.to_owned(),
            tries_left: Some(tries_left),
            tries_done,
        });
    }

    Ok(BootEntryName {
        stem: without_ext.to_owned(),
        tries_left: None,
        tries_done: None,
    })
}

fn parse_counter_suffix(full_name: &str, counter: &str) -> Result<(u32, Option<u32>)> {
    if counter.is_empty() {
        return Err(invalid_entry(
            full_name,
            "boot counter after '+' cannot be empty",
        ));
    }

    if let Some((left_str, done_str)) = counter.split_once('-') {
        let left = parse_decimal_u32(full_name, left_str, "tries_left")?;
        let done = parse_decimal_u32(full_name, done_str, "tries_done")?;
        Ok((left, Some(done)))
    } else {
        let left = parse_decimal_u32(full_name, counter, "tries_left")?;
        Ok((left, None))
    }
}

fn parse_decimal_u32(full_name: &str, digits: &str, field: &str) -> Result<u32> {
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return Err(invalid_entry(
            full_name,
            &format!("{field} must consist strictly of ASCII digits"),
        ));
    }
    digits
        .parse::<u32>()
        .map_err(|_| invalid_entry(full_name, &format!("{field} overflows u32")))
}

fn invalid_entry(name: &str, reason: &str) -> BootGuardError {
    BootGuardError::InvalidEntryName {
        name: name.to_owned(),
        reason: reason.to_owned(),
    }
}

/// Formats a candidate `systemd-boot` entry filename with `tries` allowed attempts.
///
/// Any existing boot counter suffix on `base_name` is stripped before applying `+{tries}`.
///
/// # Errors
///
/// Returns [`BootGuardError::ZeroTriesRequested`] if `tries == 0`, or
/// [`BootGuardError::InvalidEntryName`] if `base_name` is invalid.
pub fn stage_candidate_name(base_name: &str, tries: u32) -> Result<String> {
    if tries == 0 {
        return Err(BootGuardError::ZeroTriesRequested);
    }
    let parsed = parse_boot_entry_name(base_name)?;
    Ok(BootEntryName {
        stem: parsed.stem,
        tries_left: Some(tries),
        tries_done: None,
    }
    .format_filename())
}

/// Simulates one `systemd-boot` attempt transition on a counted entry filename.
///
/// Decrements `tries_left` by 1 and increments `tries_done` by 1 (treating `None` as `0`):
/// - `trellis+2.conf` → `trellis+1-1.conf`
/// - `trellis+1-1.conf` → `trellis+0-2.conf`
///
/// # Errors
///
/// Returns [`BootGuardError::CannotDecrementEntry`] if the entry is uncounted or
/// already exhausted (`tries_left == 0`), or [`BootGuardError::InvalidEntryName`]
/// if the filename is malformed.
pub fn record_boot_attempt(entry_name: &str) -> Result<String> {
    let parsed = parse_boot_entry_name(entry_name)?;
    let Some(left) = parsed.tries_left else {
        return Err(BootGuardError::CannotDecrementEntry {
            name: entry_name.to_owned(),
            reason: "entry is not boot-counted".to_owned(),
        });
    };
    if left == 0 {
        return Err(BootGuardError::CannotDecrementEntry {
            name: entry_name.to_owned(),
            reason: "entry already has 0 tries left".to_owned(),
        });
    }
    let next_left = left - 1;
    let next_done = parsed.tries_done.unwrap_or(0).saturating_add(1);
    Ok(BootEntryName {
        stem: parsed.stem,
        tries_left: Some(next_left),
        tries_done: Some(next_done),
    }
    .format_filename())
}

/// Strips UAPI.1 boot counters from a filename to bless it permanently (`<stem>.conf`).
///
/// # Errors
///
/// Returns [`BootGuardError::InvalidEntryName`] if `entry_name` is malformed.
pub fn bless_entry_name(entry_name: &str) -> Result<String> {
    let parsed = parse_boot_entry_name(entry_name)?;
    Ok(BootEntryName {
        stem: parsed.stem,
        tries_left: None,
        tries_done: None,
    }
    .format_filename())
}

/// Normalizes a boot entry identifier for comparison across UAPI.1 counter renames.
///
/// If `entry` is a valid UAPI.1 `.conf` filename, returns its canonical blessed name
/// (`<stem>.conf`) so `trellis-cand+2.conf`, `trellis-cand+1-1.conf`, and
/// `trellis-cand.conf` all compare equal. Otherwise returns `entry.trim().to_owned()`
/// (preserving GRUB menu-entry titles verbatim).
#[must_use]
pub fn normalize_entry_id(entry: &str) -> String {
    let trimmed = entry.trim();
    parse_boot_entry_name(trimmed).map_or_else(
        |_| trimmed.to_owned(),
        |parsed| format!("{}.conf", parsed.stem),
    )
}

/// Safe, shell-free argv plan for a GRUB one-shot candidate test with LKG fallback.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GrubOneShotPlan {
    /// Permanent Last-Known-Good GRUB menu entry.
    pub lkg_entry: String,
    /// Candidate GRUB menu entry scheduled for one-shot boot.
    pub candidate_entry: String,
    /// Ordered argv commands to run *before* rebooting into the candidate.
    pub pre_reboot_commands: Vec<Vec<String>>,
    /// Command to promote `candidate_entry` to permanent default *after* health checks pass.
    pub bless_command: Vec<String>,
}

/// Builds a validated, shell-free GRUB one-shot fallback plan.
///
/// Guarantees:
/// - Both `lkg_entry` and `candidate_entry` are non-empty, trimmed, and free of control chars.
/// - Neither entry starts with `-`, so it can never be parsed as an option by
///   `grub-reboot` / `grub-set-default`. (Those scripts do not understand a `--`
///   end-of-options marker — they reject it as an unrecognized option — so rejecting
///   leading dashes is the only safe defence.)
/// - `lkg_entry != candidate_entry` (prevents testing an entry against itself).
/// - All commands are represented as explicit `Vec<String>` argv vectors (no shell quoting bugs).
///
/// # Errors
///
/// Returns [`BootGuardError::InvalidGrubPlan`] if either entry is empty, contains
/// control characters, starts with `-`, or collides with the other.
pub fn plan_grub_one_shot(lkg_entry: &str, candidate_entry: &str) -> Result<GrubOneShotPlan> {
    let lkg = validate_grub_entry(lkg_entry, "lkg_entry")?;
    let candidate = validate_grub_entry(candidate_entry, "candidate_entry")?;

    if lkg == candidate {
        return Err(BootGuardError::InvalidGrubPlan(
            "lkg_entry and candidate_entry must be distinct".to_owned(),
        ));
    }

    Ok(GrubOneShotPlan {
        lkg_entry: lkg.clone(),
        candidate_entry: candidate.clone(),
        pre_reboot_commands: vec![
            vec!["grub-set-default".to_owned(), lkg],
            vec!["grub-reboot".to_owned(), candidate.clone()],
        ],
        bless_command: vec!["grub-set-default".to_owned(), candidate],
    })
}

fn validate_grub_entry(entry: &str, label: &str) -> Result<String> {
    let trimmed = entry.trim();
    if trimmed.is_empty() {
        return Err(BootGuardError::InvalidGrubPlan(format!(
            "{label} cannot be empty or whitespace"
        )));
    }
    if trimmed.chars().any(char::is_control) {
        return Err(BootGuardError::InvalidGrubPlan(format!(
            "{label} cannot contain control characters"
        )));
    }
    if trimmed.starts_with('-') {
        return Err(BootGuardError::InvalidGrubPlan(format!(
            "{label} cannot start with '-' (it would be parsed as a grub-reboot option)"
        )));
    }
    Ok(trimmed.to_owned())
}
