//! Keeps a reload from silently ending programs.
//!
//! A reload restarts the compositor, so every terminal window closes. Terminals showing a
//! Trellis shpool session come back with everything still running. Any other terminal ends
//! what runs in it: Trellis can only open an empty one in its place. It must not run the
//! command again either, since that could repeat something harmful (`foot -e ./deploy.sh`).
//! So before a reload:
//! - [`running_programs`] finds what would end, from the process tree below each such
//!   terminal. A shell waiting at its prompt is no loss; neither are clients of programs that
//!   keep running on their own (`tmux`, `shpool`, ...).
//! - [`ReloadGate`] refuses the reload if there is anything, and the user is told what.
//!   `trellis-reload --force` skips the check. Pressing `Super+Ctrl+R` again within
//!   [`CONFIRM_WINDOW`] always reloads, so the chord works even when nothing can be displayed.
//! - [`write_reply`] tells the waiting `trellis-reload` script the outcome.
//!
//! ## Research notes (Rule #5)
//! `kitty` (`confirm_os_window_close`, with shell integration), `GNOME Terminal` and `Konsole`
//! ask before closing a window in which something other than the shell runs, and compare the
//! terminal's foreground process with its shell. Here background and stopped jobs count too,
//! because a reload ends those as well. No code was taken from them.

use std::io::Write as _;
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// How long after a refusal a second `Super+Ctrl+R` reloads anyway.
pub const CONFIRM_WINDOW: Duration = Duration::from_secs(10);

/// Deepest process tree level inspected below a terminal.
const MAX_DEPTH: usize = 8;

/// Most processes inspected below one terminal.
const MAX_PROCESSES: usize = 256;

/// Longest program name shown.
const MAX_NAME_CHARS: usize = 40;

/// A process and its children, as [`running_programs`] judges them.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ProcessNode {
    /// Its command line (empty for a zombie).
    pub argv: Vec<String>,
    /// Its child processes.
    pub children: Vec<Self>,
}

/// The file name of a program path, without a login shell's leading `-`.
fn base_name(program: &str) -> &str {
    let name = Path::new(program).file_name().and_then(|n| n.to_str());
    name.unwrap_or(program).trim_start_matches('-')
}

/// Whether `program` is a terminal emulator.
#[must_use]
pub fn is_terminal_program(program: &str) -> bool {
    matches!(
        base_name(program),
        "foot"
            | "footclient"
            | "kitty"
            | "alacritty"
            | "wezterm"
            | "wezterm-gui"
            | "ghostty"
            | "konsole"
            | "gnome-terminal-server"
            | "kgx"
            | "ptyxis"
            | "xfce4-terminal"
            | "xterm"
            | "urxvt"
            | "st"
            | "rio"
            | "contour"
    )
}

/// The command line with which to relaunch a window's program after a reload: a terminal comes
/// back empty, never running the command it was given again.
#[must_use]
pub fn relaunch_argv(mut argv: Vec<String>) -> Vec<String> {
    if argv.first().is_some_and(|p| is_terminal_program(p)) {
        argv.truncate(1);
    }
    argv
}

/// What a shell is doing, from its arguments.
enum ShellUse<'a> {
    /// Reading commands from the user.
    Interactive,
    /// Running a script or a `-c` command.
    Running(&'a str),
}

/// `None` if `argv` is not a shell.
fn shell_use(argv: &[String]) -> Option<ShellUse<'_>> {
    let name = base_name(argv.first()?);
    if !matches!(
        name,
        "sh" | "bash"
            | "zsh"
            | "fish"
            | "dash"
            | "ksh"
            | "mksh"
            | "ash"
            | "tcsh"
            | "csh"
            | "nu"
            | "elvish"
            | "xonsh"
    ) {
        return None;
    }
    let mut rest = argv.iter().skip(1);
    while let Some(arg) = rest.next() {
        match arg.as_str() {
            // Options with a value, which is not a script.
            "--rcfile" | "--init-file" | "-C" | "--init-command" | "-o" | "+o" | "-O" => {
                let _ = rest.next();
            }
            "--command" => return Some(ShellUse::Running(name)),
            long if long.starts_with("--") => {}
            short if short.starts_with(['-', '+']) => {
                if short.contains('c') {
                    return Some(ShellUse::Running(name));
                }
            }
            script => return Some(ShellUse::Running(base_name(script))),
        }
    }
    Some(ShellUse::Interactive)
}

