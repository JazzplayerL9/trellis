//! Atomic in-session reload checkpointing for live package upgrades (`trellis-reload` /
//! `Super+Ctrl+R`).
//!
//! When the user installs a newly built `trellis-desktop` package and triggers a live
//! reload, `trellis-comp` saves a bounded, mode-`0600` [`ReloadCheckpoint`] inside
//! `$XDG_RUNTIME_DIR/trellis/`, shuts down DRM/EGL/`libseat` cleanly (running all Rust
//! `Drop` handlers so zero FDs leak), and exits with [`EXIT_CODE_RELOAD`] (`42`).
//! `trellis-session` catches exit code `42`, restarts `trellis-supervisor` + `trellis-shell`,
//! and immediately re-executes the upgraded `/usr/bin/trellis-comp` without dropping back to
//! the display manager login screen.
//!
//! Security invariants:
//! - Tier-2 elevated AI grants and clipboard contents are **never** written to the checkpoint.
//! - User Privacy Blackout and post-blackout clipboard-mask state **are** preserved fail-closed
//!   across reload.
//! - Checkpoints older than [`MAX_CHECKPOINT_AGE_SECS`] (30 seconds) are ignored and deleted
//!   so a stale file from a previous login never mutates a fresh session.

use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use tracing::{info, warn};
use trellis_proto::LayoutKind;

use crate::workspace::TagLayoutState;

/// Dedicated exit code telling `trellis-session` to restart `trellis-supervisor`/`trellis-shell`
/// and immediately relaunch the upgraded `trellis-comp` binary without logging out.
pub const EXIT_CODE_RELOAD: u8 = 42;

/// Maximum serialized checkpoint size accepted on reload (64 KiB).
const MAX_CHECKPOINT_BYTES: usize = 64 * 1024;

/// Maximum number of saved terminal workspaces restored automatically on reload.
const MAX_SAVED_TERMINALS: usize = 16;

/// Maximum number of saved GUI applications restored automatically on reload.
const MAX_SAVED_APPS: usize = 16;

/// Maximum raw `/proc/<pid>/cmdline` bytes inspected when checkpointing a GUI app.
const MAX_CMDLINE_BYTES: usize = 4096;

/// Maximum argv tokens captured for a single GUI application.
const MAX_CMDLINE_ARGS: usize = 64;

/// Maximum age of a reload checkpoint before it is treated as stale and discarded (seconds).
pub const MAX_CHECKPOINT_AGE_SECS: u64 = 30;

/// Current reload checkpoint schema version.
const CHECKPOINT_VERSION: u32 = 1;

/// Saved terminal working directory restored automatically after an in-session reload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedTerminal {
    /// Working directory of the shell inside the terminal at reload time.
    pub cwd: PathBuf,
    /// Tag bitmask where the terminal lived (9-bitmask, `1..=9`).
    pub tag_mask: u16,
    /// Whether this terminal was the actively focused window right before reload.
    #[serde(default)]
    pub focused: bool,
    /// Global tiling slot index shared across saved terminals and GUI apps.
    #[serde(default)]
    pub slot_index: usize,
}

/// Saved GUI application window restored automatically after an in-session reload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedGuiApp {
    /// Wayland `app_id` used to match the relaunched window back to its saved slot/tag.
    pub app_id: String,
    /// Sanitized executable + arguments captured from `/proc/<pid>/cmdline`.
    pub argv: Vec<String>,
    /// Optional working directory captured from `/proc/<pid>/cwd`.
    #[serde(default)]
    pub cwd: Option<PathBuf>,
    /// Global tiling slot index shared across saved terminals and GUI apps.
    #[serde(default)]
    pub slot_index: usize,
    /// Tag bitmask where the window lived (9-bitmask, `1..=9`).
    pub tag_mask: u16,
    /// Whether the window was floating before reload.
    #[serde(default)]
    pub floating: bool,
    /// Whether this window held active focus before reload.
    #[serde(default)]
    pub focused: bool,
}

