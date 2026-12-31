//! Saving what is open as a scene: `trellis-scene save NAME`.
//!
//! What is open is read from what a reload would keep ([`ReloadCheckpoint`]). Only what a scene
//! can say is saved: which installed programs are on which workspace, the folders of the
//! terminals, the layouts and the masters. Not the documents, not what runs in a terminal, and
//! no command line, which may have a password in it.
//!
//! # Research (Rule #0; behaviour only)
//! - **KDE** saves a session on demand and starts all of it at the next login; **GNOME** gave
//!   its own up. A scene is started when wanted, and there can be many.
//! - **i3** `i3-save-tree` writes a layout that has to be edited by hand before it can be used.
//!   A saved scene works as it is.

use std::collections::BTreeMap;
use std::fs::OpenOptions;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};

use trellis_proto::desktop_apps::InstalledApp;
use trellis_proto::scene::{Scene, SceneWorkspace, TERMINAL};

use super::short;
use crate::tags::TagMask;
use crate::workspace::TagLayoutState;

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
}

/// What an open window is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum What {
    /// A terminal, with its folder.
    Terminal(PathBuf),
    /// A program, by the name of its window and its executable.
    App { app_id: String, program: String },
}

/// The scene that has `open`, and what could not be saved, in words.
pub(super) fn scene_of(
    name: &str,
    open: &[Open],
    show: Option<u8>,
    arrangement_of: impl Fn(TagMask) -> Option<TagLayoutState>,
    apps: &[InstalledApp],
    home: &Path,
) -> (Scene, Vec<String>) {
    let mut workspaces: Vec<SceneWorkspace> = Vec::new();
    let mut problems = Vec::new();
    for number in 1..=9_u8 {
        let Some(tags) = TagMask::from_tag(number) else {
            continue;
        };
        let mut place = SceneWorkspace {
            number,
            layout: None,
            master_size: None,
            masters: None,
            apps: Vec::new(),
            terminals: Vec::new(),
            master: None,
            sizes: BTreeMap::new(),
            open: Vec::new(),
        };
        // A window on several workspaces belongs to the first.
        for window in open.iter().filter(|w| first_tag(w.tag_mask) == Some(tags)) {
            let (id, sized) = match &window.what {
                What::Terminal(folder) => {
                    let folder = folder_text(folder, home);
                    place.terminals.push(folder.clone());
                    (TERMINAL.to_owned(), folder)
                }
                What::App { app_id, program } => {
                    let Some(app) = app_of(apps, app_id, program) else {
                        problems.push(format!("{} is not in the list of programs", short(app_id)));
                        continue;
                    };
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
                    }
                    (app.id.clone(), app.id.clone())
                }
            };
            let size = share_percent(window.share);
            if !window.floating && size != 100 {
                // Of two terminals in one folder, the first decides.
                place.sizes.entry(sized).or_insert(size);
            }
            if !window.floating && place.master.is_none() {
                place.master = Some(id);
            }
        }
        if place.apps.is_empty() && place.terminals.is_empty() {
            continue;
        }
        if let Some(now) = arrangement_of(tags) {
            place.layout = Some(now.layout);
            place.master_size = percent(now.mfact);
            place.masters = Some(now.nmaster).filter(|count| (1..=16).contains(count));
        }
        workspaces.push(place);
    }
    problems.dedup();
    let scene = Scene {
        name: name.trim().to_owned(),
        show,
        project: None,
        workspaces,
    };
    (scene, problems)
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

/// `folder` as a scene file has it. One that cannot be written there becomes the home folder.
fn folder_text(folder: &Path, home: &Path) -> String {
    let text = match folder.strip_prefix(home) {
        Ok(rest) if rest.as_os_str().is_empty() => None,
        Ok(rest) => rest.to_str().map(|rest| format!("~/{rest}")),
        Err(_) => folder.to_str().map(str::to_owned),
    };
    text.filter(|text| !text.chars().any(char::is_control))
        .unwrap_or_else(|| "~".to_owned())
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

/// Writes `scene` as `id` below `dir`. One that is there already is only replaced if `replace`,
/// and is kept beside it as `ID.toml.old`.
///
/// # Errors
/// In words for the user.
pub(super) fn write(dir: &Path, id: &str, scene: &Scene, replace: bool) -> Result<(), String> {
    scene.validate().map_err(|err| err.to_string())?;
    let text = toml::to_string(scene).map_err(|err| err.to_string())?;
    let path = dir.join(format!("{id}.toml"));
    let old = dir.join(format!("{id}.toml.old"));
    let failed = |err: io::Error| format!("{} could not be written: {err}", path.display());
    std::fs::create_dir_all(dir).map_err(failed)?;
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

    use trellis_proto::LayoutId;

    use super::*;

    fn app(id: &str, class: Option<&str>, program: &str) -> InstalledApp {
        InstalledApp {
            id: id.to_owned(),
            name: id.to_owned(),
            description: String::new(),
            argv: vec![program.to_owned()],
            terminal: false,
            window_class: class.map(str::to_owned),
        }
    }

    fn window(tag_mask: u16, app_id: &str, program: &str) -> Open {
        let what = What::App {
            app_id: app_id.to_owned(),
            program: program.to_owned(),
        };
        Open {
            tag_mask,
            what,
            floating: false,
            share: 1.0,
        }
    }

    fn terminal(tag_mask: u16, folder: &str) -> Open {
        Open {
            tag_mask,
            what: What::Terminal(folder.into()),
            floating: false,
            share: 1.456,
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
        let (scene, problems) = scene_of(" Work ", &open, Some(2), arranged, &apps, home);
        scene.validate()?;
        let expected = Scene::parse(
            "name = \"Work\"\nshow = 2\n\
             [[workspace]]\nnumber = 1\napps = [\"org.slicer\"]\nterminals = [\"~/work\"]\n\
             master = \"terminal\"\nsizes = { \"~/work\" = 146 }\n\
             [[workspace]]\nnumber = 2\napps = [\"web\"]\nmaster = \"web\"\n\
             layout = \"monocle\"\nmaster_size = 65\nmasters = 2\n\
             [[workspace]]\nnumber = 4\napps = [\"cad\"]\nterminals = [\"~\", \"/srv\"]\n\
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