/// Programs that would end if the terminal `terminal` (its program) with these child processes
/// were closed: everything but idle shells.
#[must_use]
pub fn running_programs(terminal: &str, children: &[ProcessNode]) -> Vec<String> {
    let mut found = Vec::new();
    for child in children {
        let Some(program) = child.argv.first() else {
            continue; // A zombie.
        };
        let name = base_name(program);
        let harmless = matches!(
            name,
            // Clients: their sessions run in a server of their own.
            "shpool" | "tmux" | "screen" | "zellij" | "dtach" | "abduco"
            // The program asking for this very reload.
            | "trellis-reload"
        )
            // A helper some shell prompts keep running.
            || name.starts_with("gitstatusd");
        if harmless {
            continue;
        }
        match shell_use(&child.argv) {
            Some(ShellUse::Running("trellis-reload")) => {}
            Some(ShellUse::Running(what)) => found.push(what.to_owned()),
            Some(ShellUse::Interactive) => {
                found.extend(running_programs(terminal, &child.children));
            }
            // Some terminals put a helper of their own between themselves and the shell.
            None if name == base_name(terminal) => {
                found.extend(running_programs(terminal, &child.children));
            }
            None => found.push(name.to_owned()),
        }
    }
    found
}

/// `text` fit for a terminal or a notification: no control characters, and short.
pub(crate) fn printable(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_control())
        .take(MAX_NAME_CHARS)
        .collect()
}

/// One line naming what would be lost in a terminal on the tags `tag_mask`.
#[must_use]
pub fn describe_loss(program: &str, tag_mask: u16) -> String {
    let tag = tag_mask.trailing_zeros().saturating_add(1);
    format!("{} (in a terminal on tag {tag})", printable(program))
}

/// The processes below `pid`, from `/proc`.
#[must_use]
pub fn child_processes(pid: i32) -> Vec<ProcessNode> {
    let mut left = MAX_PROCESSES;
    read_children(pid, MAX_DEPTH, &mut left)
}

fn read_children(pid: i32, depth: usize, left: &mut usize) -> Vec<ProcessNode> {
    let Some(depth) = depth.checked_sub(1) else {
        return Vec::new();
    };
    // Children are listed under the thread that started them.
    let Ok(threads) = std::fs::read_dir(format!("/proc/{pid}/task")) else {
        return Vec::new();
    };
    let mut nodes = Vec::new();
    for thread in threads.flatten() {
        let list = std::fs::read_to_string(thread.path().join("children")).unwrap_or_default();
        for child in list
            .split_whitespace()
            .filter_map(|c| c.parse::<i32>().ok())
        {
            let Some(rest) = left.checked_sub(1) else {
                return nodes;
            };
            *left = rest;
            let cmdline = std::fs::read(format!("/proc/{child}/cmdline")).unwrap_or_default();
            nodes.push(ProcessNode {
                argv: cmdline
                    .split(|b| *b == 0)
                    .filter(|a| !a.is_empty())
                    .map(|a| String::from_utf8_lossy(a).into_owned())
                    .collect(),
                children: read_children(child, depth, left),
            });
        }
    }
    nodes
}

/// Who asked for a reload.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReloadRequest {
    /// `Super+Ctrl+R`.
    Chord,
    /// `trellis-reload`.
    Script {
        /// `--force`: reload whatever would be lost.
        force: bool,
    },
}

/// Decides whether a requested reload may go ahead.
#[derive(Debug, Default)]
pub struct ReloadGate {
    refused_at: Option<Instant>,
}

impl ReloadGate {
    /// Whether to reload now although the programs `losses` would end. After a refusal, the
    /// chord within [`CONFIRM_WINDOW`] is always allowed.
    pub fn allows(&mut self, request: ReloadRequest, losses: &[String], now: Instant) -> bool {
        let confirmed = request == ReloadRequest::Chord
            && self
                .refused_at
                .is_some_and(|t| now.saturating_duration_since(t) <= CONFIRM_WINDOW);
        let forced = request == ReloadRequest::Script { force: true };
        let allowed = losses.is_empty() || confirmed || forced;
        self.refused_at = (!allowed).then_some(now);
        allowed
    }
}

