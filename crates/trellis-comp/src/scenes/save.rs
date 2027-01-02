//! Saving what is open as a scene: `trellis-scene save NAME`.
//!
//! What is open is read from what a reload would keep ([`ReloadCheckpoint`]). Only what a scene
//! can say is saved: which installed programs are on which workspace, the folders of the
//! terminals, the layouts and the masters. Not what runs in a terminal, and no command line,
//! which may have a password in it.
//!
//! Files are saved in two cases: a scene opened them, or they are in the project the scene is for
//! and their program was started with them. Those that the user opened from a program's own menu
//! cannot be seen from outside.
//!
//! # Research (Rule #0; behaviour only)
//! - **KDE** saves a session on demand and starts all of it at the next login; **GNOME** gave
//!   its own up. A scene is started when wanted, and there can be many.
//! - **i3** `i3-save-tree` writes a layout that has to be edited by hand before it can be used.
//!   A saved scene works as it is.

use std::collections::BTreeMap;
use std::fs::{DirBuilder, OpenOptions};
use std::io::{self, Write as _};
use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _};
use std::path::{Path, PathBuf};

use trellis_layout::Memory;
use trellis_proto::LayoutId;
use trellis_proto::desktop_apps::InstalledApp;
use trellis_proto::scene::{Scene, SceneGroup, SceneItem, SceneWorkspace, TERMINAL};

use super::{memory, short};
use crate::tags::TagMask;
use crate::workspace::{SavedTab, TagLayoutState};

/// What stands above a saved scene.
const HEADER: &str = "\
# Saved with `trellis-scene save`. Change it as you like: take out what does not belong to it.

";

/// An open window, in tiling order.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Open {
    pub tag_mask: u16,
    pub what: What,
    /// Whether it floats by itself, and so cannot have the master area.
    pub floating: bool,
    /// Its share of the row or column it is tiled in.
    pub share: f32,
    /// Which tab of a group it is.
    pub tab: Option<SavedTab>,
    /// The window itself.
    pub id: u64,
}

/// How the workspaces are arranged now.
pub(super) struct Now<'a> {
    pub arrangement_of: &'a dyn Fn(TagMask) -> Option<TagLayoutState>,
    /// What a layout remembers of the windows there.
    pub memory_of: &'a dyn Fn(TagMask, LayoutId) -> Option<Memory>,
}

/// The tabs found so far on one workspace, and what a scene calls them.
#[derive(Default)]
struct Tabs(Vec<(SavedTab, String)>);

impl Tabs {
    fn note(&mut self, window: &Open, name: &str) {
        self.0.extend(window.tab.map(|tab| (tab, name.to_owned())));
    }

    /// The groups with more than one window that a scene can start.
    fn groups(mut self) -> Vec<SceneGroup> {
        self.0.sort_by_key(|(tab, _)| (tab.group, tab.index));
        self.0
            .chunk_by(|(one, _), (other, _)| one.group == other.group)
            .filter(|tabs| tabs.len() > 1)
            .map(|tabs| {
                let mut shown = tabs.iter().skip(1).filter(|(tab, _)| tab.shown);
                SceneGroup {
                    tabs: tabs.iter().map(|(_, name)| name.clone()).collect(),
                    shown: shown.next().map(|(_, name)| name.clone()),
                }
            })
            .collect()
    }
}

/// What an open window is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum What {
    /// A terminal, with its folder.
    Terminal(PathBuf),
    /// A program, by the name of its window and its executable.
    App {
        app_id: String,
        program: String,
        documents: Documents,
    },
}

/// What is open in a window, as far as that can be seen.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Documents {
    /// The application's id and the file or page, if a scene opened the window.
    pub by_scene: Option<(String, Document)>,
    /// Files and folders that its program was started with.
    pub given: Vec<PathBuf>,
}

/// Something that a scene can open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Document {
    /// An absolute path.
    Path(PathBuf),
    /// The address of a web page.
    Page(String),
}

