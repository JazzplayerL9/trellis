//! Windows of programs that a scene started: which workspace each belongs to.
//!
//! A program may take a minute to open its window, and the user has gone elsewhere by then. So
//! the workspace is noted at the start (`expect_scene_window`) and looked
//! up when a window maps, whatever is shown at that moment. Such a window does not take the
//! focus, unless its workspace is shown and nothing else has it.
//!
//! # Recognizing them
//! By the systemd scope of an application, or the process of a terminal, which everything they
//! start inherits: a splash screen and the window after it both count. An application that hands
//! over to a process at work already (a browser, `footclient`), or a Flatpak, which moves to a
//! scope of its own, is recognized by its name the first time and by that process afterwards.
//! A name is only what a window says of itself, so a sandboxed program has to be the one the
//! scene means (`fits`).
//!
//! A scene can have one application on two workspaces. The second start of a browser only asks the
//! first process for a window and ends, so that window seems to be the first one's. It belongs to
//! the start that still waits, if that has ended or has only just begun (`handed_over`).
//! [`crate::scenes`] begins the second when the first has its window.
//!
//! It ends [`PLACED_FOR`] after the first window. Where the user is in a window of the program,
//! the next one opens like any other: it is what they asked it for.
//!
//! The windows that came are remembered as long as they are open. That is how a scene started
//! again finds those whose name says nothing, such as a program in a terminal.

use std::path::Path;
use std::time::{Duration, Instant};

use trellis_proto::scene::SceneTab;

use super::HeadlessWaylandState;
use crate::autostart::escape_unit_component;
use crate::tags::TagMask;

/// How long after its start a program's windows go to its workspace.
pub const PLACED_FOR: Duration = Duration::from_mins(2);
/// The same for one that has not opened any yet, if its process is known.
const SLOW_START: Duration = Duration::from_mins(10);
/// A second start of a program that is at work has handed over within this time, if it does.
const HANDS_OVER_IN: Duration = Duration::from_millis(1500);
/// The most parents looked at from a window's process to its terminal.
const MAX_PARENTS: usize = 8;

/// How the names of all scopes for applications that scenes start begin.
pub const SCENE_SCOPE_PREFIX: &str = "app-trellisscene-";

/// Finds the scene scope a process runs in.
pub type ScopeLookup = Box<dyn Fn(i32) -> Option<String> + Send>;

/// Finds whether anything still runs in a scope next to the one of a process.
pub type ScopeCheck = Box<dyn Fn(i32, &str) -> bool + Send>;

/// How a program that a scene started is known.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Started {
    /// An application, by its systemd scope.
    App(String),
    /// A terminal, by its process.
    Terminal(u32),
}

/// What a scene wants to have open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Wanted {
    /// Its desktop-file id, or [`trellis_proto::scene::TERMINAL`].
    pub id: String,
    /// What its windows may be called, in lower case.
    pub names: Vec<String>,
    /// Its command line; see `fits`.
    pub argv: Vec<String>,
}

/// Where a window belongs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScenePlace {
    /// Its workspace.
    pub tags: TagMask,
    /// Whether it has the master area there.
    pub master: bool,
    /// Its share of the row or column it is tiled in, in percent of an equal one.
    pub size: u16,
    /// Which tab it is there, with the number from `scene_group`.
    pub tab: Option<SceneTab>,
    /// Its place among the windows of the scene there.
    pub slot: Option<SceneSlot>,
}

/// A place in the tiling order of a scene's windows on one workspace.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SceneSlot {
    /// The place, from 0; see `SceneWorkspace::slot_of`.
    pub own: usize,
    /// The place of the one with the master area.
    pub master: Option<usize>,
}

impl ScenePlace {
    /// [`Self::size`] as the core has it.
    #[must_use]
    pub fn share(self) -> f32 {
        f32::from(self.size) / 100.0
    }
}

/// A new window of a program that a scene started.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Arrival {
    program: usize,
    /// The user was in a window of the program, so this one opens where they are.
    pub(super) is_users: bool,
}

#[derive(Debug)]
struct Program {
    since: Instant,
    first_window: Option<Instant>,
    started: Started,
    what: Wanted,
    place: ScenePlace,
    /// The process whose window was recognized by its name.
    known_as: Option<i32>,
    windows: Vec<u64>,
}

