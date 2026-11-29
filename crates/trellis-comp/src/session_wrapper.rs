//! `trellis-comp --session`: keeps the Wayland socket alive across compositor reloads.
//!
//! # Why
//! When a compositor process exits, its listening socket normally disappears with it, so even
//! clients that *can* reconnect (Qt6 with `QT_WAYLAND_RECONNECT=1`) have nothing to reconnect
//! to. This wrapper binds `$XDG_RUNTIME_DIR/<display>` (plus the conventional `<display>.lock`)
//! exactly once and hands the open listener to each `trellis-comp --drm` child via
//! `--wayland-fd`. A live reload (child exit code `42`) starts a fresh child on the *same*
//! socket: connections queued during the gap are accepted by the new compositor, and
//! reconnect-capable clients survive the reload outright.
//!
//! # Research (Rule #5)
//! Same idea as `KWin`'s `kwin_wayland_wrapper` and the standalone `wl-restart`; both are GPL,
//! so this is an independent MIT implementation from their documented behavior only.
//!
//! # Invariants
//! - The child marks the inherited fd close-on-exec immediately ([`adopt_inherited_listener`])
//!   so apps it launches never hold the compositor socket.
//! - Only the wrapper deletes the socket file (children never do).
//! - A crash (any exit code other than `0`/`42`) ends the session, as before; rapid repeated
//!   reloads are capped so a broken upgrade cannot spin forever.

use std::fs::File;
use std::os::fd::{AsRawFd as _, FromRawFd as _, OwnedFd};
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use smithay::reexports::rustix;
use tracing::{info, warn};

use crate::reload::EXIT_CODE_RELOAD;

/// At most this many reloads within [`RELOAD_BURST_WINDOW`] before the wrapper gives up.
pub const MAX_RELOADS_PER_WINDOW: usize = 5;
/// Window for [`MAX_RELOADS_PER_WINDOW`].
pub const RELOAD_BURST_WINDOW: Duration = Duration::from_secs(30);

/// Errors from the session wrapper.
#[derive(Debug, thiserror::Error)]
pub enum SessionWrapperError {
    /// Socket, lock-file, or process I/O failed.
    #[error("{context}: {source}")]
    Io {
        /// What was being attempted.
        context: String,
        /// Underlying error.
        source: std::io::Error,
    },
    /// Another compositor already owns `<display>.lock`.
    #[error("Wayland display {0} is already in use (lock held)")]
    DisplayInUse(String),
    /// The inherited `--wayland-fd` is not a socket.
    #[error("--wayland-fd {0} is not a listening socket")]
    NotASocket(i32),
}

fn io_err(context: impl Into<String>) -> impl FnOnce(std::io::Error) -> SessionWrapperError {
    let context = context.into();
    move |source| SessionWrapperError::Io { context, source }
}

/// Takes ownership of the listening socket passed by the wrapper as `fd`, marking it
/// close-on-exec so it is never leaked into applications this compositor spawns.
///
/// # Errors
/// Returns [`SessionWrapperError::NotASocket`] if `fd` is not an open socket.
pub fn adopt_inherited_listener(fd: i32) -> Result<UnixListener, SessionWrapperError> {
    if fd < 3 {
        // Never adopt stdin/stdout/stderr.
        return Err(SessionWrapperError::NotASocket(fd));
    }
    // SAFETY: `--wayland-fd` is only passed by `trellis-comp --session` (our parent), which
    // cleared CLOEXEC on exactly this descriptor for us to own. This is called once at startup
    // before any other code could open or close descriptors, so nothing else in this process
    // owns `fd`. If the number is bogus, `fstat` below fails and dropping the `OwnedFd` just
    // closes a descriptor no one is using.
    let owned = unsafe { OwnedFd::from_raw_fd(fd) };
    let stat = rustix::fs::fstat(&owned).map_err(|_| SessionWrapperError::NotASocket(fd))?;
    if rustix::fs::FileType::from_raw_mode(stat.st_mode) != rustix::fs::FileType::Socket {
        return Err(SessionWrapperError::NotASocket(fd));
    }
    rustix::io::fcntl_setfd(&owned, rustix::io::FdFlags::CLOEXEC)
        .map_err(|e| io_err("set CLOEXEC on inherited socket")(e.into()))?;
    let listener = UnixListener::from(owned);
    listener
        .set_nonblocking(true)
        .map_err(io_err("set inherited socket non-blocking"))?;
    Ok(listener)
}

