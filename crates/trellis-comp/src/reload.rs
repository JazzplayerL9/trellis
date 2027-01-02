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
use std::io::Read as _;
use std::os::unix::fs::{MetadataExt as _, OpenOptionsExt as _};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use tracing::{info, warn};
use trellis_proto::{LayoutId, Rect};

use crate::reload_guard::ReloadRequest;
use crate::workspace::{SavedTab, TagLayoutState};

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

/// The share of a tile that nobody resized.
const fn equal_share() -> f32 {
    1.0
}

/// Saved terminal working directory restored automatically after an in-session reload.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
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
    /// `shpool` session holding this terminal's shell; reattached (shell still running) after
    /// reload. `None` for plain terminals, which reopen in `cwd` with a fresh shell.
    #[serde(default)]
    pub session: Option<String>,
    /// Whether the terminal floated by itself, not because of the layout.
    #[serde(default)]
    pub floating: bool,
    /// Where it floated last.
    #[serde(default)]
    pub place: Option<Rect>,
    /// Whether it covered the screen.
    #[serde(default)]
    pub fullscreen: bool,
    /// Its share of the row or column it is tiled in.
    #[serde(default = "equal_share")]
    pub share: f32,
    /// Which tab of a group it was.
    #[serde(default)]
    pub tab: Option<SavedTab>,
    /// What it was called, if its session goes on.
    #[serde(default)]
    pub title: Option<String>,
}

/// Saved GUI application window restored automatically after an in-session reload.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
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
    /// Whether the window floated by itself, not because of the layout.
    #[serde(default)]
    pub floating: bool,
    /// Where it floated last.
    #[serde(default)]
    pub place: Option<Rect>,
    /// Whether it covered the screen.
    #[serde(default)]
    pub fullscreen: bool,
    /// Its share of the row or column it is tiled in.
    #[serde(default = "equal_share")]
    pub share: f32,
    /// Which tab of a group it was.
    #[serde(default)]
    pub tab: Option<SavedTab>,
    /// Whether this window held active focus before reload.
    #[serde(default)]
    pub focused: bool,
    /// PID of the pre-reload instance; the relaunch waits until it has exited.
    #[serde(default)]
    pub pid: Option<i32>,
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
    pub layout: LayoutId,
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
    /// What layouts such as `tree` remember, with the windows' slots in place of their ids.
    #[serde(default)]
    pub layout_memories: Vec<SavedLayoutMemory>,
}

/// What a layout remembers of one workspace; see [`crate::workspace::CompositorCore`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SavedLayoutMemory {
    /// Name of the output.
    pub output: String,
    /// The tags in view.
    pub tags: u16,
    /// Whose memory it is.
    pub layout: LayoutId,
    /// What it remembers.
    pub memory: trellis_layout::Memory,
}

