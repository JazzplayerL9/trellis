//! Which files, folders and pages of a scene are opened when the AI starts it.
//!
//! The user wrote them into the scene, but the AI may have changed a file since. So it is not
//! enough that the scene names one:
//!
//! * a file is in one of the two trusted folders, passes the checks of any document the AI opens
//!   ([`crate::open_document`]) and is of a kind that opens without a question of its own;
//! * with a program that the scene names, the approval is for the file as it is now: once it has
//!   changed, the user is asked again. Models for printing and CAD are opened only this way;
//! * a folder only in a file manager from [`KNOWN_APPS`]: an editor may run what a project brings
//!   along;
//! * a page only by `https`: many devices in a home do something for a plain request.
//!
//! Everything else is left for the user. All are on the card, with the program, as they will be
//! opened.

use serde::Serialize;
use trellis_proto::desktop_apps::InstalledApp;
use trellis_proto::documents::{DocumentPlace, DocumentRisk};
use trellis_proto::known_apps::{KNOWN_APPS, TakesDocuments};
use trellis_proto::scene::{Scene, SceneItem};
use trellis_proto::terminal_command::MAX_SPACE_RUN;

use super::SceneServer;
use super::for_ai::{Runs, named, runs};
use crate::open_document::kind;
use crate::open_document::place::{self, Found};

/// One that is opened for the AI, as it was when the user saw it.
#[derive(Debug)]
pub(super) struct ForAi {
    /// As the scene has it.
    pub item: SceneItem,
    pub app: InstalledApp,
    /// How it is named in the command line.
    pub argument: String,
    /// The file or folder.
    pub found: Option<Found>,
    /// The approval is for exactly this state of it.
    state: Option<String>,
}

/// What an approval is for, to be compared.
#[derive(Serialize)]
pub(super) struct Print<'a> {
    argument: &'a str,
    runs: Runs<'a>,
    state: Option<&'a str>,
}

impl ForAi {
    pub(super) fn print(&self) -> Print<'_> {
        Print {
            argument: &self.argument,
            runs: runs(&self.app),
            state: self.state.as_deref(),
        }
    }

    /// How the card names it, or `None` if it cannot be shown exactly.
    pub(super) fn on_card(&self) -> Option<String> {
        Some(format!(
            "{} in {}",
            quoted(&self.argument)?,
            named(&self.app)
        ))
    }

    /// What the AI, which is told no names, hears of it.
    pub(super) const fn sort(&self) -> &'static str {
        match &self.found {
            None => "a page",
            Some(found) if found.is_folder() => "a folder",
            Some(_) => "a file",
        }
    }

    /// Whether the approval ends when the file changes.
    pub(super) const fn is_pinned(&self) -> bool {
        self.state.is_some() && matches!(&self.found, Some(found) if !found.is_folder())
    }

    /// Whether it is still what was approved.
    pub(super) fn is_unchanged(&self) -> bool {
        self.found.as_ref().is_none_or(Found::is_still_there)
    }
}

impl SceneServer {
    /// `item` of `scene` as it may be opened for the AI, or `None` if only the user can.
    pub(super) fn for_ai(&self, scene: &Scene, item: &SceneItem) -> Option<ForAi> {
        if let Some(page) = &item.page {
            let (app, argument) = self
                .application_for(scene, item)
                .ok()
                .filter(|_| page.starts_with("https://"))?;
            return Some(ForAi {
                item: item.clone(),
                app,
                argument,
                found: None,
                state: None,
            });
        }
        let path = scene.path_of(item.text(), &self.home);
        let found = place::find(&self.home, path.to_str()?).ok()?;
        if found.place() != DocumentPlace::Trusted {
            return None;
        }
        let harmless = found.is_folder()
            || match kind::of(&found) {
                Ok((_, risk)) => risk == DocumentRisk::None,
                Err(_) => item.with.is_some() && kind::is_model(&found),
            };
        // Where links lead to.
        let real = SceneItem {
            path: Some(found.path().to_str()?.to_owned()),
            ..item.clone()
        };
        let (app, argument) = self
            .application_for(scene, &real)
            .ok()
            .filter(|(app, _)| harmless && (!found.is_folder() || shows_folders(app)))?;
        // That of a folder does not change with what is in it.
        let state = (found.is_folder() || item.with.is_some()).then(|| found.stamp());
        Some(ForAi {
            item: item.clone(),
            app,
            argument,
            found: Some(found),
            state,
        })
    }
}

