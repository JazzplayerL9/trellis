//! Scenes: a named set of programs, each on its workspace.
//!
//! A scene is a plain file, `~/.config/trellis/scenes/<id>.toml`, which works without the AI:
//!
//! ```toml
//! name = "3D printing"
//! show = 1                                     # the workspace to look at afterwards
//!
//! [[workspace]]
//! number = 1
//! layout = "monocle"                           # optional
//! master_size = 60                             # percent of the screen; optional
//! apps = ["com.orcaslicer.OrcaSlicer", "org.gnome.Calculator"]
//! master = "com.orcaslicer.OrcaSlicer"         # the first one if left out
//!
//! [[workspace]]
//! number = 4
//! terminals = ["~/Projects"]                   # one terminal in each folder
//! ```
//!
//! A scene may belong to a project and open its files, folders and pages:
//!
//! ```toml
//! project = "~/Projects/lamp"
//!
//! [[workspace]]
//! number = 1
//! open = [
//!     { path = "lamp.3mf", with = "com.orcaslicer.OrcaSlicer" },   # in the project
//!     { path = "." },                                              # the project's folder
//!     { page = "https://example.org/lamps" },
//! ]
//! ```
//!
//! Settings until it ends ([`SceneSettings`]):
//!
//! ```toml
//! while_on = { stay_awake = "screen", do_not_disturb = true }
//! ```
//!
//! What shares one tile, as tabs, is named as in `sizes`:
//!
//! ```toml
//! groups = [{ tabs = ["org.kde.kate", "~/Projects"], shown = "~/Projects" }]
//! ```
//!
//! It names installed applications (by desktop-file id), files, folders and pages, never a
//! command line, so starting one can do no more than the launcher and a file manager. The file
//! is the user's own and never read from a project's folder: a project from somebody else must
//! not start programs.
//!
//! # Research (Rule #5; behaviour only)
//! - **i3/sway** `append_layout` and **Hyprland** `exec [workspace 2 silent]`: a program belongs
//!   to a workspace, whatever is shown when its window comes. i3 matches the window by its
//!   properties, Hyprland by the process it started; Trellis knows it by its systemd scope.
//! - **tmuxinator** (MIT): one readable file for each project, started by its name.
//! - **KDE Activities**: separate worlds that have to be set up by hand. A scene uses the
//!   workspaces there are.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::desktop_apps::is_app_id;
use crate::error::ProtoError;
use crate::layout_id::LayoutId;
use crate::runtime_paths::read_capped;
use crate::stay_awake::StayAwakeLevel;

/// The most programs and terminals one scene starts.
pub const MAX_SCENE_STARTS: usize = 24;
/// The largest scene file read.
pub const MAX_FILE_BYTES: u64 = 64 * 1024;
/// The most scene files listed.
const MAX_SCENES: usize = 100;
const MAX_NAME_CHARS: usize = 60;
const MAX_ID_BYTES: usize = 64;

/// A scene, as its file has it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Scene {
    /// What the user calls it.
    pub name: String,
    /// The workspace shown when it has started; the one shown before if absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub show: Option<u8>,
    /// The folder of the project it is for: absolute, or below the home folder. Paths in the
    /// scene that begin with neither `/` nor `~` are in it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    /// Settings until it ends.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub while_on: Option<SceneSettings>,
    /// What belongs where.
    #[serde(rename = "workspace")]
    pub workspaces: Vec<SceneWorkspace>,
}

/// What a scene changes until it ends.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SceneSettings {
    /// `on`, `sleep` or `screen`, as for `trellis-awake`; `off` turns it off. Unchanged if absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stay_awake: Option<StayAwakeLevel>,
    /// Notifications wait in the bell, except critical ones.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub do_not_disturb: bool,
}

