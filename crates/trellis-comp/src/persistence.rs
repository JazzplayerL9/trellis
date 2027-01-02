//! Keeping the user's work alive across a compositor reload.
//!
//! A Wayland client dies when its compositor's socket closes, and almost no toolkit can
//! reconnect to a new compositor (Qt6 with `QT_WAYLAND_RECONNECT=1` is the notable
//! exception). So `trellis-reload` preserves work in layers:
//!
//! 1. **Terminals survive outright** via [`shpool`](https://github.com/shell-pool/shpool):
//!    each terminal runs `shpool attach <session>`, so the shell (and anything running in it,
//!    such as a long-running AI agent CLI) lives in the shpool daemon, outside the
//!    compositor's process tree. After a reload a fresh terminal re-attaches to the same
//!    session and shpool repaints the screen. Without shpool installed we fall back to a plain
//!    terminal reopened in the old working directory.
//! 2. **GUI apps are relaunched** from their saved command line once the old process has
//!    actually exited (Firefox/Chromium otherwise hand the launch to the dying instance, which
//!    then exits), and restore their own windows/tabs.
//!
//! Research notes (Rule #5) live in `ATTRIBUTION.md`; no third-party code is copied here.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// Prefix of every shpool session Trellis creates (`trellis-<unix secs>-<n>`).
pub const SESSION_PREFIX: &str = "trellis-";

/// Returns the absolute path of executable `name` on `$PATH`, if any.
#[must_use]
pub fn find_in_path(name: &str) -> Option<PathBuf> {
    find_in_path_in(name, &std::env::var_os("PATH")?)
}

/// Pure core of [`find_in_path`]: searches the `:`-separated directory list `path_var`
/// (a `$PATH` value) for an executable regular file called `name`.
///
/// Names that are empty or contain `/` are rejected, so a caller can never be tricked into
/// resolving a relative or absolute path instead of a bare command name.
fn find_in_path_in(name: &str, path_var: &OsStr) -> Option<PathBuf> {
    if name.is_empty() || name.contains('/') {
        return None;
    }
    std::env::split_paths(path_var)
        .map(|dir| dir.join(name))
        .find(|candidate| is_executable_file(candidate))
}