/// A group of tabs of a scene.
#[derive(Debug)]
struct TabGroup {
    tags: TagMask,
    tabs: Vec<String>,
    /// The windows that came for it, each with its place among the tabs.
    windows: Vec<(u64, usize)>,
}

/// The programs that scenes started.
pub struct SceneWindows {
    /// By number. Never taken out, but the same one is not there twice.
    groups: Vec<TabGroup>,
    scope_of: ScopeLookup,
    scope_lives: ScopeCheck,
    programs: Vec<Program>,
    /// The scene whose shortcut was pressed, until [`crate::scenes::SceneServer`] takes it.
    pub(super) asked: Option<String>,
    /// The scene that is on wants do-not-disturb.
    pub(super) quiet: Option<u64>,
    /// The name of the scene whose start can be undone.
    undo: Option<String>,
}

impl Default for SceneWindows {
    fn default() -> Self {
        Self {
            scope_of: Box::new(|pid| {
                crate::app_start::scope_of_process_named(pid, SCENE_SCOPE_PREFIX)
            }),
            scope_lives: Box::new(scope_lives),
            groups: Vec::new(),
            programs: Vec::new(),
            asked: None,
            quiet: None,
            undo: None,
        }
    }
}

/// Whether there is a scope called `scope` beside the one of process `pid`. systemd removes one when
/// its last process ends.
fn scope_lives(pid: i32, scope: &str) -> bool {
    let cgroup = std::fs::read_to_string(format!("/proc/{pid}/cgroup")).unwrap_or_default();
    let own = cgroup.lines().find_map(|line| line.strip_prefix("0::/"));
    let own = own.map(|own| Path::new("/sys/fs/cgroup").join(own));
    own.and_then(|own| Some(own.parent()?.join(scope)))
        .is_some_and(|beside| beside.is_dir())
}

impl SceneWindows {
    /// The program that a new window of process `pid` called `app_id` belongs to. `focused` has
    /// the focus.
    fn find(&mut self, pid: Option<i32>, app_id: &str, focused: Option<u64>) -> Option<Arrival> {
        if self.programs.is_empty() {
            return None;
        }
        let pid = pid?;
        let scope = (self.scope_of)(pid);
        let by_process = |one: &Program| match &one.started {
            Started::App(its) => scope.as_ref() == Some(its),
            Started::Terminal(its) => descends_from(pid, *its),
        };
        let app_id = app_id.to_lowercase();
        let by_name = |one: &Program| {
            one.windows.is_empty()
                && one.since.elapsed() < PLACED_FOR
                && one.what.names.contains(&app_id)
                && process_fits(pid, &one.what.argv)
                // Another terminal that Trellis itself opened: the user's.
                && !(matches!(one.started, Started::Terminal(_)) && is_ours(pid))
        };
        let all = || self.programs.iter();
        // The name before the process it led to: one process may be two applications of the
        // scene, as with office programs.
        let at = all()
            .position(by_process)
            .or_else(|| all().position(by_name))
            .or_else(|| all().position(|one| one.known_as == Some(pid)))?;
        let at = self.handed_over(at, pid, &app_id).unwrap_or(at);
        let known = all().position(by_process) == Some(at);
        let one = self.programs.get_mut(at)?;
        let over = one.first_window.map_or_else(
            || one.since.elapsed() >= SLOW_START,
            |first| first.elapsed() >= PLACED_FOR,
        );
        if over {
            return None;
        }
        let is_users = focused.is_some_and(|id| one.windows.contains(&id));
        if !known {
            one.known_as = Some(pid);
        }
        Some(Arrival {
            program: at,
            is_users,
        })
    }
}

impl SceneWindows {
    /// The later start of the same application, perhaps with another file, that a window of the process of program `at` is for.
    fn handed_over(&self, at: usize, pid: i32, app_id: &String) -> Option<usize> {
        let first = self.programs.get(at)?;
        let begun = first.first_window?;
        self.programs.iter().position(|one| {
            let Started::App(scope) = &one.started else {
                return false;
            };
            let age = one.since.elapsed();
            // Also for another file.
            one.what.names == first.what.names
                && one.windows.is_empty()
                && one.since >= begun
                && age < PLACED_FOR
                && one.what.names.contains(app_id)
                && (age < HANDS_OVER_IN || !(self.scope_lives)(pid, scope))
        })
    }
}

fn is_ours(pid: i32) -> bool {
    parent_of(pid).is_some_and(|parent| u32::try_from(parent) == Ok(std::process::id()))
}