/// The notification shown when a reload is refused: `(summary, body)`. The body escapes the
/// markup characters notification servers interpret.
#[must_use]
pub fn refusal_notice(losses: &[String]) -> (String, String) {
    let lines = losses.join("\n");
    let lines = lines
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    (
        "Reload would end running programs".to_owned(),
        format!(
            "{lines}\nPress Super+Ctrl+R again within {} seconds to reload anyway.",
            CONFIRM_WINDOW.as_secs()
        ),
    )
}

/// The answer to `trellis-reload`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReloadReply<'a> {
    /// The reload starts now.
    Reloading,
    /// These programs would end.
    Refused(&'a [String]),
    /// The session is locked.
    Locked,
}

/// The reply's file name.
const REPLY_FILE: &str = "reload.reply";

/// The whole reply when a reload begins.
const RELOADING: &str = "reloading\n";

/// Where the reply to `trellis-reload` is written.
#[must_use]
pub fn reply_path(runtime_dir: &Path) -> PathBuf {
    runtime_dir.join("trellis").join(REPLY_FILE)
}

/// How long ago the compositor agreed to reload, by the reply in `folder` (that of
/// [`reply_path`]). Zero without such a reply, or if it is too old to be about this reload.
#[must_use]
pub fn reloading_for(folder: &Path) -> Duration {
    /// Closing browsers and sessions takes a few seconds, on a busy computer longer.
    const LONGEST: Duration = Duration::from_secs(60);
    let path = folder.join(REPLY_FILE);
    if !std::fs::read_to_string(&path).is_ok_and(|text| text == RELOADING) {
        return Duration::ZERO;
    }
    std::fs::metadata(&path)
        .and_then(|meta| meta.modified())
        .ok()
        .and_then(|at| at.elapsed().ok())
        .filter(|took| *took <= LONGEST)
        .unwrap_or_default()
}

