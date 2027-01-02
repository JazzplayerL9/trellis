//! `trellis-scene start` end to end on an isolated headless server: the request file, the
//! programs, a real `foot`, and where the windows go.
//!
//! The test runs itself again with a clean environment, because terminals take theirs from the
//! compositor's process. Skipped where `foot` is not installed.

mod scene_support;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use scene_support::{Scene, TestResult, check};
use trellis_comp::scenes::{May, SceneServer, run_cli};
use trellis_comp::{KeyModifiers, KeySymbol, TagMask};
use trellis_proto::programs::program_on_path;
use trellis_proto::scene::SceneItem;
use trellis_proto::stay_awake::{AwakeCommand, StayAwakeLevel};
use trellis_proto::{LayoutId, TrellisConfig};
use trellis_test_support::install_executable;

const DIR: &str = "TRELLIS_TEST_SCENE_DIR";

#[test]
fn a_scene_puts_every_program_on_its_workspace() -> TestResult {
    let path = std::env::var_os("PATH");
    if !program_on_path("foot", path.as_deref()) {
        return Ok(());
    }
    let dir = std::env::temp_dir().join(format!("trellis-scenes-{}", std::process::id()));
    for sub in ["home", "scenes", "applications"] {
        std::fs::create_dir_all(dir.join(sub))?;
    }
    let done = Command::new(std::env::current_exe()?)
        .args(["--exact", "inside", "--ignored", "--nocapture"])
        .env_clear()
        .env("PATH", path.unwrap_or_default())
        .env("HOME", dir.join("home"))
        .env("SHELL", "/bin/sh")
        .env("TERMINAL", "foot")
        .env("LANG", "C.UTF-8")
        .env("TMPDIR", std::env::temp_dir())
        .env("XDG_RUNTIME_DIR", dir.join("home"))
        .env(DIR, &dir)
        .output()?;
    let _ = std::fs::remove_dir_all(&dir);
    let said = String::from_utf8_lossy(&done.stdout) + String::from_utf8_lossy(&done.stderr);
    check(done.status.success() && said.contains("1 passed"), said)
}

/// The command `trellis-scene ARGS`, with `scenes` answering as in the compositor's loop.
fn command(
    desk: &Scene,
    scenes: &mut SceneServer,
    dir: &Path,
    args: &[&str],
) -> Result<Result<String, String>, Box<dyn std::error::Error>> {
    let args: Vec<String> = args.iter().map(|&arg| arg.to_owned()).collect();
    let runtime = desk.socket.parent().ok_or("no folder")?.to_path_buf();
    let folder = dir.join("scenes");
    let asking =
        std::thread::spawn(move || run_cli(&args, &folder, &runtime, Duration::from_secs(10)));
    while !asking.is_finished() {
        scenes.tick(&mut *desk.server()?);
        std::thread::sleep(Duration::from_millis(2));
    }
    Ok(asking.join().map_err(|_| "the command panicked")?)
}

/// `(app id, tags)` of all windows in tiling order.
fn windows(desk: &Scene) -> Result<Vec<(String, u16)>, String> {
    let wm = desk.server()?.wm_state();
    Ok(wm
        .windows
        .iter()
        .map(|win| (win.app_id.clone(), win.tag_mask))
        .collect())
}

/// A program that the scene has on two workspaces gets a window on each, and keeps them.
fn check_twice(desk: &mut Scene, scenes: &mut SceneServer, dir: &Path) -> TestResult {
    std::fs::write(
        dir.join("scenes/twice.toml"),
        "name = \"Twice\"\n[[workspace]]\nnumber = 5\napps = [\"twice\"]\n\
         [[workspace]]\nnumber = 6\napps = [\"twice\"]\n",
    )?;
    let log = dir.join("started");
    let starts = || {
        let all = std::fs::read_to_string(&log).unwrap_or_default();
        all.lines().filter(|line| *line == "twice").count()
    };
    let places = |desk: &Scene| -> Result<Vec<u16>, String> {
        let all = windows(desk)?.into_iter().filter(|one| one.0 == "twice");
        let mut all: Vec<u16> = all.map(|one| one.1).collect();
        all.sort_unstable();
        Ok(all)
    };
    let told = command(desk, scenes, dir, &["start", "twice"])??;
    check(told == "Twice\nStarting: twice on 5, twice on 6\n", told)?;
    wait_until("the first start", || Ok(starts() == 1))?;
    let again = command(desk, scenes, dir, &["start", "twice"])??;
    check(!again.contains("Starting"), again)?;
    for _ in 0..20 {
        scenes.tick(&mut *desk.server()?);
        std::thread::sleep(Duration::from_millis(5));
    }
    check(starts() == 1, "the second waits for the first one's window")?;
    let one = desk.open("twice")?;
    wait_until("the second start", || {
        scenes.tick(&mut *desk.server()?);
        Ok(starts() == 2)
    })?;
    let two = desk.open("twice")?;
    wait_until("both windows", || Ok(places(desk)? == [1 << 4, 1 << 5]))?;
    let again = command(desk, scenes, dir, &["start", "twice"])??;
    check(
        again == "Twice\nAlready there: twice on 5, twice on 6\n",
        again,
    )?;
    check(places(desk)? == [1 << 4, 1 << 5], "they stay")?;
    // Only the one on 6 is left: it stays there, and 5 gets a new one.
    desk.close(&one)?;
    wait_until("one window", || Ok(places(desk)? == [1 << 5]))?;
    let again = command(desk, scenes, dir, &["start", "twice"])??;
    check(
        again == "Twice\nStarting: twice on 5\nAlready there: twice on 6\n",
        again,
    )?;
    desk.close(&two)?;
    Ok(())
}