/// Whether `pid` is `ancestor` or was started by it, directly or not.
fn descends_from(pid: i32, ancestor: u32) -> bool {
    std::iter::successors(Some(pid), |&pid| parent_of(pid))
        .take(MAX_PARENTS)
        .any(|pid| u32::try_from(pid) == Ok(ancestor))
}

fn parent_of(pid: i32) -> Option<i32> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // `pid (name) state parent ...`; the name may have anything in it.
    let rest = stat.get(stat.rfind(')')?.checked_add(1)?..)?;
    rest.split_whitespace().nth(1)?.parse().ok()
}

fn process_fits(pid: i32, argv: &[String]) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/cgroup")).is_ok_and(|cgroup| fits(&cgroup, argv))
}

/// Whether a process with this `/proc/PID/cgroup` can be the application started with `argv`.
///
/// Flatpak and snapd put every program into a scope that has its real name. A sandboxed program
/// can call its windows anything, and must not be taken for the browser. One without a sandbox
/// can do whatever the browser can, so nothing is asked of it.
fn fits(cgroup: &str, argv: &[String]) -> bool {
    if cgroup.contains("app-flatpak-") {
        return argv
            .iter()
            .any(|arg| cgroup.contains(&format!("app-flatpak-{}-", escape_unit_component(arg))));
    }
    if let Some((_, snap)) = cgroup.split_once("/snap.") {
        let name = snap.split('.').next().unwrap_or_default();
        return argv.iter().any(|arg| {
            let program = arg.strip_prefix("/snap/bin/").unwrap_or(arg);
            !name.is_empty() && program.split('.').next() == Some(name)
        });
    }
    true
}

impl HeadlessWaylandState {
    /// Replaces the cgroup lookup (tests).
    pub fn set_scene_scope_lookup(&mut self, scope_of: ScopeLookup) {
        self.scene_windows.scope_of = scope_of;
    }

    /// Notes that a scene just started `what`, whose windows belong to `place`.
    pub(crate) fn expect_scene_window(
        &mut self,
        started: Started,
        what: Wanted,
        place: ScenePlace,
    ) {
        let core = &self.core;
        self.scene_windows.programs.retain_mut(|one| {
            one.windows.retain(|&id| core.has_window(id));
            !one.windows.is_empty() || one.since.elapsed() < SLOW_START
        });
        self.scene_windows.programs.push(Program {
            since: Instant::now(),
            first_window: None,
            started,
            what,
            place,
            known_as: None,
            windows: Vec::new(),
        });
    }

    /// The number of the group with the tabs `names` on `tags`, the same one each time a scene is
    /// started. So a program that is started again finds the others.
    pub(crate) fn scene_group(&mut self, tags: TagMask, names: &[String]) -> usize {
        let groups = &mut self.scene_windows.groups;
        let known = groups
            .iter()
            .position(|one| one.tags == tags && one.tabs == names);
        known.unwrap_or_else(|| {
            groups.push(TabGroup {
                tags,
                tabs: names.to_vec(),
                windows: Vec::new(),
            });
            groups.len().saturating_sub(1)
        })
    }

    /// Puts window `id`, which is there, where the scene has it.
    pub(crate) fn settle_at(&mut self, id: u64, place: ScenePlace, earlier: &[u64]) {
        self.core
            .settle_in_scene(id, place.tags, place.master, earlier);
        if let Some(slot) = place.slot {
            self.core.take_scene_slot(id, slot.own, slot.master);
        }
        if let Some(tab) = place.tab {
            self.gather_scene_tab(id, tab);
        }
    }

    /// Puts window `id`, which is on its workspace, into one tile with the others of its group
    /// that are there.
    fn gather_scene_tab(&mut self, id: u64, tab: SceneTab) {
        let Some(group) = self.scene_windows.groups.get_mut(tab.group) else {
            return;
        };
        let core = &mut self.core;
        group
            .windows
            .retain(|&(window, _)| window != id && core.has_window(window));
        core.gather_tab(id, tab.index, tab.shown, &group.windows);
        group.windows.push((id, tab.index));
    }

    /// How many programs `id` were started for `tags` and have not opened a window yet.
    pub(crate) fn scene_windows_to_come(&self, id: &str, tags: TagMask) -> usize {
        let coming = self.scene_programs_to_come(id);
        coming.filter(|one| one.place.tags == tags).count()
    }

