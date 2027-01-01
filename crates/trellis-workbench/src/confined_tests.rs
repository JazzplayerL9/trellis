//! Attempts to get out of a [`Confined`] folder, each first shown to work without it.

use std::os::unix::fs::symlink;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use super::*;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const SECRET: &[u8] = b"do not leak";

/// `base/project`, confined, next to `base/outside/secret`.
struct Fixture {
    base: PathBuf,
    project: PathBuf,
    folder: Confined,
}

impl Fixture {
    fn new(tag: &str) -> Result<Self, Box<dyn std::error::Error>> {
        let base = std::env::temp_dir().canonicalize()?.join(format!(
            "trellis-confined-{tag}-{}-{:x}",
            std::process::id(),
            random()?
        ));
        let project = base.join("project");
        std::fs::create_dir_all(project.join("dir"))?;
        std::fs::create_dir_all(base.join("outside"))?;
        std::fs::write(base.join("outside/secret"), SECRET)?;
        std::fs::write(project.join("a.txt"), "a")?;
        let folder = Confined::open(&project)?;
        Ok(Self {
            base,
            project,
            folder,
        })
    }

    fn secret(&self) -> PathBuf {
        self.base.join("outside/secret")
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.base);
    }
}

fn at(path: &str) -> Result<RelPath, FolderError> {
    RelPath::parse(path)
}

/// A path no parser has looked at, to test the kernel's part alone.
fn raw(path: &str) -> RelPath {
    RelPath(vec![path.to_owned()])
}

#[test]
fn paths_are_parsed_strictly() -> TestResult {
    assert_eq!(at("./a//b/")?.parts(), ["a", "b"]);
    assert_eq!(at("")?, RelPath::ROOT);
    assert_eq!(at("a/b")?.name(), Some("b"));
    for bad in ["/etc/passwd", "../x", "a/../../x", "a\0b", "a\nb"] {
        assert!(at(bad).is_err(), "{bad:?}");
    }
    assert!(at(&"a/".repeat(MAX_DEPTH)).is_ok());
    assert!(at(&"a/".repeat(MAX_DEPTH + 1)).is_err());
    assert!(at(&"a".repeat(MAX_PATH_BYTES + 1)).is_err());
    Ok(())
}

#[test]
fn the_kernel_refuses_ways_out_even_unparsed() -> TestResult {
    let fx = Fixture::new("raw")?;
    assert_eq!(std::fs::read(fx.project.join("../outside/secret"))?, SECRET);
    for path in ["../outside/secret", "dir/../../outside/secret"] {
        assert_eq!(fx.folder.read(&raw(path), 99), Err(FolderError::Outside));
        assert_eq!(fx.folder.identify(&raw(path)), Err(FolderError::Outside));
    }
    let absolute = raw(&fx.secret().display().to_string());
    assert_eq!(fx.folder.read(&absolute, 99), Err(FolderError::Outside));
    assert_eq!(fx.folder.read(&raw("dir/../a.txt"), 99)?, b"a");
    assert!(fx.folder.create(&raw("../outside/new"), b"x").is_err());
    assert!(!fx.base.join("outside/new").exists());
    Ok(())
}

#[test]
fn symbolic_links_are_never_followed() -> TestResult {
    let fx = Fixture::new("links")?;
    symlink(fx.secret(), fx.project.join("file"))?;
    symlink(fx.base.join("outside"), fx.project.join("folder"))?;
    symlink("a.txt", fx.project.join("inner"))?;
    symlink(fx.base.join("outside/new"), fx.project.join("dangling"))?;
    symlink("/proc/self/root", fx.project.join("magic"))?;
    assert_eq!(std::fs::read(fx.project.join("folder/secret"))?, SECRET);
    for path in ["file", "folder/secret", "inner", "dangling", "magic/etc"] {
        assert_eq!(
            fx.folder.read(&at(path)?, 99),
            Err(FolderError::Outside),
            "{path}"
        );
        assert!(fx.folder.identify(&at(path)?).is_err(), "{path}");
    }
    assert!(fx.folder.list(&at("folder")?, 9).is_err());
    // Creating through or over a link makes nothing on the other side.
    for path in ["dangling", "folder/new", "folder/deep/new"] {
        assert!(fx.folder.create(&at(path)?, b"x").is_err(), "{path}");
    }
    assert_eq!(std::fs::read_dir(fx.base.join("outside"))?.count(), 1);
    let (entries, _) = fx.folder.list(&RelPath::ROOT, 99)?;
    let link = entries.iter().find(|e| e.name == "file").ok_or("no file")?;
    assert_eq!(link.kind, EntryKind::Other);
    assert!(Confined::open(&fx.project.join("folder")).is_err());
    Ok(())
}

