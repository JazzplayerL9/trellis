//! What `Super+R` runs: the argv for the application launcher, built from `[launcher]`, the
//! bar font and the theme palette.
//!
//! Three outcomes, decided by [`plan_launcher`]:
//! 1. **Custom** — `launcher.command` is set: that argv runs exactly as written (no shell).
//! 2. **Themed bemenu** (the default) — `j4-dmenu-desktop` reads the installed `.desktop`
//!    files (sorted by use through `--usage-log`) and pipes their names into `bemenu`, whose
//!    font, line height, border and colors come from `[bar]` and `[theme]` so the menu looks
//!    like the bar. Terminal apps open in `foot`, inside a shpool session that survives reloads
//!    when those are enabled ([`crate::terminal_app`]); GUI apps start through
//!    `trellis-shell --exec-app`, which adds the same Chromium/Brave Wayland and password-store
//!    flags the old launcher added.
//! 3. **Terminal fallback** — `j4-dmenu-desktop` or `bemenu` is not on `PATH`: the older
//!    `foot` window running `trellis-shell --launcher`. The spawner logs that once.
//!
//! Everything here is pure (a `PATH` lookup is injected), so the flag mapping, the quoting and
//! the fallbacks are unit-tested without spawning anything.
//!
//! ## Research notes (Rule #5)
//! - **How other desktops launch apps.** Sway and `dwl` ship no launcher; their default
//!   configs bind a key to `dmenu_path | dmenu | xargs swaymsg exec` or `wmenu-run`, and the
//!   sway wiki recommends `j4-dmenu-desktop` with `bemenu` for `.desktop`-aware menus.
//!   Hyprland and Niri leave it to the user (`fuzzel`, `wofi`, `rofi`); GNOME, KDE and COSMIC
//!   draw their own launcher inside the shell. Trellis follows the tiling-WM pattern (an
//!   external `dmenu`-style menu on a `wlr-layer-shell` overlay surface) but themes it from
//!   its own config, and keeps `command` as the escape hatch the tiling WMs offer.
//! - **`j4-dmenu-desktop --dmenu` is a shell line.** Its man page (3.2) says the value is
//!   "executed with your shell (`$SHELL`) or `/bin/sh`"; checked here: it runs
//!   `$SHELL -c <value>`. `$SHELL` can be `bash`, `zsh`, `fish` or `nu`, whose quoting rules
//!   differ, so instead of escaping for one shell, [`shell_quote`] only accepts characters
//!   that every one of them keeps literal inside single quotes (letters, digits, space and
//!   `#%+,-./:=@_`) and refuses anything else (no `'`, `\`, `$`, `` ` ``, `;`, newline). The
//!   values are colors normalized to `#rrggbbaa`, numbers, a fixed prompt and the bar font
//!   name; a font name outside that set is dropped (bemenu then uses its own default font).
//! - **`--wrapper` is split on whitespace, not by a shell.** Checked with a logging wrapper:
//!   `--wrapper "w --x 'a b'"` runs `w` with `--x`, `'a`, `b'` and then the app's argv, via
//!   `execvp`. Trellis only passes the fixed `trellis-shell --exec-app`.
//! - **`bemenu` flags** come from `bemenu --help` / `man bemenu` 0.6.23: `-c` center, `-b`
//!   bottom, `-n` no overlap with exclusive zones, `-W` width factor, `-l` rows, `-H` line
//!   height, `-B` border width, `--fn` Pango font, `--tb/--tf` (prompt), `--fb/--ff` (filter),
//!   `--nb/--nf` (rows), `--ab/--af` (alternate rows), `--hb/--hf` (cursor row),
//!   `--sb/--sf` (marked rows), `--cb/--cf` (text cursor), `--fbb/--fbf` (feedback),
//!   `--scb/--scf` (scrollbar), `--bdr` (border), `--single-instance`.
//!   `BEMENU_BACKEND=wayland` stops it from trying X11 through `XWayland`.

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use trellis_proto::terminals::{Look, Terminal};

use crate::terminal_app::{RUN_IN_TERMINAL_FLAG, RUNNER_PROGRAM};
use trellis_proto::config::{LauncherPosition, RgbaColor, TrellisConfig};

