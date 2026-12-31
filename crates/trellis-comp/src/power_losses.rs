//! What a restart, a shutdown or a logout would close, for the power menu's question.
//!
//! The compositor's thread collects [`OpenWindow`]s (cheap facts about each window's process);
//! [`losses`] then reads desktop entries and `/proc` on a worker thread.
//!
//! | | Restart, shut down | Log out |
//! | :--- | :--- | :--- |
//! | A program with a window | closed | closed |
//! | A terminal at an idle prompt | not mentioned | not mentioned |
//! | A program in an ordinary terminal | closed | closed |
//! | A program in a terminal whose shell lives in `shpool` | closed | kept, if `keep_terminals_on_logout` is on and the user lingers; otherwise closed |
//!
//! `shpool` keeps a shell alive while the compositor restarts, so such programs outlive a reload.
//! They are ordinary processes, though: no restart of the machine leaves them running, and
//! without lingering `systemd` ends them with the last login.
//!
//! The programs in such a terminal are not its children; they belong to the `shpool` daemon,
//! which puts the session's name into their environment (`SHPOOL_SESSION_NAME`). That is how
//! they are found here.
//!
//! Only programs with a window or in a terminal are named. Something that runs without either
//! (a server, a player in the tray) is closed as well and not listed; the menu says so.
//!
//! Research (Rule #5): `kitty`, `GNOME Terminal` and `Konsole` as in [`crate::reload_guard`],
//! whose rules for what counts as a running program are used here unchanged.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;

use trellis_proto::desktop_apps::{application_dirs, find_app};
use trellis_proto::power_menu::PowerAction;

use crate::reload_guard::{
    ProcessNode, child_processes, describe_loss, is_terminal_program, printable, running_programs,
};

/// Most lines shown for each kind; the rest is counted. Two full lists still fit a small screen.
const MAX_LINES: usize = 6;

/// The variable `shpool` sets in the shells it starts.
const SESSION_VARIABLE: &[u8] = b"SHPOOL_SESSION_NAME=";

/// One window, as far as closing it matters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenWindow {
    /// Its `app_id` or X11 class.
    pub app_id: String,
    /// Its process, if known.
    pub pid: Option<i32>,
    /// The tags it is on.
    pub tag_mask: u16,
    /// The `shpool` session shown in it.
    pub session: Option<String>,
}

/// What the question names.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Losses {
    /// Programs that end, one line each.
    pub closes: Vec<String>,
    /// Programs that keep running until the next login.
    pub keeps: Vec<String>,
}

/// Where [`losses`] looks things up; tests replace it.
pub trait Lookup {
    /// The program a process runs.
    fn program(&self, pid: i32) -> Option<String>;
    /// The processes below a process.
    fn children(&self, pid: i32) -> Vec<ProcessNode>;
    /// The topmost processes of each of these `shpool` sessions.
    fn sessions(&self, names: &HashSet<String>) -> HashMap<String, Vec<ProcessNode>>;
    /// The name an application goes by.
    fn app_name(&self, app_id: &str) -> Option<String>;
}

/// The running system.
#[derive(Debug)]
pub struct System {
    dirs: Vec<PathBuf>,
}

impl Default for System {
    fn default() -> Self {
        Self {
            dirs: application_dirs(),
        }
    }
}

impl Lookup for System {
    fn program(&self, pid: i32) -> Option<String> {
        crate::reload::resolve_client_cmdline(pid)?
            .into_iter()
            .next()
    }

    fn children(&self, pid: i32) -> Vec<ProcessNode> {
        child_processes(pid)
    }

    fn sessions(&self, names: &HashSet<String>) -> HashMap<String, Vec<ProcessNode>> {
        if names.is_empty() {
            return HashMap::new();
        }
        session_processes(names)
    }

    fn app_name(&self, app_id: &str) -> Option<String> {
        find_app(&self.dirs, app_id).map(|app| app.name)
    }
}

/// The session name in a process's environment block.
fn session_in_environ(environ: &[u8]) -> Option<String> {
    environ
        .split(|byte| *byte == 0)
        .find_map(|entry| entry.strip_prefix(SESSION_VARIABLE))
        .map(|name| String::from_utf8_lossy(name).into_owned())
}

/// The parent in a `/proc/<pid>/stat` line. The program name before it may contain anything.
fn parent_in_stat(stat: &str) -> Option<i32> {
    let (_, after_name) = stat.rsplit_once(')')?;
    after_name.split_whitespace().nth(1)?.parse().ok()
}

