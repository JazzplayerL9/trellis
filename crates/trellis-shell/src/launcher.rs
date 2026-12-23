//! Fast `.desktop` application scanner and interactive terminal launcher (`Super+R` →
//! `trellis-shell --launcher`).
//!
//! Scans standard `XDG_DATA_DIRS` (`/usr/share/applications`) and user
//! (`~/.local/share/applications`) desktop entries, filters hidden/non-display entries,
//! expands freedesktop `Exec=` field codes per the Desktop Entry Specification (see
//! [`expand_exec`]), and spawns the chosen app detached with native Wayland environment
//! variables. Commands are always executed directly as an argv vector; no shell is ever
//! involved.

use std::collections::BTreeMap;
use std::io::{self, Write as _};
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

/// Parsed freedesktop `.desktop` application entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesktopApp {
    /// Human-readable application name (`Name=`).
    pub name: String,
    /// Optional short subtitle (`GenericName=` or `Comment=`).
    pub description: String,
    /// Command-line tokens from `Exec=` with field codes expanded (see [`expand_exec`]).
    pub argv: Vec<String>,
    /// Whether the application expects a terminal (`Terminal=true`).
    pub terminal: bool,
}

/// Scans standard application directories and returns sorted, deduplicated [`DesktopApp`]s.
#[must_use]
pub fn discover_desktop_apps() -> Vec<DesktopApp> {
    let mut dirs = vec![PathBuf::from("/usr/share/applications")];
    if let Ok(home) = std::env::var("HOME")
        && !home.trim().is_empty()
    {
        dirs.push(PathBuf::from(home).join(".local/share/applications"));
    }
    discover_desktop_apps_in(&dirs)
}

/// Scans `dirs` for `.desktop` files, deduplicating by case-insensitive display name.
#[must_use]
pub fn discover_desktop_apps_in(dirs: &[PathBuf]) -> Vec<DesktopApp> {
    let mut by_name: BTreeMap<String, DesktopApp> = BTreeMap::new();
    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("desktop") {
                continue;
            }
            if let Ok(raw) = std::fs::read_to_string(&path)
                && let Some(app) = parse_desktop_entry_at(&raw, Some(&path))
            {
                let key = app.name.to_ascii_lowercase();
                by_name.insert(key, app);
            }
        }
    }
    by_name.into_values().collect()
}

/// Parses a single `.desktop` file's `[Desktop Entry]` section into a [`DesktopApp`].
///
/// Equivalent to [`parse_desktop_entry_at`] without a known file path (`%k` expands to
/// nothing).
#[must_use]
pub fn parse_desktop_entry(contents: &str) -> Option<DesktopApp> {
    parse_desktop_entry_at(contents, None)
}

/// Parses a `.desktop` file located at `path` (used for the `%k` field code).
#[must_use]
pub fn parse_desktop_entry_at(contents: &str, path: Option<&Path>) -> Option<DesktopApp> {
    let mut in_main = false;
    let mut icon: Option<String> = None;
    let mut entry_type: Option<&str> = None;
    let mut name: Option<String> = None;
    let mut generic: Option<String> = None;
    let mut exec_raw: Option<String> = None;
    let mut no_display = false;
    let mut hidden = false;
    let mut terminal = false;

    for raw_line in contents.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            in_main = line == "[Desktop Entry]";
            continue;
        }
        if !in_main {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let key = k.trim();
        let val = v.trim();
        match key {
            "Type" => entry_type = Some(val),
            "Name" if name.is_none() => name = Some(val.to_owned()),
            "GenericName" if generic.is_none() => generic = Some(val.to_owned()),
            "Exec" => exec_raw = Some(val.to_owned()),
            "Icon" => icon = Some(val.to_owned()).filter(|i| !i.is_empty()),
            "NoDisplay" => no_display = val.eq_ignore_ascii_case("true"),
            "Hidden" => hidden = val.eq_ignore_ascii_case("true"),
            "Terminal" => terminal = val.eq_ignore_ascii_case("true"),
            _ => {}
        }
    }

    if entry_type != Some("Application") || no_display || hidden {
        return None;
    }
    let name = name.filter(|n| !n.trim().is_empty())?;
    let ctx = ExecContext {
        name: Some(name.clone()),
        icon,
        desktop_file: path.map(|p| p.to_string_lossy().into_owned()),
    };
    let argv = expand_exec(&exec_raw?, &ctx);
    if argv.is_empty() {
        return None;
    }
    Some(DesktopApp {
        name,
        description: generic.unwrap_or_default(),
        argv,
        terminal,
    })
}