fn is_executable_file(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

/// `true` if `shpool` is installed, enabling terminals that survive reloads.
#[must_use]
pub fn shpool_available() -> bool {
    std::env::var_os("PATH").is_some_and(|path_var| shpool_available_in(&path_var))
}

/// Pure core of [`shpool_available`]: `true` if `shpool` is an executable on `path_var`.
fn shpool_available_in(path_var: &OsStr) -> bool {
    find_in_path_in("shpool", path_var).is_some()
}

/// Generates a fresh, unique shpool session name (`trellis-<unix secs>-<pid>-<n>`).
///
/// The counter restarts in every compositor process and the clock can step backwards, so the
/// compositor's PID is included too: two compositor instances never produce the same name
/// (a collision would make `attach -f` steal a live session from its terminal).
#[must_use]
pub fn new_session_name() -> String {
    static COUNTER: AtomicU32 = AtomicU32::new(0);
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("{SESSION_PREFIX}{secs}-{}-{n}", std::process::id())
}

/// `true` for terminals that run as one process per window and accept a command after
/// `-e`/`--`, so a shpool session can be tied to the terminal's PID.
///
/// Single-instance terminals (gnome-terminal, xfce4-terminal, konsole, `wezterm start`
/// connecting to a running GUI) hand the window to another process and exit at once, which
/// would end the brand-new session immediately; gnome-terminal's `-e` also takes one string.
/// Those get a plain terminal instead.
#[must_use]
pub fn terminal_supports_sessions(terminal_bin: &str) -> bool {
    let name = Path::new(terminal_bin)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(terminal_bin);
    matches!(name, "foot" | "kitty" | "alacritty")
}

/// Trellis-owned session names from `shpool list --json` output (ignores the user's own
/// sessions and anything malformed).
#[must_use]
pub fn parse_trellis_sessions(list_json: &str) -> Vec<String> {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(list_json) else {
        return Vec::new();
    };
    value
        .get("sessions")
        .and_then(serde_json::Value::as_array)
        .map(|sessions| {
            sessions
                .iter()
                .filter_map(|s| s.get("name").and_then(serde_json::Value::as_str))
                .filter(|name| is_trellis_session_name(name))
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

/// Lists live Trellis shpool sessions (empty if shpool is missing or fails).
#[must_use]
pub fn list_trellis_sessions() -> Vec<String> {
    // Bounded: a hung shpool daemon must never block compositor startup or logout. `output()`
    // drains stdout while waiting (no full-pipe deadlock on long lists); it runs on a helper
    // thread so we can stop waiting after LIST_TIMEOUT.
    const LIST_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);
    let (tx, rx) = std::sync::mpsc::channel();
    let spawned = std::thread::Builder::new()
        .name("trellis-shpool-list".to_owned())
        .spawn(move || {
            let out = std::process::Command::new("shpool")
                .args(["list", "--json"])
                .stdin(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .output();
            let _ = tx.send(out);
        });
    if spawned.is_err() {
        return Vec::new();
    }
    match rx.recv_timeout(LIST_TIMEOUT) {
        Ok(Ok(out)) if out.status.success() => {
            parse_trellis_sessions(&String::from_utf8_lossy(&out.stdout))
        }
        _ => Vec::new(),
    }
}

/// `true` for names Trellis itself generated, so we never touch the user's own sessions.
#[must_use]
pub fn is_trellis_session_name(name: &str) -> bool {
    name.strip_prefix(SESSION_PREFIX).is_some_and(|rest| {
        !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit() || c == '-')
    })
}

/// Arguments that make terminal `terminal_bin` run `shpool attach` for `session`. `attach` is
/// [`crate::shpool_config::attach_command`].
///
/// `-f` takes over the session even if a dead terminal from before the reload is still
/// registered as attached; `--dir .` starts a *new* shell in the terminal's working directory
/// (ignored when re-attaching to an existing session).
#[must_use]
pub fn terminal_args_for_session(
    terminal_bin: &str,
    attach: Vec<String>,
    session: &str,
) -> Vec<String> {
    let name = Path::new(terminal_bin)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(terminal_bin);
    let mut args: Vec<String> = match name {
        // `kitty` and `wezterm start` take the command directly after `--`.
        "kitty" => vec!["--".to_owned()],
        "wezterm" => vec!["start".to_owned(), "--".to_owned()],
        // foot, alacritty, konsole and most others use `-e`.
        _ => vec!["-e".to_owned()],
    };
    args.extend(attach);
    args.extend(["-f", "--dir", ".", session].map(str::to_owned));
    args
}

/// Detects the user's existing desktop keyring backend for Chromium/Brave.
///
/// Returns `"kwallet6"` or `"gnome-libsecret"` when the corresponding wallet/keyring file
/// and daemon exist so switching between KDE/GNOME and Trellis never causes Chromium to
/// fall back to `--password-store=basic` and invalidate saved cookies/logins.
#[must_use]
pub fn detect_chromium_password_store() -> Option<&'static str> {
    let home = std::env::var_os("HOME")?;
    detect_chromium_password_store_in(Path::new(&home), &find_in_path)
}

/// Pure core of [`detect_chromium_password_store`] with `home` and `$PATH` lookup injected.
fn detect_chromium_password_store_in(
    home: &Path,
    find: &impl Fn(&str) -> Option<PathBuf>,
) -> Option<&'static str> {
    let kwallet = home.join(".local/share/kwalletd/kdewallet.kwl");
    if kwallet.is_file() && find("kwalletd6").is_some() {
        return Some("kwallet6");
    }
    let keyrings = home.join(".local/share/keyrings");
    if (keyrings.join("login.keyring").is_file() || keyrings.join("default").is_file())
        && find("gnome-keyring-daemon").is_some()
    {
        return Some("gnome-libsecret");
    }
    None
}

/// Rewrites a saved `/proc/<pid>/cmdline` into the best command to relaunch it with.
///
/// - Internal binaries (e.g. `/usr/lib/firefox/firefox`, `/opt/brave-bin/brave`) are replaced
///   by the launcher of the same name on `$PATH` when one exists, so wrapper scripts set up
///   their environment as they would for a normal launch.
/// - Chromium-family browsers get `--restore-last-session` so tabs come back, plus
///   `--password-store=<store>` when a KDE Wallet or GNOME Keyring is detected so logins
///   stay intact across desktop switches.
#[must_use]
pub fn normalize_relaunch_argv(argv: Vec<String>) -> Vec<String> {
    let store = detect_chromium_password_store();
    // A checkpoint from before this was done when saving.
    let argv = crate::reload::taken_apart(argv, Path::is_file);
    normalize_relaunch_argv_with(argv, find_in_path, store)
}

/// Pure core of [`normalize_relaunch_argv`] with the `$PATH` lookup and keyring store injected.
fn normalize_relaunch_argv_with(
    mut argv: Vec<String>,
    find: impl Fn(&str) -> Option<PathBuf>,
    password_store: Option<&str>,
) -> Vec<String> {
    let Some(first) = argv.first().cloned() else {
        return argv;
    };
    let path = Path::new(&first);
    if path.is_absolute()
        && let Some(base) = path.file_name().and_then(|b| b.to_str())
        && let Some(launcher) = find(base)
        && launcher != path
        && let Some(slot) = argv.first_mut()
    {
        base.clone_into(slot);
    }
    let base = Path::new(argv.first().map_or("", String::as_str))
        .file_name()
        .and_then(|b| b.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let chromium_family = matches!(
        base.as_str(),
        "chromium"
            | "chrome"
            | "google-chrome"
            | "google-chrome-stable"
            | "brave"
            | "brave-browser"
    );
    if chromium_family {
        if !argv.iter().any(|a| a == "--restore-last-session") {
            argv.push("--restore-last-session".to_owned());
        }
        if let Some(store) = password_store
            && !argv.iter().any(|a| a.starts_with("--password-store"))
        {
            argv.push(format!("--password-store={store}"));
        }
    }
    argv
}

/// Returns `true` for GUI apps that should receive a polite `close` before `trellis-reload`.
///
/// Browsers and similar session-saving apps flush state cleanly when closed politely
/// (avoiding crash-recovery dialogs on relaunch), while `QT_WAYLAND_RECONNECT` apps (like
/// KCalc/Dolphin) are left untouched so they survive the socket handover live.
#[must_use]
pub fn should_gracefully_close_on_reload(app_id: &str) -> bool {
    let lower = app_id.trim().to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "firefox"
            | "firefox-esr"
            | "firefox-developer-edition"
            | "org.mozilla.firefox"
            | "librewolf"
            | "zen"
            | "brave"
            | "brave-browser"
            | "chromium"
            | "google-chrome"
            | "google-chrome-stable"
            | "vivaldi-stable"
            | "code"
            | "obsidian"
            | "discord"
            | "vlc"
    )
}

/// The programs that have to quit as a whole (`SIGTERM`) before a reload, not window by window.
///
/// These are browsers of the Chromium family with several windows. After a reload that closed the
/// windows one by one, Brave opened only one of three again; told to quit, it saves all of them
/// (tried 2027-01-01).
///
/// `windows` has the app id and the process of each window.
#[must_use]
pub fn quit_as_a_whole(windows: &[(&str, i32)]) -> Vec<i32> {
    let mut pids: Vec<i32> = Vec::new();
    for (app_id, pid) in windows {
        let chromium = matches!(
            app_id.trim().to_ascii_lowercase().as_str(),
            "brave" | "brave-browser" | "chromium" | "google-chrome" | "google-chrome-stable"
        );
        let several = windows.iter().filter(|(_, own)| own == pid).count() > 1;
        let ours = i32::try_from(std::process::id()) == Ok(*pid);
        if chromium && several && *pid > 1 && !ours && !pids.contains(pid) {
            pids.push(*pid);
        }
    }
    pids
}

/// `true` while process `pid` still exists and is not a zombie.
///
/// Used to delay relaunching an app until its pre-reload instance has fully exited.
#[must_use]
pub fn process_alive(pid: i32) -> bool {
    if pid <= 0 {
        return false;
    }
    let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
        return false;
    };
    stat_reports_alive(&stat)
}