/// What a scene is made with.
pub(super) struct Making<'a> {
    pub apps: &'a [InstalledApp],
    pub home: &'a Path,
    /// The folder of the project it is for.
    pub project: Option<&'a Path>,
    /// Whether the application with this id can be given this file.
    pub can_open: &'a dyn Fn(&str, &Path) -> bool,
}

impl Making<'_> {
    /// `path` as the scene's file has it, or `None` if it cannot be written there.
    fn text_of(&self, path: &Path) -> Option<String> {
        text_in(self.project, self.home, path)
    }

    /// The application of a window, and the scene's entries for what is open in it.
    fn items_of(
        &self,
        app_id: &str,
        program: &str,
        documents: &Documents,
    ) -> Option<(&InstalledApp, Vec<SceneItem>)> {
        let by_scene = documents.by_scene.as_ref();
        let app = by_scene
            .and_then(|(id, _)| self.apps.iter().find(|app| &app.id == id))
            .or_else(|| app_of(self.apps, app_id, program))?;
        let item = |path, page| SceneItem {
            path,
            page,
            with: Some(app.id.clone()),
        };
        let items = match by_scene {
            Some((_, Document::Page(page))) => vec![item(None, Some(page.clone()))],
            Some((_, Document::Path(path))) => self
                .text_of(path)
                .map(|text| item(Some(text), None))
                .into_iter()
                .collect(),
            None => documents
                .given
                .iter()
                .filter(|path| {
                    self.project
                        .is_some_and(|project| path.starts_with(project))
                })
                .filter(|path| (self.can_open)(&app.id, path))
                .filter_map(|path| Some(item(Some(self.text_of(path)?), None)))
                .collect(),
        };
        Some((app, items))
    }
}

/// Workspace `number` of a scene, with nothing on it.
const fn empty(number: u8) -> SceneWorkspace {
    SceneWorkspace {
        number,
        layout: None,
        master_size: None,
        masters: None,
        apps: Vec::new(),
        terminals: Vec::new(),
        master: None,
        sizes: BTreeMap::new(),
        open: Vec::new(),
        groups: Vec::new(),
        order: Vec::new(),
        memory: BTreeMap::new(),
    }
}