impl ReloadCheckpoint {
    /// Constructs a new checkpoint stamped with the current UTC timestamp.
    #[must_use]
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        selected_tags: u16,
        layout: LayoutId,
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
            nmaster: nmaster.clamp(0, 16),
            user_privacy_blackout,
            clipboard_masked,
            terminals,
            apps,
            per_tag_layouts,
            layout_memories: Vec::new(),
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

/// Removes a leftover or new `trellis-reload` trigger file; `true` if there was one
/// ([`take_reload_request`]).
#[must_use]
pub fn consume_reload_trigger(runtime_dir: &Path) -> bool {
    take_reload_request(runtime_dir).is_some()
}

/// Consumes (atomically removes) the `trellis-reload` trigger file in `runtime_dir`, if any.
///
/// Returns what was requested: a file saying `force` skips the
/// check for programs that would be lost ([`crate::reload_guard`]).
#[must_use]
pub fn take_reload_request(runtime_dir: &Path) -> Option<ReloadRequest> {
    let path = trigger_path(runtime_dir);
    if !path.exists() {
        return None;
    }
    if let Some(parent) = path.parent()
        && let Err(err) = trellis_proto::runtime_paths::verify_private_dir(parent)
    {
        warn!(error = %err, "ignoring reload trigger in a non-private directory");
        return None;
    }
    let mut text = String::new();
    let _ = std::fs::File::open(&path).and_then(|f| f.take(16).read_to_string(&mut text));
    let force = text.trim() == "force";
    match std::fs::remove_file(&path) {
        Ok(()) => {
            info!(path = %path.display(), "consumed live trellis-reload trigger");
            Some(ReloadRequest::Script { force })
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
        Err(err) => {
            warn!(path = %path.display(), error = %err, "failed removing reload trigger");
            None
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
        trellis_proto::runtime_paths::ensure_private_dir(parent)?;
    }

    let bytes = serde_json::to_vec_pretty(checkpoint)
        .map_err(|err| std::io::Error::other(format!("serialize reload checkpoint: {err}")))?;
    if bytes.len() > MAX_CHECKPOINT_BYTES {
        return Err(std::io::Error::other(
            "reload checkpoint exceeded 64 KiB safety limit",
        ));
    }

    let tmp = dest.with_extension(format!("json.tmp.{}", std::process::id()));
    let _ = std::fs::remove_file(&tmp);
    // `create_new` (O_EXCL) never follows a planted symlink; the file is born `0600`.
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)?;
    std::io::Write::write_all(&mut file, &bytes)?;
    file.sync_all()?;
    drop(file);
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
    if let Some(parent) = path.parent()
        && let Err(err) = trellis_proto::runtime_paths::verify_private_dir(parent)
    {
        // A checkpoint carries argv we would execute: never trust one from a planted dir.
        warn!(error = %err, "ignoring reload checkpoint in a non-private directory");
        return None;
    }

    let raw = read_private_checkpoint(&path);
    let _ = std::fs::remove_file(&path);
    let bytes = match raw {
        Ok(bytes) => bytes,
        Err(err) => {
            warn!(path = %path.display(), error = %err, "discarded unreadable reload checkpoint");
            return None;
        }
    };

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
    ckpt.nmaster = ckpt.nmaster.clamp(0, 16);
    ckpt.terminals.truncate(MAX_SAVED_TERMINALS);
    ckpt.apps.truncate(MAX_SAVED_APPS);
    Some(ckpt)
}

/// Reads a checkpoint through a single file handle (no stat/open race): it must be a regular
/// file owned by us, not a symlink, and at most [`MAX_CHECKPOINT_BYTES`].
fn read_private_checkpoint(path: &Path) -> std::io::Result<Vec<u8>> {
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(O_NOFOLLOW)
        .open(path)?;
    let meta = file.metadata()?;
    if !meta.file_type().is_file() || meta.uid() != trellis_proto::runtime_paths::current_euid()? {
        return Err(std::io::Error::other(
            "checkpoint is not a regular file owned by us",
        ));
    }
    let mut bytes = Vec::new();
    let limit = u64::try_from(MAX_CHECKPOINT_BYTES)
        .unwrap_or(u64::MAX)
        .saturating_add(1);
    file.take(limit).read_to_end(&mut bytes)?;
    if bytes.len() > MAX_CHECKPOINT_BYTES {
        return Err(std::io::Error::other("checkpoint exceeds the 64 KiB limit"));
    }
    Ok(bytes)
}

/// Linux `O_NOFOLLOW` (`open(2)` fails with `ELOOP` if the final component is a symlink).
const O_NOFOLLOW: i32 = 0o400_000;

/// Saves `checkpoint`, dropping GUI apps and then terminals if it exceeds the size cap.
///
/// Tag/layout and **privacy** state are always kept, so a reload can never silently drop an
/// active Privacy Blackout.
///
/// # Errors
/// Returns the last I/O error if even the minimal checkpoint cannot be written; callers must
/// then refuse the reload.
pub fn save_reload_checkpoint_degrading(
    runtime_dir: &Path,
    checkpoint: &ReloadCheckpoint,
) -> std::io::Result<PathBuf> {
    match save_reload_checkpoint(runtime_dir, checkpoint) {
        Ok(path) => return Ok(path),
        Err(err) => warn!(error = %err, "full reload checkpoint failed; retrying without apps"),
    }
    let mut reduced = checkpoint.clone();
    reduced.apps.clear();
    match save_reload_checkpoint(runtime_dir, &reduced) {
        Ok(path) => return Ok(path),
        Err(err) => warn!(error = %err, "retrying reload checkpoint without terminals"),
    }
    reduced.terminals.clear();
    save_reload_checkpoint(runtime_dir, &reduced)
}

/// Best-effort lookup of a GUI Wayland client's sanitized launch `argv` via `/proc/<pid>/cmdline`.
///
/// Enforces strict byte and argument limits and ensures Chromium/Brave binaries carry
/// `--ozone-platform=wayland` when relaunched.
#[must_use]
pub fn resolve_client_cmdline(pid: i32) -> Option<Vec<String>> {
    if pid <= 0 || !shares_our_mount_namespace(pid) {
        return None;
    }
    // Bounded read: never pull more than the parser will accept.
    let file = std::fs::File::open(format!("/proc/{pid}/cmdline")).ok()?;
    let limit = u64::try_from(MAX_CMDLINE_BYTES)
        .unwrap_or(u64::MAX)
        .saturating_add(1);
    let mut raw = Vec::new();
    file.take(limit).read_to_end(&mut raw).ok()?;
    parse_proc_cmdline(&raw).map(|argv| taken_apart(argv, Path::is_file))
}

/// Takes a command line apart that its process has overwritten with a single string, as
/// Chromium and the browsers made from it do. Where an argument had a space cannot be seen any
/// more; they begin with `--` or are addresses, so only there a new one starts.
pub(crate) fn taken_apart(argv: Vec<String>, is_file: impl Fn(&Path) -> bool) -> Vec<String> {
    let [line] = argv.as_slice() else {
        return argv;
    };
    if !line.contains(' ') || is_file(Path::new(line)) {
        return argv;
    }
    let starts = |rest: &str| {
        ["--", "http://", "https://", "file://"]
            .iter()
            .any(|start| rest.starts_with(start))
    };
    // The program's own path may have spaces.
    let end = line
        .match_indices(' ')
        .map(|(at, _)| at)
        .find(|at| line.get(..*at).is_some_and(|path| is_file(Path::new(path))))
        .or_else(|| line.find(" --"))
        .or_else(|| line.find(' '));
    let Some((program, mut rest)) = end.and_then(|at| line.split_at_checked(at)) else {
        return argv;
    };
    let mut out = vec![program.to_owned()];
    while !rest.trim().is_empty() {
        rest = rest.trim_start();
        let next = rest
            .match_indices(' ')
            .map(|(at, _)| at)
            .find(|at| rest.get(at + 1..).is_some_and(starts))
            .unwrap_or(rest.len());
        let (argument, after) = rest.split_at_checked(next).unwrap_or((rest, ""));
        out.push(argument.trim_end().to_owned());
        rest = after;
    }
    out
}

/// `true` if process `pid` sees the same filesystem as we do.
///
/// Sandboxed apps (Flatpak, bubblewrap, containers) run in their own mount namespace and can
/// rewrite their own `cmdline`; relaunching that on the host after a reload would run an
/// arbitrary command *outside* the sandbox. Such apps are not checkpointed by command line.
#[must_use]
pub fn shares_our_mount_namespace(pid: i32) -> bool {
    let theirs = std::fs::read_link(format!("/proc/{pid}/ns/mnt"));
    let ours = std::fs::read_link("/proc/self/ns/mnt");
    matches!((theirs, ours), (Ok(a), Ok(b)) if a == b)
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

/// How the reload checkpoint saves a window ([`saved_as`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SavedAs {
    /// As a [`SavedTerminal`].
    Terminal,
    /// As a [`SavedGuiApp`].
    App,
}

/// How to save the window of a process, or `None` to leave it out.
///
/// Autostarted apps (`in_app_scope`), terminals included, are left out: `trellis-comp
/// --session` restarts them itself after a reload, so saving them would start them twice. A
/// terminal showing one of Trellis's own shpool sessions (`owns_session`) was started by the
/// compositor and is always saved.
#[must_use]
pub fn saved_as(app_id_lower: &str, owns_session: bool, in_app_scope: bool) -> Option<SavedAs> {
    if owns_session {
        return Some(SavedAs::Terminal);
    }
    if in_app_scope {
        return None;
    }
    let terminal = matches!(
        app_id_lower,
        "foot" | "footclient" | "kitty" | "alacritty" | "wezterm" | "org.kde.konsole"
    );
    Some(if terminal {
        SavedAs::Terminal
    } else {
        SavedAs::App
    })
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
    fn the_trigger_says_whether_the_reload_is_forced() -> std::io::Result<()> {
        let dir = temp_runtime_dir("force");
        trellis_proto::runtime_paths::ensure_private_dir(&dir.join("trellis"))?;
        assert_eq!(take_reload_request(&dir), None);
        for (text, force) in [("reload\n", false), ("force\n", true), ("", false)] {
            std::fs::write(trigger_path(&dir), text)?;
            assert_eq!(
                take_reload_request(&dir),
                Some(ReloadRequest::Script { force })
            );
            assert_eq!(take_reload_request(&dir), None);
        }
        std::fs::remove_dir_all(&dir)
    }

    #[test]
    fn autostarted_windows_are_never_saved_terminals_included() {
        assert_eq!(saved_as("foot", false, true), None);
        assert_eq!(saved_as("insync", false, true), None);
        assert_eq!(saved_as("foot", false, false), Some(SavedAs::Terminal));
        assert_eq!(saved_as("firefox", false, false), Some(SavedAs::App));
        for in_scope in [false, true] {
            let own = saved_as("anything", true, in_scope);
            assert_eq!(own, Some(SavedAs::Terminal), "a Trellis shpool terminal");
        }
    }

    #[test]
    fn reload_checkpoint_roundtrips_atomically_and_consumes_once() {
        let dir = temp_runtime_dir("roundtrip");
        let ckpt = ReloadCheckpoint::new(
            0b0000_0010,
            LayoutId::MONOCLE,
            0.62,
            2,
            true,
            true,
            vec![SavedTerminal {
                title: None,
                cwd: PathBuf::from("/tmp"),
                tag_mask: 0b0000_0010,
                focused: true,
                slot_index: 1,
                session: Some("trellis-1-0".to_owned()),
                floating: false,
                place: Some(Rect {
                    x: -5,
                    y: 40,
                    width: 640,
                    height: 480,
                }),
                fullscreen: true,
                share: 1.5,
                tab: None,
            }],
            vec![SavedGuiApp {
                app_id: "firefox".to_owned(),
                argv: vec!["/usr/lib/firefox/firefox".to_owned()],
                cwd: Some(PathBuf::from("/tmp")),
                slot_index: 0,
                tag_mask: 0b0000_0001,
                floating: false,
                place: None,
                fullscreen: false,
                share: 1.0,
                tab: None,
                focused: false,
                pid: Some(4242),
            }],
            BTreeMap::new(),
        );
        let written = save_reload_checkpoint(&dir, &ckpt).ok();
        assert!(written.is_some());
        if let Some(p) = written {
            let mode = std::fs::metadata(&p).map_or(0, |m| m.mode() & 0o777);
            assert_eq!(mode, 0o600);
        }

        let loaded = take_reload_checkpoint(&dir);
        assert_eq!(loaded, Some(ckpt));
        // Second read must return None because the file is consumed on reload.
        assert_eq!(take_reload_checkpoint(&dir), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The file a compositor from before layouts had open names wrote (protocol 0.1.8): the
    /// user's desktop reloads from it into this version.
    #[test]
    fn a_checkpoint_written_before_open_layout_names_loads_with_every_layout() -> std::io::Result<()>
    {
        let dir = temp_runtime_dir("old-layouts");
        let path = checkpoint_path(&dir);
        if let Some(parent) = path.parent() {
            trellis_proto::runtime_paths::ensure_private_dir(parent)?;
        }
        let text = format!(
            r#"{{
  "version": 1,
  "created_unix_secs": {now},
  "selected_tags": 2,
  "layout": "monocle",
  "mfact": 0.62,
  "nmaster": 2,
  "user_privacy_blackout": false,
  "clipboard_masked": false,
  "terminals": [],
  "apps": [],
  "per_tag_layouts": {{
    "1": {{ "layout": "tile", "mfact": 0.55, "nmaster": 1 }},
    "2": {{ "layout": "monocle", "mfact": 0.62, "nmaster": 2 }},
    "4": {{ "layout": "floating", "mfact": 0.5, "nmaster": 3 }}
  }}
}}"#,
            now = unix_now_secs()
        );
        std::fs::write(&path, text)?;
        std::fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o600))?;

        let loaded =
            take_reload_checkpoint(&dir).ok_or_else(|| std::io::Error::other("refused"))?;
        assert_eq!(loaded.layout, LayoutId::MONOCLE);
        let layouts: Vec<(u16, LayoutId, u8)> = loaded
            .per_tag_layouts
            .iter()
            .map(|(mask, state)| (*mask, state.layout, state.nmaster))
            .collect();
        assert_eq!(
            layouts,
            [
                (1, LayoutId::TILE, 1),
                (2, LayoutId::MONOCLE, 2),
                (4, LayoutId::FLOATING, 3)
            ]
        );

        // And the core takes them over, workspace by workspace.
        let mut core = crate::CompositorCore::new(trellis_proto::TrellisConfig::default())
            .map_err(std::io::Error::other)?;
        core.connect_output(
            "eDP-1",
            Rect {
                x: 0,
                y: 0,
                width: 1920,
                height: 1200,
            },
        );
        core.restore_output_view(
            crate::tags::TagMask::from_raw(loaded.selected_tags),
            loaded.layout,
            loaded.mfact,
            loaded.nmaster,
            &loaded.per_tag_layouts,
        );
        for (mask, layout) in [
            (2, LayoutId::MONOCLE),
            (4, LayoutId::FLOATING),
            (1, LayoutId::TILE),
        ] {
            core.view_tags(crate::tags::TagMask::from_raw(mask));
            assert_eq!(core.primary_output_view().1, layout, "tags {mask}");
        }
        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    }