/// The `.desktop` lister that feeds bemenu.
pub const J4_DMENU_DESKTOP: &str = "j4-dmenu-desktop";
/// The menu program of the default launcher.
pub const BEMENU: &str = "bemenu";
/// Program that starts the chosen GUI app (`trellis-shell --exec-app <argv>`).
pub const APP_WRAPPER_PROGRAM: &str = "trellis-shell";
/// Prompt shown at the left of the bemenu filter.
pub const LAUNCHER_PROMPT: &str = "Run";
/// Width of the centered menu as a fraction of the output (`bemenu -W`).
pub const CENTER_WIDTH_FACTOR: &str = "0.4";
/// Newer `j4-dmenu-desktop` only; the older ones also lack the other options used here.
const TERM_MODE: &str = "--term-mode";
/// Newer `bemenu` only.
const SINGLE_INSTANCE: &str = "--single-instance";
/// `app_id` of the fallback terminal launcher window (floated by a default window rule).
pub const FALLBACK_APP_ID: &str = "trellis-launcher";

/// Which launcher [`plan_launcher`] chose.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LauncherKind {
    /// `launcher.command`, run as written.
    Custom,
    /// The themed `j4-dmenu-desktop` + `bemenu` launcher.
    Bemenu,
    /// The older window, `trellis-shell --launcher` in a terminal, because these programs were not
    /// found on `PATH` or are too old (or the bemenu line could not be quoted safely: then this is empty).
    TerminalFallback {
        /// Programs that were looked for and not found.
        missing: Vec<&'static str>,
    },
}

/// A launcher to spawn: what it is and its full argv (`argv[0]` is the program).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LauncherCommand {
    /// Which launcher this is.
    pub kind: LauncherKind,
    /// Program followed by its arguments; never empty.
    pub argv: Vec<String>,
}

/// What there is to build the launcher from.
pub struct Tools<'a> {
    /// The terminal to use.
    pub terminal: Terminal,
    /// Whether a program can be run.
    pub on_path: &'a dyn Fn(&str) -> bool,
    /// Whether a program that can be run has an option.
    pub knows: &'a dyn Fn(&str, &str) -> bool,
}

/// Whether the help text of `program` names `option`.
///
/// Distributions ship old versions, and one option too many makes them do nothing. Asks each program once, as an
/// update while Trellis runs is not worth a wait every time.
#[must_use]
pub fn has_option(program: &str, option: &str) -> bool {
    static HELP: Mutex<BTreeMap<String, String>> = Mutex::new(BTreeMap::new());
    let Ok(mut known) = HELP.lock() else {
        return false;
    };
    known
        .entry(program.to_owned())
        .or_insert_with(|| {
            let said = Command::new(program)
                .arg("--help")
                .stdin(Stdio::null())
                .output();
            said.map_or_else(
                |_| String::new(),
                |said| {
                    let text = [said.stdout, said.stderr].concat();
                    String::from_utf8_lossy(&text).into_owned()
                },
            )
        })
        // Some put links and colours into it.
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '-'))
        .any(|word| word == option)
}