/// One workspace of a [`Scene`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SceneWorkspace {
    /// `1..=9`.
    pub number: u8,
    /// Its layout; unchanged if absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layout: Option<LayoutId>,
    /// How much of the screen the master area takes, in percent: its width, or its height where
    /// the layout puts it above or below the others. Unchanged if absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub master_size: Option<u8>,
    /// How many windows share the master area. Unchanged if absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub masters: Option<u8>,
    /// Desktop-file ids of applications.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub apps: Vec<String>,
    /// Folders to open a terminal in: absolute, below the home folder (`~`, `~/…`), or in the
    /// scene's project (`.` is the project itself).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub terminals: Vec<String>,
    /// Which of them has the master area: one of [`Self::apps`], the path or address of one of
    /// [`Self::open`], or [`TERMINAL`] for the first terminal. The first application if absent, or else the first of [`Self::open`], or else the first terminal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub master: Option<String>,
    /// What opens here in tiling order, named as in [`Self::sizes`], however long each takes to
    /// open. What is not here comes after it. [`Self::master`] is in front in any case.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub order: Vec<String>,
    /// How much of its row or column a tile takes, in percent of an equal share, by what is in
    /// [`Self::apps`] or [`Self::terminals`]. What is not here has an equal share.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub sizes: BTreeMap<String, u16>,
    /// Files, folders and web pages.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub open: Vec<SceneItem>,
    /// What shares one tile.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub groups: Vec<SceneGroup>,
    /// What [`Self::layout`] remembers of its windows, such as the cuts of a tree. Each layout
    /// has its own form for it; only the windows are known to all.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub memory: BTreeMap<String, SceneValue>,
}

/// A value of [`SceneWorkspace::memory`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum SceneValue {
    /// Yes or no.
    Bool(bool),
    /// A whole number.
    Int(i64),
    /// A number with a fraction.
    Number(f64),
    /// Text.
    Text(String),
    /// One of the windows.
    Window(SceneWindow),
    /// Values in order.
    List(Vec<Self>),
    /// Values by name.
    Map(BTreeMap<String, Self>),
}

/// A window in [`SceneWorkspace::memory`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SceneWindow {
    /// Its place in [`SceneWorkspace::order`], from 1; 0 for one that the scene does not have.
    pub window: usize,
}

impl SceneValue {
    /// The greatest number of a window in it.
    fn last_window(&self) -> usize {
        match self {
            Self::Window(one) => one.window,
            Self::List(items) => items.iter().map(Self::last_window).max().unwrap_or(0),
            Self::Map(entries) => entries.values().map(Self::last_window).max().unwrap_or(0),
            Self::Bool(_) | Self::Int(_) | Self::Number(_) | Self::Text(_) => 0,
        }
    }
}

/// Windows that share one tile, as tabs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SceneGroup {
    /// In their order, named as in [`SceneWorkspace::sizes`]. A folder with two terminals may be
    /// there twice.
    pub tabs: Vec<String>,
    /// The one of [`Self::tabs`] that is seen; the first if absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shown: Option<String>,
}

/// Which tab something is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SceneTab {
    /// The number of its group, from 0.
    pub group: usize,
    /// Its place among the tabs, from 0.
    pub index: usize,
    /// Whether it is the one that is seen.
    pub shown: bool,
}

/// A file, folder or web page that a scene opens: one of [`Self::path`] and [`Self::page`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SceneItem {
    /// A file or folder: absolute, below the home folder, or in the scene's project.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// The address of a web page, `https://` or `http://`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page: Option<String>,
    /// The desktop-file id of the application that opens it; the user's default if absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub with: Option<String>,
}

impl SceneItem {
    /// What it is called in [`SceneWorkspace::master`] and [`SceneWorkspace::sizes`]: its path or
    /// address.
    #[must_use]
    pub fn text(&self) -> &str {
        let text = self.path.as_deref().or(self.page.as_deref());
        text.unwrap_or_default()
    }

    /// Why it cannot be opened, if that can be seen without looking.
    fn problem(&self, in_project: bool) -> Option<String> {
        match (&self.path, &self.page) {
            (Some(path), None) if !is_path_text(path, in_project) => {
                return Some(path_problem(path));
            }
            (None, Some(page)) if !is_page(page) => {
                return Some(format!("{page:?} must begin with https:// or http://"));
            }
            (Some(_), None) | (None, Some(_)) => {}
            _ => return Some("each needs either a path or a page".to_owned()),
        }
        let with = self.with.as_ref().filter(|id| !is_app_id(id))?;
        Some(format!("{with:?} is no application id"))
    }
}

