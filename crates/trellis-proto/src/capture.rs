//! Screen-capture contract shared by `trellis-comp` (the server) and `trellis-shot` (a client).
//!
//! The capture itself uses the standard `ext-image-copy-capture-v1` protocol. Trellis adds
//! two conventions on top. Both sides must agree on them, so they live here:
//!
//! 1. **Where the trusted capture socket is.** The compositor serves the capture globals only
//!    on a second Wayland socket, next to the normal one and named by [`capture_socket_name`].
//!    Clients on the normal socket never see those globals. `trellis-comp`'s `capture` module
//!    documents what this does and does not protect against.
//! 2. **How a window id maps to a toplevel handle.** `ext-foreign-toplevel-list-v1` gives each
//!    toplevel an opaque `identifier` string. Trellis encodes the compositor window id (the
//!    `id` in [`crate::state::WindowSummary`]) into it with [`toplevel_identifier`], so a tool
//!    that knows a window id from the supervisor can find the matching handle with
//!    [`parse_toplevel_identifier`].
//!
//! Both formats carry a version marker ([`CAPTURE_CONTRACT_VERSION`]) so a future change is
//! detected as a mismatch instead of being misread.

use std::path::{Path, PathBuf};

/// Version of the conventions in this module. Bump it when either format changes.
pub const CAPTURE_CONTRACT_VERSION: u32 = 1;

/// Prefix of the trusted capture socket's file name.
///
/// It deliberately does not start with `wayland-`, so tools that scan the runtime directory
/// for `wayland-*` sockets never pick it up as an ordinary display.
pub const CAPTURE_SOCKET_PREFIX: &str = "trellis-capture-";

/// Longest identifier `ext-foreign-toplevel-list-v1` allows (32 printable ASCII bytes).
pub const MAX_TOPLEVEL_IDENTIFIER_BYTES: usize = 32;

/// Marker that starts every identifier of contract version 1.
const IDENTIFIER_MARKER: &str = "t1:";

/// File name of the trusted capture socket that belongs to the Wayland display
/// `wayland_display` (for example `wayland-trellis-0` → `trellis-capture-wayland-trellis-0`).
///
/// Returns `None` for names that are empty, contain a `/`, or are `.` or `..`, so a hostile
/// `WAYLAND_DISPLAY` can never point the socket outside the runtime directory.
#[must_use]
pub fn capture_socket_name(wayland_display: &str) -> Option<String> {
    if wayland_display.is_empty()
        || wayland_display.contains('/')
        || wayland_display == "."
        || wayland_display == ".."
    {
        return None;
    }
    Some(format!("{CAPTURE_SOCKET_PREFIX}{wayland_display}"))
}

/// Full path of the trusted capture socket for `wayland_display`.
///
/// `WAYLAND_DISPLAY` may be a bare name (resolved inside `runtime_dir`, as libwayland does) or
/// an absolute path to a socket; for an absolute path the capture socket sits next to it.
/// Returns `None` if no valid socket name can be derived (see [`capture_socket_name`]).
#[must_use]
pub fn capture_socket_path(runtime_dir: &Path, wayland_display: &str) -> Option<PathBuf> {
    let display = Path::new(wayland_display);
    if display.is_absolute() {
        let dir = display.parent()?;
        let name = display.file_name()?.to_str()?;
        return Some(dir.join(capture_socket_name(name)?));
    }
    Some(runtime_dir.join(capture_socket_name(wayland_display)?))
}

/// Identifier sent for the toplevel with compositor window id `window_id`.
///
/// Format: `t1:<window id in decimal>:<generation as 8 hex digits>`. The generation is chosen
/// once per compositor instance, so an identifier is never reused after a reload restarts
/// window ids, as the protocol requires. At `u64::MAX` the result is exactly 32 bytes, the
/// protocol's limit.
#[must_use]
pub fn toplevel_identifier(window_id: u64, generation: u32) -> String {
    format!("{IDENTIFIER_MARKER}{window_id}:{generation:08x}")
}