/// Settings are there while a scene is on, and put back unless the user changed them.
fn check_while_on(desk: &mut Scene, scenes: &mut SceneServer, dir: &Path) -> TestResult {
    let write = |id: &str, settings: &str| {
        let text =
            format!("name = \"{id}\"\n{settings}\n[[workspace]]\nnumber = 9\napps = [\"twice\"]\n");
        std::fs::write(dir.join(format!("scenes/{id}.toml")), text)
    };
    write(
        "film",
        "while_on = { stay_awake = \"screen\", do_not_disturb = true }",
    )?;
    write("plain", "")?;
    command(desk, scenes, dir, &["start", "plain"])??;
    let window = desk.open("twice")?;
    let now = || -> Result<_, String> {
        let server = desk.server()?;
        let level = server.state().stay_awake_status().level;
        Ok((level, server.wm_state().scene_quiet.is_some()))
    };
    let (off, film) = ((StayAwakeLevel::Off, false), (StayAwakeLevel::Screen, true));
    check(now()? == off, "not off at first")?;
    check(
        command(desk, scenes, dir, &["end"])?.is_err(),
        "nothing to end",
    )?;
    let runtime = desk.server()?.socket_path().parent().map(PathBuf::from);
    let runtime = runtime.ok_or("no folder")?;
    let in_menu = || {
        let _ =
            trellis_comp::scenes::menu_data_dirs(&dir.join("scenes"), &runtime, None, true, None);
        runtime
            .join("trellis/menu/applications/trellis-scene-END.desktop")
            .exists()
    };

    let told = command(desk, scenes, dir, &["start", "film"])??;
    check(told.contains("trellis-scene end"), &told)?;
    check(now()? == film && in_menu(), "the settings of film")?;
    // Twice is once: it still knows what there was before.
    command(desk, scenes, dir, &["start", "film"])??;
    command(desk, scenes, dir, &["end"])??;
    check(now()? == off && !in_menu(), "not put back at the end")?;
    check_undo(desk, scenes, dir)?;

    // Another scene ends it too, and so does one after a reload.
    command(desk, scenes, dir, &["start", "film"])??;
    command(desk, scenes, dir, &["start", "plain"])??;
    check(now()? == off, "not put back by another scene")?;
    let fresh = || {
        SceneServer::isolated(
            dir.join("scenes"),
            vec![dir.join("applications")],
            dir.join("home"),
        )
    };
    command(desk, scenes, dir, &["start", "film"])??;
    trellis_comp::scenes::hand_over_settings(&runtime);
    *scenes = fresh();
    command(desk, scenes, dir, &["end"])??;
    check(now()? == off, "not put back after a reload")?;
    // After a crash it is not on, and the user's choice is not taken for the scene's.
    command(desk, scenes, dir, &["start", "film"])??;
    *scenes = fresh();
    check(
        command(desk, scenes, dir, &["end"])?.is_err(),
        "on after a crash",
    )?;
    check(now()? == (StayAwakeLevel::Screen, false), "after a crash")?;
    desk.server()?
        .state_mut()
        .apply_stay_awake(AwakeCommand::Set(StayAwakeLevel::Off));

    // To undo the start of another one brings its settings and the project back.
    let project = || trellis_proto::current_project::get(&runtime);
    command(desk, scenes, dir, &["start", "film"])??;
    trellis_proto::current_project::set(&runtime, Some(dir))?;
    command(desk, scenes, dir, &["start", "plain"])??;
    check(now()? == off && project().is_none(), "plain")?;
    command(desk, scenes, dir, &["undo"])??;
    check(now()? == film && in_menu(), "film is not on again")?;
    check(project().as_deref() == Some(dir), "the project")?;
    // Started twice, the second start is undone: it is still on.
    command(desk, scenes, dir, &["start", "film"])??;
    command(desk, scenes, dir, &["undo"])??;
    check(now()? == film, "the first start was undone too")?;
    command(desk, scenes, dir, &["end"])??;
    check(now()? == off, "not put back after an undo")?;
    trellis_proto::current_project::set(&runtime, None)?;

    // The user's own choice stays.
    let set = |cmd| -> Result<_, String> { Ok(desk.server()?.state_mut().apply_stay_awake(cmd)) };
    command(desk, scenes, dir, &["start", "film"])??;
    set(AwakeCommand::Set(StayAwakeLevel::Idle))?;
    command(desk, scenes, dir, &["end"])??;
    check(now()?.0 == StayAwakeLevel::Idle, "the user's choice")?;
    // With its end, if it had one; and nothing if that has passed.
    let soon = trellis_comp::stay_awake::boot_secs() + 1000;
    for (end, after) in [(soon, StayAwakeLevel::Sleep), (1, StayAwakeLevel::Off)] {
        set(AwakeCommand::Until(StayAwakeLevel::Sleep, end))?;
        command(desk, scenes, dir, &["start", "film"])??;
        command(desk, scenes, dir, &["end"])??;
        check(now()?.0 == after, format!("{end}"))?;
        let until = desk.server()?.state().stay_awake_status().until_boot_secs;
        check(until.is_some() == (end == soon), format!("{until:?}"))?;
    }
    set(AwakeCommand::Set(StayAwakeLevel::Off))?;
    // The AI changes none, and the card says that there is more.
    let plan = scenes.plan_for_ai(&TrellisConfig::default().ai.actions, "film")?;
    check(plan.leaves_out, "the AI's card")?;
    for id in ["film", "plain"] {
        std::fs::remove_file(dir.join(format!("scenes/{id}.toml")))?;
    }
    desk.close(&window)?;
    Ok(())
}

