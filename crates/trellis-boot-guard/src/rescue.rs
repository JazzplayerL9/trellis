//! Minimal VT/TTY recovery console backend (`trellis-rescue-tui`).
//!
//! Collects bootloader state, `pending_reboot.json` checkpoint assessment, bounded
//! `pstore`/`ramoops` crash excerpts, and `trellis.toml` validation health, and supports
//! atomic rollback of a broken `trellis.toml` back to [`trellis_proto::TrellisConfig::default`].

use std::fmt::Write as _;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use trellis_proto::TrellisConfig;

use crate::assess::{BootAssessment, ObservedBootState, assess_boot};
use crate::bootloader::{BootloaderKind, detect_bootloader_in_root};
use crate::checkpoint::{RebootCheckpoint, clear_checkpoint, load_checkpoint};
use crate::durable;
use crate::forensics::{
    DEFAULT_MAX_ARTIFACTS, DEFAULT_MAX_BYTES_PER_ARTIFACT, DEFAULT_MAX_TOTAL_BYTES,
    ForensicArtifact, collect_pstore_artifacts,
};

/// Paths inspected and managed by `trellis-rescue-tui`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RescueContext {
    /// Boot partition root directory (default `/boot`).
    pub boot_root: PathBuf,
    /// Path to `pending_reboot.json`.
    pub checkpoint_path: PathBuf,
    /// `pstore` / `ramoops` crash directories to inspect.
    pub pstore_dirs: Vec<PathBuf>,
    /// User `trellis.toml` configuration file path.
    pub config_path: PathBuf,
}

/// Validation status of the user's `trellis.toml` file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigHealth {
    /// Configuration exists and passes full semantic validation.
    Valid,
    /// Configuration file does not exist on disk.
    Missing,
    /// Configuration file exists but failed I/O, TOML syntax, or validation checks.
    Invalid(String),
}

/// Aggregated recovery state displayed in the `trellis-rescue-tui` dashboard.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RescueSnapshot {
    /// Detected bootloader layout under [`RescueContext::boot_root`].
    pub bootloader: BootloaderKind,
    /// Pending reboot continuation checkpoint, if present and valid.
    pub checkpoint: Option<RebootCheckpoint>,
    /// Post-boot health assessment against [`Self::checkpoint`].
    pub assessment: Option<BootAssessment>,
    /// Bounded crash-dump artifacts collected from `pstore`.
    pub pstore_artifacts: Vec<ForensicArtifact>,
    /// Current `trellis.toml` validation status.
    pub config_health: ConfigHealth,
}

/// Interactive console action triggered from the `trellis-rescue-tui` menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RescueAction {
    /// Re-scan bootloader, config, checkpoint, and `pstore` state.
    Refresh,
    /// Print detailed bounded excerpts from `pstore` crash logs.
    ShowPstore,
    /// Back up `trellis.toml` and atomically restore validated defaults.
    RollbackConfig,
    /// Remove any stale `pending_reboot.json` checkpoint file.
    ClearCheckpoint,
    /// Exit the recovery console cleanly.
    Quit,
}

/// Collects a full [`RescueSnapshot`] from `ctx` without mutating any host files.
#[must_use]
pub fn inspect_system(
    ctx: &RescueContext,
    current_entry: &str,
    kernel_release: Option<&str>,
    compositor_healthy: bool,
) -> RescueSnapshot {
    let bootloader = detect_bootloader_in_root(&ctx.boot_root);
    let checkpoint = load_checkpoint(&ctx.checkpoint_path).ok().flatten();

    let dir_refs: Vec<&Path> = ctx.pstore_dirs.iter().map(PathBuf::as_path).collect();
    let report = collect_pstore_artifacts(
        &dir_refs,
        DEFAULT_MAX_BYTES_PER_ARTIFACT,
        DEFAULT_MAX_TOTAL_BYTES,
        DEFAULT_MAX_ARTIFACTS,
    );
    let pstore_artifacts = report.artifacts.clone();

    let assessment = checkpoint.as_ref().map(|cp| {
        let observed = ObservedBootState {
            bootloader,
            current_boot_entry: current_entry.to_owned(),
            current_kernel_release: kernel_release.map(str::to_owned),
            compositor_healthy,
            active_units: Vec::new(),
        };
        assess_boot(Some(cp), &observed, report)
    });

    let config_health = check_config_health(&ctx.config_path);

    RescueSnapshot {
        bootloader,
        checkpoint,
        assessment,
        pstore_artifacts,
        config_health,
    }
}

fn check_config_health(config_path: &Path) -> ConfigHealth {
    match fs::read_to_string(config_path) {
        Ok(raw) => match TrellisConfig::parse_and_validate(&raw) {
            Ok(_) => ConfigHealth::Valid,
            Err(err) => ConfigHealth::Invalid(err.to_string()),
        },
        Err(err) if err.kind() == io::ErrorKind::NotFound => ConfigHealth::Missing,
        Err(err) => ConfigHealth::Invalid(err.to_string()),
    }
}