/// The scene that has `open`, and what could not be saved, in words.
pub(super) fn scene_of(
    name: &str,
    open: &[Open],
    show: Option<u8>,
    now: &Now<'_>,
    making: &Making<'_>,
) -> (Scene, Vec<String>) {
    let mut workspaces: Vec<SceneWorkspace> = Vec::new();
    let mut problems = Vec::new();
    for number in 1..=9_u8 {
        let Some(tags) = TagMask::from_tag(number) else {
            continue;
        };
        let mut place = empty(number);
        let mut ordered = Vec::new();
        let mut grouped = Tabs::default();
        // A window on several workspaces belongs to the first.
        for window in open.iter().filter(|w| first_tag(w.tag_mask) == Some(tags)) {
            let (id, sized) = match &window.what {
                What::Terminal(folder) => {
                    // One that cannot be written there becomes the home folder.
                    let folder = making.text_of(folder).unwrap_or_else(|| "~".to_owned());
                    place.terminals.push(folder.clone());
                    grouped.note(window, &folder);
                    ordered.push((window.id, folder.clone()));
                    (TERMINAL.to_owned(), folder)
                }
                What::App {
                    app_id,
                    program,
                    documents,
                } => {
                    let Some((app, items)) = making.items_of(app_id, program, documents) else {
                        problems.push(format!("{} is not in the list of programs", short(app_id)));
                        continue;
                    };
                    if !items.is_empty() {
                        // All windows of a program were started with the same files.
                        let old = |item: &SceneItem| {
                            let all = workspaces.iter().chain([&place]);
                            all.flat_map(|place| &place.open).any(|one| one == item)
                        };
                        let new: Vec<_> = items.into_iter().filter(|item| !old(item)).collect();
                        let Some(text) = new.first().map(|item| item.text().to_owned()) else {
                            continue;
                        };
                        place.open.extend(new);
                        grouped.note(window, &text);
                        ordered.push((window.id, text.clone()));
                        note(&mut place, window, text.clone(), text);
                        continue;
                    }
                    let known = |place: &SceneWorkspace| place.apps.contains(&app.id);
                    if workspaces.iter().any(known) {
                        problems.push(format!(
                            "only one window of {} can have a workspace",
                            short(&app.name)
                        ));
                        continue;
                    }
                    if !known(&place) {
                        place.apps.push(app.id.clone());
                        grouped.note(window, &app.id);
                        ordered.push((window.id, app.id.clone()));
                    }
                    (app.id.clone(), app.id.clone())
                }
            };
            note(&mut place, window, id, sized);
        }
        if place.apps.is_empty() && place.terminals.is_empty() && place.open.is_empty() {
            continue;
        }
        place.groups = grouped.groups();
        let (ids, names): (Vec<u64>, Vec<String>) = ordered.into_iter().unzip();
        if let Some(arranged) = (now.arrangement_of)(tags) {
            place.layout = Some(arranged.layout);
            place.master_size = percent(arranged.mfact);
            place.masters = Some(arranged.nmaster).filter(|count| (1..=16).contains(count));
            let memory = (now.memory_of)(tags, arranged.layout).filter(|_| ids.len() > 1);
            let memory = memory.and_then(|memory| memory::to_scene(&memory, &ids));
            place.memory = memory.unwrap_or_default();
        }
        if names.len() > 1 {
            place.order = names;
        }
        workspaces.push(place);
    }
    problems.dedup();
    let scene = Scene {
        name: name.trim().to_owned(),
        show,
        project: making
            .project
            .and_then(|project| whole_text(project, making.home)),
        workspaces,
    };
    (scene, problems)
}

/// Notes the size of `window`, called `sized`, and that it is the master if it is the first.
fn note(place: &mut SceneWorkspace, window: &Open, id: String, sized: String) {
    if window.floating {
        return;
    }
    let size = share_percent(window.share);
    if size != 100 {
        // Of two terminals in one folder, the first decides.
        place.sizes.entry(sized).or_insert(size);
    }
    place.master.get_or_insert(id);
}

/// The share of a tile as a scene has it.
fn share_percent(share: f32) -> u16 {
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "clamped; not a number becomes 0, and that 1"
    )]
    let percent = (share * 100.0).round().clamp(1.0, 1000.0) as u16;
    percent.max(1)
}

/// A master share as a scene has it.
fn percent(share: f32) -> Option<u8> {
    (10..=90_u8).min_by(|a, b| {
        let off = |pct: &u8| (f32::from(*pct) / 100.0 - share).abs();
        off(a).total_cmp(&off(b))
    })
}

fn first_tag(mask: u16) -> Option<TagMask> {
    (1..=9)
        .filter_map(TagMask::from_tag)
        .find(|tag| tag.bits() & mask != 0)
}

/// The installed application a window belongs to: by its id, by the window name its entry
/// announces, or by its program, if no other application has the same.
fn app_of<'a>(apps: &'a [InstalledApp], app_id: &str, program: &str) -> Option<&'a InstalledApp> {
    let named = |name: &str| name.eq_ignore_ascii_case(app_id);
    let runs = |app: &&InstalledApp| {
        let own = app.argv.first().map(|own| Path::new(own).file_name());
        own.is_some_and(|own| own.is_some() && own == Path::new(program).file_name())
    };
    apps.iter()
        .find(|app| named(&app.id))
        .or_else(|| {
            apps.iter()
                .find(|app| app.window_class.as_deref().is_some_and(named))
        })
        .or_else(|| {
            let mut all = apps.iter().filter(runs);
            all.next().filter(|_| all.next().is_none())
        })
}

