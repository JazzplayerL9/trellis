//! Saving a scene from the launcher: `trellis-scene save --ask` asks for the name in the launcher's
//! own menu program and says in a notification what was saved.
//!
//! Nothing is saved over a scene without a second question, whose first answer keeps the old one.
//!
//! # Research (Rule #0; known behaviour only, source not read)
//! - **KDE** and **GNOME** ask for a name in a small window. The menu is that window here: it is
//!   on every computer that has the launcher, looks like it, and has the keyboard at once.
//! - **dmenu** scripts such as `passmenu` ask in this way: a menu of nothing gives back what was typed.

use std::ffi::OsStr;
use std::io::{self, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

use trellis_proto::TrellisConfig;
use trellis_proto::scene;

use super::{Request, Save, ask, save, short};
use crate::launcher::{BEMENU, menu_args};

/// What the first question may take; nobody reads a longer name.
const MAX_NAME_BYTES: usize = 200;
const KEEP: &str = "No, keep it";
const REPLACE: &str = "Yes, replace it";

/// The menu, and what shows a notification.
#[derive(Debug, Clone, Copy)]
pub(super) struct Programs<'a> {
    pub menu: &'a OsStr,
    pub notifier: &'a OsStr,
}

impl Default for Programs<'_> {
    fn default() -> Self {
        Self {
            menu: OsStr::new(BEMENU),
            notifier: OsStr::new("notify-send"),
        }
    }
}

/// Asks for a name, then has the running Trellis save what is open.
///
/// # Errors
/// What went wrong, for standard error. It has been shown as well.
pub(super) fn save_asking(
    config: &TrellisConfig,
    scenes: &Path,
    runtime: &Path,
    wait: Duration,
    programs: Programs<'_>,
) -> Result<String, String> {
    let done = (|| {
        let Some(save) = asked(config, scenes, programs)? else {
            return Ok(None);
        };
        let request = Request {
            save: Some(save),
            ..Request::default()
        };
        ask(request, runtime, wait).map(Some)
    })();
    let (title, text) = match &done {
        Ok(None) => return Ok("Nothing was saved.\n".to_owned()),
        Ok(Some(text)) => ("Scene saved", text),
        Err(text) => ("The scene was not saved", text),
    };
    let text_shown = text.trim().replace('&', "&amp;").replace('<', "&lt;");
    let shown = Command::new(programs.notifier)
        .args(["--app-name=Trellis", "--icon=preferences-desktop", "--"])
        .args([title, &text_shown])
        .stdin(Stdio::null())
        .status();
    if let Err(err) = shown {
        // It is on standard output or standard error in any case.
        tracing::debug!(error = %err, "no notification about the scene");
    }
    done.map(Option::unwrap_or_default)
}

/// What the user wants to save, or `None` if they changed their mind.
fn asked(
    config: &TrellisConfig,
    scenes: &Path,
    programs: Programs<'_>,
) -> Result<Option<Save>, String> {
    let Some(name) = choose(config, programs, "Save what is open as", "")? else {
        return Ok(None);
    };
    if name.len() > MAX_NAME_BYTES {
        return Err("This name is too long.\n".to_owned());
    }
    // Without an id the running Trellis says what is wrong with the name.
    let old = save::id_for(&name).filter(|id| scene::list(scenes).contains(id));
    let replace = old.is_some();
    if let Some(id) = old {
        let called = scene::load(scenes, &id).map_or(id, |old| short(&old.name));
        let prompt = format!("Replace {called}?");
        let answer = choose(config, programs, &prompt, &format!("{KEEP}\n{REPLACE}\n"))?;
        if answer.as_deref() != Some(REPLACE) {
            return Ok(None);
        }
    }
    Ok(Some(Save {
        name,
        replace,
        project: None,
    }))
}

