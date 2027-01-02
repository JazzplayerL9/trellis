//! A folder of layouts: `NAME.rhai` is the layout `NAME` as a script, `NAME.toml` as a set of zones.

use std::io::Read as _;
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use trellis_layout::layouts::Zones;
use trellis_layout::{Layout, Registry};
use trellis_proto::LayoutId;

use crate::{MAX_SCRIPT_BYTES, ScriptLayout, zone_file};

/// More files than this are not read.
pub const MAX_FILES: usize = 64;

/// Do not wait for a pipe that somebody put there (`O_NONBLOCK`).
const DO_NOT_WAIT: i32 = 0o4000;

/// The layouts of a folder that can be used.
#[derive(Debug, Clone, Default)]
pub struct Loaded {
    /// The built-in layouts, and after them those of the folder by name.
    pub registry: Registry,
    /// The files that cannot be used, and why, in words for the user.
    pub problems: Vec<(String, String)>,
}

/// The state of a file when it was read.
type Stamp = (PathBuf, Option<SystemTime>, u64);

/// Reads a folder again when something in it has changed.
#[derive(Debug, Clone, Default)]
pub struct Folder {
    dir: Option<PathBuf>,
    seen: Option<Vec<Stamp>>,
}

impl Folder {
    /// The folder `dir`, which need not exist.
    #[must_use]
    pub const fn new(dir: PathBuf) -> Self {
        Self {
            dir: Some(dir),
            seen: None,
        }
    }

    /// The layouts, if this is the first call or a file has changed since the last one.
    pub fn changed(&mut self) -> Option<Loaded> {
        let dir = self.dir.as_deref()?;
        let now = stamps(dir);
        if self.seen.as_ref() == Some(&now) {
            return None;
        }
        let loaded = load(now.iter().map(|(path, ..)| path.as_path()));
        self.seen = Some(now);
        Some(loaded)
    }
}

/// The file in `dir` with the zones of the layout `id`, by the same names as [`Folder`] reads.
#[must_use]
pub fn zones_of(dir: &Path, id: LayoutId) -> Option<(PathBuf, Zones)> {
    let of_id = |path: &Path| {
        let name = path.file_stem().unwrap_or_default().to_string_lossy();
        LayoutId::parse(&name) == Ok(id) && path.extension().is_some_and(|end| end == "toml")
    };
    let (path, ..) = stamps(dir).into_iter().find(|(path, ..)| of_id(path))?;
    let zones = zone_file::parse(id, &text(&path).ok()?).ok()?;
    Some((path, zones))
}

/// The files of layouts in `dir`, by name.
fn stamps(dir: &Path) -> Vec<Stamp> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut found: Vec<Stamp> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.extension()
                .is_some_and(|end| end == "rhai" || end == "toml")
        })
        .filter_map(|path| {
            let about = std::fs::metadata(&path).ok()?;
            Some((path, about.modified().ok(), about.len()))
        })
        .collect();
    found.sort();
    found.truncate(MAX_FILES);
    found
}

fn load<'a>(files: impl Iterator<Item = &'a Path>) -> Loaded {
    let mut loaded = Loaded {
        registry: Registry::builtin(),
        problems: Vec::new(),
    };
    for path in files {
        let added = one(path).and_then(|layout| {
            loaded
                .registry
                .register(layout)
                .map_err(|_| "there is a layout with this name; choose another".to_owned())
        });
        if let Err(why) = added {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            loaded.problems.push((name.into_owned(), why));
        }
    }
    loaded
}

fn one(path: &Path) -> Result<Arc<dyn Layout>, String> {
    let name = path.file_stem().unwrap_or_default().to_string_lossy();
    let id = LayoutId::parse(&name).map_err(|error| error.to_string())?;
    let text = text(path)?;
    Ok(if path.extension().is_some_and(|end| end == "toml") {
        Arc::new(zone_file::parse(id, &text)?)
    } else {
        Arc::new(ScriptLayout::new(id, &text)?)
    })
}

/// The text of a file, if it is an ordinary one of a sensible size.
fn text(path: &Path) -> Result<String, String> {
    let words = |error: std::io::Error| error.to_string();
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(DO_NOT_WAIT)
        .open(path)
        .map_err(words)?;
    if !file.metadata().map_err(words)?.is_file() {
        return Err("it is no ordinary file".to_owned());
    }
    let limit = u64::try_from(MAX_SCRIPT_BYTES).unwrap_or(u64::MAX);
    let mut text = String::new();
    // One byte more, so that a file that is too long is noticed.
    file.take(limit.saturating_add(1))
        .read_to_string(&mut text)
        .map_err(words)?;
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROWS: &str = "fn arrange(ctx) { ctx.area.rows(ctx.tiles) }";

    #[test]
    fn a_file_is_a_layout_until_it_is_gone() -> std::io::Result<()> {
        let dir = std::env::temp_dir().join(format!("trellis-layouts-{}", std::process::id()));
        let mut folder = Folder::new(dir.clone());
        let builtin = Registry::builtin().len();
        let first = folder.changed().map(|loaded| loaded.registry.len());
        assert_eq!(first, Some(builtin), "no folder is no mistake");

        std::fs::create_dir_all(&dir)?;
        std::fs::write(dir.join("mine.rhai"), ROWS)?;
        std::fs::write(dir.join("tile.rhai"), ROWS)?;
        std::fs::write(dir.join("bad.rhai"), "fn arrange(")?;
        let zone = "[[zone]]\nx = 0\ny = 0\nw = 50\nh = 100\n";
        std::fs::write(dir.join("half.toml"), zone)?;
        std::fs::write(dir.join("notes.txt"), "not a layout")?;
        std::fs::create_dir(dir.join("deep.rhai"))?;
        let found = zones_of(&dir, LayoutId::literal("half")).map(|(path, _)| path);
        assert_eq!(found, Some(dir.join("half.toml")));
        assert!(
            zones_of(&dir, LayoutId::literal("mine")).is_none(),
            "a script"
        );
        let loaded = folder.changed().unwrap_or_default();
        assert!(loaded.registry.contains(LayoutId::literal("mine")));
        assert!(loaded.registry.contains(LayoutId::literal("half")));
        assert_eq!(loaded.registry.len(), builtin + 2);
        let names: Vec<&str> = loaded.problems.iter().map(|(name, _)| &**name).collect();
        assert_eq!(names, ["bad.rhai", "deep.rhai", "tile.rhai"]);
        assert!(folder.changed().is_none(), "nothing has changed");

        std::fs::remove_file(dir.join("mine.rhai"))?;
        std::fs::remove_file(dir.join("half.toml"))?;
        let loaded = folder.changed().unwrap_or_default();
        assert_eq!(loaded.registry.len(), builtin);
        std::fs::remove_dir_all(&dir)
    }
}