/// Chooses and builds the `Super+R` launcher command.
///
/// `usage_log` is the `j4-dmenu-desktop` frecency file (see [`usage_log_path`]); `None` leaves
/// apps in name order. With `sessions`, terminal apps run in shpool sessions
/// ([`crate::terminal_app`]).
#[must_use]
pub fn plan_launcher(
    config: &TrellisConfig,
    usage_log: Option<&Path>,
    sessions: bool,
    tools: &Tools<'_>,
) -> LauncherCommand {
    let on_path = tools.on_path;
    if let Some(argv) = config.launcher.command.as_ref().filter(|a| !a.is_empty()) {
        return LauncherCommand {
            kind: LauncherKind::Custom,
            argv: argv.clone(),
        };
    }
    let missing: Vec<&'static str> = [J4_DMENU_DESKTOP, BEMENU]
        .into_iter()
        .filter(|&program| {
            !on_path(program) || (program == J4_DMENU_DESKTOP && !(tools.knows)(program, TERM_MODE))
        })
        .collect();
    if !missing.is_empty() {
        return terminal_fallback(&tools.terminal, missing);
    }
    let menu = known_args(config, tools.knows);
    let Some(dmenu) = dmenu_command_line(BEMENU, &menu) else {
        return terminal_fallback(&tools.terminal, Vec::new());
    };
    // `custom` replaces the placeholders in a list of arguments; no shell is involved.
    let term = if sessions && on_path(RUNNER_PROGRAM) {
        format!("{RUNNER_PROGRAM} {RUN_IN_TERMINAL_FLAG} --title={{name}} -- {{cmdline@}}")
    } else {
        let look = Look {
            title: Some("{name}"),
            ..Look::default()
        };
        let line = tools.terminal.command(look, ["{cmdline@}".to_owned()]);
        line.join(" ")
    };
    let mut argv = vec![
        J4_DMENU_DESKTOP.to_owned(),
        format!("--dmenu={dmenu}"),
        format!("--term={term}"),
        format!("{TERM_MODE}=custom"),
        "--no-generic".to_owned(),
        "--case-insensitive".to_owned(),
    ];
    if let Some(log) = usage_log {
        argv.push(format!("--usage-log={}", log.display()));
        argv.push("--prune-bad-usage-log-entries".to_owned());
    }
    if on_path(APP_WRAPPER_PROGRAM) {
        argv.push(format!("--wrapper={APP_WRAPPER_PROGRAM} --exec-app"));
    }
    LauncherCommand {
        kind: LauncherKind::Bemenu,
        argv,
    }
}

/// [`bemenu_args`] without what the installed one does not know.
fn known_args(config: &TrellisConfig, knows: &dyn Fn(&str, &str) -> bool) -> Vec<String> {
    let mut menu = bemenu_args(config);
    if !knows(BEMENU, SINGLE_INSTANCE) {
        menu.retain(|arg| arg != SINGLE_INSTANCE);
    }
    menu
}

/// The arguments with which the launcher's menu asks for something else, with `prompt`.
#[must_use]
pub fn menu_args(config: &TrellisConfig, prompt: &str) -> Vec<String> {
    let mut args = known_args(config, &has_option);
    if let Some(at) = args.iter_mut().find(|arg| *arg == LAUNCHER_PROMPT) {
        prompt.clone_into(at);
    }
    args
}

fn terminal_fallback(terminal: &Terminal, missing: Vec<&'static str>) -> LauncherCommand {
    let look = Look {
        app_id: Some(FALLBACK_APP_ID),
        title: Some("Trellis Launcher"),
        size: Some((680, 440)),
    };
    let command = [APP_WRAPPER_PROGRAM, "--launcher"].map(str::to_owned);
    LauncherCommand {
        kind: LauncherKind::TerminalFallback { missing },
        argv: terminal.command(look, command),
    }
}

