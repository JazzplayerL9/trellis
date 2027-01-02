//! Finds the one process the AI wants to end, and says what the user should know about it. See
//! [`trellis_proto::end_program`] for the way there and [`trellis_machine::ending`] for the end.
//!
//! # What is never ended
//! - What belongs to another user, or lets nobody look into it ([`Target::find`] needs to know
//!   which file it runs).
//! - Programs that keep passwords ([`trellis_proto::private_windows`]).
//! - What the session needs. Desktops and services say that themselves, by running in systemd's
//!   `session.slice` ("only processes essential to run the user's graphical session"). Where
//!   they do not, or without systemd, a list of names helps.
//! - Parts of Trellis, and everything that runs one: the session's login and the AI's own
//!   program, which has started Trellis's tools.
//!
//! The model gets the same answer for all of these, for a number that does not exist, and for
//! one it was not told of.
//!
//! # Research (Rule #0)
//! systemd's `DESKTOP_ENVIRONMENTS.md` for the slices. earlyoom leaves the choice of what to
//! avoid to a pattern of names its user writes.

use std::collections::HashMap;
use std::os::unix::fs::MetadataExt as _;
use std::path::Path;

use trellis_machine::ending::{Gone, Held};
use trellis_machine::figures;
use trellis_machine::processes::{self, Identity, Process, State};
use trellis_proto::end_program::{EndOffer, MAX_FACT_BYTES};
use trellis_proto::private_windows::is_private_process;

use crate::report::{name, size, time};

/// How the names of other programs begin that the session or the AI needs. The kernel keeps 15
/// characters of a name.
const ESSENTIAL: [&str; 31] = [
    // The user's services and the way in.
    "(sd-pam",
    "at-spi",
    "dbus-",
    "polkit",
    "systemd",
    "xdg-desktop-por",
    "xdg-document-po",
    "xdg-permission-",
    // Sound.
    "pipewire",
    "pulseaudio",
    "wireplumber",
    // Screens and windows, where Trellis's parts run on another desktop.
    "Hyprland",
    "start-hyprland",
    "Xorg",
    "Xwayland",
    "cosmic-",
    "gnome-session",
    "gnome-shell",
    "kwin_",
    "labwc",
    "niri",
    "plasmashell",
    "river",
    "sway",
    "wayfire",
    "weston",
    // All terminals at once.
    "shpool",
    // Models on this computer.
    "llama-server",
    "lm-studio",
    "ollama",
    "vllm",
];

/// How the names of Trellis's programs begin.
const OURS: &str = "trellis-";

/// A process that may be ended if the user agrees.
#[derive(Debug)]
pub struct Target {
    held: Held,
    /// The file it runs: device and number.
    runs: (u64, u64),
    /// What the card says.
    pub offer: EndOffer,
}

impl Target {
    /// Process `id` in `proc`, if it calls itself `called`, the AI `was_told` of it, and it may be
    /// ended. `private` are more programs that keep secrets.
    #[must_use]
    pub fn find(
        proc: &Path,
        id: u32,
        called: &str,
        private: &[String],
        was_told: impl Fn(Identity) -> bool,
    ) -> Option<Self> {
        let all = processes::all(proc);
        let process = all.iter().find(|process| process.id == id)?;
        let named = |process: &Process| !is_private_process(&process.name, private);
        if !was_told(process.identity())
            || name(&process.name) != called
            || !named(process)
            || process.state == State::Zombie
            || is_essential(proc, process, &all)
        {
            return None;
        }
        let held = Held::open(proc, process.identity()).ok()?;
        let runs = runs(proc, id)?;
        let uptime = figures::uptime(proc).unwrap_or_default();
        // One that lost its parent is given to the first process or the user's systemd.
        let says_something = |p: &&Process| p.id > 1 && !p.name.starts_with("systemd") && named(p);
        let parent = all.iter().find(|other| other.id == process.parent);
        let alike = all
            .iter()
            .filter(|other| other.name == process.name)
            .count();
        let memory = processes::own_memory(proc, id).unwrap_or_default();
        Some(Self {
            held,
            runs,
            offer: EndOffer {
                process: id,
                started: process.started,
                name: name(&process.name),
                file: file(proc, id),
                age: time(uptime.saturating_sub(process.started_after())),
                memory: size(memory / 1024),
                alike: u32::try_from(alike).unwrap_or(u32::MAX),
                parent: parent.filter(says_something).map(|p| name(&p.name)),
                force: false,
                after_web: false,
            },
        })
    }