/// One question in the menu. `None` if it was closed, or answered with nothing.
fn choose(
    config: &TrellisConfig,
    programs: Programs<'_>,
    prompt: &str,
    lines: &str,
) -> Result<Option<String>, String> {
    let answer = (|| -> io::Result<_> {
        let mut menu = Command::new(programs.menu)
            .args(menu_args(config, prompt))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        if let Some(mut stdin) = menu.stdin.take() {
            match stdin.write_all(lines.as_bytes()) {
                Err(err) if err.kind() != io::ErrorKind::BrokenPipe => return Err(err),
                _ => {}
            }
        }
        menu.wait_with_output()
    })();
    let answer = answer.map_err(|err| format!("error: the menu did not open: {err}\n"))?;
    let text = String::from_utf8_lossy(&answer.stdout);
    let text = text.trim();
    Ok((answer.status.success() && !text.is_empty()).then(|| text.to_owned()))
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use trellis_test_support::scratch::ScratchDir;

    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// A menu that answers with the lines of `answers` in turn, and notes its questions.
    fn menu(dir: &Path, answers: &[&str]) -> io::Result<std::path::PathBuf> {
        let path = dir.join("menu");
        std::fs::write(dir.join("answers"), answers.join("\n") + "\n")?;
        let _ = std::fs::remove_file(dir.join("questions"));
        let here = dir.display();
        let script = format!(
            "#!/bin/sh\ncat > /dev/null\n\
             while [ $# -gt 0 ]; do [ \"$1\" = -p ] && echo \"$2\" >> '{here}/questions'; shift; done\n\
             answer=$(head -n 1 '{here}/answers')\nsed -i 1d '{here}/answers'\n\
             [ \"$answer\" = ESCAPE ] && exit 1\necho \"$answer\"\n"
        );
        std::fs::write(&path, script)?;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700))?;
        Ok(path)
    }

    #[test]
    fn a_name_is_asked_for_and_a_scene_replaced_only_after_a_yes() -> TestResult {
        let dir = ScratchDir::new("scene-ask")?;
        let scenes = dir.join("scenes");
        std::fs::create_dir(&scenes)?;
        std::fs::write(
            scenes.join("lamp.toml"),
            "name = \"My lamp\"\n[[workspace]]\nnumber = 1\napps = [\"a\"]\n",
        )?;
        let config = TrellisConfig::default();
        let wanted = |name: &str, replace| {
            Some(Save {
                name: name.to_owned(),
                replace,
                project: None,
            })
        };
        for (answers, save, questions) in [
            (vec!["3D printing"], wanted("3D printing", false), 1),
            (vec!["ESCAPE"], None, 1),
            (vec![""], None, 1),
            (vec!["lamp", REPLACE], wanted("lamp", true), 2),
            (vec!["Lamp", KEEP], None, 2),
            (vec!["lamp", "ESCAPE"], None, 2),
            (vec!["lamp", "yes"], None, 2),
        ] {
            let menu = menu(&dir, &answers)?;
            let programs = Programs {
                menu: menu.as_os_str(),
                ..Programs::default()
            };
            assert_eq!(asked(&config, &scenes, programs)?, save, "{answers:?}");
            let asked = std::fs::read_to_string(dir.join("questions"))?;
            assert_eq!(asked.lines().count(), questions, "{asked}");
            assert!(questions == 1 || asked.contains("Replace My lamp?"));
        }
        let missing = Programs {
            menu: OsStr::new("/nonexistent/menu"),
            ..Programs::default()
        };
        assert!(asked(&config, &scenes, missing).is_err());
        Ok(())
    }

    #[test]
    fn the_outcome_is_shown_and_not_read_as_markup() -> TestResult {
        let dir = ScratchDir::new("scene-ask-told")?;
        let note = dir.join("note");
        let told = dir.join("told");
        std::fs::write(
            &note,
            format!("#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\n", told.display()),
        )?;
        std::fs::set_permissions(&note, std::fs::Permissions::from_mode(0o700))?;
        let config = TrellisConfig::default();
        let wait = Duration::from_millis(30);
        for (answer, shown) in [("ESCAPE", false), ("Lamp", true)] {
            let menu = menu(&dir, &[answer])?;
            let programs = Programs {
                menu: menu.as_os_str(),
                notifier: note.as_os_str(),
            };
            // Nobody is there to save it.
            let done = save_asking(&config, &dir, &dir, wait, programs);
            assert_eq!((done.is_err(), told.exists()), (shown, shown), "{done:?}");
        }
        let text = std::fs::read_to_string(&told)?;
        assert!(text.contains("The scene was not saved\nerror: "), "{text}");
        Ok(())
    }
}