/// Whether `text` is the address of a web page, as one argument that is no option.
fn is_page(text: &str) -> bool {
    let rest = text
        .strip_prefix("https://")
        .or_else(|| text.strip_prefix("http://"));
    rest.is_some_and(|rest| !rest.is_empty() && !rest.starts_with('/'))
        && !text.chars().any(|c| c.is_control() || c.is_whitespace())
}

/// What [`SceneWorkspace::master`] calls a terminal.
pub const TERMINAL: &str = "terminal";

impl SceneWorkspace {
    /// Whether `what` names something that opens here, as in [`Self::sizes`].
    fn has(&self, what: &str) -> bool {
        self.apps
            .iter()
            .chain(&self.terminals)
            .any(|one| one == what)
            || self.open.iter().any(|item| item.text() == what)
    }

    /// How often `what` opens here.
    fn count_of(&self, what: &str) -> usize {
        let programs = self.apps.iter().chain(&self.terminals);
        let documents = self.open.iter().map(SceneItem::text);
        programs
            .map(String::as_str)
            .chain(documents)
            .filter(|&one| one == what)
            .count()
    }

    /// Why [`Self::groups`] cannot be made.
    fn group_problem(&self) -> Option<String> {
        for group in &self.groups {
            if group.tabs.len() < 2 {
                return Some("a group needs two tabs or more".to_owned());
            }
            if let Some(shown) = &group.shown
                && !group.tabs.contains(shown)
            {
                return Some(format!("{shown:?} is shown but is not among the tabs"));
            }
        }
        let all = || self.groups.iter().flat_map(|group| &group.tabs);
        let too_often = all().find(|&tab| {
            let count = all().filter(|&other| other == tab).count();
            count > self.count_of(tab)
        })?;
        Some(if self.has(too_often) {
            format!("{too_often:?} is a tab more often than it opens on this workspace")
        } else {
            format!("{too_often:?} is not among what opens on this workspace")
        })
    }

    /// The tab that the `nth` (from 0) of what is called `what` here is, if it is one.
    #[must_use]
    pub fn tab_of(&self, what: &str, nth: usize) -> Option<SceneTab> {
        let tabs = self.groups.iter().enumerate().flat_map(|(group, one)| {
            let shown = one.shown.as_ref().or_else(|| one.tabs.first());
            let shown = one.tabs.iter().position(|tab| Some(tab) == shown);
            let tabs = one.tabs.iter().enumerate();
            tabs.map(move |(index, tab)| {
                let shown = shown == Some(index);
                (
                    tab,
                    SceneTab {
                        group,
                        index,
                        shown,
                    },
                )
            })
        });
        let mut meant = tabs.filter(|(tab, _)| *tab == what);
        meant.nth(nth).map(|(_, tab)| tab)
    }

    /// The place in [`Self::order`], from 0, of the `nth` (from 0) of what is called `what`. All
    /// tabs of a group have the same one: they share a tile.
    #[must_use]
    pub fn slot_of(&self, what: &str, nth: usize) -> Option<usize> {
        let group = self.tab_of(what, nth).map(|tab| tab.group);
        self.order.iter().enumerate().position(|(at, name)| {
            let before = self.order.iter().take(at);
            let own = before.filter(|other| *other == name).count();
            (name == what && own == nth)
                || (group.is_some() && self.tab_of(name, own).map(|tab| tab.group) == group)
        })
    }

    /// [`Self::slot_of`] for what is at place `at` of [`Self::order`], from 0.
    #[must_use]
    pub fn slot_at(&self, at: usize) -> Option<usize> {
        let name = self.order.get(at)?;
        let before = self.order.iter().take(at);
        self.slot_of(name, before.filter(|other| *other == name).count())
    }