/// Parses a `/proc/<pid>/stat` line and returns `true` unless its state is zombie (`Z`) or
/// dead (`X`), or the line is malformed.
fn stat_reports_alive(stat: &str) -> bool {
    // `pid (comm) STATE ...`; `comm` may contain spaces/parens, so split after the last ')'.
    stat.rsplit_once(')')
        .and_then(|(_, tail)| tail.split_whitespace().next())
        .is_some_and(|state| state != "Z" && state != "X")
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt as _;
    use std::time::{SystemTime, UNIX_EPOCH};

    use super::*;

    /// Self-cleaning scratch directory under `std::env::temp_dir()` (no env mutation).
    struct ScratchDir(PathBuf);

    impl ScratchDir {
        fn new(tag: &str) -> std::io::Result<Self> {
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos());
            let dir = std::env::temp_dir().join(format!(
                "trellis-persistence-{tag}-{}-{nanos}",
                std::process::id()
            ));
            std::fs::create_dir_all(&dir)?;
            Ok(Self(dir))
        }

        /// Creates file `rel` (and its parent dirs) with permission bits `mode`.
        fn file(&self, rel: &str, mode: u32) -> std::io::Result<PathBuf> {
            let path = self.0.join(rel);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(&path, b"#!/bin/sh\n")?;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode))?;
            Ok(path)
        }
    }

    impl Drop for ScratchDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn path_var(dirs: &[&Path]) -> Result<std::ffi::OsString, std::env::JoinPathsError> {
        std::env::join_paths(dirs)
    }

    #[test]
    fn find_in_path_in_returns_only_executable_regular_files()
    -> Result<(), Box<dyn std::error::Error>> {
        let first = ScratchDir::new("find-a")?;
        let second = ScratchDir::new("find-b")?;
        let shadowed = first.file("tool", 0o644)?;
        let tool = second.file("tool", 0o755)?;
        let plain = first.file("plain", 0o644)?;
        let nested = first.file("sub/nested", 0o755)?;
        std::fs::create_dir(first.0.join("adir"))?;
        std::fs::set_permissions(first.0.join("adir"), std::fs::Permissions::from_mode(0o755))?;
        let path = path_var(&[&first.0, &second.0])?;

        assert!(is_executable_file(&tool));
        assert!(is_executable_file(&nested));
        assert!(!is_executable_file(&shadowed), "0o644 is not executable");
        assert!(
            !is_executable_file(&first.0.join("adir")),
            "directories never qualify"
        );
        assert!(!is_executable_file(&first.0.join("missing")));

        assert_eq!(
            find_in_path_in("tool", &path),
            Some(tool),
            "non-executable earlier entry is skipped"
        );
        assert_eq!(find_in_path_in("plain", &path), None);
        assert!(plain.is_file());
        assert_eq!(find_in_path_in("adir", &path), None);
        assert_eq!(find_in_path_in("missing", &path), None);
        assert!(nested.is_file());
        assert_eq!(
            find_in_path_in("sub/nested", &path),
            None,
            "names with '/' are never resolved"
        );
        assert_eq!(find_in_path_in("", &path), None);
        Ok(())
    }

    #[test]
    fn shpool_available_in_requires_an_executable_shpool() -> Result<(), Box<dyn std::error::Error>>
    {
        let with = ScratchDir::new("shpool-yes")?;
        let without = ScratchDir::new("shpool-no")?;
        let _ = with.file("shpool", 0o755)?;
        let _ = without.file("shpool", 0o600)?;
        assert!(shpool_available_in(&path_var(&[&with.0])?));
        assert!(!shpool_available_in(&path_var(&[&without.0])?));
        assert!(shpool_available_in(&path_var(&[&without.0, &with.0])?));
        Ok(())
    }

    #[test]
    fn env_wrappers_delegate_to_the_pure_helpers() {
        // Reads (never writes) the process `$PATH`.
        if let Some(path) = std::env::var_os("PATH") {
            assert_eq!(find_in_path("sh"), find_in_path_in("sh", &path));
            assert_eq!(shpool_available(), shpool_available_in(&path));
        }
        assert_eq!(find_in_path("/bin/sh"), None);
    }

    #[test]
    fn relaunch_argv_swaps_internal_binary_for_distinct_path_launcher()
    -> Result<(), Box<dyn std::error::Error>> {
        let bin = ScratchDir::new("relaunch")?;
        let launcher = bin.file("zzapp", 0o755)?;
        let path = path_var(&[&bin.0])?;
        let find = |name: &str| find_in_path_in(name, &path);

        let internal = normalize_relaunch_argv_with(
            vec!["/opt/zzapp-internal/zzapp".into(), "-x".into()],
            find,
            None,
        );
        assert_eq!(
            internal,
            vec!["zzapp", "-x"],
            "internal binary -> launcher name"
        );

        let launcher_str = launcher.to_str().ok_or("non-UTF-8 temp path")?.to_owned();
        let same =
            normalize_relaunch_argv_with(vec![launcher_str.clone(), "-y".into()], find, None);
        assert_eq!(
            same,
            vec![launcher_str, "-y".to_owned()],
            "argv already naming the launcher stays absolute"
        );

        let relative = normalize_relaunch_argv_with(vec!["zzapp".into()], find, None);
        assert_eq!(relative, vec!["zzapp"]);

        let brave = normalize_relaunch_argv_with(vec!["brave".into()], find, Some("kwallet6"));
        assert_eq!(
            brave,
            vec![
                "brave",
                "--restore-last-session",
                "--password-store=kwallet6"
            ]
        );
        // Existing explicit `--password-store` flag is preserved untouched.
        let brave_explicit = normalize_relaunch_argv_with(
            vec!["brave".into(), "--password-store=gnome-libsecret".into()],
            find,
            Some("kwallet6"),
        );
        assert_eq!(
            brave_explicit,
            vec![
                "brave",
                "--password-store=gnome-libsecret",
                "--restore-last-session",
            ]
        );
        Ok(())
    }

    #[test]
    fn detect_chromium_password_store_prefers_kwallet6_then_gnome_libsecret()
    -> Result<(), Box<dyn std::error::Error>> {
        let home = ScratchDir::new("keyring-home")?;
        let bin = ScratchDir::new("keyring-bin")?;
        let path = path_var(&[&bin.0])?;
        let find = |name: &str| find_in_path_in(name, &path);

        assert_eq!(detect_chromium_password_store_in(&home.0, &find), None);

        let _ = home.file(".local/share/keyrings/login.keyring", 0o600)?;
        let _ = bin.file("gnome-keyring-daemon", 0o755)?;
        assert_eq!(
            detect_chromium_password_store_in(&home.0, &find),
            Some("gnome-libsecret")
        );

        let _ = home.file(".local/share/kwalletd/kdewallet.kwl", 0o600)?;
        let _ = bin.file("kwalletd6", 0o755)?;
        assert_eq!(
            detect_chromium_password_store_in(&home.0, &find),
            Some("kwallet6")
        );
        Ok(())
    }

    #[test]
    fn graceful_close_targets_browsers_and_spares_qt6_reconnect_apps() {
        assert!(should_gracefully_close_on_reload("firefox"));
        assert!(should_gracefully_close_on_reload("org.mozilla.firefox"));
        assert!(should_gracefully_close_on_reload("brave-browser"));
        assert!(should_gracefully_close_on_reload("vlc"));
        assert!(!should_gracefully_close_on_reload("org.kde.kcalc"));
        assert!(!should_gracefully_close_on_reload("org.kde.dolphin"));
        assert!(!should_gracefully_close_on_reload("foot"));
    }

    #[test]
    fn a_browser_with_several_windows_quits_as_a_whole() {
        let own = i32::try_from(std::process::id()).unwrap_or(0);
        let windows = [
            ("brave-browser", 70),
            ("vlc", 71),
            ("vlc", 71),
            ("Brave-browser", 70),
            ("chromium", 72),
            ("google-chrome", 0),
            ("google-chrome", 0),
            ("chromium", own),
            ("chromium", own),
        ];
        assert_eq!(quit_as_a_whole(&windows), [70]);
        assert_eq!(quit_as_a_whole(&[]), [0_i32; 0]);
    }

    #[test]
    fn stat_reports_alive_rejects_zombie_dead_and_malformed_lines() {
        assert!(stat_reports_alive("42 (bash) S 1 42 42"));
        assert!(stat_reports_alive("42 (my (odd) app) R 1"));
        assert!(!stat_reports_alive("42 (defunct) Z 1 42"));
        assert!(!stat_reports_alive("42 (gone) X 1 42"));
        assert!(
            stat_reports_alive("42 (tricky) Z) S 1"),
            "a fake state inside comm is ignored; state follows the last ')'"
        );
        assert!(!stat_reports_alive("42 (nostate)"));
        assert!(!stat_reports_alive("garbage"));
    }

    #[test]
    fn session_list_parsing_keeps_only_trellis_sessions() {
        let json = r#"{"sessions":[{"name":"trellis-1-2-3"},{"name":"work"},{"nope":1},{"name":"trellis-x"}]}"#;
        assert_eq!(
            parse_trellis_sessions(json),
            vec!["trellis-1-2-3".to_owned()]
        );
        assert_eq!(parse_trellis_sessions("not json"), Vec::<String>::new());
        assert_eq!(
            parse_trellis_sessions(r#"{"sessions":[]}"#),
            Vec::<String>::new()
        );
    }

    #[test]
    fn only_one_process_per_window_terminals_get_sessions() {
        assert!(terminal_supports_sessions("foot"));
        assert!(terminal_supports_sessions("/usr/bin/kitty"));
        assert!(terminal_supports_sessions("alacritty"));
        assert!(!terminal_supports_sessions("gnome-terminal"));
        assert!(!terminal_supports_sessions("wezterm"));
        assert!(!terminal_supports_sessions("konsole"));
    }

    #[test]
    fn session_names_are_unique_and_recognized_but_foreign_names_are_not() {
        let a = new_session_name();
        let b = new_session_name();
        assert_ne!(a, b);
        assert!(is_trellis_session_name(&a));
        assert!(!is_trellis_session_name("work"));
        assert!(!is_trellis_session_name("trellis-"));
        assert!(!is_trellis_session_name("trellis-1; rm -rf ~"));
    }

    #[test]
    fn terminal_args_wrap_shpool_attach_per_terminal_convention() {
        let tail = ["shpool", "attach", "-f", "--dir", ".", "trellis-1-0"];
        let attach = || vec!["shpool".to_owned(), "attach".to_owned()];
        let foot = terminal_args_for_session("foot", attach(), "trellis-1-0");
        assert_eq!(foot.first().map(String::as_str), Some("-e"));
        assert_eq!(foot.get(1..), Some(&tail.map(str::to_owned)[..]));
        let kitty = terminal_args_for_session("/usr/bin/kitty", attach(), "trellis-1-0");
        assert_eq!(kitty.first().map(String::as_str), Some("--"));
        let wez = terminal_args_for_session("wezterm", attach(), "trellis-1-0");
        assert_eq!(
            wez.get(..2),
            Some(&["start".to_owned(), "--".to_owned()][..])
        );
    }

    #[test]
    fn relaunch_argv_adds_chromium_restore_once_and_keeps_args() {
        let argv = normalize_relaunch_argv(vec!["chromium".into(), "--foo".into()]);
        assert_eq!(
            argv.get(..3),
            Some(
                &[
                    "chromium".to_owned(),
                    "--foo".to_owned(),
                    "--restore-last-session".to_owned()
                ][..]
            )
        );
        let again = normalize_relaunch_argv(argv.clone());
        assert_eq!(again, argv);
        assert_eq!(
            again
                .iter()
                .filter(|a| *a == "--restore-last-session")
                .count(),
            1
        );
        assert_eq!(normalize_relaunch_argv(Vec::new()), Vec::<String>::new());
        let unknown = normalize_relaunch_argv(vec!["/nonexistent/dir/zzapp".into(), "-x".into()]);
        assert_eq!(unknown, vec!["/nonexistent/dir/zzapp", "-x"]);
    }

    #[test]
    fn process_alive_tracks_real_processes() {
        let me = i32::try_from(std::process::id()).unwrap_or(0);
        assert!(process_alive(me));
        assert!(!process_alive(0));
        assert!(!process_alive(-5));
        assert!(!process_alive(i32::MAX));
    }
}