/// Bounded session state preserved across a live `trellis-comp` binary upgrade reload.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReloadCheckpoint {
    /// Schema version (`1`).
    pub version: u32,
    /// UTC Unix timestamp when this checkpoint was written.
    pub created_unix_secs: u64,
    /// Active selected tag bitmask on the primary output.
    pub selected_tags: u16,
    /// Active tiling layout on the primary output.
    pub layout: LayoutKind,
    /// Master-area split ratio (`0.1..=0.9`).
    pub mfact: f32,
    /// Master window count (`1..=16`).
    pub nmaster: u8,
    /// Whether manual user Privacy Blackout was active (preserved fail-closed).
    pub user_privacy_blackout: bool,
    /// Whether the post-blackout AI clipboard mask was active (preserved fail-closed).
    pub clipboard_masked: bool,
    /// Open terminal working directories to restore immediately on the reloaded compositor.
    pub terminals: Vec<SavedTerminal>,
    /// Open GUI applications to restore in their exact pre-reload workspaces and slots.
    #[serde(default)]
    pub apps: Vec<SavedGuiApp>,
    /// Per-workspace `(layout, mfact, nmaster)` settings keyed by tag bitmask.
    #[serde(default)]
    pub per_tag_layouts: BTreeMap<u16, TagLayoutState>,
}

impl ReloadCheckpoint {
    /// Constructs a new checkpoint stamped with the current UTC timestamp.
    #[must_use]
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        selected_tags: u16,
        layout: LayoutKind,
        mfact: f32,
        nmaster: u8,
        user_privacy_blackout: bool,
        clipboard_masked: bool,
        mut terminals: Vec<SavedTerminal>,
        mut apps: Vec<SavedGuiApp>,
        per_tag_layouts: BTreeMap<u16, TagLayoutState>,
    ) -> Self {
        terminals.truncate(MAX_SAVED_TERMINALS);
        apps.truncate(MAX_SAVED_APPS);
        Self {
            version: CHECKPOINT_VERSION,
            created_unix_secs: unix_now_secs(),
            selected_tags,
            layout,
            mfact: mfact.clamp(0.1, 0.9),
            nmaster: nmaster.clamp(1, 16),
            user_privacy_blackout,
            clipboard_masked,
            terminals,
            apps,
            per_tag_layouts,
        }
    }
}

/// Returns the private per-session checkpoint file path inside `runtime_dir`.
#[must_use]
pub fn checkpoint_path(runtime_dir: &Path) -> PathBuf {
    runtime_dir.join("trellis").join("reload-checkpoint.json")
}

/// Returns the private per-session trigger file path watched by `trellis-comp --drm`
/// and written by `trellis-reload`.
#[must_use]
pub fn trigger_path(runtime_dir: &Path) -> PathBuf {
    runtime_dir.join("trellis").join("reload.trigger")
}

/// Checks whether a `trellis-reload` trigger file exists inside `runtime_dir` and consumes
/// (removes) it atomically, returning `true` when a reload was requested.
#[must_use]
pub fn consume_reload_trigger(runtime_dir: &Path) -> bool {
    let path = trigger_path(runtime_dir);
    if !path.exists() {
        return false;
    }
    match std::fs::remove_file(&path) {
        Ok(()) => {
            info!(path = %path.display(), "consumed live trellis-reload trigger");
            true
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => false,
        Err(err) => {
            warn!(path = %path.display(), error = %err, "failed removing reload trigger");
            false
        }
    }
}

/// Atomically writes `checkpoint` to `runtime_dir/trellis/reload-checkpoint.json` with
/// owner-only (`0600`) permissions.
///
/// # Errors
/// Returns an I/O error if creating the directory, serializing, or atomically renaming fails.
pub fn save_reload_checkpoint(
    runtime_dir: &Path,
    checkpoint: &ReloadCheckpoint,
) -> std::io::Result<PathBuf> {
    let dest = checkpoint_path(runtime_dir);
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent)?;
        let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
    }

    let bytes = serde_json::to_vec_pretty(checkpoint)
        .map_err(|err| std::io::Error::other(format!("serialize reload checkpoint: {err}")))?;
    if bytes.len() > MAX_CHECKPOINT_BYTES {
        return Err(std::io::Error::other(
            "reload checkpoint exceeded 64 KiB safety limit",
        ));
    }

    let tmp = dest.with_extension(format!("json.tmp.{}", std::process::id()));
    std::fs::write(&tmp, &bytes)?;
    std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600))?;
    std::fs::rename(&tmp, &dest)?;
    Ok(dest)
}