/// The start of a scene is taken back once, with its settings.
fn check_undo(desk: &Scene, scenes: &mut SceneServer, dir: &Path) -> TestResult {
    let text = "name = \"Aside\"\nshow = 8\nwhile_on = { stay_awake = \"on\" }\n\
                [[workspace]]\nnumber = 8\nlayout = \"monocle\"\napps = [\"twice\"]\n";
    std::fs::write(dir.join("scenes/aside.toml"), text)?;
    let now = || -> Result<_, String> {
        let server = desk.server()?;
        let core = &server.state().core;
        let view = core.output_view(None).ok_or("no screen")?;
        let eight = core.tag_arrangement(&view.0, TagMask::from_raw(1 << 7));
        let level = server.state().stay_awake_status().level;
        let windows: Vec<_> = core
            .export_wm_state()
            .windows
            .iter()
            // Out of sight a size may be from before.
            .map(|w| {
                let seen = TagMask::from_raw(w.tag_mask).intersects(view.1);
                (w.id, w.tag_mask, seen.then_some(w.geometry))
            })
            .collect();
        drop(server);
        Ok((view, eight, level, windows))
    };
    let before = now()?;
    command(desk, scenes, dir, &["start", "aside"])??;
    check(now()? != before, "the scene changed nothing")?;
    let told = command(desk, scenes, dir, &["undo"])??;
    check(told.contains("Aside"), &told)?;
    check(now()? == before, format!("{before:?}\n{:?}", now()?))?;
    let again = command(desk, scenes, dir, &["undo"])?;
    check(again.is_err(), "only once")?;
    std::fs::remove_file(dir.join("scenes/aside.toml"))?;
    Ok(())
}

/// The id of the window called `name`.
fn window_id(desk: &Scene, name: &str) -> Result<u64, String> {
    let wm = desk.server()?.wm_state();
    let mut all = wm.windows.iter();
    let found = all.find(|win| win.app_id == name).map(|win| win.id);
    found.ok_or_else(|| format!("no window {name}"))
}

fn wait_until(
    what: &str,
    mut done: impl FnMut() -> Result<bool, Box<dyn std::error::Error>>,
) -> TestResult {
    let deadline = Instant::now() + Duration::from_secs(15);
    while !done()? {
        check(Instant::now() < deadline, format!("waited for {what}"))?;
        std::thread::sleep(Duration::from_millis(10));
    }
    Ok(())
}