    fn privacy_checkpoint(apps: Vec<SavedGuiApp>) -> ReloadCheckpoint {
        ReloadCheckpoint::new(
            0b1,
            LayoutId::TILE,
            0.55,
            1,
            true,
            true,
            vec![SavedTerminal {
                title: None,
                cwd: PathBuf::from("/tmp"),
                tag_mask: 0b1,
                focused: true,
                slot_index: 0,
                session: None,
                floating: false,
                place: None,
                fullscreen: false,
                share: 1.0,
                tab: None,
            }],
            apps,
            BTreeMap::new(),
        )
    }

    #[test]
    fn oversized_checkpoint_degrades_but_always_keeps_privacy_blackout() {
        let dir = temp_runtime_dir("degrade");
        let huge_apps: Vec<SavedGuiApp> = (0..16)
            .map(|i| SavedGuiApp {
                app_id: format!("app{i}"),
                argv: vec!["x".repeat(5000)],
                cwd: None,
                slot_index: i,
                tag_mask: 0b1,
                floating: false,
                place: None,
                fullscreen: false,
                share: 1.0,
                tab: None,
                focused: false,
                pid: None,
            })
            .collect();
        let ckpt = privacy_checkpoint(huge_apps);
        assert!(
            save_reload_checkpoint(&dir, &ckpt).is_err(),
            "full checkpoint must exceed cap"
        );
        assert!(save_reload_checkpoint_degrading(&dir, &ckpt).is_ok());
        let loaded = take_reload_checkpoint(&dir);
        assert!(
            loaded
                .as_ref()
                .is_some_and(|c| c.user_privacy_blackout && c.apps.is_empty())
        );
        assert_eq!(
            loaded.map(|c| c.terminals.len()),
            Some(1),
            "terminals kept when they fit"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn checkpoint_in_non_private_dir_or_via_symlink_is_never_trusted() {
        let dir = temp_runtime_dir("untrusted");
        let ckpt = privacy_checkpoint(Vec::new());
        assert!(save_reload_checkpoint(&dir, &ckpt).is_ok());
        let trellis_dir = dir.join("trellis");
        // Group/world-accessible directory: a planted checkpoint must be ignored.
        let _ = std::fs::set_permissions(
            &trellis_dir,
            std::os::unix::fs::PermissionsExt::from_mode(0o755),
        );
        assert_eq!(take_reload_checkpoint(&dir), None);

        // Private dir, but the checkpoint is a symlink to a real checkpoint elsewhere.
        let _ = std::fs::set_permissions(
            &trellis_dir,
            std::os::unix::fs::PermissionsExt::from_mode(0o700),
        );
        let other = temp_runtime_dir("untrusted-src");
        assert!(save_reload_checkpoint(&other, &ckpt).is_ok());
        let path = checkpoint_path(&dir);
        let _ = std::fs::remove_file(&path);
        assert!(std::os::unix::fs::symlink(checkpoint_path(&other), &path).is_ok());
        assert_eq!(
            take_reload_checkpoint(&dir),
            None,
            "symlinked checkpoint must be refused"
        );
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&other);
    }

    #[test]
    fn stale_or_corrupt_reload_checkpoint_is_discarded_safely() {
        let dir = temp_runtime_dir("stale");
        let mut stale = ReloadCheckpoint::new(
            1,
            LayoutId::TILE,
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
    fn cmdline_is_only_trusted_within_our_mount_namespace() {
        let me = i32::try_from(std::process::id()).unwrap_or(0);
        assert!(shares_our_mount_namespace(me));
        assert!(resolve_client_cmdline(me).is_some());
        // Nonexistent process: cannot be verified, so never trusted.
        assert!(!shares_our_mount_namespace(i32::MAX));
        assert_eq!(resolve_client_cmdline(i32::MAX), None);
    }

    #[test]
    fn trigger_file_is_consumed_exactly_once() {
        let dir = temp_runtime_dir("trigger");
        assert!(!consume_reload_trigger(&dir));
        let tpath = trigger_path(&dir);
        if let Some(parent) = tpath.parent() {
            // Mirrors `trellis-reload`, which creates the directory `0700`.
            let _ = trellis_proto::runtime_paths::ensure_private_dir(parent);
            let _ = std::fs::write(&tpath, b"reload\n");
            let _ = std::fs::set_permissions(
                parent,
                std::os::unix::fs::PermissionsExt::from_mode(0o777),
            );
            assert!(
                !consume_reload_trigger(&dir),
                "trigger in a shared dir must be ignored"
            );
            let _ = std::fs::set_permissions(
                parent,
                std::os::unix::fs::PermissionsExt::from_mode(0o700),
            );
        }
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

    #[test]
    fn a_command_line_in_one_piece_is_taken_apart() {
        let there =
            |paths: &'static [&str]| move |p: &Path| paths.iter().any(|x| p == Path::new(x));
        let apart = |line: &str, paths| taken_apart(vec![line.to_owned()], there(paths));
        // As Brave leaves it behind.
        assert_eq!(
            apart(
                "/opt/brave-bin/brave --password-store=kwallet6 --ozone-platform=wayland",
                &["/opt/brave-bin/brave"]
            ),
            [
                "/opt/brave-bin/brave",
                "--password-store=kwallet6",
                "--ozone-platform=wayland"
            ]
        );
        assert_eq!(
            apart(
                "/opt/My App/app --dir=/home/a b/c https://example.org/x --new",
                &["/opt/My App/app"]
            ),
            [
                "/opt/My App/app",
                "--dir=/home/a b/c",
                "https://example.org/x",
                "--new"
            ]
        );
        // Only a name, found on PATH later.
        assert_eq!(apart("brave --x", &[]), ["brave", "--x"]);
        // A program whose path has a space, started without arguments.
        assert_eq!(
            apart("/opt/My App/app", &["/opt/My App/app"]),
            ["/opt/My App/app"]
        );
        // One that left its arguments alone.
        let usual = vec!["sh".to_owned(), "-c".to_owned(), "echo --x y".to_owned()];
        assert_eq!(taken_apart(usual.clone(), |_| false), usual);
    }
}