/// Values substituted for the `%c`, `%i`, and `%k` field codes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExecContext {
    /// `Name=` of the entry (`%c`).
    pub name: Option<String>,
    /// `Icon=` of the entry (`%i` expands to `--icon <Icon>` when set).
    pub icon: Option<String>,
    /// Location of the `.desktop` file (`%k`).
    pub desktop_file: Option<String>,
}

/// Splits a freedesktop `Exec=` line into argv tokens with field codes expanded using an
/// empty [`ExecContext`]. Also used for ad-hoc commands typed into the launcher.
#[must_use]
pub fn sanitize_exec_tokens(exec: &str) -> Vec<String> {
    expand_exec(exec, &ExecContext::default())
}

/// Splits an `Exec=` value into argv tokens and expands field codes per the freedesktop
/// Desktop Entry Specification, for a launch **without** files or URLs.
///
/// - `%f %F %u %U` (and deprecated `%d %D %n %N`): no files are passed, so any argument
///   containing one is dropped entirely (`--file=%f` disappears instead of passing a
///   literal `%f` or a dangling `--file=`).
/// - `%i`: as a standalone argument, becomes `--icon <Icon>` if `Icon=` is set, otherwise
///   nothing; embedded in a larger argument it is removed.
/// - `%c`: replaced by the entry `Name=`; `%k`: replaced by the `.desktop` file path.
/// - `%v %m` (deprecated) and unknown codes are removed.
/// - `%%` becomes a literal `%`.
///
/// Arguments that become empty solely through field-code removal are dropped; explicitly
/// quoted empty arguments (`""`) are preserved. The result is only ever passed directly to
/// `exec`, never to a shell, so no shell metacharacters are interpreted.
#[must_use]
pub fn expand_exec(exec: &str, ctx: &ExecContext) -> Vec<String> {
    let mut out = Vec::new();
    for (token, quoted) in split_exec_tokens(exec) {
        expand_token(&token, quoted, ctx, &mut out);
    }
    out
}

/// Tokenizes with double/single quotes and backslash escapes; returns `(token, was_quoted)`.
fn split_exec_tokens(exec: &str) -> Vec<(String, bool)> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_token = false;
    let mut quoted = false;
    let mut quote: Option<char> = None;
    let mut escaped = false;

    for ch in exec.chars() {
        if escaped {
            cur.push(ch);
            escaped = false;
            continue;
        }
        if ch == '\\' && quote != Some('\'') {
            escaped = true;
            in_token = true;
            continue;
        }
        if let Some(q) = quote {
            if ch == q {
                quote = None;
            } else {
                cur.push(ch);
            }
            continue;
        }
        match ch {
            '"' | '\'' => {
                quote = Some(ch);
                in_token = true;
                quoted = true;
            }
            c if c.is_whitespace() => {
                if in_token {
                    out.push((std::mem::take(&mut cur), quoted));
                }
                in_token = false;
                quoted = false;
            }
            _ => {
                cur.push(ch);
                in_token = true;
            }
        }
    }
    if in_token {
        out.push((cur, quoted));
    }
    out
}

fn expand_token(token: &str, quoted: bool, ctx: &ExecContext, out: &mut Vec<String>) {
    if token == "%i" {
        if let Some(icon) = &ctx.icon {
            out.push("--icon".to_owned());
            out.push(icon.clone());
        }
        return;
    }
    let mut result = String::with_capacity(token.len());
    let mut had_code = false;
    let mut chars = token.chars();
    while let Some(ch) = chars.next() {
        if ch != '%' {
            result.push(ch);
            continue;
        }
        match chars.next() {
            // `%%` unescapes to `%`; a trailing lone `%` is kept literally.
            Some('%') | None => result.push('%'),
            // File/URL codes: we never pass files, so the whole argument is meaningless.
            Some('f' | 'F' | 'u' | 'U' | 'd' | 'D' | 'n' | 'N') => return,
            Some('c') => {
                had_code = true;
                result.push_str(ctx.name.as_deref().unwrap_or_default());
            }
            Some('k') => {
                had_code = true;
                result.push_str(ctx.desktop_file.as_deref().unwrap_or_default());
            }
            // %i embedded in a larger argument, deprecated %v/%m, and unknown codes.
            Some(_) => had_code = true,
        }
    }
    if result.is_empty() && (had_code || !quoted) {
        return;
    }
    out.push(result);
}