/// `text` in quotation marks for a card, or `None` if it cannot be shown exactly or could be taken
/// for more than one thing.
pub(super) fn quoted(text: &str) -> Option<String> {
    let exact = text.bytes().all(|b| matches!(b, b' '..=b'~'))
        && !text.contains('"')
        && !text.contains(&" ".repeat(MAX_SPACE_RUN + 1));
    exact.then(|| format!("\"{text}\""))
}

/// Whether `app` is a file manager that only shows a folder.
fn shows_folders(app: &InstalledApp) -> bool {
    KNOWN_APPS.iter().any(|known| {
        known.id == app.id
            && !known.shell
            && known.documents == TakesDocuments::No
            && !app.terminal
            && app
                .argv
                .first()
                .is_some_and(|program| program == known.command)
    })
}

#[cfg(test)]
mod tests {
    use std::fmt::Write as _;
    use std::path::Path;

    use trellis_proto::TrellisConfig;
    use trellis_proto::scene_plan::ScenePlan;
    use trellis_test_support::scratch::ScratchDir;

    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// A home folder with programs, and the plan for a scene that opens something in it.
    struct Home {
        dir: ScratchDir,
        scenes: SceneServer,
    }

    impl Home {
        fn new() -> Result<Self, Box<dyn std::error::Error>> {
            let dir = ScratchDir::new("scene-for-ai")?;
            for folder in ["apps", "scenes", "Projects/a/sub", "Documents"] {
                std::fs::create_dir_all(dir.join(folder))?;
            }
            for (id, exec) in [
                ("text", "text-viewer %f"),
                ("slicer", "slicer %F"),
                ("browser", "browser %u"),
                ("org.kde.dolphin", "dolphin %u"),
                ("editor", "editor %F"),
            ] {
                let entry = format!("[Desktop Entry]\nType=Application\nName={id}\nExec={exec}\n");
                std::fs::write(dir.join(format!("apps/{id}.desktop")), entry)?;
            }
            std::fs::write(
                dir.join("apps/mimeapps.list"),
                "[Default Applications]\ntext/plain=text.desktop\n\
                 inode/directory=org.kde.dolphin.desktop\n\
                 x-scheme-handler/https=browser.desktop\nx-scheme-handler/http=browser.desktop\n",
            )?;
            let scenes = SceneServer::isolated(
                dir.join("scenes"),
                vec![dir.join("apps")],
                dir.to_path_buf(),
            );
            Ok(Self { dir, scenes })
        }

        fn plan(&self, items: &str) -> Result<ScenePlan, String> {
            let text = format!(
                "name = \"A\"\nproject = \"~/Projects/a\"\n\
                 [[workspace]]\nnumber = 1\nopen = [{items}]\n"
            );
            let file = self.dir.join("scenes/a.toml");
            std::fs::write(file, text).map_err(|err| err.to_string())?;
            let allowed = TrellisConfig::default().ai.actions;
            self.scenes.plan_for_ai(&allowed, "a")
        }

        fn write(&self, path: &str, text: &str) -> std::io::Result<()> {
            std::fs::write(self.dir.join(path), text)
        }
    }

