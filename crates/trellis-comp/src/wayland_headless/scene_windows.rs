//! Windows of programs that a scene started: which workspace each belongs to.
//!
//! A program may take a minute to open its window, and the user has gone elsewhere by then. So
//! the workspace is noted at the start ([`HeadlessWaylandState::expect_scene_window`]) and looked
//! up when a window maps, whatever is shown at that moment. Such a window does not take the
//! focus, unless its workspace is shown and nothing else has it.
//!
//! # Recognizing them
//! By the process of a terminal, or the systemd scope of an application, which everything it
//! starts inherits: a splash screen and the window after it both count. An application that was
//! at work without a window (or a Flatpak, which moves to a scope of its own) is recognized by
//! its name, once. All of it ends after [`PLACED_FOR`]: a window the user opens in the same
//! program later is the user's.

use std::time::{Duration, Instant};

use super::HeadlessWaylandState;
use crate::tags::TagMask;

/// How long after its start a program's windows go to its workspace.
pub const PLACED_FOR: Duration = Duration::from_mins(2);

/// How the names of all scopes for applications that scenes start begin.
pub const SCENE_SCOPE_PREFIX: &str = "app-trellisscene-";

/// Finds the scene scope a process runs in.
pub type ScopeLookup = Box<dyn Fn(i32) -> Option<String> + Send>;

/// What a scene started.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Started {
    /// An application in `scope`, whose windows may have one of `names` (in lower case).
    App {
        /// Its systemd scope.
        scope: String,
        /// See [`trellis_proto::desktop_apps::InstalledApp::window_names`].
        names: Vec<String>,
    },
    /// A terminal, by its process.
    Terminal(u32),
}

/// Where a window belongs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScenePlace {
    /// Its workspace.
    pub tags: TagMask,
    /// Whether it has the master area there.
    pub master: bool,
}

#[derive(Debug)]
struct Expected {
    since: Instant,
    what: Started,
    place: ScenePlace,
    has_come: bool,
}

/// The windows that are still to come.
pub struct SceneWindows {
    scope_of: ScopeLookup,
    expected: Vec<Expected>,
}

impl Default for SceneWindows {
    fn default() -> Self {
        Self {
            scope_of: Box::new(|pid| {
                crate::ai_actions::scope_of_process_named(pid, SCENE_SCOPE_PREFIX)
            }),
            expected: Vec::new(),
        }
    }
}

impl SceneWindows {
    fn forget_old(&mut self) {
        self.expected.retain(|one| one.since.elapsed() < PLACED_FOR);
    }

    fn take(&mut self, pid: Option<i32>, app_id: &str) -> Option<ScenePlace> {
        self.forget_old();
        if self.expected.is_empty() {
            return None;
        }
        let scope = pid.and_then(|pid| (self.scope_of)(pid));
        let pid = pid.and_then(|pid| u32::try_from(pid).ok());
        let by_process = |one: &Expected| match &one.what {
            Started::App { scope: its, .. } => scope.as_ref() == Some(its),
            Started::Terminal(its) => pid == Some(*its),
        };
        let app_id = app_id.to_lowercase();
        let by_name = |one: &Expected| {
            !one.has_come
                && matches!(&one.what, Started::App { names, .. } if names.contains(&app_id))
        };
        let at = self
            .expected
            .iter()
            .position(by_process)
            .or_else(|| self.expected.iter().position(by_name))?;
        let one = self.expected.get_mut(at)?;
        one.has_come = true;
        Some(one.place)
    }
}

impl HeadlessWaylandState {
    /// Replaces the cgroup lookup (tests).
    pub fn set_scene_scope_lookup(&mut self, scope_of: ScopeLookup) {
        self.scene_windows.scope_of = scope_of;
    }

    /// Notes that a scene just started `what`, whose windows belong to `place`.
    pub(crate) fn expect_scene_window(&mut self, what: Started, place: ScenePlace) {
        self.scene_windows.forget_old();
        self.scene_windows.expected.push(Expected {
            since: Instant::now(),
            what,
            place,
            has_come: false,
        });
    }

    /// How many programs named like one of `names`, or terminals for `None`, were started for
    /// `tags` and have not opened a window yet.
    pub(crate) fn scene_windows_to_come(&self, names: Option<&[String]>, tags: TagMask) -> usize {
        let meant = |what: &Started| match (what, names) {
            (Started::App { names: its, .. }, Some(names)) => its.iter().any(|n| names.contains(n)),
            (Started::Terminal(_), None) => true,
            _ => false,
        };
        self.scene_windows
            .expected
            .iter()
            .filter(|one| {
                !one.has_come
                    && one.since.elapsed() < PLACED_FOR
                    && one.place.tags == tags
                    && meant(&one.what)
            })
            .count()
    }

    /// Where a window that is about to map belongs, if a scene started its program.
    pub(crate) fn scene_place_on_map(
        &mut self,
        pid: Option<i32>,
        app_id: &str,
    ) -> Option<ScenePlace> {
        self.scene_windows.take(pid, app_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_are_known_by_process_and_once_by_name() -> Result<(), Box<dyn std::error::Error>> {
        let place = |tag: u8, master| -> Result<ScenePlace, Box<dyn std::error::Error>> {
            let tags = TagMask::from_tag(tag).ok_or("no such tag")?;
            Ok(ScenePlace { tags, master })
        };
        let long_ago = Instant::now()
            .checked_sub(PLACED_FOR)
            .ok_or("the machine just started")?;
        let expect = |what: Started, place: ScenePlace, since: Instant| Expected {
            since,
            what,
            place,
            has_come: false,
        };
        let app = |scope: &str, name: &str| Started::App {
            scope: scope.to_owned(),
            names: vec![name.to_owned()],
        };
        let now = Instant::now();
        let mut windows = SceneWindows {
            scope_of: Box::new(|pid| (pid == 7).then(|| "slicer.scope".to_owned())),
            expected: vec![
                expect(app("slicer.scope", "slicer"), place(1, true)?, now),
                expect(app("web.scope", "web"), place(2, true)?, now),
                expect(Started::Terminal(9), place(4, true)?, now),
                expect(app("old.scope", "old"), place(5, true)?, long_ago),
            ],
        };
        // A splash screen, then the window itself.
        assert_eq!(windows.take(Some(7), "splash"), Some(place(1, true)?));
        assert_eq!(windows.take(Some(7), "slicer"), Some(place(1, true)?));
        // One that was at work already: its next window, and only that.
        assert_eq!(windows.take(Some(20), "Web"), Some(place(2, true)?));
        assert_eq!(windows.take(Some(20), "web"), None);
        assert_eq!(windows.take(Some(9), "foot"), Some(place(4, true)?));
        assert_eq!(windows.take(Some(21), "foot"), None, "the user's own");
        assert_eq!(windows.take(None, "old"), None, "too late");
        Ok(())
    }
}