    /// Whether `id` was started for any workspace and has not opened its window yet.
    pub(crate) fn scene_waits_for(&self, id: &str) -> bool {
        self.scene_programs_to_come(id).next().is_some()
    }

    fn scene_programs_to_come<'a>(&'a self, id: &'a str) -> impl Iterator<Item = &'a Program> {
        let programs = self.scene_windows.programs.iter();
        programs.filter(move |one| {
            one.windows.is_empty() && one.since.elapsed() < PLACED_FOR && one.what.id == id
        })
    }

    /// The scene whose start can be undone, for the launcher.
    pub(crate) fn set_scene_to_undo(&mut self, name: Option<String>) {
        self.scene_windows.undo = name;
    }

    /// The number of the scene that is on if it wants do-not-disturb, for the bar.
    pub(crate) const fn set_scene_quiet(&mut self, quiet: Option<u64>) {
        self.scene_windows.quiet = quiet;
        self.surface_dirty = true;
    }

    /// The window of `what` that a scene for `tags` should take: one there, or else another, but
    /// none of those `taken`.
    pub(crate) fn window_for_scene(
        &self,
        what: &Wanted,
        tags: TagMask,
        taken: &[u64],
    ) -> Option<u64> {
        let fits = |id| {
            !taken.contains(&id)
                && self
                    .process_of_window(id)
                    .is_some_and(|pid| process_fits(pid, &what.argv))
        };
        self.core.window_named(&what.names, tags, fits).or_else(|| {
            let came = self.windows_that_came(&what.id);
            came.into_iter().find(|id| !taken.contains(id))
        })
    }

    /// The window of `what` on `there` that is not on `tags` too.
    pub(crate) fn scene_window_only_on(
        &self,
        what: &Wanted,
        there: TagMask,
        tags: TagMask,
    ) -> Option<u64> {
        let came = self.windows_that_came(&what.id);
        let named = self.core.windows_named_on(&what.names, there);
        came.into_iter().chain(named).find(|&id| {
            let place = self.core.window_placement(id);
            place.is_some_and(|place| place.tags.intersects(there) && !place.tags.intersects(tags))
        })
    }

    /// A window that came for `what`, or one of a program that was started with `argument`.
    pub(crate) fn window_with(&self, what: &Wanted, argument: &str) -> Option<u64> {
        let came = self.windows_that_came(&what.id).into_iter().next();
        let url = what.argv.iter().find(|arg| arg.starts_with("file://"));
        let has_it = |pid| {
            process_fits(pid, &what.argv)
                && crate::reload::resolve_client_cmdline(pid)
                    .is_some_and(|args| args.iter().any(|a| a == argument || Some(a) == url))
        };
        let fits = |id| self.process_of_window(id).is_some_and(has_it);
        came.or_else(|| self.core.window_named(&what.names, TagMask::ALL, fits))
    }

    /// What a scene opened window `id` for: an application's id and the file or page.
    pub(crate) fn scene_item_of(&self, id: u64) -> Option<(&str, &str)> {
        let mut programs = self.scene_windows.programs.iter();
        let one = programs.find(|one| one.windows.contains(&id))?;
        parts_of_item(&one.what.id)
    }

    /// How many terminals there are on `tags`.
    pub(crate) fn terminals_on(&self, names: &[String], tags: TagMask) -> usize {
        let mut all = self.core.windows_named_on(names, tags);
        for id in self.windows_that_came(trellis_proto::scene::TERMINAL) {
            let there = self
                .core
                .window_placement(id)
                .is_some_and(|place| place.tags.intersects(tags));
            if there && !all.contains(&id) {
                all.push(id);
            }
        }
        all.len()
    }

    fn windows_that_came(&self, id: &str) -> Vec<u64> {
        let programs = self.scene_windows.programs.iter();
        programs
            .filter(|one| one.what.id == id)
            .flat_map(|one| one.windows.iter().copied())
            .filter(|&window| self.core.has_window(window))
            .collect()
    }

    fn process_of_window(&self, id: u64) -> Option<i32> {
        if let Some(tracked) = self.toplevels.values().find(|t| t.window_id == id) {
            return tracked.pid;
        }
        let mut x11 = self.x11_windows.values();
        let tracked = x11.find(|t| t.window_id == Some(id))?;
        tracked.process()
    }