/// Reads, validates, and removes any fresh [`ReloadCheckpoint`] inside `runtime_dir`.
///
/// Returns `None` if no checkpoint exists, if the file is oversized/corrupt, or if it is
/// older than [`MAX_CHECKPOINT_AGE_SECS`] (always deleting the consumed/stale file).
#[must_use]
pub fn take_reload_checkpoint(runtime_dir: &Path) -> Option<ReloadCheckpoint> {
    let path = checkpoint_path(runtime_dir);
    if !path.exists() {
        return None;
    }

    let meta = std::fs::symlink_metadata(&path).ok()?;
    if !meta.file_type().is_file()
        || usize::try_from(meta.len()).unwrap_or(usize::MAX) > MAX_CHECKPOINT_BYTES
    {
        let _ = std::fs::remove_file(&path);
        warn!(path = %path.display(), "discarded invalid or oversized reload checkpoint");
        return None;
    }

    let raw = std::fs::read(&path).ok();
    let _ = std::fs::remove_file(&path);
    let bytes = raw?;

    let mut ckpt: ReloadCheckpoint = match serde_json::from_slice(&bytes) {
        Ok(c) => c,
        Err(err) => {
            warn!(error = %err, "discarded malformed reload checkpoint");
            return None;
        }
    };

    if ckpt.version != CHECKPOINT_VERSION {
        warn!(
            version = ckpt.version,
            "discarded reload checkpoint with unsupported version"
        );
        return None;
    }

    let now = unix_now_secs();
    if now.saturating_sub(ckpt.created_unix_secs) > MAX_CHECKPOINT_AGE_SECS {
        warn!("discarded stale reload checkpoint (>30s old)");
        return None;
    }

    ckpt.mfact = ckpt.mfact.clamp(0.1, 0.9);
    ckpt.nmaster = ckpt.nmaster.clamp(1, 16);
    ckpt.terminals.truncate(MAX_SAVED_TERMINALS);
    ckpt.apps.truncate(MAX_SAVED_APPS);
    Some(ckpt)
}

/// Best-effort lookup of a GUI Wayland client's sanitized launch `argv` via `/proc/<pid>/cmdline`.
///
/// Enforces strict byte and argument limits and ensures Chromium/Brave binaries carry
/// `--ozone-platform=wayland` when relaunched.
#[must_use]
pub fn resolve_client_cmdline(pid: i32) -> Option<Vec<String>> {
    if pid <= 0 {
        return None;
    }
    let raw = std::fs::read(format!("/proc/{pid}/cmdline")).ok()?;
    parse_proc_cmdline(&raw)
}

/// Parses NUL-delimited `/proc/<pid>/cmdline` bytes into a sanitized launch `argv`.
#[must_use]
pub fn parse_proc_cmdline(raw: &[u8]) -> Option<Vec<String>> {
    if raw.is_empty() || raw.len() > MAX_CMDLINE_BYTES {
        return None;
    }
    let mut argv: Vec<String> = raw
        .split(|&b| b == 0)
        .filter(|tok| !tok.is_empty())
        .take(MAX_CMDLINE_ARGS)
        .filter_map(|tok| std::str::from_utf8(tok).ok().map(ToOwned::to_owned))
        .collect();
    if argv.is_empty() {
        return None;
    }
    let bin_base = argv
        .first()
        .and_then(|b| Path::new(b).file_name().and_then(|s| s.to_str()))
        .unwrap_or("")
        .to_ascii_lowercase();
    if matches!(
        bin_base.as_str(),
        "brave" | "brave-browser" | "chromium" | "google-chrome" | "google-chrome-stable"
    ) && !argv.iter().any(|a| a.contains("ozone-platform"))
    {
        argv.push("--ozone-platform=wayland".to_owned());
    }
    Some(argv)
}

/// Best-effort lookup of a client process's direct working directory via `/proc/<pid>/cwd`.
#[must_use]
pub fn resolve_direct_cwd(pid: i32) -> Option<PathBuf> {
    if pid <= 0 {
        return None;
    }
    std::fs::read_link(format!("/proc/{pid}/cwd"))
        .ok()
        .filter(|p| p.is_dir())
}