    /// Ends it as the card said, and waits a moment. `proc` is where it was found.
    #[must_use]
    pub fn end(&self, proc: &Path, force: bool, wait: std::time::Duration) -> Outcome {
        // It may have become another program since, which the user has not agreed to.
        let who = Identity {
            id: self.offer.process,
            started: self.offer.started,
        };
        match processes::one(proc, who.id) {
            Some(now) if now.identity() != who || now.state == State::Zombie => {
                return Outcome::Ended;
            }
            Some(now)
                if name(&now.name) != self.offer.name || runs(proc, who.id) != Some(self.runs) =>
            {
                return Outcome::Changed;
            }
            Some(_) => {}
            None => return Outcome::Ended,
        }
        let sent = if force {
            self.held.force()
        } else {
            self.held.ask()
        };
        match sent {
            Err(Gone::Ended) => Outcome::Ended,
            Err(Gone::NotYours) => Outcome::Refused,
            Ok(()) if self.held.wait(wait) => Outcome::Ended,
            Ok(()) => Outcome::StillThere,
        }
    }
}

/// What came of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// It is gone.
    Ended,
    /// It runs another program by now, so it was left alone.
    Changed,
    /// The system does not let this user end it.
    Refused,
    /// It has not ended in time.
    StillThere,
}

/// Which file process `id` runs. `None` also for one that lets nobody look into it.
pub(crate) fn runs(proc: &Path, id: u32) -> Option<(u64, u64)> {
    let file = std::fs::metadata(proc.join(id.to_string()).join("exe")).ok()?;
    Some((file.dev(), file.ino()))
}

/// The same as its path, if the card can show that exactly.
fn file(proc: &Path, id: u32) -> Option<String> {
    let file = std::fs::read_link(proc.join(id.to_string()).join("exe")).ok()?;
    let file = file.into_os_string().into_string().ok()?;
    let fits = (1..=MAX_FACT_BYTES).contains(&file.len())
        && file.bytes().all(|b| matches!(b, b' '..=b'~'))
        && file.trim() == file;
    fits.then_some(file)
}

/// Whether a process with this `/proc/PID/cgroup` is a part of the session by systemd's account.
/// The older kind of file has many lines, `number:controllers:/path`.
#[must_use]
pub fn is_in_session(cgroup: &str) -> bool {
    let of_the_session = |unit: &str| {
        matches!(unit, "session.slice" | "init.scope")
            || (unit.starts_with(OURS) && unit.ends_with(".service"))
    };
    let mut paths = cgroup.lines().filter_map(|line| line.splitn(3, ':').nth(2));
    paths.any(|path| path.split('/').any(of_the_session))
}

/// See the module docs. What cannot be told counts as essential.
fn is_essential(proc: &Path, process: &Process, all: &[Process]) -> bool {
    let group = std::fs::read_to_string(proc.join(process.id.to_string()).join("cgroup"));
    ESSENTIAL.iter().any(|name| process.name.starts_with(name))
        || group.map_or(true, |group| group.is_empty() || is_in_session(&group))
        || runs_one_of_ours(process.id, all)
}

/// Whether process `id` is a part of Trellis or has started one, however many steps away.
fn runs_one_of_ours(id: u32, all: &[Process]) -> bool {
    let parents: HashMap<u32, u32> = all.iter().map(|p| (p.id, p.parent)).collect();
    all.iter().filter(|p| p.name.starts_with(OURS)).any(|ours| {
        // The list is not of one moment, so there could be a circle in it.
        std::iter::successors(Some(ours.id), |id| parents.get(id).copied())
            .take(all.len())
            .any(|ancestor| ancestor == id)
    })
}

#[cfg(test)]
mod tests {
    use std::process::{Child, Command};
    use std::time::Duration;