    /// Why [`Self::order`] or [`Self::memory`] cannot be, and which of them.
    fn order_problem(&self) -> Option<(&'static str, String)> {
        let count = |name: &String| self.order.iter().filter(|other| *other == name).count();
        let too_often = self
            .order
            .iter()
            .find(|&name| count(name) > self.count_of(name));
        if let Some(name) = too_often {
            let reason = format!("{name:?} is there more often than it opens on this workspace");
            return Some(("order", reason));
        }
        if self.memory.is_empty() {
            return None;
        }
        if self.layout.is_none() {
            return Some(("memory", "it needs the layout it is of".to_owned()));
        }
        let windows = self.memory.values().map(SceneValue::last_window);
        let last = windows.max().unwrap_or(0);
        (last > self.order.len()).then(|| ("memory", format!("there is no window {last} in order")))
    }

    /// The group that has the master area, if one has.
    #[must_use]
    pub fn master_group(&self) -> Option<usize> {
        let master = self.master()?;
        let name = if master == TERMINAL {
            self.terminals.first()?
        } else {
            master
        };
        self.tab_of(name, 0).map(|tab| tab.group)
    }

    /// The first field that is wrong, and why. `in_project`: the scene has a project.
    fn problem(&self, in_project: bool) -> Option<(&'static str, String)> {
        let bad = |field, reason: &str| Some((field, reason.to_owned()));
        if !(1..=9).contains(&self.number) {
            return bad("number", "workspaces are numbered 1 to 9");
        }
        if self
            .master_size
            .is_some_and(|size| !(10..=90).contains(&size))
        {
            return bad("master_size", "a percentage from 10 to 90");
        }
        if self.masters.is_some_and(|count| !(1..=16).contains(&count)) {
            return bad("masters", "1 to 16 windows");
        }
        if let Some(app) = self.apps.iter().find(|app| !is_app_id(app)) {
            let reason = format!(
                "{app:?} is no application id, the name of its .desktop file without the ending"
            );
            return Some(("apps", reason));
        }
        let wrong_folder = |folder: &&String| !is_path_text(folder, in_project);
        if let Some(folder) = self.terminals.iter().find(wrong_folder) {
            return Some(("terminals", path_problem(folder)));
        }
        if let Some(reason) = self.open.iter().find_map(|item| item.problem(in_project)) {
            return Some(("open", reason));
        }
        let elsewhere = |what: &str| format!("{what:?} is not among what opens on this workspace");
        for (what, size) in &self.sizes {
            if !(1..=1000).contains(size) {
                return bad("sizes", "a percentage from 1 to 1000");
            }
            if !self.has(what) {
                return Some(("sizes", elsewhere(what)));
            }
        }
        if let Some(reason) = self.group_problem() {
            return Some(("groups", reason));
        }
        if let Some(problem) = self.order_problem() {
            return Some(problem);
        }
        let master = self.master.as_deref()?;
        let known = self.apps.iter().any(|app| app == master)
            || self.open.iter().any(|item| item.text() == master)
            || (master == TERMINAL && !self.terminals.is_empty());
        (!known).then(|| ("master", elsewhere(master)))
    }

    /// The size of `what`, as in [`Self::sizes`].
    #[must_use]
    pub fn size_of(&self, what: &str) -> u16 {
        self.sizes.get(what).copied().unwrap_or(100)
    }

    /// What has the master area: an application id or [`TERMINAL`]. `None` if nothing opens here.
    #[must_use]
    pub fn master(&self) -> Option<&str> {
        let terminal = || (!self.terminals.is_empty()).then_some(TERMINAL);
        self.master
            .as_deref()
            .or_else(|| self.apps.first().map(String::as_str))
            .or_else(|| self.open.first().map(SceneItem::text))
            .or_else(terminal)
    }
}

fn wrong(field: impl Into<String>, reason: impl Into<String>) -> ProtoError {
    ProtoError::Validation {
        field: field.into(),
        reason: reason.into(),
    }
}

impl Scene {
    /// Reads a scene from the text of its file.
    ///
    /// # Errors
    /// [`ProtoError`] naming what is wrong and where.
    pub fn parse(text: &str) -> Result<Self, ProtoError> {
        let scene: Self = toml::from_str(text)?;
        scene.validate()?;
        Ok(scene)
    }

