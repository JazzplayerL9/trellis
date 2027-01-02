//! The user's own layouts: a script in the folder is a layout like any other, a changed file
//! counts at once, and a wrong or missing one leaves no window without a place.

use std::path::PathBuf;
use std::thread::sleep;
use std::time::{Duration, Instant};

use trellis_comp::{HeadlessWaylandServer, NewWindowSpec, WindowKind};
use trellis_proto::{LayoutId, Rect, TrellisConfig};
use trellis_test_support::scratch::ScratchDir;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const COLUMNS: &str = "fn arrange(ctx) { ctx.area.columns(ctx.tiles) }";
const ROWS: &str = "fn arrange(ctx) { ctx.area.rows(ctx.tiles) }";

struct Desk {
    server: HeadlessWaylandServer,
    layouts: PathBuf,
    _dir: ScratchDir,
}

/// A desktop with two windows whose settings name the layout `mine` for every workspace.
fn desk(script: Option<&str>) -> Result<Desk, Box<dyn std::error::Error>> {
    let dir = ScratchDir::new("layout-folder")?;
    let layouts = dir.join("layouts");
    std::fs::create_dir(&layouts)?;
    if let Some(script) = script {
        std::fs::write(layouts.join("mine.rhai"), script)?;
    }
    let config = TrellisConfig::parse_and_validate(
        "[tiling]\ndefault_layout = \"mine\"\n[keys.layouts]\nmine = \"Super+Alt+M\"\n",
    )?;
    let mut server =
        HeadlessWaylandServer::bind_in_dir(&dir, "wayland-layouts", config, 1200, 800)?;
    server.enable_layout_folder(layouts.clone());
    let windows = ["one", "two"].map(|name| NewWindowSpec {
        app_id: name.to_owned(),
        title: name.to_owned(),
        initial_size: (400, 300),
        kind: WindowKind::Normal,
        parent_terminal_id: None,
    });
    for window in windows {
        let _ = server.state_mut().core.map_window(window);
    }
    Ok(Desk {
        server,
        layouts,
        _dir: dir,
    })
}

impl Desk {
    fn layout(&self) -> LayoutId {
        let wm = self.server.wm_state();
        wm.outputs
            .first()
            .map_or(LayoutId::FLOATING, |out| out.layout)
    }

    fn places(&self) -> Vec<Rect> {
        let wm = self.server.wm_state();
        wm.windows.iter().map(|window| window.geometry).collect()
    }

    /// `true`: side by side, `false`: one above the other.
    fn side_by_side(&self) -> Option<bool> {
        match self.places().as_slice() {
            [one, two] => Some(one.y == two.y && one.x != two.x),
            _ => None,
        }
    }

    fn until(&mut self, done: impl Fn(&Self) -> bool) -> Result<bool, Box<dyn std::error::Error>> {
        let end = Instant::now() + Duration::from_secs(5);
        while Instant::now() < end {
            self.server.pump_once()?;
            if done(self) {
                return Ok(true);
            }
            sleep(Duration::from_millis(20));
        }
        Ok(false)
    }
}

#[test]
fn a_script_is_a_layout_and_a_change_counts_at_once() -> TestResult {
    let mine = LayoutId::literal("mine");
    let mut desk = desk(Some(COLUMNS))?;
    assert_eq!(desk.layout(), mine, "the settings name it");
    assert_eq!(desk.side_by_side(), Some(true));
    assert!(
        desk.server.wm_state().layout_keys.contains_key(&mine),
        "it can have a shortcut"
    );

    std::fs::write(desk.layouts.join("mine.rhai"), ROWS)?;
    assert!(desk.until(|desk| desk.side_by_side() == Some(false))?);

    // Broken: the workspace has `tile` until it is right again.
    std::fs::write(desk.layouts.join("mine.rhai"), "fn arrange(")?;
    assert!(desk.until(|desk| desk.layout() == LayoutId::TILE)?);
    assert!(
        desk.places()
            .iter()
            .all(|place| place.width > 100 && place.height > 100)
    );
    std::fs::write(desk.layouts.join("mine.rhai"), COLUMNS)?;
    assert!(desk.until(|desk| desk.layout() == mine)?);
    Ok(())
}

#[test]
fn a_file_that_comes_later_is_found_and_one_that_goes_is_missed_by_nobody() -> TestResult {
    let mine = LayoutId::literal("mine");
    let mut desk = desk(None)?;
    assert_eq!(desk.layout(), LayoutId::TILE);
    std::fs::write(desk.layouts.join("mine.rhai"), ROWS)?;
    assert!(desk.until(|desk| desk.layout() == mine)?);

    // Chosen by hand, then deleted.
    std::fs::write(desk.layouts.join("other.rhai"), ROWS)?;
    let other = LayoutId::literal("other");
    assert!(desk.until(|desk| desk.server.state().core.layout_registry().contains(other))?);
    desk.server.state_mut().core.set_layout(other);
    assert_eq!(desk.layout(), other);
    std::fs::remove_file(desk.layouts.join("other.rhai"))?;
    assert!(desk.until(|desk| desk.layout() == mine)?);
    Ok(())
}