    use trellis_test_support::scratch::ScratchDir;

    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const PROC: &str = "/proc";

    struct Own(Child);

    impl Drop for Own {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    /// `/proc` with what the tests need, and the groups they want.
    fn listed(
        dir: &Path,
        id: u32,
        name: &str,
        state: char,
        parent: u32,
        unit: &str,
    ) -> std::io::Result<()> {
        let dir = dir.join(id.to_string());
        std::fs::create_dir_all(&dir)?;
        let stat =
            format!("{id} ({name}) {state} {parent} 1 1 0 -1 0 0 0 0 0 0 0 0 0 20 0 1 0 5 0 0 0\n");
        std::os::unix::fs::symlink("/bin/sh", dir.join("exe"))?;
        std::fs::write(dir.join("stat"), stat)?;
        std::fs::write(dir.join("cgroup"), format!("0::/user.slice/{unit}\n"))
    }

    #[test]
    fn what_the_session_needs_is_never_a_target() -> TestResult {
        let dir = ScratchDir::new("essential")?;
        let app = "app.slice/app-browser.scope";
        listed(&dir, 20, "login-helper", 'S', 1, "session-1.scope")?;
        listed(&dir, 21, "trellis-comp", 'S', 20, "session-1.scope")?;
        listed(&dir, 22, "browser", 'S', 21, app)?;
        listed(&dir, 23, "claude", 'S', 1, "app.slice/trellis.scope")?;
        listed(
            &dir,
            24,
            "trellis-desktop",
            'S',
            23,
            "app.slice/trellis.scope",
        )?;
        listed(&dir, 25, "claude", 'S', 21, app)?;
        listed(
            &dir,
            26,
            "pipewire",
            'S',
            1,
            "session.slice/pipewire.service",
        )?;
        listed(&dir, 27, "systemd", 'S', 1, "init.scope")?;
        listed(&dir, 28, "shpool", 'S', 1, "app.slice/shpool.service")?;
        listed(
            &dir,
            29,
            "widgets",
            'S',
            1,
            "app.slice/trellis-conjure.service",
        )?;
        for (id, name) in [
            (31, "pipewire-pulse"),
            (32, "dbus-broker-lau"),
            (33, "pulseaudio"),
        ] {
            listed(&dir, id, name, 'S', 1, "session-1.scope")?;
        }
        listed(&dir, 30, "nowhere", 'S', 1, app)?;
        std::fs::remove_file(dir.join("30/cgroup"))?;
        let all = processes::all(&dir);
        let spared: Vec<u32> = {
            let spared = all.iter().filter(|p| is_essential(&dir, p, &all));
            spared.map(|p| p.id).collect()
        };
        let mut left: Vec<u32> = all.iter().map(|p| p.id).collect();
        left.retain(|id| !spared.contains(id));
        left.sort_unstable();
        assert_eq!(left, [22, 25]);
        Ok(())
    }

    #[test]
    fn a_circle_of_parents_is_no_trap() {
        let process = |id, parent, name: &str| Process {
            id,
            user: 1,
            name: name.to_owned(),
            state: State::Running,
            parent,
            started: 1,
            ticks: 0,
        };
        let all = [
            process(5, 6, "trellis-shot"),
            process(6, 5, "sh"),
            process(7, 5, "sh"),
        ];
        assert!(runs_one_of_ours(6, &all));
        assert!(!runs_one_of_ours(7, &all));
    }

    #[test]
    fn older_lists_of_groups_are_read_line_by_line() {
        let old = |unit: &str| format!("12:pids:/user.slice\n1:name=systemd:/a/{unit}\n0::/\n");
        for unit in [
            "session.slice/x.service",
            "init.scope",
            "trellis-shell.service",
        ] {
            assert!(is_in_session(&old(unit)), "{unit}");
        }
        for unit in ["app.slice/app-trellis-x.scope", "my-session.slice", ""] {
            assert!(!is_in_session(&old(unit)), "{unit}");
        }
    }