/// Filters `apps` by case-insensitive substring/subsequence query (prioritizing prefix matches).
#[must_use]
pub fn filter_apps<'a>(apps: &'a [DesktopApp], query: &str) -> Vec<&'a DesktopApp> {
    let q = query.trim().to_ascii_lowercase();
    if q.is_empty() {
        return apps.iter().collect();
    }
    let mut scored: Vec<(u8, &'a DesktopApp)> = apps
        .iter()
        .filter_map(|app| {
            let name_l = app.name.to_ascii_lowercase();
            let desc_l = app.description.to_ascii_lowercase();
            let bin_l = app
                .argv
                .first()
                .map_or("", |b| {
                    Path::new(b)
                        .file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or(b)
                })
                .to_ascii_lowercase();
            if name_l.starts_with(&q) || bin_l.starts_with(&q) {
                Some((0, app))
            } else if name_l.contains(&q) || bin_l.contains(&q) {
                Some((1, app))
            } else if desc_l.contains(&q) {
                Some((2, app))
            } else {
                None
            }
        })
        .collect();
    scored.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.name.cmp(&b.1.name)));
    scored.into_iter().map(|(_, app)| app).collect()
}

/// Detects the user's existing KDE Wallet or GNOME Keyring so Chromium/Brave launched from
/// Trellis shares the same password/cookie store as KDE Plasma or GNOME instead of falling
/// back to `--password-store=basic` and invalidating saved logins.
fn detect_chromium_password_store() -> Option<&'static str> {
    let home = PathBuf::from(std::env::var_os("HOME")?);
    let path_var = std::env::var_os("PATH")?;
    let on_path = |bin: &str| {
        std::env::split_paths(&path_var)
            .map(|dir| dir.join(bin))
            .any(|p| p.is_file())
    };
    if home.join(".local/share/kwalletd/kdewallet.kwl").is_file() && on_path("kwalletd6") {
        return Some("kwallet6");
    }
    let keyrings = home.join(".local/share/keyrings");
    if (keyrings.join("login.keyring").is_file() || keyrings.join("default").is_file())
        && on_path("gnome-keyring-daemon")
    {
        return Some("gnome-libsecret");
    }
    None
}

/// Adds Chromium/Brave's Wayland and keyring flags to `args` when `bin` is one of them.
///
/// `--ozone-platform=wayland` and `--password-store=<store()>` are added only when not already
/// there (`store` is called only then). Other programs are left alone.
pub fn add_chromium_wayland_flags(
    bin: &str,
    args: &mut Vec<String>,
    store: impl FnOnce() -> Option<&'static str>,
) {
    let bin_base = Path::new(bin)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(bin)
        .to_ascii_lowercase();
    if !matches!(
        bin_base.as_str(),
        "brave" | "brave-browser" | "chromium" | "google-chrome" | "google-chrome-stable"
    ) {
        return;
    }
    if !args.iter().any(|a| a.contains("ozone-platform")) {
        args.push("--ozone-platform=wayland".to_owned());
    }
    if !args.iter().any(|a| a.starts_with("--password-store"))
        && let Some(store) = store()
    {
        args.push(format!("--password-store={store}"));
    }
}

/// `trellis-shell --exec-app <PROGRAM> [ARGS...]`: becomes the app `Super+R` picked.
///
/// Replaces this process with the app the bemenu launcher picked (`j4-dmenu-desktop --wrapper` hands over the app's argv
/// after `--exec-app`), first adding the Chromium/Brave flags of
/// [`add_chromium_wayland_flags`]. `argv` is everything after `--exec-app`, passed through
/// unchanged otherwise (no shell). Non-UTF-8 arguments disable the Chromium flags but still
/// run.
///
/// Only returns on failure.
#[must_use]
pub fn exec_app(argv: Vec<std::ffi::OsString>) -> io::Error {
    let mut parts = argv.into_iter();
    let Some(program) = parts.next() else {
        return io::Error::new(io::ErrorKind::InvalidInput, "--exec-app needs a program");
    };
    let rest: Vec<std::ffi::OsString> = parts.collect();
    let mut cmd = Command::new(&program);
    let utf8: Option<Vec<String>> = rest.iter().map(|a| a.to_str().map(str::to_owned)).collect();
    match (program.to_str(), utf8) {
        (Some(bin), Some(mut app_args)) => {
            add_chromium_wayland_flags(bin, &mut app_args, detect_chromium_password_store);
            cmd.args(app_args);
        }
        _ => {
            cmd.args(rest);
        }
    }
    cmd.exec()
}