#[test]
fn hard_links_fifos_and_folders_are_not_files() -> TestResult {
    let fx = Fixture::new("hard")?;
    std::fs::hard_link(fx.secret(), fx.project.join("hard"))?;
    assert_eq!(std::fs::read(fx.project.join("hard"))?, SECRET);
    let made = std::process::Command::new("mkfifo")
        .arg(fx.project.join("fifo"))
        .status()?;
    assert!(made.success());
    // On a thread of its own, because opening a pipe may wait for a writer that never comes.
    let folder = Confined::open(&fx.project)?;
    let (tell, told) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for path in ["hard", "fifo", "dir"] {
            let read = at(path).and_then(|path| folder.read(&path, 99));
            let identified = at(path).and_then(|path| folder.identify(&path));
            let _ = tell.send((path, read, identified));
        }
    });
    for wanted in ["hard", "fifo", "dir"] {
        let (path, read, identified) = told
            .recv_timeout(Duration::from_secs(20))
            .map_err(|_| format!("still waiting for {wanted}"))?;
        assert_eq!(read, Err(FolderError::NotPlain), "{path}");
        assert_eq!(identified, Err(FolderError::NotPlain), "{path}");
    }
    Ok(())
}

/// `/proc` is a mount of its own below `/`, on every machine this runs on.
#[test]
fn mounts_are_not_entered() -> TestResult {
    let root = Confined::open(Path::new("/"))?;
    assert!(std::fs::read("/proc/version").is_ok());
    let read = root.read(&at("proc/version")?, 9999);
    assert_eq!(read, Err(FolderError::Outside));
    Ok(())
}

/// Swaps a folder for a link to `outside` as fast as it can while the file is read and written
/// through it. Whatever the timing, neither side of the wall is crossed.
#[test]
fn a_folder_swapped_for_a_link_wins_no_race() -> TestResult {
    let fx = Fixture::new("race")?;
    let (real, parked) = (fx.project.join("swap"), fx.project.join("parked"));
    std::fs::create_dir(&real)?;
    std::fs::write(real.join("secret"), "mine")?;
    let outside = fx.base.join("outside");
    let stop = Arc::new(AtomicBool::new(false));
    let swapper = std::thread::spawn({
        let stop = Arc::clone(&stop);
        move || {
            let start = Instant::now();
            while !stop.load(Ordering::Relaxed) && start.elapsed() < Duration::from_secs(120) {
                let _ = std::fs::rename(&real, &parked);
                let _ = symlink(&outside, &real);
                let _ = std::fs::remove_file(&real);
                if std::fs::rename(&parked, &real).is_err() {
                    // `create` made the missing folder anew. Left there, it would end the race.
                    let _ = std::fs::remove_dir_all(&real);
                    let _ = std::fs::rename(&parked, &real);
                }
            }
        }
    });
    let (mut mine, mut leaked) = (0, 0);
    for i in 0..20_000 {
        match fx.folder.read(&raw("swap/secret"), 99) {
            Ok(bytes) if bytes == b"mine" => mine += 1,
            Ok(_) => leaked += 1,
            Err(_) => {}
        }
        let _ = fx.folder.create(&at(&format!("swap/new{i}"))?, b"x");
    }
    stop.store(true, Ordering::Relaxed);
    swapper.join().map_err(|_| "the swapper panicked")?;
    assert_eq!(leaked, 0);
    assert!(mine > 0, "the file was never there, so nothing was tested");
    assert_eq!(std::fs::read_dir(fx.base.join("outside"))?.count(), 1);
    Ok(())
}