fn check_focus_and_layout(desk: &Scene) -> TestResult {
    let server = desk.server()?;
    let core = &server.state().core;
    let focused = core
        .focused_window_id()
        .and_then(|id| core.window_app_id(id))
        .map(str::to_owned);
    let layout = core.primary_output_view().1;
    drop(server);
    check(
        focused.as_deref() == Some("mine"),
        format!("the focus went to {focused:?}"),
    )?;
    check(
        layout == LayoutId::TILE,
        "the layout of workspace 2 is on 1",
    )
}

fn check_saved_and_by_shortcut(desk: &Scene, scenes: &mut SceneServer, dir: &Path) -> TestResult {
    // With another size of the master area on a workspace out of sight.
    let output = desk.server()?.state().core.output_view(None);
    let (output, _) = output.ok_or("no screen")?;
    let third = TagMask::from_tag(3).ok_or("no 3")?;
    let resize = |to| -> Result<bool, String> {
        let mut server = desk.server()?;
        Ok(server
            .state_mut()
            .core
            .arrange_tags(&output, third, Some(to), None))
    };
    check(resize(70)?, "not resized")?;
    let cad = window_id(desk, "cad")?;
    desk.server()?.state_mut().core.set_tile_share(cad, 1.5);
    // Saved, it is the same scene, with what was opened since.
    let saved = command(desk, scenes, dir, &["save", "My", "Print"])??;
    check(saved.starts_with("Saved as my-print\n  1: slicer"), &saved)?;
    check(
        saved.contains("mine is not in the list of programs"),
        &saved,
    )?;
    let scene = trellis_proto::scene::load(&dir.join("scenes"), "my-print")?;
    let places: Vec<_> = scene.workspaces.iter().map(|place| place.number).collect();
    check(
        places == [1, 2, 3, 4] && scene.show == Some(1),
        format!("{scene:?}"),
    )?;
    let masters: Vec<_> = scene.workspaces.iter().filter_map(|p| p.master()).collect();
    check(
        masters == ["slicer", "web", "cad", "terminal"],
        format!("{masters:?}"),
    )?;
    let monocle = scene.workspaces.get(1).and_then(|place| place.layout);
    check(monocle == Some(LayoutId::MONOCLE), "the layout of 2")?;
    let home = scene.workspaces.get(3).map(|place| place.terminals.clone());
    check(home == Some(vec!["~".to_owned()]), format!("{home:?}"))?;
    let twice = command(desk, scenes, dir, &["save", "My Print"])?;
    check(twice.is_err(), "saved over the first one")?;
    let again = command(desk, scenes, dir, &["start", "my-print"])??;
    check(!again.contains("Starting:"), again)?;
    // By its shortcut: the workspace it shows and the size are back.
    check(resize(40)?, "not resized")?;
    desk.server()?.state_mut().core.set_tile_share(cad, 0.5);
    let shown = || -> Result<_, String> { Ok(desk.server()?.state().core.output_view(None)) };
    desk.server()?
        .state_mut()
        .core
        .view_tags(TagMask::from_tag(2).ok_or("no 2")?);
    desk.server()?
        .simulate_key(KeyModifiers::SUPER.with_alt(), KeySymbol::Letter('p'))?;
    scenes.tick(&mut *desk.server()?);
    check(
        shown()?.is_some_and(|(_, tags)| tags == TagMask::TAG_ONE),
        "the shortcut did nothing",
    )?;
    let now = desk.server()?.state().core.tag_arrangement(&output, third);
    check(
        now.is_some_and(|now| (now.mfact - 0.7).abs() < 0.001),
        "the size of the master area",
    )?;
    let share = desk.server()?.state().core.tile_share(cad);
    check(
        (share - 1.5).abs() < 0.001,
        format!("the size of cad: {share}"),
    )?;
    Ok(())
}

