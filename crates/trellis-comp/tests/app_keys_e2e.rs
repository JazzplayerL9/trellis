//! The shortcuts of programs (`[keys.apps]`) on an isolated headless server: what starts a
//! program, and what only goes to its window.

mod scene_support;

use std::time::{Duration, Instant};

use scene_support::{Scene, TestResult, check};
use trellis_comp::app_keys::AppKeys;
use trellis_comp::{KeyModifiers, KeySymbol, TagMask};
use trellis_proto::TrellisConfig;
use trellis_test_support::install_executable;
use trellis_test_support::scratch::ScratchDir;

const KEYS: &str = "[keys.apps]\n\
    editor = \"Super+Alt+E\"\n\
    page = \"Super+Alt+P\"\n\
    shell = \"Super+Alt+T\"\n\
    files = { keys = \"Super+Alt+F\", new = true }\n\
    nonesuch = \"Super+Alt+N\"\n";

struct Desk {
    scene: Scene,
    keys: AppKeys,
    dir: ScratchDir,
}

impl Desk {
    fn press(&mut self, letter: char) -> TestResult {
        let key = KeySymbol::Letter(letter);
        let mut server = self.scene.server()?;
        server.simulate_key(KeyModifiers::SUPER.with_alt(), key)?;
        self.keys.tick(&mut server);
        drop(server);
        Ok(())
    }

    /// How often `app` was started, once that is `want` or has had time to become more.
    fn starts(&self, app: &str, want: usize) -> TestResult {
        let count = || {
            let log = std::fs::read_to_string(self.dir.join("started"));
            let log = log.unwrap_or_default();
            log.lines().filter(|line| *line == app).count()
        };
        let deadline = Instant::now() + Duration::from_secs(10);
        while count() < want && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        // One too many would come just after.
        std::thread::sleep(Duration::from_millis(60));
        check(count() == want, format!("{app}: {} starts", count()))
    }

    fn focused(&self) -> Result<Option<u64>, String> {
        Ok(self.scene.server()?.state().core.focused_window_id())
    }

    fn view(&self, tag: u8) -> TestResult {
        let tag = TagMask::from_tag(tag).ok_or("no such tag")?;
        self.scene.server()?.state_mut().core.view_tags(tag);
        Ok(())
    }
}

fn desk(name: &str) -> Result<Desk, Box<dyn std::error::Error>> {
    let dir = ScratchDir::new(name)?;
    let apps = dir.join("applications");
    std::fs::create_dir_all(&apps)?;
    for (app, more) in [
        ("editor", "StartupWMClass=Org.Editor\n"),
        // A web page as an application: its program is the editor's.
        ("page", "StartupWMClass=page-window\n"),
        ("shell", "Categories=System;TerminalEmulator;\n"),
        ("files", ""),
    ] {
        let program = dir.join(app);
        let log = dir.join("started");
        let script = format!("#!/bin/sh\necho {app} >> {}\n", log.display());
        install_executable(&program, script.as_bytes())?;
        let entry = format!(
            "[Desktop Entry]\nType=Application\nName={app}\nExec={}\n{more}",
            program.display()
        );
        std::fs::write(apps.join(format!("{app}.desktop")), entry)?;
    }
    Ok(Desk {
        scene: Scene::start(name, TrellisConfig::parse_and_validate(KEYS)?)?,
        keys: AppKeys::isolated(vec![apps]),
        dir,
    })
}

#[test]
fn a_program_is_started_once_and_then_its_windows_come_forward_in_turn() -> TestResult {
    let mut desk = desk("app-keys")?;
    desk.press('e')?;
    // Impatient: it is starting already.
    desk.press('e')?;
    desk.starts("editor", 1)?;

    let first = desk.scene.open("org.editor")?;
    let one = desk.focused()?;
    let second = desk.scene.open("org.editor")?;
    let two = desk.focused()?;
    check(one.is_some() && one != two, "two windows")?;

    // From another workspace to the one used last, then round.
    desk.view(3)?;
    let _other = desk.scene.open("other")?;
    for want in [two, one, two] {
        desk.press('e')?;
        check(desk.focused()? == want, "not the next window")?;
    }
    let shown = desk.scene.server()?.state().core.output_view(None);
    check(
        shown.is_some_and(|(_, tags)| tags == TagMask::TAG_ONE),
        "its workspace is not in view",
    )?;
    desk.starts("editor", 1)?;

    // All closed, it is started again at once.
    desk.scene.close(&first)?;
    desk.scene.close(&second)?;
    desk.press('e')?;
    desk.starts("editor", 2)
}

#[test]
fn what_opens_anew_every_time_and_what_cannot_be_started() -> TestResult {
    let mut desk = desk("app-keys-new")?;
    for (key, app) in [('t', "shell"), ('f', "files")] {
        let _window = desk.scene.open(app)?;
        desk.press(key)?;
        desk.press(key)?;
        desk.starts(app, 2)?;
    }
    // The window of another program that has the same file name is not this one's.
    let _page = desk.scene.open("page")?;
    desk.press('p')?;
    let before = desk.focused()?;
    desk.press('n')?;
    check(desk.focused()? == before, "the focus moved")
}
