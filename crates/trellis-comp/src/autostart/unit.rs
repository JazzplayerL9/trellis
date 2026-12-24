//! `systemd --user` scope names for autostarted apps, and recognizing them again.
//!
//! Names follow `app-trellis-<AppID>-<RANDOM>.scope` (see the module research note in
//! [`super`]): the `AppID` is escaped like `systemd-escape` does for a string (every byte other
//! than ASCII alphanumerics, `:`, `_` and `.` becomes `\xNN`, so `-` cannot be confused with
//! the separators; a leading `.` is escaped too), and RANDOM is 16 lowercase hex digits.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

/// Prefix of every Trellis-started app scope.
pub const SCOPE_PREFIX: &str = "app-trellis-";

/// Longest escaped `AppID` kept in a unit name (systemd caps unit names at 255 bytes).
pub const MAX_ESCAPED_APP_ID_BYTES: usize = 200;

/// Escapes `id` as one unit-name component (`systemd-escape` string rules).
///
/// Truncates to at most [`MAX_ESCAPED_APP_ID_BYTES`] without splitting an escape sequence. An empty `id`
/// becomes `_` so the name never has an empty field.
#[must_use]
pub fn escape_unit_component(id: &str) -> String {
    let mut out = String::new();
    for (idx, byte) in id.bytes().enumerate() {
        let plain = byte.is_ascii_alphanumeric() || byte == b':' || byte == b'_' || byte == b'.';
        let piece_len = if plain && !(idx == 0 && byte == b'.') {
            1
        } else {
            4
        };
        if out.len().saturating_add(piece_len) > MAX_ESCAPED_APP_ID_BYTES {
            break;
        }
        if piece_len == 1 {
            out.push(char::from(byte));
        } else {
            let _ = write!(out, "\\x{byte:02x}");
        }
    }
    if out.is_empty() {
        out.push('_');
    }
    out
}

/// `app-trellis-<escaped app_id>-<random as 16 hex digits>.scope`.
#[must_use]
pub fn scope_unit_name(app_id: &str, random: u64) -> String {
    format!(
        "{SCOPE_PREFIX}{}-{random:016x}.scope",
        escape_unit_component(app_id)
    )
}

/// `true` if `/proc/<pid>/cgroup` contents put the process in a Trellis app scope
/// (`…/app.slice/app-trellis-….scope`, cgroup v2 `0::` line).
///
/// The compositor uses this to leave autostarted apps out of its reload checkpoint: the
/// session wrapper restarts those itself, so checkpointing them would start them twice.
#[must_use]
pub fn cgroup_is_trellis_app_scope(cgroup_contents: &str) -> bool {
    cgroup_contents.lines().any(|line| {
        line.strip_prefix("0::").is_some_and(|path| {
            path.split('/').any(|component| {
                component.starts_with(SCOPE_PREFIX)
                    && component
                        .rsplit_once('.')
                        .is_some_and(|(_, ext)| ext == "scope")
                    && component.len() > SCOPE_PREFIX.len() + ".scope".len()
            })
        })
    })
}

/// [`cgroup_is_trellis_app_scope`] for a live process (`false` if it cannot be read).
#[must_use]
pub fn pid_in_trellis_app_scope(pid: i32) -> bool {
    pid > 0
        && std::fs::read_to_string(format!("/proc/{pid}/cgroup"))
            .is_ok_and(|contents| cgroup_is_trellis_app_scope(&contents))
}

/// The cgroup directory of the user manager's `app.slice`, where app scopes live.
#[must_use]
pub fn app_slice_dir(uid: u32) -> PathBuf {
    PathBuf::from(format!(
        "/sys/fs/cgroup/user.slice/user-{uid}.slice/user@{uid}.service/app.slice"
    ))
}

/// Whether scope `unit` under `app_slice` still has processes (systemd removes a scope's
/// directory once it is empty). `None` if `app_slice` does not exist, so this cannot tell.
///
/// Reading the cgroup costs one small file read, against starting `systemctl` for each check.
#[must_use]
pub fn scope_populated(app_slice: &Path, unit: &str) -> Option<bool> {
    if !app_slice.is_dir() {
        return None;
    }
    let events = std::fs::read_to_string(app_slice.join(unit).join("cgroup.events"));
    Some(events.is_ok_and(|e| e.lines().any(|l| l == "populated 1")))
}

/// Whether `/proc/<pid>/cmdline` contents are a `shpool` daemon (`shpool ... daemon ...`).
#[must_use]
pub fn is_shpool_daemon(cmdline: &[u8]) -> bool {
    let mut args = cmdline.split(|b| *b == 0);
    let program = args.next().unwrap_or_default();
    program.rsplit(|b| *b == b'/').next() == Some(b"shpool".as_slice())
        && args.any(|a| a == b"daemon")
}