/// Saving because the AI asked: what was shown is written, once, whatever is open by then.
fn check_saved_by_ai(desk: &Scene, scenes: &mut SceneServer, dir: &Path) -> TestResult {
    let file = dir.join("scenes/ai-work.toml");
    let first = scenes.plan_save(&*desk.server()?, "AI work")?;
    check(
        first.validate().is_ok() && !first.replaces && first.plan.scene == "ai-work",
        format!("{first:?}"),
    )?;
    check(!file.exists(), "written without a yes")?;
    let other = scenes.plan_save(&*desk.server()?, "AI work two")?;
    let old = scenes.save_for_ai(&*desk.server()?, &first);
    check(old.is_err() && !file.exists(), "not what was shown last")?;
    let gone = scenes.save_for_ai(&*desk.server()?, &other);
    check(gone.is_err(), "a yes to something else ends it")?;

    let plan = scenes.plan_save(&*desk.server()?, "AI work")?;
    let cad = window_id(desk, "cad")?;
    let share = desk.server()?.state().core.tile_share(cad);
    desk.server()?.state_mut().core.set_tile_share(cad, 3.0);
    let told = scenes.save_for_ai(&*desk.server()?, &plan)?;
    desk.server()?.state_mut().core.set_tile_share(cad, share);
    check(told == "Saved as ai-work.", &told)?;
    let text = std::fs::read_to_string(&file)?;
    check(!text.contains("300"), "what is open now was written")?;
    check(
        scenes.save_for_ai(&*desk.server()?, &plan).is_err(),
        "written twice",
    )?;
    let again = scenes.plan_save(&*desk.server()?, "AI work")?;
    check(again.replaces, "the user is told that there is one")?;
    scenes.save_for_ai(&*desk.server()?, &again)?;
    check(
        dir.join("scenes/ai-work.toml.old").exists(),
        "the one before is kept",
    )
}

fn check_saved_for_project(desk: &Scene, scenes: &mut SceneServer, dir: &Path) -> TestResult {
    // Saved for the project, it has them again; without one too, for a scene opened them.
    let folder = dir
        .join("home/Projects/lamp")
        .to_string_lossy()
        .into_owned();
    let saved = command(
        desk,
        scenes,
        dir,
        &["save", "--project", &folder, "Lamp", "two"],
    )??;
    check(
        saved.contains("Saved as lamp-two") && saved.contains("todo.md"),
        &saved,
    )?;
    let scene = trellis_proto::scene::load(&dir.join("scenes"), "lamp-two")?;
    check(
        scene.project.as_deref() == Some("~/Projects/lamp"),
        format!("{scene:?}"),
    )?;
    let place = scene.workspaces.iter().find(|place| place.number == 6);
    let mut items: Vec<_> = place
        .ok_or("no 6")?
        .open
        .iter()
        .map(SceneItem::text)
        .collect();
    items.sort_unstable();
    let expected = [
        ".",
        "base plate.3mf",
        "https://example.org/a?b=1",
        "lamp.3mf",
        "lamp.3mf",
        "todo.md",
    ];
    check(items == expected, format!("{items:?}"))?;
    // Saved again under its name, it stays with its project.
    command(desk, scenes, dir, &["save", "--replace", "Lamp two"])??;
    let again = trellis_proto::scene::load(&dir.join("scenes"), "lamp-two")?;
    check(again.project == scene.project, format!("{again:?}"))?;
    let home = dir.join("home").to_string_lossy().into_owned();
    let whole = command(desk, scenes, dir, &["save", "--project", &home, "Home"])?;
    check(whole.is_err(), "the home folder is no project")?;
    Ok(())
}

/// A scene with a project opens its files, folder and page once each, where they belong.
/// Two programs that are open and a terminal that is not, as tabs of one tile.
fn check_groups(desk: &Scene, scenes: &mut SceneServer, dir: &Path) -> TestResult {
    std::fs::write(
        dir.join("scenes/tabs.toml"),
        "name = \"Tabs\"\n[[workspace]]\nnumber = 5\napps = [\"web\", \"cad\"]\n\
         terminals = [\"~\"]\ngroups = [{ tabs = [\"cad\", \"~\", \"web\"], shown = \"web\" }]\n",
    )?;
    let (cad, web) = (window_id(desk, "cad")?, window_id(desk, "web")?);
    let tabs = || -> Result<_, String> {
        let server = desk.server()?;
        let core = &server.state().core;
        let name = |id: &u64| core.window_app_id(*id).unwrap_or_default().to_owned();
        let found = core.tabs_of(cad);
        let found = found.map(|(all, shown)| (all.iter().map(name).collect::<Vec<_>>(), shown));
        drop(server);
        found.ok_or_else(|| "no group".to_owned())
    };
    for _ in 0..2 {
        let told = command(desk, scenes, dir, &["start", "tabs"])??;
        check(!told.contains("Did not work"), told)?;
        wait_until("the terminal's tab", || Ok(tabs()?.0.len() == 3))?;
        let now = tabs()?;
        check(
            now.0 == ["cad", "foot", "web"] && now.1 == web,
            format!("{now:?}"),
        )?;
    }
    let saved = command(desk, scenes, dir, &["save", "Tabs", "again"])??;
    let folder = dir.join("scenes");
    let groups = |id| -> Result<_, Box<dyn std::error::Error>> {
        let scene = trellis_proto::scene::load(&folder, id)?;
        let fifth = scene.workspaces.into_iter().find(|place| place.number == 5);
        Ok(fifth.ok_or("no 5")?.groups)
    };
    check(groups("tabs")? == groups("tabs-again")?, saved)
}