/// Atomically backs up `config_path` (if present) to `<config_path>.broken.<unix_secs>` and
/// writes validated default [`TrellisConfig`] TOML to `config_path`.
///
/// # Errors
///
/// Returns an [`io::Error`] if serializing defaults, creating directories, or durable file
/// replacement fails.
pub fn rollback_config_to_default(config_path: &Path) -> io::Result<Option<PathBuf>> {
    if let Some(parent) = config_path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }

    let backup_path = if config_path.exists() {
        let existing = fs::read(config_path)?;
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |dur| dur.as_secs());
        let name = config_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("trellis.toml");
        let backup = config_path.with_file_name(format!("{name}.broken.{ts}"));
        let backup_tmp = config_path.with_file_name(format!(".{name}.broken.{ts}.tmp"));
        durable::write_atomic(&backup, &backup_tmp, &existing).map_err(io::Error::other)?;
        Some(backup)
    } else {
        None
    };

    let default_toml = TrellisConfig::default()
        .to_toml_string()
        .map_err(|err| io::Error::other(err.to_string()))?;
    let name = config_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("trellis.toml");
    let cfg_tmp = config_path.with_file_name(format!(".{name}.tmp.{}", std::process::id()));
    durable::write_atomic(config_path, &cfg_tmp, default_toml.as_bytes())
        .map_err(io::Error::other)?;

    Ok(backup_path)
}

/// Formats `snapshot` into an ASCII/VT100-safe status dashboard for display on a TTY or stdout.
#[must_use]
pub fn render_rescue_report(snapshot: &RescueSnapshot) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "=== TRELLIS RESCUE CONSOLE ===");
    let _ = writeln!(out, "Bootloader : {:?}", snapshot.bootloader);
    match &snapshot.config_health {
        ConfigHealth::Valid => {
            let _ = writeln!(out, "Config     : VALID");
        }
        ConfigHealth::Missing => {
            let _ = writeln!(out, "Config     : MISSING (defaults active)");
        }
        ConfigHealth::Invalid(reason) => {
            let _ = writeln!(out, "Config     : INVALID ({reason})");
        }
    }

    if let Some(cp) = &snapshot.checkpoint {
        let _ = writeln!(
            out,
            "Checkpoint : tx={} expected={} lkg={}",
            cp.tx_id, cp.expected_boot_entry, cp.lkg_boot_entry
        );
    } else {
        let _ = writeln!(out, "Checkpoint : NONE");
    }

    if let Some(assessment) = &snapshot.assessment {
        let _ = writeln!(out, "Assessment : {assessment:?}");
    }

    let _ = writeln!(
        out,
        "Pstore logs: {} artifact(s)",
        snapshot.pstore_artifacts.len()
    );
    for art in snapshot.pstore_artifacts.iter().take(5) {
        let _ = writeln!(
            out,
            "  - {} ({} bytes{})",
            art.filename,
            art.original_bytes,
            if art.truncated { ", truncated" } else { "" }
        );
    }
    out
}

/// Parses one trimmed interactive menu command into a [`RescueAction`].
#[must_use]
pub fn parse_rescue_action(input: &str) -> Option<RescueAction> {
    match input.trim().to_ascii_lowercase().as_str() {
        "1" | "r" | "refresh" => Some(RescueAction::Refresh),
        "2" | "p" | "pstore" => Some(RescueAction::ShowPstore),
        "3" | "rollback" => Some(RescueAction::RollbackConfig),
        "4" | "c" | "clear" => Some(RescueAction::ClearCheckpoint),
        "q" | "quit" | "exit" | "5" => Some(RescueAction::Quit),
        _ => None,
    }
}

/// Executes `action` against `ctx`, refreshing `snapshot` when system state changes.
#[must_use]
pub fn execute_rescue_action(
    ctx: &RescueContext,
    snapshot: &mut RescueSnapshot,
    action: RescueAction,
) -> String {
    match action {
        RescueAction::Refresh => {
            *snapshot = inspect_system(ctx, "unknown", None, false);
            render_rescue_report(snapshot)
        }
        RescueAction::ShowPstore => format_pstore_excerpts(&snapshot.pstore_artifacts),
        RescueAction::RollbackConfig => match rollback_config_to_default(&ctx.config_path) {
            Ok(Some(backup)) => {
                *snapshot = inspect_system(ctx, "unknown", None, false);
                format!(
                    "Backed up broken config to {} and restored safe default trellis.toml.\n",
                    backup.display()
                )
            }
            Ok(None) => {
                *snapshot = inspect_system(ctx, "unknown", None, false);
                String::from("Created fresh default trellis.toml.\n")
            }
            Err(err) => format!("Failed to roll back trellis.toml: {err}\n"),
        },
        RescueAction::ClearCheckpoint => match clear_checkpoint(&ctx.checkpoint_path) {
            Ok(true) => {
                *snapshot = inspect_system(ctx, "unknown", None, false);
                String::from("Cleared pending reboot checkpoint.\n")
            }
            Ok(false) => String::from("No pending reboot checkpoint existed.\n"),
            Err(err) => format!("Failed to clear checkpoint: {err}\n"),
        },
        RescueAction::Quit => String::from("Exiting Trellis Rescue Console.\n"),
    }
}