/// Reverses [`toplevel_identifier`]: returns `(window_id, generation)`.
///
/// Returns `None` for anything not produced by [`toplevel_identifier`] (another compositor's
/// opaque identifiers, a different contract version, signs, leading zeros, extra fields).
#[must_use]
pub fn parse_toplevel_identifier(identifier: &str) -> Option<(u64, u32)> {
    // No explicit length check is needed: the longest canonical form (`u64::MAX`) is exactly
    // the protocol's 32-byte limit, and anything longer overflows `u64` or the 8-digit field.
    let rest = identifier.strip_prefix(IDENTIFIER_MARKER)?;
    let (id_text, generation_text) = rest.split_once(':')?;
    let canonical_id = !id_text.is_empty()
        && id_text.bytes().all(|b| b.is_ascii_digit())
        && (id_text == "0" || !id_text.starts_with('0'));
    if !canonical_id {
        return None;
    }
    let canonical_generation = generation_text.len() == 8
        && generation_text
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
    if !canonical_generation {
        return None;
    }
    let window_id = id_text.parse().ok()?;
    let generation = u32::from_str_radix(generation_text, 16).ok()?;
    Some((window_id, generation))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn socket_name_is_prefixed_and_rejects_path_tricks() {
        assert_eq!(
            capture_socket_name("wayland-trellis-0").as_deref(),
            Some("trellis-capture-wayland-trellis-0")
        );
        for bad in ["", ".", "..", "a/b", "/abs", "../up"] {
            assert_eq!(capture_socket_name(bad), None, "{bad:?} must be refused");
        }
        // Names that merely contain dots are fine.
        assert_eq!(
            capture_socket_name("wayland-1.x").as_deref(),
            Some("trellis-capture-wayland-1.x")
        );
        let name = capture_socket_name("wayland-1").unwrap_or_default();
        assert!(!name.starts_with("wayland-"));
    }

    #[test]
    fn socket_path_resolves_bare_names_and_absolute_displays() {
        let runtime = Path::new("/run/user/1000");
        assert_eq!(
            capture_socket_path(runtime, "wayland-1"),
            Some(PathBuf::from("/run/user/1000/trellis-capture-wayland-1"))
        );
        assert_eq!(
            capture_socket_path(runtime, "/tmp/x/wayland-9"),
            Some(PathBuf::from("/tmp/x/trellis-capture-wayland-9"))
        );
        assert_eq!(capture_socket_path(runtime, ""), None);
        assert_eq!(capture_socket_path(runtime, "a/b"), None);
        assert_eq!(capture_socket_path(runtime, "/"), None);
    }

    #[test]
    fn identifiers_round_trip_and_fit_the_protocol_limit() {
        assert_eq!(toplevel_identifier(7, 0xdead_beef), "t1:7:deadbeef");
        assert_eq!(toplevel_identifier(0, 0), "t1:0:00000000");
        for (id, generation) in [(0, 0), (1, 1), (42, 0x0102_0304), (u64::MAX, u32::MAX)] {
            let text = toplevel_identifier(id, generation);
            assert!(text.len() <= MAX_TOPLEVEL_IDENTIFIER_BYTES, "{text}");
            assert!(text.bytes().all(|b| b.is_ascii_graphic()));
            assert_eq!(parse_toplevel_identifier(&text), Some((id, generation)));
        }
        assert_eq!(
            toplevel_identifier(u64::MAX, u32::MAX).len(),
            MAX_TOPLEVEL_IDENTIFIER_BYTES
        );
    }

    #[test]
    fn foreign_or_malformed_identifiers_are_refused() {
        for bad in [
            "",
            "t1:",
            "t1:7",
            "t1::deadbeef",
            "t1:7:",
            "t1:7:deadbee",
            "t1:7:deadbeef0",
            "t1:7:DEADBEEF",
            "t1:7:deadbeeg",
            "t1:+7:deadbeef",
            "t1:-7:deadbeef",
            "t1:07:deadbeef",
            "t1:7:deadbeef:1",
            "t2:7:deadbeef",
            "T1:7:deadbeef",
            "x t1:7:deadbeef",
            "t1:18446744073709551616:00000000",
            "aZ3kQ9xY2mN8pL4vB7cR1tW6sE5uH0jF",
        ] {
            assert_eq!(parse_toplevel_identifier(bad), None, "{bad:?}");
        }
        assert_eq!(parse_toplevel_identifier("t1:0:00000000"), Some((0, 0)));
        assert_eq!(parse_toplevel_identifier("t1:10:0000000a"), Some((10, 10)));
        assert_eq!(
            parse_toplevel_identifier("t1:9:99999999"),
            Some((9, 0x9999_9999))
        );
        assert_eq!(
            parse_toplevel_identifier("t1:5:abcdef01"),
            Some((5, 0xabcd_ef01))
        );
        // Longer than the protocol limit: the id no longer fits a `u64`.
        let long = format!("t1:{}:00000000", "1".repeat(22));
        assert!(long.len() > MAX_TOPLEVEL_IDENTIFIER_BYTES);
        assert_eq!(parse_toplevel_identifier(&long), None);
    }
}