    /// Which program a window that is about to map belongs to, if a scene started it.
    pub(super) fn scene_place_on_map(&mut self, pid: Option<i32>, app_id: &str) -> Option<Arrival> {
        let focused = self.core.focused_window_id();
        self.scene_windows.find(pid, app_id, focused)
    }

    /// Puts window `id`, which just mapped, where its program belongs.
    pub(super) fn settle_scene_window(&mut self, id: u64, came: Arrival) {
        if let Some(one) = self.scene_windows.programs.get_mut(came.program) {
            one.windows.push(id);
            one.first_window.get_or_insert_with(Instant::now);
            let place = one.place;
            let earlier = one.windows.clone();
            self.core.set_tile_share(id, place.share());
            if came.is_users {
                // It may be the main window after a splash screen: the master, if it comes first.
                self.core.keep_as_master(id, place.master);
                return;
            }
            self.settle_at(id, place, &earlier);
        }
    }
}

/// The [`Wanted::id`] of an application with a file or page. A line break keeps the two apart: no
/// application's id has one, but some have spaces.
pub(crate) fn item_id(app: &str, argument: &str) -> String {
    format!("{app}\n{argument}")
}

/// The two parts of an [`item_id`]; `None` for an application by itself.
fn parts_of_item(id: &str) -> Option<(&str, &str)> {
    id.split_once('\n')
}

impl super::HeadlessWaylandServer {
    /// The scene whose shortcut was pressed since the last call.
    pub(crate) const fn take_scene_asked(&mut self) -> Option<String> {
        self.state.scene_windows.asked.take()
    }

