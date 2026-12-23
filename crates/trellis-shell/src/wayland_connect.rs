//! Connecting the shell's Wayland clients (bar, lock screen, note popup) to the compositor.
//!
//! One place for "explicit socket, else `$WAYLAND_DISPLAY`, else discover one", so the
//! clients cannot drift apart. Discovery only considers `wayland-*` names, so the trusted
//! screen-capture socket (`trellis-capture-*`) is never picked up by accident.

use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};

use smithay_client_toolkit::reexports::client::Connection;
use smithay_client_toolkit::reexports::client::backend::ReadEventsGuard;
use smithay_client_toolkit::reexports::client::backend::WaylandError;

/// Connects to `socket` if given, else to `$WAYLAND_DISPLAY`.
///
/// # Errors
/// Returns a description of the failure if the socket cannot be connected.
pub fn connect(socket: Option<&Path>) -> Result<Connection, String> {
    socket.map_or_else(
        || Connection::connect_to_env().map_err(|err| err.to_string()),
        connect_path,
    )
}

/// Like [`connect`], but falls back to discovering a live compositor socket.
///
/// Used when there is no explicit socket and `$WAYLAND_DISPLAY` does not work (see
/// [`discover_wayland_socket_in_dirs`]). The lock screen uses this so it can still lock a
/// session whose environment is incomplete.
///
/// # Errors
/// Returns a description of the failure if no socket can be connected.
pub fn connect_or_discover(socket: Option<&Path>) -> Result<Connection, String> {
    if socket.is_some() {
        return connect(socket);
    }
    if let Ok(conn) = Connection::connect_to_env() {
        return Ok(conn);
    }
    if let Some(discovered) = discover_wayland_socket_in_dirs(&default_wayland_candidate_dirs()) {
        return connect_path(&discovered);
    }
    Connection::connect_to_env().map_err(|err| err.to_string())
}

fn connect_path(path: &Path) -> Result<Connection, String> {
    let stream = UnixStream::connect(path).map_err(|err| err.to_string())?;
    Connection::from_socket(stream).map_err(|err| err.to_string())
}

fn default_wayland_candidate_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(xdg) = std::env::var_os("XDG_RUNTIME_DIR").filter(|v| !v.is_empty()) {
        dirs.push(PathBuf::from(xdg));
    }
    // SAFETY: `libc::geteuid()` takes no pointers and always returns the calling effective UID.
    let uid = unsafe { libc::geteuid() };
    for candidate in [
        PathBuf::from(format!("/run/user/{uid}")),
        PathBuf::from(format!("/tmp/trellis-{uid}")),
    ] {
        if !dirs.contains(&candidate) {
            dirs.push(candidate);
        }
    }
    dirs
}

/// Discovers a live Wayland compositor socket inside `dirs`, preferring `wayland-trellis-0`
/// then other `wayland-trellis-*` sockets before falling back to generic `wayland-*` sockets.
#[must_use]
pub fn discover_wayland_socket_in_dirs(dirs: &[PathBuf]) -> Option<PathBuf> {
    for dir in dirs {
        let preferred = dir.join("wayland-trellis-0");
        if is_connectable_wayland_socket(&preferred) {
            return Some(preferred);
        }
    }

    let mut trellis_others = Vec::new();
    let mut generic_wayland = Vec::new();
    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(name_str) = name.to_str() else {
                continue;
            };
            if Path::new(name_str)
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("lock"))
            {
                continue;
            }
            let path = entry.path();
            if name_str.starts_with("wayland-trellis-") {
                trellis_others.push(path);
            } else if name_str.starts_with("wayland-") {
                generic_wayland.push(path);
            }
        }
    }
    trellis_others.sort();
    generic_wayland.sort();

    trellis_others
        .into_iter()
        .chain(generic_wayland)
        .find(|candidate| is_connectable_wayland_socket(candidate))
}

fn is_connectable_wayland_socket(path: &Path) -> bool {
    path.exists() && UnixStream::connect(path).is_ok()
}

/// Reads what the compositor sent after `poll` said the socket is readable. Returns how many
/// events were queued.
///
/// A read that queues no events for this queue (for example only a `wl_display.delete_id`,
/// which the library handles itself) reports `WouldBlock`. That means "nothing yet, poll
/// again", exactly as wayland-client's own `blocking_read` treats it, not a failure; treating
/// it as fatal killed screen captures and could close the lock screen at random.
///
/// # Errors
/// Any other read error.
pub fn read_ready(guard: ReadEventsGuard) -> Result<usize, WaylandError> {
    match guard.read() {
        Err(WaylandError::Io(e)) if e.kind() == std::io::ErrorKind::WouldBlock => Ok(0),
        other => other,
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn discover_wayland_socket_prefers_trellis_and_skips_stale() {
        use std::os::unix::net::UnixListener;
        use std::time::{SystemTime, UNIX_EPOCH};

        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir = std::env::temp_dir().join(format!(
            "trellis-wl-discover-{}-{nanos}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        assert!(std::fs::create_dir_all(&dir).is_ok());

        // Stale non-listening socket file must be ignored even if named wayland-trellis-0.
        assert!(std::fs::write(dir.join("wayland-trellis-0"), "").is_ok());
        assert_eq!(
            super::discover_wayland_socket_in_dirs(std::slice::from_ref(&dir)),
            None
        );

        // Live generic socket works as fallback.
        let generic_path = dir.join("wayland-0");
        let _generic_listener = UnixListener::bind(&generic_path);
        assert_eq!(
            super::discover_wayland_socket_in_dirs(std::slice::from_ref(&dir)),
            Some(generic_path)
        );

        // Live trellis-named socket takes precedence over generic wayland-0.
        let trellis_path = dir.join("wayland-trellis-1");
        let _trellis_listener = UnixListener::bind(&trellis_path);
        assert_eq!(
            super::discover_wayland_socket_in_dirs(std::slice::from_ref(&dir)),
            Some(trellis_path)
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