/// A tree comes back as the scene has it, and is saved as it is.
fn check_tree(desk: &Scene, scenes: &mut SceneServer, dir: &Path) -> TestResult {
    let memory = "{ tree = [\"columns\", 0.4, { window = 1 }, \"rows\", 0.7, { window = 2 }, \
                  { window = 3 }] }";
    let text = format!(
        "name = \"Cut\"\nshow = 8\n[[workspace]]\nnumber = 8\nlayout = \"tree\"\n\
         apps = [\"slicer\", \"web\", \"cad\"]\nmaster = \"cad\"\n\
         order = [\"cad\", \"web\", \"slicer\"]\nmemory = {memory}\n"
    );
    std::fs::write(dir.join("scenes/cut.toml"), text)?;
    for _ in 0..2 {
        let told = command(desk, scenes, dir, &["start", "cut"])??;
        check(!told.contains("Did not work"), told)?;
        let (cad, web) = (desk.geometry("cad")?, desk.geometry("web")?);
        let slicer = desk.geometry("slicer")?;
        check(
            cad.x < web.x && web.x == slicer.x && web.y < slicer.y,
            format!("{cad:?} {web:?} {slicer:?}"),
        )?;
        check(
            cad.width < web.width && web.height > slicer.height,
            format!("the sizes: {cad:?} {web:?} {slicer:?}"),
        )?;
    }
    command(desk, scenes, dir, &["save", "Cut", "again"])??;
    let eighth = |id| -> Result<_, Box<dyn std::error::Error>> {
        let scene = trellis_proto::scene::load(&dir.join("scenes"), id)?;
        let place = scene.workspaces.into_iter().find(|place| place.number == 8);
        let place = place.ok_or("no 8")?;
        Ok((place.order, place.memory))
    };
    let (written, saved) = (eighth("cut")?, eighth("cut-again")?);
    check(written == saved, format!("{saved:?}"))
}

/// The AI starts only what was looked at, opens only harmless files, and is told no names.
fn check_by_ai(desk: &mut Scene, scenes: &mut SceneServer, dir: &Path) -> TestResult {
    let file = dir.join("scenes/bulb.toml");
    let text = "name = \"Bulb\"\nproject = \"~/Projects/lamp\"\n[[workspace]]\nnumber = 8\nopen = [\n\
                { path = \"bulb.md\" },\n{ path = \"bulb.stl\", with = \"parts\" },\n\
                { path = \"bulb.py\", with = \"parts\" },\n{ page = \"https://bulbs.org/\" },\n]\n";
    std::fs::write(&file, text)?;
    let project = dir.join("home/Projects/lamp");
    for name in ["bulb.md", "bulb.stl", "bulb.py"] {
        std::fs::write(project.join(name), "solid bulb\n")?;
    }
    let allowed = TrellisConfig::default().ai.actions;
    let plan = scenes.plan_for_ai(&allowed, "bulb")?;
    check(
        plan.leaves_out && plan.opens && plan.validate().is_ok(),
        format!("{plan:?}"),
    )?;
    std::fs::write(&file, text.replace("number = 8", "number = 7"))?;
    let changed = scenes.start_for_ai(&mut *desk.server()?, &plan);
    check(changed.is_err(), "another scene than the user saw")?;
    std::fs::write(&file, text)?;
    std::fs::write(project.join("bulb.stl"), "solid other bulb\n")?;
    let changed = scenes.start_for_ai(&mut *desk.server()?, &plan);
    check(changed.is_err(), "another model than the user saw")?;
    let plan = scenes.plan_for_ai(&allowed, "bulb")?;
    let by_ai = scenes.start_for_ai(&mut *desk.server()?, &plan)?;
    check(
        by_ai
            == "The scene\nStarting: a file on 8, a file on 8, a page on 8\n\
                Some of its files, folders or pages are left for the user to open.",
        &by_ai,
    )?;
    let log = dir.join("opened");
    let opened = || std::fs::read_to_string(&log).unwrap_or_default();
    wait_until("the AI's files", || Ok(opened().lines().count() == 3))?;
    let all = opened();
    let right = all.contains("bulb.md") && all.contains("bulb.stl") && !all.contains("bulb.py");
    check(right, all)?;
    std::fs::remove_file(&log)?;
    // Their windows come, and go again.
    for name in ["texts", "parts", "pages"] {
        let window = desk.open(name)?;
        wait_until("its place", || {
            Ok(windows(desk)?.contains(&(name.to_owned(), 1 << 7)))
        })?;
        desk.close(&window)?;
    }
    let again = scenes.start_for_ai(&mut *desk.server()?, &plan);
    check(again.is_err(), "the AI starts one after the other")?;
    Ok(())
}