    #[test]
    fn only_what_is_harmless_is_opened_and_all_of_it_is_on_the_card() -> TestResult {
        let home = Home::new()?;
        let real = home.dir.canonicalize()?;
        for (path, text) in [
            ("Projects/a/notes.txt", "Buy a bulb."),
            ("Projects/a/table.csv", "=cmd()"),
            ("Projects/a/part.stl", "solid part"),
            ("Projects/a/odd.stl", "#!/bin/sh"),
            ("Projects/a/say \"hi\".txt", "x"),
            ("Projects/a/run.sh", "echo"),
            ("Projects/a/.hidden.txt", "x"),
            ("Documents/letter.txt", "x"),
        ] {
            home.write(path, text)?;
        }
        let out = Path::new("Projects/a/out.txt");
        std::os::unix::fs::symlink(home.dir.join("Documents/letter.txt"), home.dir.join(out))?;
        let at = |name: &str| real.join("Projects/a").join(name).display().to_string();
        for (item, card) in [
            (
                "{ path = \"notes.txt\" }",
                format!("\"{}\" in text (text)", at("notes.txt")),
            ),
            (
                "{ path = \"part.stl\", with = \"slicer\" }",
                format!("\"{}\" in slicer (slicer)", at("part.stl")),
            ),
            (
                "{ path = \"sub\" }",
                format!("\"{}\" in org.kde.dolphin (org.kde.dolphin)", at("sub")),
            ),
            (
                "{ page = \"https://a.org/?b=1\" }",
                "\"https://a.org/?b=1\" in browser (browser)".to_owned(),
            ),
        ] {
            let plan = home.plan(item)?;
            assert_eq!(plan.places, [format!("1: {card}")]);
            assert!(plan.opens && !plan.leaves_out, "{item}");
            assert_eq!(plan.pinned, item.contains("slicer"), "{item}");
            assert!(plan.validate().is_ok(), "{item}");
        }
        for item in [
            "{ path = \"part.stl\" }",
            "{ path = \"odd.stl\", with = \"slicer\" }",
            "{ path = \"table.csv\", with = \"text\" }",
            "{ path = \"run.sh\", with = \"editor\" }",
            "{ path = \"say \\\"hi\\\".txt\" }",
            "{ path = \".hidden.txt\" }",
            "{ path = \"out.txt\" }",
            "{ path = \"gone.txt\" }",
            "{ path = \"~/Documents/letter.txt\" }",
            "{ path = \"sub\", with = \"editor\" }",
            "{ page = \"http://a.org/\" }",
        ] {
            let plan = home.plan(item)?;
            assert!(plan.leaves_out && !plan.opens, "{item}");
            assert_eq!(plan.places, ["1: only its layout"], "{item}");
        }
        Ok(())
    }

    #[test]
    fn a_yes_ends_when_a_file_for_a_named_program_changes() -> TestResult {
        let home = Home::new()?;
        home.write("Projects/a/notes.txt", "one")?;
        for (item, asks_again) in [
            ("{ path = \"notes.txt\" }", false),
            ("{ path = \"notes.txt\", with = \"editor\" }", true),
        ] {
            let before = home.plan(item)?;
            home.write("Projects/a/notes.txt", "another text")?;
            let after = home.plan(item)?;
            assert_eq!(before.stamp != after.stamp, asks_again, "{item}");
            home.write("Projects/a/notes.txt", "one")?;
        }
        Ok(())
    }

    #[test]
    fn a_folder_of_a_terminal_cannot_look_like_something_else() -> TestResult {
        let home = Home::new()?;
        for name in ["fine", "q\", \"x"] {
            std::fs::create_dir(home.dir.join("Projects/a").join(name))?;
        }
        let at = |name: &str| {
            home.write(
                "scenes/b.toml",
                &format!(
                    "name = \"B\"\nproject = \"~/Projects/a\"\n\
                     [[workspace]]\nnumber = 1\nterminals = ['{name}']\n"
                ),
            )?;
            let allowed = TrellisConfig::default().ai.actions;
            Ok::<_, Box<dyn std::error::Error>>(home.scenes.plan_for_ai(&allowed, "b")?)
        };
        let fine = at("fine")?;
        let line = fine.places.first().ok_or("no line")?;
        assert!(line.starts_with("1: a terminal in \"/") && line.ends_with("/fine\""));
        let odd = at("q\", \"x")?;
        assert!(odd.leaves_out);
        assert_eq!(odd.places, ["1: only its layout"]);
        Ok(())
    }

    #[test]
    fn files_too_many_for_a_card_are_left_out_together() -> TestResult {
        let home = Home::new()?;
        let mut items = String::new();
        for number in 0..12 {
            let name = format!("a-rather-long-name-{number}.txt");
            home.write(&format!("Projects/a/{name}"), "x")?;
            write!(items, "{{ path = \"{name}\" }},")?;
        }
        let plan = home.plan(&items)?;
        assert!(plan.leaves_out && !plan.opens && plan.validate().is_ok());
        Ok(())
    }
}