/// The folder that the shell of the `shpool` session `name` is in.
pub(crate) fn session_folder(name: &str) -> Option<PathBuf> {
    let shells = session_tops(&HashSet::from([name.to_owned()]));
    let shell = shells.into_iter().map(|(pid, _)| pid).min()?;
    crate::reload::resolve_direct_cwd(shell)
}

/// The topmost processes of these `shpool` sessions, each with its session.
fn session_tops(names: &HashSet<String>) -> Vec<(i32, String)> {
    // Other users' processes are unreadable and skipped by that.
    let mut members: HashMap<i32, String> = HashMap::new();
    for entry in std::fs::read_dir("/proc").into_iter().flatten().flatten() {
        let Some(pid) = entry.file_name().to_str().and_then(|n| n.parse().ok()) else {
            continue;
        };
        if let Ok(environ) = std::fs::read(entry.path().join("environ"))
            && let Some(name) = session_in_environ(&environ)
            && names.contains(&name)
        {
            members.insert(pid, name);
        }
    }
    let is_top = |pid: &i32, name: &String| {
        let parent = std::fs::read_to_string(format!("/proc/{pid}/stat"))
            .ok()
            .and_then(|stat| parent_in_stat(&stat));
        // Otherwise it is found again below its parent.
        parent.is_none_or(|parent| members.get(&parent) != Some(name))
    };
    let tops = members.iter().filter(|(pid, name)| is_top(pid, name));
    tops.map(|(pid, name)| (*pid, name.clone())).collect()
}

fn session_processes(names: &HashSet<String>) -> HashMap<String, Vec<ProcessNode>> {
    let mut found: HashMap<String, Vec<ProcessNode>> = HashMap::new();
    for (pid, name) in session_tops(names) {
        let cmdline = std::fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
        found.entry(name).or_default().push(ProcessNode {
            argv: cmdline
                .split(|byte| *byte == 0)
                .filter(|arg| !arg.is_empty())
                .map(|arg| String::from_utf8_lossy(arg).into_owned())
                .collect(),
            children: child_processes(pid),
        });
    }
    found
}

/// What `action` closes and keeps, given the open `windows`. `sessions_stay` is whether `shpool`
/// sessions outlive a logout.
#[must_use]
pub fn losses(
    action: PowerAction,
    windows: &[OpenWindow],
    sessions_stay: bool,
    system: &impl Lookup,
) -> Losses {
    let mut found = Losses::default();
    if !action.ends_programs() {
        return found;
    }
    let names: HashSet<String> = windows.iter().filter_map(|w| w.session.clone()).collect();
    let mut sessions = system.sessions(&names);
    let mut apps: BTreeMap<String, usize> = BTreeMap::new();
    let mut terminals_seen = HashSet::new();
    for window in windows {
        let lines = |programs: Vec<String>| {
            programs
                .into_iter()
                .map(|name| describe_loss(&name, window.tag_mask))
        };
        if let Some(name) = &window.session {
            let running = running_programs("", &sessions.remove(name).unwrap_or_default());
            if sessions_stay && action == PowerAction::LogOut {
                found.keeps.extend(lines(running));
            } else {
                found.closes.extend(lines(running));
            }
            continue;
        }
        let program = window.pid.and_then(|pid| system.program(pid));
        let terminal = [program.as_deref(), Some(window.app_id.as_str())]
            .into_iter()
            .flatten()
            .find(|name| is_terminal_program(name));
        if let (Some(terminal), Some(pid)) = (terminal, window.pid) {
            // One process can show several terminal windows.
            if terminals_seen.insert(pid) {
                let running = running_programs(terminal, &system.children(pid));
                found.closes.extend(lines(running));
            }
            continue;
        }
        *apps.entry(app_label(window, system)).or_default() += 1;
    }
    let apps = apps.into_iter().map(|(name, count)| {
        if count == 1 {
            name
        } else {
            format!("{name} ({count} windows)")
        }
    });
    found.closes.splice(0..0, apps);
    shorten(&mut found.closes);
    shorten(&mut found.keeps);
    found
}

fn app_label(window: &OpenWindow, system: &impl Lookup) -> String {
    let name = system
        .app_name(&window.app_id)
        .unwrap_or_else(|| window.app_id.clone());
    let name = printable(&name);
    if name.trim().is_empty() {
        "A program without a name".to_owned()
    } else {
        name
    }
}