fn check_project(desk: &mut Scene, scenes: &mut SceneServer, dir: &Path) -> TestResult {
    let project = dir.join("home/Projects/lamp");
    std::fs::create_dir_all(&project)?;
    for name in ["lamp.3mf", "base plate.3mf", "todo.md", "odd.xyz"] {
        std::fs::write(project.join(name), "Buy a bulb.\n")?;
    }
    let log = dir.join("opened");
    let opened = || std::fs::read_to_string(&log).unwrap_or_default();
    for (app, code) in [
        ("parts", "%f"),
        ("pages", "%u"),
        ("files", "%F"),
        ("texts", "%U"),
    ] {
        let program = dir.join(app);
        let script = format!("#!/bin/sh\necho \"{app} $# $1\" >> {}\n", log.display());
        install_executable(&program, script.as_bytes())?;
        let entry = format!(
            "[Desktop Entry]\nType=Application\nName={app}\nExec={} {code}\n",
            program.display()
        );
        std::fs::write(dir.join(format!("applications/{app}.desktop")), entry)?;
    }
    std::fs::write(
        dir.join("applications/mimeapps.list"),
        "[Default Applications]\ninode/directory=files.desktop\n\
         text/markdown=texts.desktop\nx-scheme-handler/https=pages.desktop\n",
    )?;
    std::fs::write(
        dir.join("scenes/lamp.toml"),
        "name = \"Lamp\"\nproject = \"~/Projects/lamp\"\n[[workspace]]\nnumber = 6\nopen = [\n\
         { path = \"lamp.3mf\", with = \"parts\" },\n\
         { path = \"base plate.3mf\", with = \"parts\" },\n\
         { path = \"todo.md\" },\n{ path = \".\" },\n\
         { page = \"https://example.org/a?b=1\" },\n\
         { path = \"gone.3mf\", with = \"parts\" },\n{ path = \"odd.xyz\" },\n\
         { path = \"lamp.3mf\", with = \"pages\" },\n{ page = \"https://a.b/\", with = \"parts\" },\n]\n",
    )?;
    check_by_ai(desk, scenes, dir)?;
    let runtime = desk.server()?.socket_path().parent().map(PathBuf::from);
    let runtime = runtime.ok_or("no runtime folder")?;
    let current = || trellis_proto::current_project::get(&runtime);
    check(current().is_none(), "the AI chose the project")?;

    let told = command(desk, scenes, dir, &["start", "lamp"])??;
    check(
        told.contains(
            "Starting: lamp.3mf on 6, base plate.3mf on 6, todo.md on 6, \
             the project's folder on 6, https://example.org/a?b=1 on 6, lamp.3mf on 6\n",
        ) && told.contains("gone.3mf is missing")
            && told.contains("odd.xyz needs the program it opens with")
            && told.contains("https://a.b/ cannot be opened with parts"),
        &told,
    )?;
    check(current().as_ref() == Some(&project), "not the project")?;
    wait_until("the files", || Ok(opened().lines().count() == 6))?;
    let at = project.display();
    for line in [
        format!("parts 1 {at}/lamp.3mf"),
        format!("parts 1 {at}/base plate.3mf"),
        format!("texts 1 file://{at}/todo.md"),
        format!("files 1 {at}"),
        "pages 1 https://example.org/a?b=1".to_owned(),
    ] {
        check(
            opened().lines().any(|one| one == line),
            format!("{line}: {}", opened()),
        )?;
    }
    let mut open = Vec::new();
    for app in ["parts", "parts", "texts", "files", "pages", "pages"] {
        open.push(desk.open(app)?);
    }
    let there = windows(desk)?;
    for app in ["parts", "texts", "files", "pages"] {
        check(
            there.contains(&(app.to_owned(), 1 << 5)),
            format!("{app} is not on 6: {there:?}"),
        )?;
    }
    let again = command(desk, scenes, dir, &["start", "lamp"])??;
    check(!again.contains("Starting"), again)?;
    check(opened().lines().count() == 6, opened())?;

    check_saved_for_project(desk, scenes, dir)?;
    for window in &open {
        desk.close(window)?;
    }
    Ok(())
}