/// Whether scope `unit` contains a `shpool` daemon.
///
/// Without `shpool.socket`, the first `shpool attach` starts the daemon itself, so an
/// autostarted terminal's scope can end up
/// hosting every persistent shell; stopping it would end them all.
#[must_use]
pub fn scope_hosts_shpool(app_slice: &Path, unit: &str) -> bool {
    std::fs::read_to_string(app_slice.join(unit).join("cgroup.procs")).is_ok_and(|procs| {
        procs
            .lines()
            .filter_map(|pid| pid.trim().parse::<u32>().ok())
            .filter_map(|pid| std::fs::read(format!("/proc/{pid}/cmdline")).ok())
            .any(|cmdline| is_shpool_daemon(&cmdline))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_scope_is_alive_while_its_cgroup_is_populated() -> std::io::Result<()> {
        let slice = std::env::temp_dir().join(format!("trellis-app-slice-{}", std::process::id()));
        let unit = scope_unit_name("in-sync", 1);
        assert_eq!(scope_populated(&slice, &unit), None, "no app.slice");
        std::fs::create_dir_all(slice.join(&unit))?;
        let events = slice.join(&unit).join("cgroup.events");
        std::fs::write(&events, "populated 1\nfrozen 0\n")?;
        assert_eq!(scope_populated(&slice, &unit), Some(true));
        std::fs::write(&events, "populated 0\nfrozen 1\n")?;
        assert_eq!(scope_populated(&slice, &unit), Some(false));
        assert_eq!(scope_populated(&slice, "gone.scope"), Some(false));
        // This test process is no shpool daemon.
        let procs = slice.join(&unit).join("cgroup.procs");
        std::fs::write(&procs, format!("{}\n", std::process::id()))?;
        assert!(!scope_hosts_shpool(&slice, &unit));
        std::fs::remove_dir_all(&slice)
    }

    #[test]
    fn only_the_shpool_daemon_is_recognized() {
        assert!(is_shpool_daemon(b"/usr/bin/shpool\0daemon\0"));
        assert!(is_shpool_daemon(b"shpool\0-v\0daemon\0"));
        assert!(!is_shpool_daemon(b"shpool\0attach\0trellis-1-0\0"));
        assert!(!is_shpool_daemon(b"/usr/bin/other\0daemon\0"));
        assert!(!is_shpool_daemon(b""));
    }

    #[test]
    fn app_ids_are_escaped_like_systemd_escape() {
        assert_eq!(
            escape_unit_component("org.keepassxc.KeePassXC"),
            "org.keepassxc.KeePassXC"
        );
        assert_eq!(
            escape_unit_component("polkit-kde-authentication-agent-1"),
            r"polkit\x2dkde\x2dauthentication\x2dagent\x2d1"
        );
        assert_eq!(escape_unit_component("a b/ü"), r"a\x20b\x2f\xc3\xbc");
        assert_eq!(escape_unit_component(".hidden.x"), r"\x2ehidden.x");
        assert_eq!(escape_unit_component("x_y:z"), "x_y:z");
        assert_eq!(escape_unit_component(""), "_");
    }

    #[test]
    fn long_ids_are_truncated_without_splitting_an_escape() {
        let plain = escape_unit_component(&"a".repeat(500));
        assert_eq!(plain.len(), MAX_ESCAPED_APP_ID_BYTES);
        let dashes = escape_unit_component(&"-".repeat(100));
        assert_eq!(dashes.len(), MAX_ESCAPED_APP_ID_BYTES);
        assert!(dashes.ends_with(r"\x2d"));
        let mixed = escape_unit_component(&format!("{}-", "a".repeat(198)));
        assert_eq!(
            mixed,
            "a".repeat(198),
            "a 4-byte escape that does not fit is dropped"
        );
        let name = scope_unit_name(&"-".repeat(400), u64::MAX);
        assert!(name.len() <= 255, "{} bytes", name.len());
    }

    #[test]
    fn scope_names_follow_the_app_launcher_id_random_pattern() {
        assert_eq!(
            scope_unit_name("insync", 0xab),
            "app-trellis-insync-00000000000000ab.scope"
        );
        assert_eq!(
            scope_unit_name("proton.vpn.app.gtk", u64::MAX),
            "app-trellis-proton.vpn.app.gtk-ffffffffffffffff.scope"
        );
    }

    #[test]
    fn only_trellis_app_scopes_are_recognized_in_proc_cgroup() {
        let ours = "0::/user.slice/user-1000.slice/user@1000.service/app.slice/app-trellis-insync-00000000000000ab.scope\n";
        assert!(cgroup_is_trellis_app_scope(ours));
        for other in [
            "0::/user.slice/user-1000.slice/session-2.scope\n",
            "0::/user.slice/user-1000.slice/user@1000.service/app.slice/app-gnome-firefox-1.scope\n",
            "0::/user.slice/user-1000.slice/user@1000.service/app.slice/app-trellis-.scope\n",
            "0::/user.slice/user-1000.slice/user@1000.service/app.slice/app-trellis-x.service\n",
            "1:name=systemd:/app.slice/app-trellis-insync-1.scope\n",
            "",
        ] {
            assert!(!cgroup_is_trellis_app_scope(other), "{other:?}");
        }
        assert!(!pid_in_trellis_app_scope(0));
        assert!(!pid_in_trellis_app_scope(-5));
    }
}