/// Best-effort lookup of a Wayland terminal client's active working directory via `/proc`.
///
/// Prefers the terminal's first child shell process's `cwd` (via `/proc/<pid>/task/<pid>/children`)
/// so a reloaded `foot` opens right back in the user's project directory rather than `$HOME`.
#[must_use]
pub fn resolve_client_cwd(pid: i32) -> Option<PathBuf> {
    if pid <= 0 {
        return None;
    }
    let children_path = format!("/proc/{pid}/task/{pid}/children");
    if let Ok(children_raw) = std::fs::read_to_string(children_path)
        && let Some(first_child) = children_raw.split_whitespace().next()
        && let Ok(child_pid) = first_child.parse::<i32>()
        && child_pid > 0
        && let Ok(child_cwd) = std::fs::read_link(format!("/proc/{child_pid}/cwd"))
        && child_cwd.is_dir()
    {
        return Some(child_cwd);
    }
    std::fs::read_link(format!("/proc/{pid}/cwd"))
        .ok()
        .filter(|p| p.is_dir())
}

fn unix_now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_runtime_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("trellis-reload-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::create_dir_all(&dir);
        dir
    }

    #[test]
    fn reload_checkpoint_roundtrips_atomically_and_consumes_once() {
        let dir = temp_runtime_dir("roundtrip");
        let ckpt = ReloadCheckpoint::new(
            0b0000_0010,
            LayoutKind::Monocle,
            0.62,
            2,
            true,
            true,
            vec![SavedTerminal {
                cwd: PathBuf::from("/tmp"),
                tag_mask: 0b0000_0010,
                focused: true,
                slot_index: 1,
            }],
            vec![SavedGuiApp {
                app_id: "firefox".to_owned(),
                argv: vec!["/usr/lib/firefox/firefox".to_owned()],
                cwd: Some(PathBuf::from("/tmp")),
                slot_index: 0,
                tag_mask: 0b0000_0001,
                floating: false,
                focused: false,
            }],
            BTreeMap::new(),
        );
        let written = save_reload_checkpoint(&dir, &ckpt).ok();
        assert!(written.is_some());
        if let Some(p) = written {
            let mode = std::fs::metadata(&p).map_or(0, |m| m.permissions().mode() & 0o777);
            assert_eq!(mode, 0o600);
        }

        let loaded = take_reload_checkpoint(&dir);
        assert_eq!(loaded, Some(ckpt));
        // Second read must return None because the file is consumed on reload.
        assert_eq!(take_reload_checkpoint(&dir), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn stale_or_corrupt_reload_checkpoint_is_discarded_safely() {
        let dir = temp_runtime_dir("stale");
        let mut stale = ReloadCheckpoint::new(
            1,
            LayoutKind::Tile,
            0.55,
            1,
            false,
            false,
            vec![],
            vec![],
            BTreeMap::new(),
        );
        stale.created_unix_secs = stale.created_unix_secs.saturating_sub(120);
        assert!(save_reload_checkpoint(&dir, &stale).is_ok());
        assert_eq!(take_reload_checkpoint(&dir), None);

        // Corrupt JSON must also be discarded cleanly.
        let path = checkpoint_path(&dir);
        let _ = std::fs::write(&path, b"{not-valid-json");
        assert_eq!(take_reload_checkpoint(&dir), None);
        assert!(!path.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn trigger_file_is_consumed_exactly_once() {
        let dir = temp_runtime_dir("trigger");
        assert!(!consume_reload_trigger(&dir));
        let tpath = trigger_path(&dir);
        if let Some(parent) = tpath.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::write(&tpath, b"reload\n");
        assert!(consume_reload_trigger(&dir));
        assert!(!consume_reload_trigger(&dir));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn parse_proc_cmdline_sanitizes_and_adds_wayland_ozone_for_chromium() {
        let ff = parse_proc_cmdline(b"/usr/lib/firefox/firefox\0--new-window\0");
        assert_eq!(
            ff,
            Some(vec![
                "/usr/lib/firefox/firefox".to_owned(),
                "--new-window".to_owned()
            ])
        );
        let brave = parse_proc_cmdline(b"/usr/bin/brave\0");
        assert_eq!(
            brave,
            Some(vec![
                "/usr/bin/brave".to_owned(),
                "--ozone-platform=wayland".to_owned()
            ])
        );
        assert_eq!(parse_proc_cmdline(b""), None);
    }
}
