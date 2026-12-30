//! Conventions between the compositor and the clipboard keeper (`trellis-clip`).
//!
//! The keeper is the one program that may read every copy, so that what was copied stays when
//! its program closes. It reads through the standard `ext-data-control-v1` protocol, which the
//! compositor serves only on a second Wayland socket next to the normal one, named by
//! [`clip_socket_name`]. Clients on the normal socket never see that global. `trellis-comp`'s
//! `clipboard_keeper` module says what this does and does not protect against.
//!
//! Only the place of the socket lives here; nothing that was copied ever passes through this
//! crate.

use std::path::{Path, PathBuf};

/// Prefix of the keeper's socket: `trellis-clip-<WAYLAND_DISPLAY>`.
pub const CLIP_SOCKET_PREFIX: &str = "trellis-clip-";

/// Name of the keeper's socket for the Wayland display `wayland_display`.
///
/// Returns `None` for names that are empty, contain a `/`, or are `.` or `..`, so a hostile
/// `WAYLAND_DISPLAY` can never point the socket outside the runtime directory.
#[must_use]
pub fn clip_socket_name(wayland_display: &str) -> Option<String> {
    if wayland_display.is_empty()
        || wayland_display.contains('/')
        || wayland_display == "."
        || wayland_display == ".."
    {
        return None;
    }
    Some(format!("{CLIP_SOCKET_PREFIX}{wayland_display}"))
}

/// Full path of the keeper's socket for `wayland_display`.
///
/// `WAYLAND_DISPLAY` may be a bare name (resolved inside `runtime_dir`, as libwayland does) or
/// an absolute path to a socket; for an absolute path the keeper's socket sits next to it.
/// Returns `None` if no valid socket name can be derived (see [`clip_socket_name`]).
#[must_use]
pub fn clip_socket_path(runtime_dir: &Path, wayland_display: &str) -> Option<PathBuf> {
    let display = Path::new(wayland_display);
    if display.is_absolute() {
        let dir = display.parent()?;
        let name = display.file_name()?.to_str()?;
        return Some(dir.join(clip_socket_name(name)?));
    }
    Some(runtime_dir.join(clip_socket_name(wayland_display)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn socket_name_is_prefixed_and_rejects_path_tricks() {
        assert_eq!(
            clip_socket_name("wayland-trellis-0").as_deref(),
            Some("trellis-clip-wayland-trellis-0")
        );
        for bad in ["", ".", "..", "a/b", "/abs", "../up"] {
            assert_eq!(clip_socket_name(bad), None, "{bad:?} must be refused");
        }
        assert_eq!(
            clip_socket_name("wayland-1.x").as_deref(),
            Some("trellis-clip-wayland-1.x")
        );
    }

    #[test]
    fn socket_path_resolves_bare_names_and_absolute_displays() {
        let runtime = Path::new("/run/user/1000");
        assert_eq!(
            clip_socket_path(runtime, "wayland-1"),
            Some(PathBuf::from("/run/user/1000/trellis-clip-wayland-1"))
        );
        assert_eq!(
            clip_socket_path(runtime, "/elsewhere/wayland-7"),
            Some(PathBuf::from("/elsewhere/trellis-clip-wayland-7"))
        );
        assert_eq!(clip_socket_path(runtime, ""), None);
        assert_eq!(clip_socket_path(runtime, "/"), None);
        assert_eq!(clip_socket_path(runtime, ".."), None);
    }
}