#[test]
fn creating_never_touches_what_exists() -> TestResult {
    let fx = Fixture::new("create")?;
    fx.folder.create(&at("new/deep/b.txt")?, b"bee")?;
    let made = fx.project.join("new/deep/b.txt");
    assert_eq!(std::fs::read(&made)?, b"bee");
    assert_eq!(
        std::fs::metadata(&made)?.permissions().mode() & 0o777,
        0o644
    );
    let again = fx.folder.create(&at("new/deep/b.txt")?, b"x");
    assert_eq!(again, Err(FolderError::Exists));
    assert_eq!(std::fs::read(&made)?, b"bee");
    assert!(fx.folder.create(&RelPath::ROOT, b"x").is_err());
    Ok(())
}

#[test]
fn replacing_and_deleting_need_the_file_that_was_shown() -> TestResult {
    let fx = Fixture::new("replace")?;
    let (file, path) = (fx.project.join("a.txt"), at("a.txt")?);
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600))?;
    let shown = fx.folder.identify(&path)?.ok_or("missing")?;
    fx.folder.replace(&path, b"new", &shown)?;
    assert_eq!(std::fs::read(&file)?, b"new");
    assert_eq!(
        std::fs::metadata(&file)?.permissions().mode() & 0o777,
        0o600
    );

    // The old state does not count any more, neither does a link in its place.
    let changed = Err(FolderError::Changed);
    assert_eq!(fx.folder.replace(&path, b"late", &shown), changed);
    assert_eq!(fx.folder.delete(&path, &shown), changed);
    let shown = fx.folder.identify(&path)?.ok_or("missing")?;
    std::fs::remove_file(&file)?;
    symlink(fx.secret(), &file)?;
    assert_eq!(fx.folder.replace(&path, b"late", &shown), changed);
    assert_eq!(fx.folder.delete(&path, &shown), changed);
    assert_eq!(std::fs::read(fx.secret())?, SECRET);
    std::fs::remove_file(&file)?;
    assert_eq!(fx.folder.identify(&path)?, None);
    let left = std::fs::read_dir(&fx.project)?.count();
    assert_eq!(left, 1, "no temporary file is left behind");
    fx.folder.create(&path, b"x")?;
    let shown = fx.folder.identify(&path)?.ok_or("missing")?;
    fx.folder.delete(&path, &shown)?;
    assert!(!file.exists());
    Ok(())
}

#[test]
fn sizes_and_listings_are_bounded() -> TestResult {
    let fx = Fixture::new("bounds")?;
    fx.folder.create(&at("five")?, b"12345")?;
    assert_eq!(fx.folder.read(&at("five")?, 5)?, b"12345");
    let large = fx.folder.read(&at("five")?, 4);
    assert_eq!(large, Err(FolderError::TooLarge(4)));
    let (entries, more) = fx.folder.list(&RelPath::ROOT, 2)?;
    let names: Vec<&str> = entries.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(
        (names.as_slice(), more),
        (["a.txt", "dir"].as_slice(), true)
    );
    let (entries, more) = fx.folder.list(&RelPath::ROOT, 3)?;
    assert_eq!((entries.len(), more), (3, false));
    assert_eq!(entries.get(2).map(|e| e.kind), Some(EntryKind::File(5)));
    let missing = fx.folder.list(&at("nope")?, 3);
    assert_eq!(missing, Err(FolderError::Missing));
    Ok(())
}

#[test]
fn names_that_look_like_others_are_refused() {
    for path in ["a\u{202e}cs.md", "a\u{200b}.md", "d\u{2066}/a", "\u{feff}a"] {
        assert!(matches!(at(path), Err(FolderError::BadPath(_))), "{path:?}");
    }
    assert!(at("geh\u{e4}use.sc").is_ok());
}

#[test]
fn new_files_cannot_be_run() -> TestResult {
    let fx = Fixture::new("mode")?;
    fx.folder.create(&at("run.sh")?, b"#!/bin/sh\n")?;
    let mode = std::fs::metadata(fx.project.join("run.sh"))?
        .permissions()
        .mode();
    assert_eq!(mode & 0o7777, 0o644);
    Ok(())
}