/// Owns the bound socket + lock for the lifetime of the session and removes both on drop.
struct BoundDisplay {
    listener: UnixListener,
    socket_path: PathBuf,
    lock_path: PathBuf,
    _lock: File,
}

impl Drop for BoundDisplay {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.socket_path);
        let _ = std::fs::remove_file(&self.lock_path);
    }
}

fn bind_display(runtime_dir: &Path, display: &str) -> Result<BoundDisplay, SessionWrapperError> {
    if display.is_empty() || display.contains('/') {
        return Err(SessionWrapperError::Io {
            context: format!("invalid Wayland display name {display:?}"),
            source: std::io::Error::from(std::io::ErrorKind::InvalidInput),
        });
    }
    trellis_proto::runtime_paths::ensure_private_dir(runtime_dir)
        .map_err(io_err(format!("runtime dir {}", runtime_dir.display())))?;
    let socket_path = runtime_dir.join(display);
    let lock_path = runtime_dir.join(format!("{display}.lock"));
    let lock = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&lock_path)
        .map_err(io_err(format!("open {}", lock_path.display())))?;
    if lock.try_lock().is_err() {
        return Err(SessionWrapperError::DisplayInUse(display.to_owned()));
    }
    // We hold the lock, so any existing socket file is stale.
    let _ = std::fs::remove_file(&socket_path);
    let listener = UnixListener::bind(&socket_path)
        .map_err(io_err(format!("bind {}", socket_path.display())))?;
    // Let exactly this descriptor be inherited by the child compositor.
    rustix::io::fcntl_setfd(&listener, rustix::io::FdFlags::empty())
        .map_err(|e| io_err("clear CLOEXEC on Wayland socket")(e.into()))?;
    Ok(BoundDisplay {
        listener,
        socket_path,
        lock_path,
        _lock: lock,
    })
}

/// Restarts the shell-side user services after a live reload (best effort, non-blocking).
fn restart_user_services() {
    let _ = Command::new("systemctl")
        .args(["--user", "daemon-reload"])
        .status();
    let _ = Command::new("systemctl")
        .args([
            "--user",
            "restart",
            "--no-block",
            "trellis-supervisor.service",
            "trellis-shell.service",
        ])
        .status();
}

/// Path of the `trellis-comp` binary to run for each child.
///
/// After a package upgrade replaces the binary, Linux reports our own executable as
/// `/usr/bin/trellis-comp (deleted)`; strip that so a reload launches the *new* binary at the
/// same path (the point of reloading).
fn child_executable() -> Result<PathBuf, SessionWrapperError> {
    let exe = std::env::current_exe().map_err(io_err("locate trellis-comp executable"))?;
    Ok(strip_deleted_suffix(&exe))
}

fn strip_deleted_suffix(exe: &Path) -> PathBuf {
    exe.to_str()
        .and_then(|s| s.strip_suffix(" (deleted)"))
        .map_or_else(|| exe.to_path_buf(), PathBuf::from)
}