#[test]
#[ignore = "started by the test above, in an environment of its own"]
fn inside() -> TestResult {
    let dir = PathBuf::from(std::env::var_os(DIR).ok_or("not started by the test above")?);
    let log = dir.join("started");
    let starts = || std::fs::read_to_string(&log).unwrap_or_default();
    for app in ["slicer", "web", "cad", "twice"] {
        let program = dir.join(app);
        let script = format!("#!/bin/sh\necho {app} >> {}\n", log.display());
        install_executable(&program, script.as_bytes())?;
        let entry = format!(
            "[Desktop Entry]\nType=Application\nName={app}\nExec={}\n",
            program.display()
        );
        std::fs::write(dir.join(format!("applications/{app}.desktop")), entry)?;
    }
    std::fs::write(
        dir.join("scenes/print.toml"),
        "name = \"Print\"\nshow = 1\n\
         [[workspace]]\nnumber = 1\napps = [\"slicer\"]\n\
         [[workspace]]\nnumber = 2\napps = [\"web\", \"nonesuch\"]\nlayout = \"monocle\"\n\
         [[workspace]]\nnumber = 3\napps = [\"cad\"]\n\
         [[workspace]]\nnumber = 4\nterminals = [\"~\"]\n",
    )?;

    let keys = "[keys.scenes]\nmy-print = \"Super+Alt+P\"\n";
    let mut desk = Scene::start("scenes", TrellisConfig::parse_and_validate(keys)?)?;
    let mut scenes = SceneServer::isolated(
        dir.join("scenes"),
        vec![dir.join("applications")],
        dir.join("home"),
    );
    let list = command(&desk, &mut scenes, &dir, &["list"])??;
    check(list == "print  Print\n", list)?;
    let none = command(&desk, &mut scenes, &dir, &["start", "nonesuch"])?;
    check(none.is_err(), "a scene that does not exist")?;

    // One program runs already, on the wrong workspace, and has the focus.
    let _cad = desk.open("cad")?;
    let mine = desk.open("mine")?;
    let told = command(&desk, &mut scenes, &dir, &["start", "print"])??;
    check(
        told == "Print\nStarting: slicer on 1, web on 2, a terminal on 4\n\
                 Already there: cad on 3\nDid not work: nonesuch is not installed\n",
        told,
    )?;
    wait_until("the programs", || Ok(starts().lines().count() == 2))?;
    wait_until("foot", || {
        Ok(windows(&desk)?.contains(&("foot".to_owned(), 0b1000)))
    })?;

    // Asked again while they are starting: nothing is started twice.
    let again = command(&desk, &mut scenes, &dir, &["start", "print"])??;
    check(!again.contains("Starting:"), again)?;

    let _web = desk.open("web")?;
    // A splash screen first, as OrcaSlicer does; the master is the window after it.
    let splash = desk.open("slicer")?;
    let slicer = desk.open("slicer")?;
    desk.close(&splash)?;
    let now = windows(&desk)?;
    for (app, tag) in [("slicer", 1), ("web", 2), ("cad", 4), ("mine", 1)] {
        check(
            now.contains(&(app.to_owned(), tag)),
            format!("{app} is not on {tag}: {now:?}"),
        )?;
    }
    check_focus_and_layout(&desk)?;
    // The master: on the left, also after another window opened.
    let _later = desk.open("later")?;
    let left = desk.geometry("slicer")?.x;
    for app in ["mine", "later"] {
        check(desk.geometry(app)?.x > left, format!("{app} is the master"))?;
    }

    // And again with everything open.
    let again = command(&desk, &mut scenes, &dir, &["start", "print"])??;
    check(!again.contains("Starting:"), again)?;
    check_saved_and_by_shortcut(&desk, &mut scenes, &dir)?;
    check_saved_by_ai(&desk, &mut scenes, &dir)?;
    check(starts().lines().count() == 2, starts())?;
    // A named pipe under the name of a scene is refused, not waited for.
    let made = Command::new("mkfifo")
        .arg(dir.join("scenes/pipe.toml"))
        .status()?;
    check(made.success(), "mkfifo")?;
    let refused = scenes.start(&mut *desk.server()?, "pipe", May::ALL);
    check(refused.is_err(), "a pipe was read")?;
    check(starts().lines().count() == 2, starts())?;
    check_project(&mut desk, &mut scenes, &dir)?;
    check_groups(&desk, &mut scenes, &dir)?;
    check_tree(&desk, &mut scenes, &dir)?;
    check_twice(&mut desk, &mut scenes, &dir)?;
    check_while_on(&mut desk, &mut scenes, &dir)?;
    desk.close(&slicer)?;
    desk.close(&mine)?;
    Ok(())
}