/// `path` as the file of a scene for `project` has it, or `None` if it cannot be written there.
pub(super) fn text_in(project: Option<&Path>, home: &Path, path: &Path) -> Option<String> {
    let inside = project.and_then(|project| path.strip_prefix(project).ok());
    let inside = inside.map(|rest| match rest.to_str() {
        Some("") => Some("."),
        // The home folder stands for that.
        text => text.filter(|text| !text.starts_with('~')),
    });
    let text = inside.flatten().map(str::to_owned);
    text.or_else(|| whole_text(path, home))
        .filter(|text| !text.chars().any(char::is_control))
}

/// `path` from the home folder or from the root.
fn whole_text(path: &Path, home: &Path) -> Option<String> {
    match path.strip_prefix(home) {
        Ok(rest) if rest.as_os_str().is_empty() => Some("~".to_owned()),
        Ok(rest) => rest.to_str().map(|rest| format!("~/{rest}")),
        Err(_) => path.to_str().map(str::to_owned),
    }
}

/// The files and folders that a program was started with, among `args` (without the program).
/// Only what is there is one: an argument that is no path may be anything, a password included.
pub(super) fn files_in(args: &[String], cwd: Option<&Path>) -> Vec<PathBuf> {
    let path_of = |arg: &String| {
        let path = match trellis_proto::desktop_exec::path_of_file_url(arg) {
            Some(path) => path,
            None if arg.starts_with('-') => return None,
            None => cwd.map_or_else(|| PathBuf::from(arg), |cwd| cwd.join(arg)),
        };
        let path = path.is_absolute().then_some(path)?.canonicalize().ok()?;
        (path.is_file() || path.is_dir()).then_some(path)
    };
    args.iter().filter_map(path_of).collect()
}

/// The file name for a scene called `name`: "3D printing" is `3d-printing`.
pub(super) fn id_for(name: &str) -> Option<String> {
    let plain: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    let words: Vec<&str> = plain.split('-').filter(|word| !word.is_empty()).collect();
    let id = words.join("-");
    trellis_proto::scene::is_scene_id(&id).then_some(id)
}

/// So many old files of one scene are kept besides `ID.toml.old`.
const MAX_OLDER: u16 = 1000;

/// Writes `scene` as `id` below `dir`. One that is there already is only replaced if `replace`,
/// and is kept beside it as `ID.toml.old`, earlier ones as `ID.toml.old.1` and so on.
///
/// # Errors
/// In words for the user.
pub(super) fn write(dir: &Path, id: &str, scene: &Scene, replace: bool) -> Result<(), String> {
    scene.validate().map_err(|err| err.to_string())?;
    let text = toml::to_string(scene).map_err(|err| err.to_string())?;
    let path = dir.join(format!("{id}.toml"));
    let old = dir.join(format!("{id}.toml.old"));
    let failed = |err: io::Error| format!("{} could not be written: {err}", path.display());
    // One that is there stays as the user made it, perhaps a link.
    let made = DirBuilder::new().recursive(true).mode(0o700).create(dir);
    made.map_err(failed)?;
    if replace && path.exists() && old.exists() {
        // The one before that is kept too: it can be the only one that the user wrote.
        let older = (1..MAX_OLDER)
            .map(|n| dir.join(format!("{id}.toml.old.{n}")))
            .find(|older| !older.exists());
        let older = older.ok_or("There are too many old files of this scene.")?;
        std::fs::rename(&old, older).map_err(failed)?;
    }
    let set_aside = || match std::fs::rename(&path, &old) {
        Ok(()) => Ok(true),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(failed(err)),
    };
    let moved = replace && set_aside()?;
    // Never over a file that is there.
    let written = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)
        .and_then(|mut file| {
            let done = file.write_all(format!("{HEADER}{text}").as_bytes());
            if done.is_err() {
                let _ = std::fs::remove_file(&path);
            }
            done
        });
    written.map_err(|err| {
        if moved {
            let _ = std::fs::rename(&old, &path);
        }
        if err.kind() == io::ErrorKind::AlreadyExists {
            format!("There is a scene {id} already. To replace it: trellis-scene save --replace …")
        } else {
            failed(err)
        }
    })
}