/// Spawns `app` in a detached session with native Wayland environment variables.
///
/// Uses `setsid --fork` so the launched app survives the launcher terminal closing its PTY
/// without `SIGHUP`, and automatically adds `--ozone-platform=wayland` for Chromium/Brave
/// binaries when omitted.
///
/// # Errors
/// Returns an I/O error if spawning the chosen executable fails.
pub fn spawn_desktop_app(app: &DesktopApp) -> io::Result<()> {
    let Some(bin) = app.argv.first() else {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "empty argv"));
    };
    let mut args: Vec<String> = app.argv.iter().skip(1).cloned().collect();
    add_chromium_wayland_flags(bin, &mut args, detect_chromium_password_store);

    let (target_bin, target_args): (&str, Vec<String>) = if app.terminal {
        let mut full = Vec::with_capacity(args.len().saturating_add(2));
        full.push("-e".to_owned());
        full.push(bin.clone());
        full.extend(args);
        ("foot", full)
    } else {
        (bin.as_str(), args)
    };

    // Launch via `setsid --fork` so the GUI app starts in its own session reparented to PID 1
    // and survives `foot` closing the launcher PTY immediately afterward without `SIGHUP`.
    let mut setsid = Command::new("setsid");
    setsid
        .arg("--fork")
        .arg("--")
        .arg(target_bin)
        .args(&target_args)
        .env("XDG_SESSION_TYPE", "wayland")
        .env("ELECTRON_OZONE_PLATFORM_HINT", "wayland")
        .env("MOZ_ENABLE_WAYLAND", "1")
        .env("QT_QPA_PLATFORM", "wayland;xcb")
        .env("GDK_BACKEND", "wayland,x11")
        .env("SDL_VIDEODRIVER", "wayland")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());

    match setsid.status() {
        Ok(status) if status.success() => Ok(()),
        Ok(status) => Err(io::Error::other(format!(
            "setsid failed launching '{target_bin}' (exit status: {status})"
        ))),
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            let mut fallback = Command::new(target_bin);
            fallback
                .args(&target_args)
                .process_group(0)
                .env("XDG_SESSION_TYPE", "wayland")
                .env("ELECTRON_OZONE_PLATFORM_HINT", "wayland")
                .env("MOZ_ENABLE_WAYLAND", "1")
                .env("QT_QPA_PLATFORM", "wayland;xcb")
                .env("GDK_BACKEND", "wayland,x11")
                .env("SDL_VIDEODRIVER", "wayland")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()?;
            Ok(())
        }
        Err(err) => Err(err),
    }
}

fn launch_and_report(stdout: &mut io::Stdout, app: &DesktopApp) -> io::Result<bool> {
    match spawn_desktop_app(app) {
        Ok(()) => Ok(true),
        Err(err) => {
            writeln!(stdout, "Failed to launch '{}': {err}", app.name)?;
            stdout.flush()?;
            std::thread::sleep(Duration::from_secs(2));
            Ok(false)
        }
    }
}

fn resolve_multi_match(
    stdout: &mut io::Stdout,
    stdin: &io::Stdin,
    matches: &[&DesktopApp],
) -> io::Result<Option<String>> {
    let Some(&first) = matches.first() else {
        return Ok(None);
    };
    for (idx, app) in matches.iter().take(12).enumerate() {
        writeln!(
            stdout,
            "  {:>2}. {} ({})",
            idx + 1,
            app.name,
            app.argv.first().map_or("", String::as_str)
        )?;
    }
    write!(
        stdout,
        "Enter to launch '{}' or type # / query> ",
        first.name
    )?;
    stdout.flush()?;
    let mut confirm = String::new();
    if stdin.read_line(&mut confirm)? == 0 {
        return Ok(None);
    }
    let c = confirm.trim();
    if c.is_empty() {
        let _ = launch_and_report(stdout, first)?;
        return Ok(None);
    }
    if let Ok(num) = c.parse::<usize>()
        && num >= 1
        && let Some(&chosen) = matches.get(num - 1)
    {
        let _ = launch_and_report(stdout, chosen)?;
        return Ok(None);
    }
    Ok(Some(c.to_owned()))
}