/// Writes `reply` for the script: one word on the first line, then one line per program.
///
/// # Errors
/// Returns the I/O error if the private file cannot be written.
pub fn write_reply(runtime_dir: &Path, reply: ReloadReply<'_>) -> std::io::Result<()> {
    let path = reply_path(runtime_dir);
    if let Some(parent) = path.parent() {
        trellis_proto::runtime_paths::ensure_private_dir(parent)?;
    }
    let text = match reply {
        ReloadReply::Reloading => RELOADING.to_owned(),
        ReloadReply::Locked => "locked\n".to_owned(),
        ReloadReply::Refused(losses) => format!("refused\n{}\n", losses.join("\n")),
    };
    let tmp = path.with_extension(format!("tmp.{}", std::process::id()));
    let _ = std::fs::remove_file(&tmp);
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)?
        .write_all(text.as_bytes())?;
    std::fs::rename(&tmp, &path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(argv: &[&str], children: Vec<ProcessNode>) -> ProcessNode {
        ProcessNode {
            argv: argv.iter().map(|a| (*a).to_owned()).collect(),
            children,
        }
    }

    fn lost(children: &[ProcessNode]) -> Vec<String> {
        running_programs("/usr/bin/foot", children)
    }

    #[test]
    fn the_reply_tells_how_long_a_reload_has_been_going() -> std::io::Result<()> {
        let dir = std::env::temp_dir().join(format!("trellis-reloading-{}", std::process::id()));
        let folder = dir.join("trellis");
        assert_eq!(reloading_for(&folder), Duration::ZERO, "no reply");
        let aged = |reply, secs| -> std::io::Result<Duration> {
            write_reply(&dir, reply)?;
            let at = std::time::SystemTime::now() - Duration::from_secs(secs);
            std::fs::File::open(reply_path(&dir))?.set_modified(at)?;
            Ok(reloading_for(&folder))
        };
        let took = aged(ReloadReply::Reloading, 5)?;
        assert!(took >= Duration::from_secs(5) && took < Duration::from_secs(30));
        assert_eq!(aged(ReloadReply::Reloading, 600)?, Duration::ZERO, "old");
        assert_eq!(aged(ReloadReply::Locked, 5)?, Duration::ZERO);
        assert_eq!(aged(ReloadReply::Refused(&[]), 5)?, Duration::ZERO);
        std::fs::remove_dir_all(&dir)
    }

    #[test]
    fn idle_shells_and_detachable_clients_are_no_loss() {
        for argv in [
            &["-zsh"][..],
            &["/usr/bin/bash", "-i"],
            &["bash", "--rcfile", "/etc/rc"],
            &["fish", "-l", "-C", "clear"],
            &["tmux", "attach"],
            &["shpool", "attach", "mine"],
            &[],
        ] {
            assert!(lost(&[node(argv, vec![])]).is_empty(), "{argv:?}");
        }
        assert_eq!(lost(&[]), Vec::<String>::new());
        let nested = node(
            &["zsh"],
            vec![
                node(&["gitstatusd-linux-x86_64", "-s"], vec![]),
                node(&["bash"], vec![]),
            ],
        );
        assert_eq!(lost(&[nested]), Vec::<String>::new());
        // Typing `trellis-reload` in the terminal must not itself prevent the reload.
        let asking = node(
            &["bash"],
            vec![node(&["/bin/sh", "/usr/bin/trellis-reload"], vec![])],
        );
        assert_eq!(lost(&[asking]), Vec::<String>::new());
    }

    #[test]
    fn anything_running_is_a_loss_and_is_named() {
        assert_eq!(lost(&[node(&["btop"], vec![])]), ["btop"]);
        assert_eq!(
            lost(&[node(&["sh", "-e", "/home/z/deploy.sh", "prod"], vec![])]),
            ["deploy.sh"]
        );
        assert_eq!(lost(&[node(&["bash", "-lc", "make"], vec![])]), ["bash"]);
        // Foreground, background and nested jobs of an interactive shell.
        let busy = node(
            &["-bash"],
            vec![
                node(&["/usr/bin/vim", "x"], vec![]),
                node(&["zsh"], vec![node(&["cargo", "build"], vec![])]),
            ],
        );
        assert_eq!(lost(&[busy]), ["vim", "cargo"]);
        // A terminal's own helper process hides nothing.
        let helper = node(&["foot"], vec![node(&["htop"], vec![])]);
        assert_eq!(lost(&[helper]), ["htop"]);
    }

    #[test]
    fn a_terminals_command_is_never_run_again() {
        let argv = |a: &[&str]| a.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        assert_eq!(
            relaunch_argv(argv(&["/usr/bin/foot", "-a", "x", "-e", "./deploy.sh"])),
            ["/usr/bin/foot"]
        );
        let app = argv(&["firefox", "--new-window"]);
        assert_eq!(relaunch_argv(app.clone()), app);
    }

    #[test]
    fn a_refused_reload_can_always_be_forced() {
        let losses = vec![describe_loss("btop\n\u{1b}[2J", 0b10)];
        assert_eq!(losses, ["btop[2J (in a terminal on tag 2)"]);
        let t0 = Instant::now();
        let script = |force| ReloadRequest::Script { force };
        let mut gate = ReloadGate::default();
        assert!(gate.allows(ReloadRequest::Chord, &[], t0));
        assert!(gate.allows(script(false), &[], t0));
        assert!(gate.allows(script(true), &losses, t0));

        assert!(!gate.allows(ReloadRequest::Chord, &losses, t0));
        assert!(gate.allows(ReloadRequest::Chord, &losses, t0 + CONFIRM_WINDOW));
        // The confirmation counts once, and only for a while.
        assert!(!gate.allows(ReloadRequest::Chord, &losses, t0 + CONFIRM_WINDOW));
        let late = t0 + CONFIRM_WINDOW * 3;
        assert!(!gate.allows(ReloadRequest::Chord, &losses, late));
        // The script has `--force` for that; asking twice is not enough.
        assert!(!gate.allows(script(false), &losses, late));
        assert!(!gate.allows(script(false), &losses, late));
        assert!(gate.allows(ReloadRequest::Chord, &losses, late));
    }

    #[test]
    fn the_notice_names_the_programs_and_the_way_out() {
        let (_, body) = refusal_notice(&["<b>x".to_owned(), "btop".to_owned()]);
        assert_eq!(
            body,
            "&lt;b&gt;x\nbtop\nPress Super+Ctrl+R again within 10 seconds to reload anyway."
        );
    }

    #[test]
    fn child_processes_are_read_with_their_arguments() -> std::io::Result<()> {
        let mut child = std::process::Command::new("sleep").arg("30").spawn()?;
        let pid = i32::try_from(std::process::id()).unwrap_or(0);
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut seen = false;
        while !seen && Instant::now() < deadline {
            seen = child_processes(pid)
                .iter()
                .any(|c| c.argv == ["sleep", "30"]);
        }
        child.kill()?;
        child.wait()?;
        assert!(seen);
        Ok(())
    }
}