fn format_pstore_excerpts(artifacts: &[ForensicArtifact]) -> String {
    if artifacts.is_empty() {
        return String::from("No pstore/ramoops artifacts found.\n");
    }
    let mut out = String::new();
    for art in artifacts {
        let _ = writeln!(
            out,
            "--- {} ({} bytes) ---",
            art.filename, art.original_bytes
        );
        let preview: String = art.excerpt.chars().take(1024).collect();
        let _ = writeln!(out, "{preview}");
    }
    out
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    use trellis_proto::TrellisConfig;

    use super::{
        ConfigHealth, RescueAction, RescueContext, execute_rescue_action, inspect_system,
        parse_rescue_action, render_rescue_report, rollback_config_to_default,
    };

    fn unique_dir(label: &str) -> std::path::PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        std::env::temp_dir().join(format!(
            "trellis-rescue-test-{label}-{}-{nanos}",
            std::process::id()
        ))
    }

    #[test]
    fn inspect_and_rollback_handles_missing_invalid_and_restored_config() {
        let root = unique_dir("rollback");
        let _ = fs::remove_dir_all(&root);
        let boot = root.join("boot");
        let pstore = root.join("pstore");
        assert!(fs::create_dir_all(boot.join("loader/entries")).is_ok());
        assert!(fs::create_dir_all(&pstore).is_ok());
        assert!(fs::write(pstore.join("dmesg-ramoops-0"), "kernel panic - not syncing").is_ok());

        let cfg = root.join("config/trellis.toml");
        let ctx = RescueContext {
            boot_root: boot,
            checkpoint_path: root.join("pending_reboot.json"),
            pstore_dirs: vec![pstore],
            config_path: cfg.clone(),
        };

        let missing = inspect_system(&ctx, "trellis.conf", None, false);
        assert_eq!(missing.config_health, ConfigHealth::Missing);
        assert_eq!(missing.pstore_artifacts.len(), 1);

        assert!(fs::create_dir_all(cfg.parent().unwrap_or(&root)).is_ok());
        assert!(fs::write(&cfg, "not_valid_toml = [").is_ok());
        let invalid = inspect_system(&ctx, "trellis.conf", None, false);
        assert!(matches!(invalid.config_health, ConfigHealth::Invalid(_)));

        let report = render_rescue_report(&invalid);
        assert!(report.contains("INVALID"));
        assert!(report.contains("dmesg-ramoops-0"));

        let backup = rollback_config_to_default(&cfg);
        assert!(matches!(backup, Ok(Some(ref path)) if path.is_file()));

        let restored = inspect_system(&ctx, "trellis.conf", None, true);
        assert_eq!(restored.config_health, ConfigHealth::Valid);
        let parsed = fs::read_to_string(&cfg)
            .ok()
            .and_then(|s| TrellisConfig::parse_and_validate(&s).ok());
        assert!(parsed.is_some());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn parse_and_execute_rescue_actions_work_cleanly() {
        assert_eq!(parse_rescue_action("1"), Some(RescueAction::Refresh));
        assert_eq!(parse_rescue_action("2"), Some(RescueAction::ShowPstore));
        assert_eq!(
            parse_rescue_action("rollback"),
            Some(RescueAction::RollbackConfig)
        );
        assert_eq!(
            parse_rescue_action("4"),
            Some(RescueAction::ClearCheckpoint)
        );
        assert_eq!(parse_rescue_action("q"), Some(RescueAction::Quit));
        assert_eq!(parse_rescue_action("bogus"), None);

        let root = unique_dir("exec");
        let _ = fs::remove_dir_all(&root);
        let ctx = RescueContext {
            boot_root: root.join("boot"),
            checkpoint_path: root.join("pending_reboot.json"),
            pstore_dirs: vec![root.join("pstore")],
            config_path: root.join("trellis.toml"),
        };
        let mut snap = inspect_system(&ctx, "entry", None, false);
        let pstore_msg = execute_rescue_action(&ctx, &mut snap, RescueAction::ShowPstore);
        assert!(pstore_msg.contains("No pstore"));
        let clear_msg = execute_rescue_action(&ctx, &mut snap, RescueAction::ClearCheckpoint);
        assert!(clear_msg.contains("No pending"));
        let quit_msg = execute_rescue_action(&ctx, &mut snap, RescueAction::Quit);
        assert!(quit_msg.contains("Exiting"));

        let _ = fs::remove_dir_all(&root);
    }
}