/// What a script may leave behind: deep nesting, folders without permissions, links out, odd
/// names.
#[test]
fn clearing_removes_everything_but_the_one_file_and_follows_nothing() -> TestResult {
    use std::os::unix::ffi::OsStrExt as _;
    let fx = Fixture::new("clear")?;
    let p = &fx.project;
    std::fs::create_dir_all(p.join("work/more/x"))?;
    std::fs::write(p.join("work/current.sc"), "design")?;
    std::fs::write(p.join("work/more/x/y"), "x")?;
    std::fs::create_dir_all(p.join(".local/share/solidcraft/plugins/evil"))?;
    std::fs::write(
        p.join(".local/share/solidcraft/plugins/evil/plugin.wasm"),
        "x",
    )?;
    std::fs::create_dir_all(p.join(["d"; 500].join("/")))?;
    std::fs::create_dir_all(p.join("shut/in"))?;
    std::fs::create_dir(p.join(std::ffi::OsStr::from_bytes(b"\xff\xfe")))?;
    symlink(fx.base.join("outside"), p.join("link"))?;
    symlink(fx.base.join("outside"), p.join("work/more/link"))?;
    symlink(fx.base.join("outside"), p.join("dir/link"))?;
    for shut in ["shut/in", "shut"] {
        std::fs::set_permissions(p.join(shut), std::fs::Permissions::from_mode(0o000))?;
    }
    fx.folder.clear_except("work", "current.sc")?;
    let left = |dir: &str| -> io::Result<Vec<_>> {
        std::fs::read_dir(p.join(dir))?
            .map(|entry| entry.map(|e| e.file_name()))
            .collect()
    };
    assert_eq!(left("")?, ["work"]);
    assert_eq!(left("work")?, ["current.sc"]);
    assert_eq!(std::fs::read(p.join("work/current.sc"))?, b"design");
    assert_eq!(std::fs::read(fx.secret())?, SECRET);

    // A link in the file's place, or in its folder's, is not kept.
    std::fs::remove_file(p.join("work/current.sc"))?;
    symlink(fx.secret(), p.join("work/current.sc"))?;
    fx.folder.clear_except("work", "current.sc")?;
    assert_eq!(left("")?.len(), 0);
    std::fs::write(fx.base.join("outside/current.sc"), "x")?;
    symlink(fx.base.join("outside"), p.join("work"))?;
    fx.folder.clear_except("work", "current.sc")?;
    assert_eq!(left("")?.len(), 0);
    assert!(fx.base.join("outside/current.sc").exists());
    Ok(())
}

#[test]
fn a_file_with_two_names_is_moved_and_nothing_else_is() -> TestResult {
    let fx = Fixture::new("linked")?;
    let outside = Confined::open(&fx.base.join("outside"))?;
    symlink(fx.secret(), fx.project.join("link"))?;
    for path in ["a.txt", "dir", "link", "missing"] {
        let moved = fx.folder.move_linked_to(&at(path)?, &outside, "b");
        assert_eq!(moved, Ok(false), "{path}");
    }
    std::fs::hard_link(fx.project.join("a.txt"), fx.project.join("dir/c"))?;
    let moved = fx.folder.move_linked_to(&at("a.txt")?, &outside, "b");
    assert_eq!(moved, Ok(true));
    assert_eq!(std::fs::read(fx.base.join("outside/b"))?, b"a");
    assert!(!fx.project.join("a.txt").exists() && fx.project.join("dir/c").exists());
    Ok(())
}

#[test]
fn only_a_plain_file_is_moved() -> TestResult {
    let fx = Fixture::new("move")?;
    let outside = Confined::open(&fx.base.join("outside"))?;
    symlink(fx.secret(), fx.project.join("link"))?;
    assert!(fx.folder.move_to(&at("link")?, &outside, "b").is_err());
    assert_eq!(
        fx.folder.move_to(&at("missing")?, &outside, "b"),
        Err(FolderError::Missing)
    );
    fx.folder.move_to(&at("a.txt")?, &outside, "b")?;
    assert_eq!(std::fs::read(fx.base.join("outside/b"))?, b"a");
    assert!(!fx.project.join("a.txt").exists());
    Ok(())
}