    pub(super) fn data_dirs_with_scenes(&self) -> Option<std::ffi::OsString> {
        let config = crate::runtime_config::default_user_config_path()?;
        let scenes = trellis_proto::scene::scenes_dir(config.parent()?);
        let now = std::env::var_os("XDG_DATA_DIRS");
        let path = std::env::var_os("PATH");
        let can_ask =
            trellis_proto::programs::program_on_path(crate::launcher::BEMENU, path.as_deref());
        let runtime = self.socket_path().parent()?;
        crate::scenes::menu_data_dirs(
            &scenes,
            runtime,
            now.as_deref(),
            can_ask,
            self.state.scene_windows.undo.as_deref(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn program(started: Started, name: &str, since: Instant) -> Program {
        Program {
            since,
            first_window: None,
            started,
            what: Wanted {
                id: name.to_owned(),
                names: vec![name.to_owned()],
                argv: vec![name.to_owned()],
            },
            place: ScenePlace {
                tags: TagMask::TAG_ONE,
                master: true,
                size: 100,
                tab: None,
                slot: None,
            },
            known_as: None,
            windows: Vec::new(),
        }
    }

    const fn placed(program: usize) -> Arrival {
        let is_users = false;
        Arrival { program, is_users }
    }

    const fn users(program: usize) -> Arrival {
        let is_users = true;
        Arrival { program, is_users }
    }

    #[test]
    fn windows_are_known_by_process_and_at_first_by_name() -> Result<(), &'static str> {
        let me = i32::try_from(std::process::id()).map_err(|_| "pid")?;
        let app = |scope: &str| Started::App(scope.to_owned());
        let ago = |time: Duration| Instant::now().checked_sub(time).ok_or("just booted");
        let now = Instant::now();
        let mut windows = SceneWindows {
            scope_of: Box::new(|pid| (pid == 7).then(|| "slicer.scope".to_owned())),
            scope_lives: Box::new(|_, _| false),
            asked: None,
            quiet: None,
            undo: None,
            groups: Vec::new(),
            programs: vec![
                program(app("slicer.scope"), "slicer", ago(PLACED_FOR)?),
                program(app("web.scope"), "web", now),
                program(app("old.scope"), "old", ago(PLACED_FOR)?),
            ],
        };
        // Slow, but its process is known: a splash screen, then the window itself.
        assert_eq!(windows.find(Some(7), "splash", None), Some(placed(0)));
        if let Some(slicer) = windows.programs.get_mut(0) {
            slicer.first_window = Some(now);
            slicer.windows.push(40);
        }
        assert_eq!(windows.find(Some(7), "slicer", None), Some(placed(0)));
        assert_eq!(windows.find(Some(7), "slicer", Some(40)), Some(users(0)));
        assert_eq!(windows.find(Some(7), "slicer", Some(41)), Some(placed(0)));
        // One that was at work already: by its name, and then by its process.
        assert_eq!(windows.find(None, "web", None), None);
        assert_eq!(windows.find(Some(me), "Web", None), Some(placed(1)));
        if let Some(web) = windows.programs.get_mut(1) {
            web.windows.push(50);
            web.first_window = Some(now);
        }
        assert_eq!(windows.find(Some(me), "other name", None), Some(placed(1)));
        assert_eq!(windows.find(Some(1), "web", None), None, "another process");
        assert_eq!(windows.find(Some(me), "web", Some(50)), Some(users(1)));
        assert_eq!(windows.find(Some(1), "old", None), None, "too late");
        Ok(())
    }

    #[test]
    fn a_second_start_that_hands_over_gets_the_window() -> Result<(), &'static str> {
        let ago = |time: Duration| Instant::now().checked_sub(time).ok_or("just booted");
        let app = |scope: &str| Started::App(scope.to_owned());
        let begun = ago(Duration::from_secs(20))?;
        let asked = |second: Instant, lives: bool, name: &str| {
            let mut first = program(app("one.scope"), "web", begun);
            first.first_window = Some(begun);
            first.windows.push(40);
            let mut windows = SceneWindows {
                scope_of: Box::new(|_| Some("one.scope".to_owned())),
                scope_lives: Box::new(move |_, scope| lives && scope == "two.scope"),
                programs: vec![first, program(app("two.scope"), "web", second)],
                ..SceneWindows::default()
            };
            windows.find(Some(7), name, None)
        };
        let now = Instant::now();
        let later = ago(HANDS_OVER_IN * 2)?;
        assert_eq!(asked(now, true, "web"), Some(placed(1)), "just begun");
        assert_eq!(asked(later, false, "web"), Some(placed(1)), "it ended");
        let own = "it is a program of its own, and this is the first one's";
        assert_eq!(asked(later, true, "web"), Some(placed(0)), "{own}");
        assert_eq!(asked(now, true, "a dialog"), Some(placed(0)));
        assert_eq!(asked(ago(PLACED_FOR)?, false, "web"), Some(placed(0)));
        Ok(())
    }

    #[test]
    fn a_terminal_is_known_by_what_it_started_too() -> Result<(), Box<dyn std::error::Error>> {
        let me = i32::try_from(std::process::id())?;
        let parent = u32::try_from(parent_of(me).ok_or("no parent")?)?;
        let mut child = std::process::Command::new("sleep").arg("60").spawn()?;
        let pid = i32::try_from(child.id())?;
        let mut windows = SceneWindows {
            scope_of: Box::new(|_| None),
            scope_lives: Box::new(|_, _| false),
            asked: None,
            quiet: None,
            undo: None,
            groups: Vec::new(),
            programs: vec![program(Started::Terminal(parent), "foot", Instant::now())],
        };
        let through_us = windows.find(Some(pid), "x", None);
        windows.programs = vec![program(Started::Terminal(u32::MAX), "foot", Instant::now())];
        let users = windows.find(Some(pid), "foot", None);
        let server = windows.find(Some(me), "foot", None);
        child.kill()?;
        child.wait()?;
        assert_eq!(through_us, Some(placed(0)));
        assert_eq!(users, None, "Trellis opened it for the user");
        assert_eq!(server, Some(placed(0)), "a server that opens the windows");
        Ok(())
    }

    #[test]
    fn an_application_with_a_space_in_its_id_is_no_file() {
        assert_eq!(parts_of_item("Photo Editor"), None);
        let item = item_id("Photo Editor", "/a b/c\nd.png");
        assert_eq!(
            parts_of_item(&item),
            Some(("Photo Editor", "/a b/c\nd.png"))
        );
    }

    #[test]
    fn a_sandboxed_program_is_only_itself() {
        let argv = |line: &str| line.split(' ').map(str::to_owned).collect::<Vec<_>>();
        let brave = argv("brave");
        let flatpak = "0::/user.slice/app.slice/app-flatpak-org.evil.Game-123.scope\n";
        let snap = "0::/user.slice/app.slice/snap.game.game-1a2b.scope\n";
        assert!(fits("0::/user.slice/session.slice\n", &brave));
        assert!(!fits(flatpak, &brave));
        assert!(!fits(snap, &brave));
        assert!(fits(flatpak, &argv("/usr/bin/flatpak run org.evil.Game")));
        assert!(fits(snap, &argv("/snap/bin/game")));
    }
}