/// bemenu's arguments (without the program), themed from `[bar]`, `[theme]` and
/// `[launcher]`.
///
/// Every value is a fixed flag, a number, a color normalized to `#rrggbbaa`, the prompt, or
/// the bar font; the font is left out when [`shell_quote`] would refuse it.
#[must_use]
pub fn bemenu_args(config: &TrellisConfig) -> Vec<String> {
    let theme = config.theme.now();
    let bg = color_or(&theme.background, "#1c201dff");
    let fg = color_or(&theme.foreground, "#e6ebe4ff");
    let muted = color_or(&theme.muted, "#8f9b8eff");
    let accent = color_or(&theme.accent, "#7ea87bff");
    let urgent = color_or(&theme.urgent, "#d97757ff");
    let border = color_or(&theme.border_focused, "#7ea87bff");

    let mut args: Vec<String> = vec![
        "-i".to_owned(),
        "-l".to_owned(),
        config.launcher.lines.max(1).to_string(),
        "-p".to_owned(),
        LAUNCHER_PROMPT.to_owned(),
    ];
    let font = pango_font(&config.bar.font_family, config.bar.font_size_pt);
    if shell_quote(&font).is_some() {
        args.extend(["--fn".to_owned(), font]);
    }
    args.extend([
        "-H".to_owned(),
        config.bar.height_px.to_string(),
        "-n".to_owned(),
    ]);
    match config.launcher.position {
        LauncherPosition::Center => {
            args.extend([
                "-c".to_owned(),
                "-W".to_owned(),
                CENTER_WIDTH_FACTOR.to_owned(),
            ]);
        }
        LauncherPosition::Top => {}
        LauncherPosition::Bottom => args.push("-b".to_owned()),
    }
    if theme.border_px > 0 {
        args.extend([
            "-B".to_owned(),
            theme.border_px.to_string(),
            "--bdr".to_owned(),
            border,
        ]);
    }
    let colors: [(&str, &String); 18] = [
        ("--tb", &bg),
        ("--tf", &accent),
        ("--fb", &bg),
        ("--ff", &fg),
        ("--cb", &fg),
        ("--cf", &bg),
        ("--nb", &bg),
        ("--nf", &fg),
        ("--ab", &bg),
        ("--af", &fg),
        ("--hb", &accent),
        ("--hf", &bg),
        ("--sb", &muted),
        ("--sf", &bg),
        ("--fbb", &bg),
        ("--fbf", &urgent),
        ("--scb", &bg),
        ("--scf", &muted),
    ];
    for (flag, value) in colors {
        args.push(flag.to_owned());
        args.push(value.clone());
    }
    args.extend(
        [
            "--scrollbar",
            "autohide",
            "--counter",
            "always",
            SINGLE_INSTANCE,
        ]
        .into_iter()
        .map(str::to_owned),
    );
    args
}

/// A theme color as `#rrggbbaa` (the form bemenu reads), or `fallback` if `hex` is invalid.
fn color_or(hex: &str, fallback: &str) -> String {
    RgbaColor::parse_hex("theme", hex).map_or_else(
        |_| fallback.to_owned(),
        |c| format!("#{:02x}{:02x}{:02x}{:02x}", c.r, c.g, c.b, c.a),
    )
}

/// A Pango font description `"<family> <size>"` (`"monospace 11"`, `"Inter 10.5"`).
///
/// A non-finite or non-positive size becomes 11.
#[must_use]
pub fn pango_font(family: &str, size_pt: f32) -> String {
    let size = if size_pt.is_finite() && size_pt > 0.0 {
        size_pt
    } else {
        11.0
    };
    format!("{} {size}", family.trim())
}

/// Joins `program` and `args` into one line for `j4-dmenu-desktop --dmenu`, each word quoted
/// by [`shell_quote`]; `None` if any word would need characters it refuses.
#[must_use]
pub fn dmenu_command_line(program: &str, args: &[String]) -> Option<String> {
    let mut words = Vec::with_capacity(args.len().saturating_add(1));
    words.push(shell_quote(program)?);
    for arg in args {
        words.push(shell_quote(arg)?);
    }
    Some(words.join(" "))
}

/// Single-quotes `word` for any common shell, or refuses it.
///
/// Accepted only if every character is literal inside single quotes in `sh`, `bash`, `zsh`,
/// `fish` and `nu`: letters and digits (any script), space, and `#%+,-./:=@_`. Returns `None` for anything else (quotes, backslashes, `$`, backticks, `;`, `&`, `|`,
/// control characters, ...) and for an empty word.
#[must_use]
pub fn shell_quote(word: &str) -> Option<String> {
    let safe = |c: char| c.is_alphanumeric() || " #%+,-./:=@_".contains(c);
    (!word.is_empty() && word.chars().all(safe)).then(|| format!("'{word}'"))
}

/// Where `j4-dmenu-desktop` keeps its usage counts.
///
/// `$XDG_STATE_HOME/trellis/launcher-usage`, or `$HOME/.local/state/trellis/launcher-usage`.
/// Relative or empty values are ignored, as
/// the XDG Base Directory spec requires; `None` if neither is usable.
#[must_use]
pub fn usage_log_path(xdg_state_home: Option<&OsStr>, home: Option<&OsStr>) -> Option<PathBuf> {
    let absolute = |v: Option<&OsStr>| v.map(PathBuf::from).filter(|p| p.is_absolute());
    absolute(xdg_state_home)
        .or_else(|| absolute(home).map(|h| h.join(".local/state")))
        .map(|state| state.join("trellis").join("launcher-usage"))
}