/// Runs the interactive terminal application launcher (`trellis-shell --launcher`).
///
/// # Errors
/// Returns an I/O error if reading from stdin or writing to stdout fails.
pub fn run_terminal_launcher() -> io::Result<()> {
    let apps = discover_desktop_apps();
    let mut stdout = io::stdout();
    let stdin = io::stdin();

    writeln!(
        stdout,
        "Trellis Launcher ({} apps) — type a name or number, Enter to launch, empty to cancel:",
        apps.len()
    )?;
    for (idx, app) in apps.iter().take(18).enumerate() {
        if app.description.is_empty() {
            writeln!(stdout, "  {:>2}. {}", idx + 1, app.name)?;
        } else {
            writeln!(
                stdout,
                "  {:>2}. {} — {}",
                idx + 1,
                app.name,
                app.description
            )?;
        }
    }

    let mut pending_query: Option<String> = None;
    loop {
        let query = if let Some(q) = pending_query.take() {
            q
        } else {
            write!(stdout, "\nlaunch> ")?;
            stdout.flush()?;
            let mut line = String::new();
            if stdin.read_line(&mut line)? == 0 {
                return Ok(());
            }
            line.trim().to_owned()
        };
        if query.is_empty() {
            return Ok(());
        }
        if let Ok(num) = query.parse::<usize>()
            && num >= 1
            && let Some(app) = apps.get(num - 1)
        {
            if launch_and_report(&mut stdout, app)? {
                return Ok(());
            }
            continue;
        }
        let matches = filter_apps(&apps, &query);
        if let Some(first) = matches.first() {
            if matches.len() == 1 || first.name.eq_ignore_ascii_case(&query) {
                if launch_and_report(&mut stdout, first)? {
                    return Ok(());
                }
                continue;
            }
            pending_query = resolve_multi_match(&mut stdout, &stdin, &matches)?;
            if pending_query.is_none() {
                return Ok(());
            }
        } else {
            let tokens = sanitize_exec_tokens(&query);
            if !tokens.is_empty() {
                let adhoc = DesktopApp {
                    name: query.clone(),
                    description: String::new(),
                    argv: tokens,
                    terminal: false,
                };
                if launch_and_report(&mut stdout, &adhoc)? {
                    return Ok(());
                }
                continue;
            }
            writeln!(stdout, "No app matching '{query}'.")?;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn chromium_family_gets_wayland_and_password_store_flags_once() {
        for bin in [
            "brave",
            "/usr/bin/chromium",
            "Google-Chrome-Stable",
            "brave-browser",
        ] {
            let mut args = strings(&["%U"]);
            add_chromium_wayland_flags(bin, &mut args, || Some("kwallet6"));
            assert_eq!(
                args,
                strings(&[
                    "%U",
                    "--ozone-platform=wayland",
                    "--password-store=kwallet6"
                ]),
                "{bin}"
            );
        }
        // Flags the user already chose are kept, and nothing is duplicated.
        let mut chosen = strings(&["--ozone-platform=x11", "--password-store=basic"]);
        add_chromium_wayland_flags("brave", &mut chosen, || Some("kwallet6"));
        assert_eq!(
            chosen,
            strings(&["--ozone-platform=x11", "--password-store=basic"])
        );
        // No keyring detected: only the Wayland flag.
        let mut no_store = Vec::new();
        add_chromium_wayland_flags("chromium", &mut no_store, || None);
        assert_eq!(no_store, strings(&["--ozone-platform=wayland"]));
    }

    #[test]
    fn other_programs_are_left_alone_and_never_probe_the_keyring() {
        for bin in ["firefox", "foot", "brave-wrapper.sh", ""] {
            let mut args = strings(&["--new-window"]);
            add_chromium_wayland_flags(bin, &mut args, || Some("must-not-be-called"));
            assert_eq!(args, strings(&["--new-window"]), "{bin}");
        }
    }

    #[test]
    fn exec_app_reports_missing_programs_instead_of_replacing_the_process() {
        let empty = exec_app(Vec::new());
        assert_eq!(empty.kind(), io::ErrorKind::InvalidInput);
        let missing = exec_app(vec![
            "/nonexistent/trellis-test-program".into(),
            "--flag".into(),
        ]);
        assert_eq!(missing.kind(), io::ErrorKind::NotFound);
    }

    #[test]
    fn parses_desktop_entry_strips_field_codes_and_skips_hidden() {
        let ff = "[Desktop Entry]\nType=Application\nName=Firefox\nGenericName=Web Browser\nExec=/usr/lib/firefox/firefox %u\n";
        let parsed = parse_desktop_entry(ff);
        assert!(parsed.is_some());
        if let Some(app) = parsed {
            assert_eq!(app.name, "Firefox");
            assert_eq!(app.argv, vec!["/usr/lib/firefox/firefox"]);
            assert!(!app.terminal);
        }

        let hidden =
            "[Desktop Entry]\nType=Application\nName=Helper\nExec=/bin/true\nNoDisplay=true\n";
        assert!(parse_desktop_entry(hidden).is_none());
    }

    #[test]
    fn exec_field_codes_follow_the_desktop_entry_spec() {
        let ctx = ExecContext {
            name: Some("My App".to_owned()),
            icon: Some("my-icon".to_owned()),
            desktop_file: Some("/usr/share/applications/my.desktop".to_owned()),
        };
        // Embedded file codes drop the whole argument; %% unescapes to %.
        assert_eq!(
            expand_exec("app --file=%f --pct=100%% %U", &ctx),
            vec!["app", "--pct=100%"]
        );
        // %i expands to two arguments; %c and %k substitute inline.
        assert_eq!(
            expand_exec("app %i --name=%c --from %k", &ctx),
            vec![
                "app",
                "--icon",
                "my-icon",
                "--name=My App",
                "--from",
                "/usr/share/applications/my.desktop"
            ]
        );
        // Without an icon %i vanishes; deprecated and unknown codes are removed.
        assert_eq!(
            expand_exec(
                "app %i %v %m -x%z %d %D %n %N %F %u",
                &ExecContext::default()
            ),
            vec!["app", "-x"]
        );
        // Quoted empty argument survives; quoted %% unescapes; trailing lone % stays.
        assert_eq!(
            expand_exec(r#"app "" "50%%" 100%"#, &ExecContext::default()),
            vec!["app", "", "50%", "100%"]
        );
        // Shell metacharacters are passed through as plain argv, never interpreted.
        assert_eq!(
            expand_exec("app ; echo $(id) | cat", &ExecContext::default()),
            vec!["app", ";", "echo", "$(id)", "|", "cat"]
        );
    }

    #[test]
    fn parse_desktop_entry_at_uses_name_icon_and_path() {
        let raw = "[Desktop Entry]\nType=Application\nName=Viewer\nIcon=viewer\nExec=viewer %i --title %c %k --open=%u\n";
        let app = parse_desktop_entry_at(raw, Some(Path::new("/apps/v.desktop")));
        assert_eq!(
            app.map(|a| a.argv),
            Some(vec![
                "viewer".to_owned(),
                "--icon".to_owned(),
                "viewer".to_owned(),
                "--title".to_owned(),
                "Viewer".to_owned(),
                "/apps/v.desktop".to_owned(),
            ])
        );
    }

    #[test]
    fn filter_apps_ranks_prefix_matches_before_substring_matches() {
        let apps = vec![
            DesktopApp {
                name: "My Firefox Clone".to_owned(),
                description: "Browser".to_owned(),
                argv: vec!["clone".to_owned()],
                terminal: false,
            },
            DesktopApp {
                name: "Firefox".to_owned(),
                description: "Web Browser".to_owned(),
                argv: vec!["firefox".to_owned()],
                terminal: false,
            },
        ];
        let hits = filter_apps(&apps, "fire");
        assert_eq!(hits.len(), 2);
        assert_eq!(hits.first().map(|a| a.name.as_str()), Some("Firefox"));
    }
}