    /// Checks everything that can be checked without looking at the computer.
    ///
    /// # Errors
    /// [`ProtoError::Validation`] naming the first field that is wrong.
    pub fn validate(&self) -> Result<(), ProtoError> {
        let name = self.name.trim();
        if name.is_empty()
            || name.chars().count() > MAX_NAME_CHARS
            || name.chars().any(char::is_control)
        {
            return Err(wrong(
                "name",
                format!("a name of 1 to {MAX_NAME_CHARS} characters in one line is needed"),
            ));
        }
        if let Some(project) = self.project.as_ref().filter(|p| !is_path_text(p, false)) {
            let reason = format!("{project:?} must begin with / or ~/ and have no .. in it");
            return Err(wrong("project", reason));
        }
        let mut seen = BTreeSet::new();
        for (index, place) in self.workspaces.iter().enumerate() {
            if !seen.insert(place.number) {
                let reason = format!("workspace {} is there twice", place.number);
                return Err(wrong(format!("workspace[{index}].number"), reason));
            }
            if let Some((field, reason)) = place.problem(self.project.is_some()) {
                return Err(wrong(format!("workspace[{index}].{field}"), reason));
            }
        }
        if self.starts() == 0 || self.starts() > MAX_SCENE_STARTS {
            return Err(wrong(
                "workspace",
                format!("a scene starts 1 to {MAX_SCENE_STARTS} programs and terminals"),
            ));
        }
        if self.show.is_some_and(|number| !(1..=9).contains(&number)) {
            return Err(wrong("show", "workspaces are numbered 1 to 9"));
        }
        Ok(())
    }

    /// The place that `text` in it means: [`folder_path`], or in its project.
    #[must_use]
    pub fn path_of(&self, text: &str, home: &Path) -> PathBuf {
        let whole = text.starts_with('/') || text.starts_with('~');
        self.project.as_deref().filter(|_| !whole).map_or_else(
            || folder_path(text, home),
            // `components` takes the `.` out.
            |project| folder_path(project, home).join(text).components().collect(),
        )
    }

    /// How many programs, documents and terminals it has.
    #[must_use]
    pub fn starts(&self) -> usize {
        let each = |place: &SceneWorkspace| {
            let programs = place.apps.len().saturating_add(place.open.len());
            programs.saturating_add(place.terminals.len())
        };
        self.workspaces.iter().map(each).sum()
    }
}

/// Whether `text` names a place: absolute, below the home folder or, `in_project`, relative.
fn is_path_text(text: &str, in_project: bool) -> bool {
    let whole = text == "~" || text.starts_with("~/") || text.starts_with('/');
    let relative = in_project && !text.is_empty() && !text.starts_with('~');
    (whole || relative)
        && !text.chars().any(char::is_control)
        && !Path::new(text)
            .components()
            .any(|part| part == std::path::Component::ParentDir)
}

fn path_problem(text: &str) -> String {
    format!("{text:?} must begin with / or ~/, or be in the scene's project, and have no .. in it")
}

/// The folder that `text` in [`SceneWorkspace::terminals`] means.
#[must_use]
pub fn folder_path(text: &str, home: &Path) -> PathBuf {
    text.strip_prefix('~').map_or_else(
        || PathBuf::from(text),
        |rest| home.join(rest.trim_start_matches('/')),
    )
}

/// Whether `id` can name a scene: the name of its file without `.toml`.
#[must_use]
pub fn is_scene_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_ID_BYTES
        && !id.starts_with('-')
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
}

/// Where scene files are, below the configuration folder (`~/.config/trellis`).
#[must_use]
pub fn scenes_dir(config_dir: &Path) -> PathBuf {
    config_dir.join("scenes")
}

/// Reads the scene `id` from `dir`.
///
/// # Errors
/// [`ProtoError`] if there is none, it cannot be read, or it is not valid.
pub fn load(dir: &Path, id: &str) -> Result<Scene, ProtoError> {
    if !is_scene_id(id) {
        return Err(wrong("scene", format!("{id:?} is no name of a scene")));
    }
    let path = dir.join(format!("{id}.toml"));
    let text = read_capped(&path, MAX_FILE_BYTES)
        .map_err(|err| wrong("scene", format!("{}: {err}", path.display())))?;
    Scene::parse(&text)
}