/// Keeps the list short enough to be read, without hiding that there is more.
fn shorten(lines: &mut Vec<String>) {
    let more = lines.len().saturating_sub(MAX_LINES);
    if more > 1 {
        lines.truncate(MAX_LINES);
        lines.push(format!("and {more} more"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fake;

    fn node(program: &str, children: Vec<ProcessNode>) -> ProcessNode {
        ProcessNode {
            argv: vec![program.to_owned()],
            children,
        }
    }

    impl Lookup for Fake {
        fn program(&self, pid: i32) -> Option<String> {
            Some(if pid < 10 { "/usr/bin/foot" } else { "app" }.to_owned())
        }

        fn children(&self, pid: i32) -> Vec<ProcessNode> {
            let running = if pid == 1 {
                vec![node("btop", vec![])]
            } else {
                vec![]
            };
            vec![node("zsh", running)]
        }

        fn sessions(&self, names: &HashSet<String>) -> HashMap<String, Vec<ProcessNode>> {
            names
                .iter()
                .map(|n| (n.clone(), vec![node("zsh", vec![node("claude", vec![])])]))
                .collect()
        }

        fn app_name(&self, app_id: &str) -> Option<String> {
            (app_id == "firefox").then(|| "Firefox".to_owned())
        }
    }

    fn window(app_id: &str, pid: i32, session: Option<&str>) -> OpenWindow {
        OpenWindow {
            app_id: app_id.to_owned(),
            pid: Some(pid),
            tag_mask: 0b10,
            session: session.map(str::to_owned),
        }
    }

    #[test]
    fn each_action_says_what_it_really_closes() {
        let windows = [
            window("firefox", 20, None),
            window("firefox", 20, None),
            window("odd.app", 21, None),
            window("foot", 1, None),
            window("foot", 1, None),
            window("foot", 2, None),
            window("foot", 3, Some("trellis-1-2-3")),
        ];
        let of = |action, stay| losses(action, &windows, stay, &Fake);
        let always = [
            "Firefox (2 windows)",
            "odd.app",
            "btop (in a terminal on tag 2)",
        ];
        let claude = "claude (in a terminal on tag 2)";
        let all: Vec<&str> = always.into_iter().chain([claude]).collect();

        for action in [PowerAction::Restart, PowerAction::ShutDown] {
            for stay in [false, true] {
                let found = of(action, stay);
                assert_eq!(found.closes, all, "nothing survives {action:?}");
                assert_eq!(found.keeps, Vec::<String>::new());
            }
        }
        let kept = of(PowerAction::LogOut, true);
        assert_eq!(kept.closes, always);
        assert_eq!(kept.keeps, [claude]);
        assert_eq!(of(PowerAction::LogOut, false).closes, all);
        assert_eq!(of(PowerAction::Lock, false), Losses::default());
        assert_eq!(of(PowerAction::Sleep, false), Losses::default());
    }

    #[test]
    fn idle_terminals_are_no_loss() {
        let windows = [window("foot", 2, None)];
        let found = losses(PowerAction::Restart, &windows, false, &Fake);
        assert_eq!(found, Losses::default());
    }

    #[test]
    fn a_long_list_says_how_much_is_missing() {
        let windows: Vec<OpenWindow> = (0..MAX_LINES + 5)
            .map(|n| window(&format!("app-{n:02}"), 30, None))
            .collect();
        let found = losses(PowerAction::Restart, &windows, false, &Fake);
        assert_eq!(found.closes.len(), MAX_LINES + 1);
        assert_eq!(found.closes.last().map(String::as_str), Some("and 5 more"));
    }

    #[test]
    fn a_sessions_programs_are_found_by_their_environment() -> std::io::Result<()> {
        let name = format!("trellis-test-{}", std::process::id());
        let mut shell = std::process::Command::new("sleep")
            .arg("30")
            .env("SHPOOL_SESSION_NAME", &name)
            .spawn()?;
        let names = HashSet::from([name.clone()]);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let mut programs = Vec::new();
        while programs != ["sleep"] && std::time::Instant::now() < deadline {
            let found = session_processes(&names);
            programs = running_programs("", found.get(&name).map_or(&[], Vec::as_slice));
        }
        shell.kill()?;
        shell.wait()?;
        assert_eq!(programs, ["sleep"]);
        Ok(())
    }

    #[test]
    fn a_program_name_cannot_confuse_the_parent() {
        assert_eq!(parent_in_stat("12 (a) b) S 7 12 12 0"), Some(7));
        assert_eq!(parent_in_stat("nonsense"), None);
    }
}