static FALLBACK_WARNED: AtomicBool = AtomicBool::new(false);

/// `true` the first time it is called in this process, `false` afterwards, so a missing
/// `bemenu` is logged once instead of on every `Super+R`.
pub fn first_fallback_warning() -> bool {
    !FALLBACK_WARNED.swap(true, Ordering::Relaxed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use trellis_proto::config::LauncherConfig;

    fn all_present(_: &str) -> bool {
        true
    }

    /// With `foot` and current versions of the programs that `on_path` says are there.
    fn plan_with(
        config: &TrellisConfig,
        usage_log: Option<&Path>,
        sessions: bool,
        on_path: &dyn Fn(&str) -> bool,
    ) -> LauncherCommand {
        let tools = Tools {
            terminal: Terminal::new("foot"),
            on_path,
            knows: &|_, _| true,
        };
        plan_launcher(config, usage_log, sessions, &tools)
    }

    #[test]
    fn old_versions_get_only_options_they_have() {
        let cfg = TrellisConfig::default();
        let plan = |lacks: &str| {
            let tools = Tools {
                terminal: Terminal::new("kitty"),
                on_path: &|_| true,
                knows: &|_, option| option != lacks,
            };
            plan_launcher(&cfg, None, false, &tools)
        };
        let old_menu = plan(SINGLE_INSTANCE);
        assert_eq!(old_menu.kind, LauncherKind::Bemenu);
        assert!(!old_menu.argv.join(" ").contains(SINGLE_INSTANCE));
        assert!(plan("").argv.join(" ").contains(SINGLE_INSTANCE));
        // Without the newer j4-dmenu-desktop: Trellis' own, in the terminal that is there.
        let old_list = plan(TERM_MODE);
        let missing = vec![J4_DMENU_DESKTOP];
        assert_eq!(old_list.kind, LauncherKind::TerminalFallback { missing });
        assert_eq!(old_list.argv.first().map(String::as_str), Some("kitty"));
        assert!(
            old_list
                .argv
                .ends_with(&["--", "trellis-shell", "--launcher"].map(str::to_owned))
        );
    }

    #[test]
    fn a_program_is_asked_for_its_options() {
        assert!(has_option("ls", "--almost-all") && has_option("ls", "--color"));
        assert!(!has_option("ls", "--almost") && !has_option("ls", "--single-instance"));
        assert!(!has_option("no-such-program-here", "--help"));
    }

    /// The value following `flag` in `args`.
    fn flag_value<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
        args.iter()
            .position(|a| a == flag)
            .and_then(|i| args.get(i.saturating_add(1)))
            .map(String::as_str)
    }

    #[test]
    fn terminal_apps_run_in_sessions_when_those_are_enabled() {
        let cfg = TrellisConfig::default();
        let plan = plan_with(&cfg, None, true, &|_| true);
        assert_eq!(
            plan.argv.get(2..4),
            Some(
                &[
                    "--term=trellis-comp --run-in-terminal --title={name} -- {cmdline@}".to_owned(),
                    "--term-mode=custom".to_owned(),
                ][..]
            )
        );
        for plan in [
            plan_with(&cfg, None, false, &|_| true),
            plan_with(&cfg, None, true, &|p| p != RUNNER_PROGRAM),
        ] {
            assert!(
                plan.argv
                    .contains(&"--term=foot -T {name} -e {cmdline@}".to_owned())
            );
        }
    }

    #[test]
    fn default_theme_maps_to_exact_bemenu_flags() {
        let args = bemenu_args(&TrellisConfig::default());
        let expected: Vec<String> = [
            "-i",
            "-l",
            "12",
            "-p",
            "Run",
            "--fn",
            "sans-serif 11",
            "-H",
            "28",
            "-n",
            "-c",
            "-W",
            "0.4",
            "-B",
            "2",
            "--bdr",
            "#7ea87bff",
            "--tb",
            "#1c201dff",
            "--tf",
            "#7ea87bff",
            "--fb",
            "#1c201dff",
            "--ff",
            "#e6ebe4ff",
            "--cb",
            "#e6ebe4ff",
            "--cf",
            "#1c201dff",
            "--nb",
            "#1c201dff",
            "--nf",
            "#e6ebe4ff",
            "--ab",
            "#1c201dff",
            "--af",
            "#e6ebe4ff",
            "--hb",
            "#7ea87bff",
            "--hf",
            "#1c201dff",
            "--sb",
            "#8f9b8eff",
            "--sf",
            "#1c201dff",
            "--fbb",
            "#1c201dff",
            "--fbf",
            "#d97757ff",
            "--scb",
            "#1c201dff",
            "--scf",
            "#8f9b8eff",
            "--scrollbar",
            "autohide",
            "--counter",
            "always",
            SINGLE_INSTANCE,
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        assert_eq!(args, expected);
    }

    #[test]
    fn theme_bar_and_launcher_settings_flow_into_the_flags() {
        let mut cfg = TrellisConfig::default();
        cfg.theme.background = "#102030".to_owned();
        cfg.theme.accent = "#AABBCC80".to_owned();
        cfg.theme.border_focused = "#010203".to_owned();
        cfg.theme.border_px = 5;
        cfg.bar.font_family = "JetBrains Mono".to_owned();
        cfg.bar.font_size_pt = 10.5;
        cfg.bar.height_px = 40;
        cfg.launcher.lines = 3;
        let args = bemenu_args(&cfg);
        assert_eq!(flag_value(&args, "--nb"), Some("#102030ff"));
        assert_eq!(flag_value(&args, "--tb"), Some("#102030ff"));
        assert_eq!(flag_value(&args, "--hb"), Some("#aabbcc80"));
        assert_eq!(flag_value(&args, "--tf"), Some("#aabbcc80"));
        assert_eq!(flag_value(&args, "--hf"), Some("#102030ff"));
        assert_eq!(flag_value(&args, "--bdr"), Some("#010203ff"));
        assert_eq!(flag_value(&args, "-B"), Some("5"));
        assert_eq!(flag_value(&args, "--fn"), Some("JetBrains Mono 10.5"));
        assert_eq!(flag_value(&args, "-H"), Some("40"));
        assert_eq!(flag_value(&args, "-l"), Some("3"));

        cfg.theme.border_px = 0;
        let borderless = bemenu_args(&cfg);
        assert!(!borderless.iter().any(|a| a == "-B" || a == "--bdr"));
    }

    #[test]
    fn position_picks_center_top_or_bottom() {
        let mut cfg = TrellisConfig::default();
        let has = |args: &[String], flag: &str| args.iter().any(|a| a == flag);
        let center = bemenu_args(&cfg);
        assert!(has(&center, "-c") && has(&center, "-W") && !has(&center, "-b"));
        cfg.launcher.position = LauncherPosition::Top;
        let top = bemenu_args(&cfg);
        assert!(!has(&top, "-c") && !has(&top, "-W") && !has(&top, "-b") && has(&top, "-n"));
        cfg.launcher.position = LauncherPosition::Bottom;
        let bottom = bemenu_args(&cfg);
        assert!(has(&bottom, "-b") && has(&bottom, "-n") && !has(&bottom, "-c"));
    }

    #[test]
    fn the_users_current_theme_gives_the_documented_default_command() {
        // `~/.config/trellis/trellis.toml` on the dev machine (2026-12-23): default palette,
        // bar font `monospace` 11 pt, bar height 28.
        let mut cfg = TrellisConfig::default();
        cfg.bar.font_family = "monospace".to_owned();
        let usage = PathBuf::from("/home/u/.local/state/trellis/launcher-usage");
        let plan = plan_with(&cfg, Some(&usage), false, &all_present);
        assert_eq!(plan.kind, LauncherKind::Bemenu);
        assert_eq!(
            plan.argv,
            vec![
                "j4-dmenu-desktop".to_owned(),
                "--dmenu='bemenu' '-i' '-l' '12' '-p' 'Run' '--fn' 'monospace 11' '-H' '28' \
                 '-n' '-c' '-W' '0.4' '-B' '2' '--bdr' '#7ea87bff' '--tb' '#1c201dff' \
                 '--tf' '#7ea87bff' '--fb' '#1c201dff' '--ff' '#e6ebe4ff' '--cb' '#e6ebe4ff' \
                 '--cf' '#1c201dff' '--nb' '#1c201dff' '--nf' '#e6ebe4ff' '--ab' '#1c201dff' \
                 '--af' '#e6ebe4ff' '--hb' '#7ea87bff' '--hf' '#1c201dff' '--sb' '#8f9b8eff' \
                 '--sf' '#1c201dff' '--fbb' '#1c201dff' '--fbf' '#d97757ff' '--scb' \
                 '#1c201dff' '--scf' '#8f9b8eff' '--scrollbar' 'autohide' '--counter' \
                 'always' '--single-instance'"
                    .to_owned(),
                "--term=foot -T {name} -e {cmdline@}".to_owned(),
                "--term-mode=custom".to_owned(),
                "--no-generic".to_owned(),
                "--case-insensitive".to_owned(),
                "--usage-log=/home/u/.local/state/trellis/launcher-usage".to_owned(),
                "--prune-bad-usage-log-entries".to_owned(),
                "--wrapper=trellis-shell --exec-app".to_owned(),
            ]
        );
    }

    #[test]
    fn custom_command_passes_through_untouched_even_without_bemenu() {
        let argv: Vec<String> = ["fuzzel", "--prompt", "run; $(rm -rf ~) '"]
            .into_iter()
            .map(str::to_owned)
            .collect();
        let cfg = TrellisConfig {
            launcher: LauncherConfig {
                command: Some(argv.clone()),
                ..LauncherConfig::default()
            },
            ..TrellisConfig::default()
        };
        let plan = plan_with(&cfg, None, false, &|_| false);
        assert_eq!(plan.kind, LauncherKind::Custom);
        assert_eq!(plan.argv, argv);
    }

    #[test]
    fn an_empty_custom_command_means_the_default_launcher() {
        let cfg = TrellisConfig {
            launcher: LauncherConfig {
                command: Some(Vec::new()),
                ..LauncherConfig::default()
            },
            ..TrellisConfig::default()
        };
        assert_eq!(
            plan_with(&cfg, None, false, &all_present).kind,
            LauncherKind::Bemenu
        );
    }

    #[test]
    fn missing_tools_fall_back_to_the_terminal_launcher() {
        let cfg = TrellisConfig::default();
        let fallback_argv: Vec<String> = [
            "foot",
            "-a",
            "trellis-launcher",
            "-T",
            "Trellis Launcher",
            "-w",
            "680x440",
            "-e",
            "trellis-shell",
            "--launcher",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        for (absent, missing) in [
            (vec![BEMENU], vec![BEMENU]),
            (vec![J4_DMENU_DESKTOP], vec![J4_DMENU_DESKTOP]),
            (
                vec![J4_DMENU_DESKTOP, BEMENU],
                vec![J4_DMENU_DESKTOP, BEMENU],
            ),
        ] {
            let plan = plan_with(&cfg, None, false, &|p| !absent.contains(&p));
            assert_eq!(plan.kind, LauncherKind::TerminalFallback { missing });
            assert_eq!(plan.argv, fallback_argv);
        }
    }

    #[test]
    fn optional_pieces_are_left_out_when_unavailable() {
        let cfg = TrellisConfig::default();
        let plan = plan_with(&cfg, None, false, &|p| p != APP_WRAPPER_PROGRAM);
        assert_eq!(plan.kind, LauncherKind::Bemenu);
        assert!(!plan.argv.iter().any(|a| a.starts_with("--wrapper")));
        assert!(!plan.argv.iter().any(|a| a.starts_with("--usage-log")));
        assert!(
            !plan
                .argv
                .iter()
                .any(|a| a == "--prune-bad-usage-log-entries")
        );
    }

    #[test]
    fn shell_quote_accepts_only_literal_safe_words() {
        assert_eq!(
            shell_quote("monospace 11").as_deref(),
            Some("'monospace 11'")
        );
        assert_eq!(shell_quote("#1c201dff").as_deref(), Some("'#1c201dff'"));
        assert_eq!(
            shell_quote("Noto Sans CJK 文泉驿 9.5").as_deref(),
            Some("'Noto Sans CJK 文泉驿 9.5'")
        );
        assert_eq!(
            shell_quote("/usr/bin/bemenu").as_deref(),
            Some("'/usr/bin/bemenu'")
        );
        for bad in [
            "", "it's", "a\\b", "$HOME", "`id`", "$(id)", "a;b", "a&b", "a|b", "a>b", "a<b",
            "a\nb", "a\tb", "a\"b", "a*b", "a?b", "a~b", "a!b", "(a)", "{a}", "[a]", "a\0b",
            "a\u{1b}b",
        ] {
            assert_eq!(shell_quote(bad), None, "accepted {bad:?}");
        }
    }

    #[test]
    fn hostile_font_names_never_reach_the_shell_line() {
        for family in ["Evil'; rm -rf ~; '", "$(touch /tmp/x)", "a`id`b", "Mono\\"] {
            let mut cfg = TrellisConfig::default();
            cfg.bar.font_family = family.to_owned();
            let args = bemenu_args(&cfg);
            assert!(!args.iter().any(|a| a == "--fn"), "{family:?} kept");
            let plan = plan_with(&cfg, None, false, &all_present);
            assert_eq!(plan.kind, LauncherKind::Bemenu);
            let dmenu = plan.argv.get(1).map(String::as_str).unwrap_or_default();
            assert!(!dmenu.contains(family), "{dmenu}");
            // Every word is one single-quoted literal: no quote inside any word.
            let body = dmenu.trim_start_matches("--dmenu=");
            for word in body.split("' '") {
                assert!(!word.trim_matches('\'').contains('\''), "{word}");
            }
        }
    }

    #[test]
    fn dmenu_command_line_quotes_every_word_or_gives_up() {
        let args = vec!["-p".to_owned(), "Run now".to_owned()];
        assert_eq!(
            dmenu_command_line("bemenu", &args).as_deref(),
            Some("'bemenu' '-p' 'Run now'")
        );
        assert_eq!(dmenu_command_line("bemenu", &["it's".to_owned()]), None);
        assert_eq!(dmenu_command_line("be;menu", &[]), None);
    }

    #[test]
    fn pango_font_formats_sizes_plainly() {
        assert_eq!(pango_font("monospace", 11.0), "monospace 11");
        assert_eq!(pango_font(" Inter ", 10.5), "Inter 10.5");
        assert_eq!(pango_font("Inter", f32::NAN), "Inter 11");
        assert_eq!(pango_font("Inter", 0.0), "Inter 11");
        assert_eq!(pango_font("Inter", -3.0), "Inter 11");
    }

    #[test]
    fn invalid_theme_colors_fall_back_to_the_default_palette() {
        let mut cfg = TrellisConfig::default();
        cfg.theme.background = "not-a-color".to_owned();
        let args = bemenu_args(&cfg);
        assert_eq!(flag_value(&args, "--nb"), Some("#1c201dff"));
    }

    #[test]
    fn usage_log_prefers_xdg_state_home_and_ignores_relative_paths() {
        assert_eq!(
            usage_log_path(Some(OsStr::new("/st")), Some(OsStr::new("/home/u"))),
            Some(PathBuf::from("/st/trellis/launcher-usage"))
        );
        assert_eq!(
            usage_log_path(None, Some(OsStr::new("/home/u"))),
            Some(PathBuf::from("/home/u/.local/state/trellis/launcher-usage"))
        );
        assert_eq!(
            usage_log_path(Some(OsStr::new("relative")), Some(OsStr::new("/home/u"))),
            Some(PathBuf::from("/home/u/.local/state/trellis/launcher-usage"))
        );
        assert_eq!(
            usage_log_path(Some(OsStr::new("")), Some(OsStr::new(""))),
            None
        );
        assert_eq!(usage_log_path(None, None), None);
    }

    #[test]
    fn fallback_warning_fires_once() {
        // Nothing else in this crate's unit tests touches the process-wide flag.
        assert!(first_fallback_warning());
        assert!(!first_fallback_warning());
        assert!(!first_fallback_warning());
    }
}