/// The ids of the scene files in `dir`, sorted. None if there is no such folder.
#[must_use]
pub fn list(dir: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let ids: BTreeSet<String> = entries
        .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
        .filter_map(|name| Some(name.strip_suffix(".toml")?.to_owned()))
        .filter(|id| is_scene_id(id))
        .collect();
    ids.into_iter().take(MAX_SCENES).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn what_a_layout_remembers_names_windows_by_their_place() -> TestResult {
        let text = "name = \"Work\"\n[[workspace]]\nnumber = 1\nlayout = \"tree\"\n\
                    apps = [\"web\", \"cad\"]\nterminals = [\"~\", \"~\"]\n\
                    order = [\"~\", \"web\", \"~\", \"cad\"]\n\
                    groups = [{ tabs = [\"cad\", \"web\"] }]\n\
                    memory = { tree = [\"columns\", 0.5, { window = 1 }, { window = 3 }] }\n";
        let scene = Scene::parse(text)?;
        assert_eq!(Scene::parse(&toml::to_string(&scene)?)?, scene);
        let place = scene.workspaces.first().ok_or("none")?;
        let slots = [("~", 0), ("web", 0), ("~", 1), ("cad", 0), ("~", 2)];
        let slots = slots.map(|(what, nth)| place.slot_of(what, nth));
        // The tabs share the tile of the first of them.
        assert_eq!(slots, [Some(0), Some(1), Some(2), Some(1), None]);
        assert_eq!(place.slot_at(3), Some(1));
        let wrong = [
            ("window = 3", "window = 5", "no window 5"),
            ("layout = \"tree\"\n", "", "the layout it is of"),
            ("\"~\", \"web\", \"~\"", "\"~\", \"~\", \"~\"", "more often"),
        ];
        for (from, to, why) in wrong {
            let said = Scene::parse(&text.replace(from, to)).err().ok_or(to)?;
            assert!(said.to_string().contains(why), "{said}");
        }
        Ok(())
    }

    const PRINTING: &str = r#"
name = "3D printing"
show = 1
[[workspace]]
number = 1
layout = "monocle"
apps = ["com.orcaslicer.OrcaSlicer"]
[[workspace]]
number = 2
apps = ["brave-browser"]
[[workspace]]
number = 4
terminals = ["~", "/srv/prints"]
"#;

    #[test]
    fn groups_are_told_apart_by_name_and_number() -> TestResult {
        let with = |groups: &str| {
            Scene::parse(&format!(
                "name = \"x\"\n[[workspace]]\nnumber = 1\napps = [\"a\", \"b\"]\n\
                 terminals = [\"~\", \"/srv\", \"~\"]\nmaster = \"terminal\"\ngroups = [{groups}]\n"
            ))
        };
        let scene =
            with("{ tabs = [\"b\", \"/srv\"] }, { tabs = [\"~\", \"a\", \"~\"], shown = \"a\" }")?;
        assert_eq!(Scene::parse(&toml::to_string(&scene)?)?, scene);
        let place = scene.workspaces.first().ok_or("no workspace")?;
        let tab = |group, index, shown| {
            Some(SceneTab {
                group,
                index,
                shown,
            })
        };
        assert_eq!(place.tab_of("b", 0), tab(0, 0, true));
        assert_eq!(place.tab_of("~", 0), tab(1, 0, false));
        assert_eq!(place.tab_of("a", 0), tab(1, 1, true));
        assert_eq!(place.tab_of("~", 1), tab(1, 2, false));
        assert_eq!(place.tab_of("~", 2), None);
        assert_eq!(place.master_group(), Some(1));
        for wrong in [
            "{ tabs = [\"a\"] }",
            "{ tabs = [\"a\", \"c\"] }",
            "{ tabs = [\"a\", \"a\"] }",
            "{ tabs = [\"a\", \"b\"] }, { tabs = [\"a\", \"~\"] }",
            "{ tabs = [\"a\", \"b\"], shown = \"~\" }",
        ] {
            assert!(with(wrong).is_err(), "{wrong}");
        }
        Ok(())
    }

    #[test]
    fn a_scene_reads_and_writes() -> TestResult {
        let scene = Scene::parse(PRINTING)?;
        assert_eq!((scene.starts(), scene.show), (4, Some(1)));
        let first = scene.workspaces.first().ok_or("no workspace")?;
        assert_eq!(first.layout, Some(LayoutId::MONOCLE));
        let masters: Vec<_> = scene
            .workspaces
            .iter()
            .map(SceneWorkspace::master)
            .collect();
        let expected = ["com.orcaslicer.OrcaSlicer", "brave-browser", TERMINAL];
        assert_eq!(masters, expected.map(Some));
        let named = PRINTING.replace("[\"brave-browser\"]", "[\"a\", \"b\"]\nmaster = \"b\"");
        let named = Scene::parse(&named)?;
        let second = named.workspaces.get(1).ok_or("no second")?;
        assert_eq!(second.master(), Some("b"));
        assert_eq!(Scene::parse(&toml::to_string(&scene)?)?, scene);
        Ok(())
    }

    #[test]
    fn what_is_wrong_is_named() {
        let with = |place: &str| format!("name = \"x\"\n[[workspace]]\n{place}\n");
        for (text, field) in [
            (PRINTING.replace("3D printing", " "), "name"),
            (
                with("number = 1\napps = [\"a\"]\nmaster = \"b\""),
                "workspace[0].master",
            ),
            (
                with("number = 1\napps = [\"a\"]\nmaster = \"terminal\""),
                "workspace[0].master",
            ),
            (PRINTING.replace("3D printing", "a\\nb"), "name"),
            (PRINTING.replace("show = 1", "show = 10"), "show"),
            (
                with("number = 1\nterminals = [\"~\"]\nmaster_size = 95"),
                "workspace[0].master_size",
            ),
            (
                with("number = 1\nterminals = [\"~\"]\nsizes = { \"~\" = 0 }"),
                "workspace[0].sizes",
            ),
            (
                with("number = 1\nterminals = [\"~\"]\nsizes = { web = 50 }"),
                "workspace[0].sizes",
            ),
            (
                with("number = 1\nterminals = [\"~\"]\nmasters = 0"),
                "workspace[0].masters",
            ),
            (
                PRINTING.replace("number = 2", "number = 1"),
                "workspace[1].number",
            ),
            (
                with("number = 0\nterminals = [\"~\"]"),
                "workspace[0].number",
            ),
            (with("number = 1"), "workspace"),
            (
                with("number = 1\napps = [\"../evil\"]"),
                "workspace[0].apps",
            ),
            (with("number = 1\napps = [\"-x\"]"), "workspace[0].apps"),
            (
                with("number = 1\nterminals = [\"prints\"]"),
                "workspace[0].terminals",
            ),
            (
                with("number = 1\nterminals = [\"~other\"]"),
                "workspace[0].terminals",
            ),
            (
                with("number = 1\nterminals = [\"~/../x\"]"),
                "workspace[0].terminals",
            ),
            (
                with(&format!(
                    "number = 1\nterminals = [{}]",
                    "\"~\",".repeat(25)
                )),
                "workspace",
            ),
        ] {
            let named = match Scene::parse(&text) {
                Err(ProtoError::Validation { field, .. }) => field,
                other => format!("{other:?}"),
            };
            assert_eq!(named, field, "{text}");
        }
        // No command can be smuggled in.
        assert!(Scene::parse(&with("number = 1\ncommands = [\"rm\"]")).is_err());
    }

    const PROJECT: &str = r#"
name = "Lamp"
project = "~/Projects/lamp"
[[workspace]]
number = 1
terminals = ["."]
sizes = { "lamp.3mf" = 150 }
open = [
    { path = "lamp.3mf", with = "com.orcaslicer.OrcaSlicer" },
    { path = "~/notes.md" },
    { page = "https://example.org/lamps?a=b" },
]
"#;

    #[test]
    fn settings_are_read_written_and_checked() -> TestResult {
        let with = |settings: &str| {
            Scene::parse(&format!(
                "name = \"A\"\nwhile_on = {{ {settings} }}\n[[workspace]]\nnumber = 1\napps = [\"a\"]\n"
            ))
        };
        let scene = with("stay_awake = \"on\", do_not_disturb = true")?;
        let settings = SceneSettings {
            stay_awake: Some(StayAwakeLevel::Idle),
            do_not_disturb: true,
        };
        assert_eq!(scene.while_on, Some(settings));
        assert_eq!(Scene::parse(&toml::to_string(&scene)?)?, scene);
        assert_eq!(with("")?.while_on, Some(SceneSettings::default()));
        for wrong in ["stay_awake = \"ever\"", "night_light = true"] {
            assert!(with(wrong).is_err(), "{wrong}");
        }
        Ok(())
    }

    #[test]
    fn a_project_has_files_folders_and_pages() -> TestResult {
        let scene = Scene::parse(PROJECT)?;
        assert_eq!(scene.starts(), 4);
        let place = scene.workspaces.first().ok_or("no workspace")?;
        assert_eq!(place.master(), Some("lamp.3mf"));
        assert_eq!(place.size_of("lamp.3mf"), 150);
        let home = Path::new("/home/someone");
        for (text, path) in [
            (".", "/home/someone/Projects/lamp"),
            ("parts/a b.3mf", "/home/someone/Projects/lamp/parts/a b.3mf"),
            ("~/notes.md", "/home/someone/notes.md"),
            ("/srv", "/srv"),
        ] {
            let found = scene.path_of(text, home);
            assert_eq!(found.as_os_str(), path, "{text}");
        }
        assert_eq!(Scene::parse(&toml::to_string(&scene)?)?, scene);
        Ok(())
    }

    #[test]
    fn what_is_wrong_in_a_project_is_named() {
        for (from, to, field) in [
            ("~/Projects/lamp", "lamp", "project"),
            ("~/Projects/lamp", "~/../x", "project"),
            ("project = ", "# ", "workspace[0].terminals"),
            ("\"lamp.3mf\",", "\"../lamp.3mf\",", "workspace[0].open"),
            ("\"~/notes.md\"", "\"~other/x\"", "workspace[0].open"),
            ("\"~/notes.md\"", "\"\"", "workspace[0].open"),
            ("https://", "file:///", "workspace[0].open"),
            ("https://", "javascript:", "workspace[0].open"),
            ("https://", "--new-window ", "workspace[0].open"),
            ("lamps?", "lamps ?", "workspace[0].open"),
            ("page = ", "path = \"a\", page = ", "workspace[0].open"),
            ("com.orcaslicer", "../com", "workspace[0].open"),
            ("{ \"lamp.3mf\"", "{ \"other\"", "workspace[0].sizes"),
        ] {
            let text = PROJECT.replacen(from, to, 1);
            assert_ne!(text, PROJECT, "{from}");
            let named = match Scene::parse(&text) {
                Err(ProtoError::Validation { field, .. }) => field,
                other => format!("{other:?}"),
            };
            assert_eq!(named, field, "{text}");
        }
    }

    #[test]
    fn folders_and_ids() {
        let home = Path::new("/home/someone");
        assert_eq!(folder_path("~", home), home);
        assert_eq!(folder_path("~/a b", home), home.join("a b"));
        assert_eq!(folder_path("/srv", home), Path::new("/srv"));
        for (id, valid) in [
            ("3d-printing", true),
            ("a_1", true),
            ("", false),
            ("-x", false),
            ("../x", false),
            ("A", false),
            ("a.b", false),
        ] {
            assert_eq!(is_scene_id(id), valid, "{id}");
        }
        assert!(!is_scene_id(&"a".repeat(65)));
    }

    #[test]
    fn files_are_listed_and_loaded() -> TestResult {
        let dir = std::env::temp_dir().join(format!("trellis-scenes-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("folder.toml"))?;
        std::fs::write(dir.join("printing.toml"), PRINTING)?;
        std::fs::write(dir.join("Not One.toml"), "")?;
        std::fs::write(dir.join("notes.txt"), "")?;
        std::fs::write(dir.join("large.toml"), "#".repeat(70_000))?;
        assert_eq!(list(&dir), ["folder", "large", "printing"]);
        assert_eq!(load(&dir, "printing")?.name, "3D printing");
        for id in ["folder", "large", "missing", "../printing"] {
            assert!(load(&dir, id).is_err(), "{id}");
        }
        std::fs::remove_dir_all(&dir)?;
        assert_eq!(list(&dir), [""; 0]);
        Ok(())
    }
}