    /// Everything else about them is as it should be, so each is refused for its one reason.
    #[test]
    fn each_reason_alone_is_enough() -> TestResult {
        // A real process, listed as something it is not.
        let own = Own(Command::new("sleep").arg("60").spawn()?);
        let id = own.0.id();
        let real = processes::one(Path::new(PROC), id).ok_or("not running")?;
        let app = "app.slice/app-x.scope";
        let found = |name: &str, state, unit: &str, child: Option<&str>, told| {
            let dir = ScratchDir::new("one-reason")?;
            listed(&dir, id, name, state, 1, unit)?;
            let status = std::fs::read(format!("{PROC}/{id}/status"))?;
            std::fs::write(dir.join(format!("{id}/status")), status)?;
            if let Some(child) = child {
                listed(&dir, 7, child, 'S', id, app)?;
            }
            let found = Target::find(&dir, id, name, &["diary".to_owned()], |_| told);
            Ok::<_, std::io::Error>(found.is_some())
        };
        assert!(real.parent > 0);
        assert!(found("editor", 'S', app, None, true)?);
        assert!(found("editor", 'S', app, Some("other"), true)?);
        assert!(!found("editor", 'S', app, None, false)?, "not told of");
        for (what, other) in [
            ("status", "Name:\tx\nUid:\t4242\t4242\t4242\t4242\n"),
            ("exe", ""),
        ] {
            let dir = ScratchDir::new("one-reason-file")?;
            listed(&dir, id, "editor", 'S', 1, app)?;
            let status = std::fs::read(format!("{PROC}/{id}/status"))?;
            std::fs::write(dir.join(format!("{id}/status")), status)?;
            let find = || Target::find(&dir, id, "editor", &[], |_| true);
            assert!(find().is_some());
            let file = dir.join(format!("{id}/{what}"));
            std::fs::remove_file(&file)?;
            if !other.is_empty() {
                std::fs::write(&file, other)?;
            }
            assert!(find().is_none(), "{what}");
        }
        assert!(!found("editor", 'Z', app, None, true)?, "has ended");
        assert!(!found("diary", 'S', app, None, true)?, "private");
        assert!(!found("keepassxc", 'S', app, None, true)?, "private");
        assert!(!found("pipewire", 'S', app, None, true)?, "sound");
        assert!(!found(
            "editor",
            'S',
            "session.slice/x.service",
            None,
            true
        )?);
        assert!(!found("editor", 'S', app, Some("trellis-desktop"), true)?);
        Ok(())
    }

    #[test]
    fn number_and_name_have_to_fit() -> TestResult {
        let own = Own(Command::new("sleep").arg("60").spawn()?);
        let proc = Path::new(PROC);
        // The new process is `sleep` a moment after it was made.
        let found = (0..100).find_map(|_| {
            std::thread::sleep(Duration::from_millis(10));
            Target::find(proc, own.0.id(), "sleep", &[], |_| true)
        });
        // Where the tests themselves run as part of a session there is nothing to try.
        let group = std::fs::read_to_string("/proc/self/cgroup")?;
        if is_in_session(&group) {
            return Ok(());
        }
        let target = found.ok_or("not found")?;
        for other in ["slee", "sleep ", "", "cat"] {
            assert!(Target::find(proc, own.0.id(), other, &[], |_| true).is_none());
        }
        let private = ["org.example.sleep".to_owned()];
        assert!(Target::find(proc, own.0.id(), "sleep", &private, |_| true).is_none());
        assert!(target.offer.validate().is_ok());

        let mut renamed = Target {
            held: target.held,
            runs: target.runs,
            offer: EndOffer {
                name: "cat".to_owned(),
                ..target.offer.clone()
            },
        };
        let soon = Duration::from_secs(5);
        assert_eq!(renamed.end(proc, true, soon), Outcome::Changed);
        renamed.offer = target.offer;
        // The same name, but another file.
        renamed.runs.1 = renamed.runs.1.wrapping_add(1);
        assert_eq!(renamed.end(proc, true, soon), Outcome::Changed);
        renamed.runs = target.runs;
        assert_eq!(renamed.end(proc, false, soon), Outcome::Ended);
        // It is still listed, as the test has not asked how it ended.
        assert_eq!(renamed.end(proc, true, soon), Outcome::Ended);
        Ok(())
    }
}