/// Runs the bare-metal session: binds the display socket once, then runs
/// `trellis-comp --drm --wayland-fd <fd>` children, restarting on exit code `42`.
///
/// `extra_child_args` are appended to each child invocation (e.g. `--scale 2`). Returns the
/// final child exit code (`0` for a clean logout).
///
/// # Errors
/// Returns [`SessionWrapperError`] if the socket cannot be bound or a child cannot be spawned.
pub fn run_session(
    runtime_dir: &Path,
    display: &str,
    extra_child_args: &[String],
) -> Result<i32, SessionWrapperError> {
    let bound = bind_display(runtime_dir, display)?;
    let exe = child_executable()?;
    let fd = bound.listener.as_raw_fd().to_string();
    let mut reloads: Vec<Instant> = Vec::new();
    info!(socket = %bound.socket_path.display(), "trellis session wrapper holding Wayland socket");

    loop {
        let status = Command::new(&exe)
            .args(["--drm", "--wayland-display", display, "--wayland-fd", &fd])
            .args(extra_child_args)
            .status()
            .map_err(io_err("run trellis-comp --drm"))?;
        let code = status.code().unwrap_or(1);
        if code != i32::from(EXIT_CODE_RELOAD) {
            info!(code, "trellis-comp exited; ending session");
            return Ok(code);
        }
        let now = Instant::now();
        reloads.retain(|t| now.duration_since(*t) < RELOAD_BURST_WINDOW);
        reloads.push(now);
        if reloads.len() > MAX_RELOADS_PER_WINDOW {
            warn!("too many reloads in a short time; ending session to avoid a restart loop");
            return Ok(1);
        }
        info!("live reload: restarting trellis-comp on the same Wayland socket");
        restart_user_services();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(label: &str) -> PathBuf {
        std::env::temp_dir().join(format!("trellis-sw-{label}-{}", std::process::id()))
    }

    #[test]
    fn display_lock_is_exclusive_and_files_are_removed_on_drop() -> Result<(), SessionWrapperError>
    {
        let dir = scratch("lock");
        let _ = std::fs::remove_dir_all(&dir);
        let first = bind_display(&dir, "wayland-test-0")?;
        assert!(first.socket_path.exists());
        assert!(matches!(
            bind_display(&dir, "wayland-test-0"),
            Err(SessionWrapperError::DisplayInUse(_))
        ));
        let socket = first.socket_path.clone();
        drop(first);
        assert!(!socket.exists(), "wrapper removes its socket on exit");
        assert!(
            bind_display(&dir, "wayland-test-0").is_ok(),
            "lock released on drop"
        );
        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    }

    #[test]
    fn upgraded_binary_path_drops_deleted_suffix() {
        assert_eq!(
            strip_deleted_suffix(Path::new("/usr/bin/trellis-comp (deleted)")),
            PathBuf::from("/usr/bin/trellis-comp")
        );
        assert_eq!(
            strip_deleted_suffix(Path::new("/usr/bin/trellis-comp")),
            PathBuf::from("/usr/bin/trellis-comp")
        );
    }

    #[test]
    fn invalid_display_names_and_fds_are_rejected() {
        let dir = scratch("names");
        assert!(bind_display(&dir, "../escape").is_err());
        assert!(bind_display(&dir, "").is_err());
        assert!(matches!(
            adopt_inherited_listener(0),
            Err(SessionWrapperError::NotASocket(0))
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn adopted_listener_is_cloexec_and_still_accepts() -> Result<(), Box<dyn std::error::Error>> {
        let dir = scratch("adopt");
        let _ = std::fs::remove_dir_all(&dir);
        let bound = bind_display(&dir, "wayland-test-1")?;
        // Simulate the child: duplicate the fd (the child gets its own copy across exec).
        let dup = rustix::io::dup(&bound.listener)?;
        let raw = std::os::fd::IntoRawFd::into_raw_fd(dup);
        let listener = adopt_inherited_listener(raw)?;
        let flags = rustix::io::fcntl_getfd(&listener)?;
        assert!(flags.contains(rustix::io::FdFlags::CLOEXEC));
        let _client = std::os::unix::net::UnixStream::connect(&bound.socket_path)?;
        let mut accepted = false;
        for _ in 0..100 {
            if listener.accept().is_ok() {
                accepted = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(
            accepted,
            "adopted listener must accept connections on the wrapper's socket"
        );
        drop(listener);
        drop(bound);
        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    }
}