#[cfg(test)]
mod tests {
    use trellis_test_support::scratch::ScratchDir;

    use super::*;

    const NOTHING: Now<'_> = Now {
        arrangement_of: &|_| None,
        memory_of: &|_, _| None,
    };

    fn app(id: &str, class: Option<&str>, program: &str) -> InstalledApp {
        InstalledApp {
            id: id.to_owned(),
            name: id.to_owned(),
            description: String::new(),
            argv: vec![program.to_owned()],
            terminal: false,
            is_terminal: false,
            window_class: class.map(str::to_owned),
        }
    }

    fn window(tag_mask: u16, app_id: &str, program: &str) -> Open {
        let what = What::App {
            app_id: app_id.to_owned(),
            program: program.to_owned(),
            documents: Documents::default(),
        };
        Open {
            tag_mask,
            what,
            floating: false,
            share: 1.0,
            tab: None,
            id: 0,
        }
    }

    fn terminal(tag_mask: u16, folder: &str) -> Open {
        Open {
            tag_mask,
            what: What::Terminal(folder.into()),
            floating: false,
            share: 1.456,
            tab: None,
            id: 0,
        }
    }

    #[test]
    fn what_is_open_becomes_a_scene() -> Result<(), Box<dyn std::error::Error>> {
        let apps = [
            app("org.slicer", None, "slicer"),
            app("web", Some("Web-Browser"), "/usr/bin/web"),
            app("cad", None, "/opt/cad"),
            app("game-a", None, "flatpak"),
            app("game-b", None, "flatpak"),
        ];
        let mut palette = window(1, "org.slicer", "slicer");
        palette.floating = true;
        let open = [
            palette,
            terminal(1, "/home/a/work"),
            window(1, "Org.Slicer", "slicer"),
            window(0b110, "web-browser", "x"),
            window(0b1000, "other", "/usr/bin/cad"),
            terminal(0b1000, "/home/a"),
            terminal(0b1000, "/srv"),
            window(0b1000, "unknown", "/usr/bin/flatpak"),
            window(0b1_0000, "web-browser", "x"),
        ];
        let arranged = |tags: TagMask| {
            (tags.bits() == 0b10).then_some(TagLayoutState {
                layout: LayoutId::MONOCLE,
                mfact: 0.649_999,
                nmaster: 2,
            })
        };
        let home = Path::new("/home/a");
        let making = Making {
            apps: &apps,
            home,
            project: None,
            can_open: &|_, _| true,
        };
        let now = Now {
            arrangement_of: &arranged,
            memory_of: &|_, _| None,
        };
        let (scene, problems) = scene_of(" Work ", &open, Some(2), &now, &making);
        scene.validate()?;
        let expected = Scene::parse(
            "name = \"Work\"\nshow = 2\n\
             [[workspace]]\nnumber = 1\napps = [\"org.slicer\"]\nterminals = [\"~/work\"]\n\
             order = [\"org.slicer\", \"~/work\"]\n\
             master = \"terminal\"\nsizes = { \"~/work\" = 146 }\n\
             [[workspace]]\nnumber = 2\napps = [\"web\"]\nmaster = \"web\"\n\
             layout = \"monocle\"\nmaster_size = 65\nmasters = 2\n\
             [[workspace]]\nnumber = 4\napps = [\"cad\"]\nterminals = [\"~\", \"/srv\"]\n\
             order = [\"cad\", \"~\", \"/srv\"]\n\
             master = \"cad\"\nsizes = { \"~\" = 146, \"/srv\" = 146 }\n",
        )?;
        assert_eq!(scene, expected);
        assert_eq!(
            problems,
            [
                "unknown is not in the list of programs",
                "only one window of web can have a workspace"
            ]
        );
        Ok(())
    }

    #[test]
    fn tabs_are_saved_as_groups() -> Result<(), Box<dyn std::error::Error>> {
        let apps = [app("web", None, "web"), app("cad", None, "cad")];
        let tab = |mut window: Open, group, index, shown| {
            window.tab = Some(SavedTab {
                group,
                index,
                shown,
            });
            window
        };
        let mut open = [
            tab(terminal(1, "/home/a"), 7, 2, false),
            tab(window(1, "web", "web"), 7, 1, true),
            // A second window of a program is no tab of its own.
            tab(window(1, "web", "web"), 7, 3, false),
            tab(terminal(1, "/home/a"), 7, 0, false),
            // Nothing else of this group can be started.
            tab(window(1, "cad", "cad"), 9, 0, false),
            tab(window(1, "unknown", "x"), 9, 1, true),
        ];
        for window in &mut open {
            window.share = 1.0;
        }
        let making = Making {
            apps: &apps,
            home: Path::new("/home/a"),
            project: None,
            can_open: &|_, _| true,
        };
        let (scene, _) = scene_of("Tabs", &open, None, &NOTHING, &making);
        scene.validate()?;
        let expected = Scene::parse(
            "name = \"Tabs\"\n[[workspace]]\nnumber = 1\napps = [\"web\", \"cad\"]\n\
             terminals = [\"~\", \"~\"]\n\
             order = [\"~\", \"web\", \"~\", \"cad\"]\nmaster = \"terminal\"\n\
             groups = [{ tabs = [\"~\", \"web\", \"~\"], shown = \"web\" }]\n",
        )?;
        assert_eq!(scene, expected);
        Ok(())
    }

    #[test]
    fn a_scene_for_a_project_has_its_files() -> Result<(), Box<dyn std::error::Error>> {
        let apps = [
            app("slicer", None, "slicer"),
            app("web", None, "web"),
            app("notes", None, "notes"),
            app("game", None, "game"),
        ];
        let with = |mut window: Open, by_scene: Option<(&str, Document)>, given: &[&str]| {
            if let What::App { documents, .. } = &mut window.what {
                documents.by_scene = by_scene.map(|(id, what)| (id.to_owned(), what));
                documents.given = given.iter().map(PathBuf::from).collect();
            }
            window
        };
        let lamp = "/home/a/lamp";
        let parts = ["/home/a/lamp/a b.3mf", "/home/a/secret.txt", lamp];
        let page = Document::Page("https://a.b/c".to_owned());
        let far = Document::Path("/srv/x.md".into());
        let mut big = with(window(1, "slicer", "slicer"), None, &parts);
        big.share = 1.5;
        let open = [
            big,
            // Another window of the same process.
            with(window(0b10, "slicer", "slicer"), None, &parts),
            with(window(0b10, "Odd name", "x"), Some(("web", page)), &[]),
            with(window(0b10, "notes", "notes"), Some(("notes", far)), &[]),
            // Not a program that can be given a file.
            with(window(0b10, "game", "game"), None, &["/home/a/lamp/level"]),
            terminal(0b10, lamp),
            terminal(0b10, "/home/a/lamp/~x"),
        ];
        let making = Making {
            apps: &apps,
            home: Path::new("/home/a"),
            project: Some(Path::new(lamp)),
            can_open: &|id, _| id != "game",
        };
        let (scene, problems) = scene_of("Lamp", &open, None, &NOTHING, &making);
        scene.validate()?;
        let expected = Scene::parse(
            "name = \"Lamp\"\nproject = \"~/lamp\"\n\
             [[workspace]]\nnumber = 1\nmaster = \"a b.3mf\"\nsizes = { \"a b.3mf\" = 150 }\n\
             open = [{ path = \"a b.3mf\", with = \"slicer\" }, { path = \".\", with = \"slicer\" }]\n\
             [[workspace]]\nnumber = 2\n\
             order = [\"https://a.b/c\", \"/srv/x.md\", \"game\", \".\", \"~/lamp/~x\"]\nmaster = \"https://a.b/c\"\napps = [\"game\"]\n\
             terminals = [\".\", \"~/lamp/~x\"]\nsizes = { \".\" = 146, \"~/lamp/~x\" = 146 }\n\
             open = [{ page = \"https://a.b/c\", with = \"web\" }, { path = \"/srv/x.md\", with = \"notes\" }]\n",
        )?;
        assert_eq!(scene, expected);
        assert_eq!(problems, Vec::<String>::new());
        Ok(())
    }

    #[test]
    fn only_files_that_are_there_are_seen_in_a_command_line() -> io::Result<()> {
        let dir = ScratchDir::new("scene-files")?;
        let root = dir.canonicalize()?;
        std::fs::write(root.join("a b.md"), "")?;
        std::fs::write(root.join("-c"), "")?;
        let url = format!("file://{}/a%20b.md", root.display());
        let args = ["-c", "hunter2", "a b.md", url.as_str(), "https://a/", "."];
        let args = args.map(str::to_owned);
        let file = root.join("a b.md");
        assert_eq!(files_in(&args, Some(&root)), [file.clone(), file, root]);
        assert_eq!(files_in(&args[..3], None), Vec::<PathBuf>::new());
        Ok(())
    }

    #[test]
    fn a_name_becomes_a_file_name() {
        for (name, id) in [
            ("3D printing", Some("3d-printing")),
            ("  a / ../b ", Some("a-b")),
            ("Übung 2", Some("bung-2")),
            ("日本", None),
            ("", None),
        ] {
            assert_eq!(id_for(name).as_deref(), id, "{name}");
        }
    }

    #[test]
    fn a_scene_is_only_replaced_when_told_to_and_the_old_one_is_kept()
    -> Result<(), Box<dyn std::error::Error>> {
        let dir = ScratchDir::new("scene-save")?;
        let scenes = dir.join("scenes");
        let named = |name: &str| {
            Scene::parse(&format!(
                "name = \"{name}\"\n[[workspace]]\nnumber = 1\nterminals = [\"~\"]\n"
            ))
        };
        write(&scenes, "a", &named("one")?, false)?;
        assert!(write(&scenes, "a", &named("two")?, false).is_err());
        assert_eq!(trellis_proto::scene::load(&scenes, "a")?, named("one")?);
        write(&scenes, "a", &named("two")?, true)?;
        assert_eq!(trellis_proto::scene::load(&scenes, "a")?, named("two")?);
        let old = std::fs::read_to_string(scenes.join("a.toml.old"))?;
        assert_eq!(Scene::parse(&old)?, named("one")?);
        assert_eq!(trellis_proto::scene::list(&scenes), ["a"]);
        // Replaced again and again, the first one is still there.
        write(&scenes, "a", &named("three")?, true)?;
        write(&scenes, "a", &named("two")?, true)?;
        for (file, name) in [
            ("a.toml.old", "three"),
            ("a.toml.old.1", "one"),
            ("a.toml.old.2", "two"),
        ] {
            let kept = std::fs::read_to_string(scenes.join(file))?;
            assert_eq!(Scene::parse(&kept)?, named(name)?, "{file}");
        }
        let mode = std::fs::metadata(scenes.join("a.toml"))?.permissions();
        assert_eq!(
            std::os::unix::fs::PermissionsExt::mode(&mode) & 0o777,
            0o600
        );
        write(&scenes, "b", &named("new")?, true)?;
        let nothing = Scene {
            workspaces: Vec::new(),
            ..named("x")?
        };
        assert!(write(&scenes, "a", &nothing, true).is_err());
        assert_eq!(trellis_proto::scene::load(&scenes, "a")?, named("two")?);
        Ok(())
    }
}
