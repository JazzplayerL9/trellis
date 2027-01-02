//! Installed applications by desktop-file id: what the AI may launch, and what it is told
//! exists.
//!
//! `list_apps` (in `trellis-desktop-mcp`) and `launch_app` (in `trellis-comp`) must agree on
//! what an id means, so both use this module. An application is launchable exactly when it is
//! listed: installed in an XDG applications directory, `Type=Application`, not `Hidden`, not
//! `NoDisplay`, with a usable `Exec=`.
//!
//! # Research
//! - **Desktop Entry Specification**, "Desktop File ID": the path below `applications/` with
//!   `/` turned into `-` and `.desktop` dropped, so `kde/foo.desktop` is `kde-foo`; the first
//!   directory in `$XDG_DATA_HOME`, `$XDG_DATA_DIRS` holding an id wins, and `Hidden=true`
//!   there means the application is deleted for this user. Trellis looks one folder deep, which
//!   covers every vendor folder in use.
//! - **`gtk-launch` / `gio launch`, KDE `kstart --application`**: launch by id, never by
//!   command line. Trellis takes the same rule as a boundary: an id is a file name, not a
//!   path, so nothing outside those directories can be named.
//!
//! Like [`crate::runtime_paths`], this module reads the file system (bounded reads only).

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::io::Read as _;
use std::path::{Path, PathBuf};

use crate::desktop_exec::{ExecContext, expand_exec, expand_exec_for_file, expand_exec_for_page};

/// Largest `.desktop` file read. Real ones carry many translations, but stay far below this.
pub const MAX_ENTRY_BYTES: u64 = 256 * 1024;

/// Most files read from one directory tree while listing.
pub const MAX_ENTRIES: usize = 4096;

/// Longest accepted id, in bytes (a file name is at most 255).
pub const MAX_APP_ID_BYTES: usize = 240;

/// An installed application.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledApp {
    /// Its desktop-file id.
    pub id: String,
    /// `Name=`.
    pub name: String,
    /// `GenericName=`, else `Comment=`, else empty.
    pub description: String,
    /// The program and its arguments from `Exec=`.
    pub argv: Vec<String>,
    /// `Terminal=true`: it needs a terminal window to run in.
    pub terminal: bool,
    /// It is a terminal itself: `TerminalEmulator` in `Categories=`.
    pub is_terminal: bool,
    /// `StartupWMClass=`: what its windows call themselves, if not by its id.
    pub window_class: Option<String>,
}

impl InstalledApp {
    /// The names that mean a window is its own, in lower case: its id, and `StartupWMClass=` or,
    /// without that, its program's file name. A web page installed as an application has the
    /// browser as its program, which [`Self::window_names`] would name too.
    #[must_use]
    pub fn own_window_names(&self) -> Vec<String> {
        let mut names = self.window_names();
        if self.window_class.is_some() {
            names.truncate(2);
        }
        names
    }

    /// The names its windows may go by, in lower case: its id, `StartupWMClass=` and its
    /// program's file name. Nothing makes an application use any of them.
    #[must_use]
    pub fn window_names(&self) -> Vec<String> {
        let program = self.argv.first().and_then(|p| Path::new(p).file_name());
        [
            Some(self.id.as_str()),
            self.window_class.as_deref(),
            program.and_then(OsStr::to_str),
        ]
        .into_iter()
        .flatten()
        .map(str::to_lowercase)
        .collect()
    }
}

/// Whether `id` can be a desktop-file id: a plain file name, with no path separator, control
/// character or leading `.` or `-`.
#[must_use]
pub fn is_app_id(id: &str) -> bool {
    !id.trim().is_empty()
        && id.len() <= MAX_APP_ID_BYTES
        && !id.starts_with(['.', '-'])
        && !id.chars().any(|c| c == '/' || c.is_control())
}

/// The applications directories, most important first.
///
/// `$XDG_DATA_HOME` (default `$HOME/.local/share`), then `$XDG_DATA_DIRS` (default
/// `/usr/local/share:/usr/share`). Relative values are ignored, as the specification requires.
#[must_use]
pub fn application_dirs_from(
    data_home: Option<OsString>,
    home: Option<OsString>,
    data_dirs: Option<&OsStr>,
) -> Vec<PathBuf> {
    let absolute = |v: Option<OsString>| v.map(PathBuf::from).filter(|p| p.is_absolute());
    let user = absolute(data_home).or_else(|| absolute(home).map(|h| h.join(".local/share")));
    let mut dirs: Vec<PathBuf> = user.into_iter().collect();
    let before = dirs.len();
    if let Some(list) = data_dirs {
        dirs.extend(std::env::split_paths(list).filter(|p| p.is_absolute()));
    }
    if dirs.len() == before {
        dirs.extend(["/usr/local/share", "/usr/share"].map(PathBuf::from));
    }
    for dir in &mut dirs {
        dir.push("applications");
    }
    dirs
}

/// [`application_dirs_from`] with this process's environment.
#[must_use]
pub fn application_dirs() -> Vec<PathBuf> {
    application_dirs_from(
        std::env::var_os("XDG_DATA_HOME"),
        std::env::var_os("HOME"),
        std::env::var_os("XDG_DATA_DIRS").as_deref(),
    )
}

/// The application `id` names in `dirs`, or `None` if there is none that may be launched.
#[must_use]
pub fn find_app(dirs: &[PathBuf], id: &str) -> Option<InstalledApp> {
    find(dirs, id, None)
}

/// [`find_app`] with the absolute path `file` in its command line. `None` also if the
/// application cannot be given a file ([`expand_exec_for_file`]).
#[must_use]
pub fn find_app_for_file(dirs: &[PathBuf], id: &str, file: &Path) -> Option<InstalledApp> {
    find(dirs, id, Some(Given::File(file)))
}

/// [`find_app`] with the address of a web page in its command line. `None` also if the
/// application cannot be given one ([`expand_exec_for_page`]).
#[must_use]
pub fn find_app_for_page(dirs: &[PathBuf], id: &str, page: &str) -> Option<InstalledApp> {
    find(dirs, id, Some(Given::Page(page)))
}

/// What an application is started with.
#[derive(Clone, Copy)]
enum Given<'a> {
    File(&'a Path),
    Page(&'a str),
}

fn find(dirs: &[PathBuf], id: &str, given: Option<Given<'_>>) -> Option<InstalledApp> {
    if !is_app_id(id) {
        return None;
    }
    // The first directory that has the id decides, even if its entry is hidden or broken.
    let path = dirs.iter().find_map(|dir| {
        candidate_paths(id)
            .map(|relative| dir.join(relative))
            .find(|path| path.is_file())
    })?;
    read_app(&path, id, given)
}

/// `foo-bar-baz` may be `foo-bar-baz.desktop`, `foo/bar-baz.desktop` or `foo-bar/baz.desktop`.
fn candidate_paths(id: &str) -> impl Iterator<Item = PathBuf> + '_ {
    let nested = id.match_indices('-').filter_map(|(at, _)| {
        let (folder, rest) = (id.get(..at)?, id.get(at.saturating_add(1)..)?);
        (!folder.is_empty() && !rest.is_empty())
            .then(|| Path::new(folder).join(format!("{rest}.desktop")))
    });
    std::iter::once(PathBuf::from(format!("{id}.desktop"))).chain(nested)
}

/// Every application in `dirs` that may be launched, sorted by name.
#[must_use]
pub fn list_apps(dirs: &[PathBuf]) -> Vec<InstalledApp> {
    let mut by_id: BTreeMap<String, Option<InstalledApp>> = BTreeMap::new();
    for dir in dirs {
        let mut files = Vec::new();
        collect(dir, "", &mut files);
        for (id, path) in files {
            by_id.entry(id).or_insert_with_key(|id| {
                is_app_id(id).then(|| read_app(&path, id, None)).flatten()
            });
        }
    }
    let mut apps: Vec<InstalledApp> = by_id.into_values().flatten().collect();
    apps.sort_by_key(|app| app.name.to_lowercase());
    apps
}

fn collect(dir: &Path, prefix: &str, files: &mut Vec<(String, PathBuf)>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut paths: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    paths.sort();
    for path in paths {
        if files.len() >= MAX_ENTRIES {
            return;
        }
        if path.extension() == Some(OsStr::new("desktop")) {
            if let Some(stem) = path.file_stem().and_then(OsStr::to_str) {
                files.push((format!("{prefix}{stem}"), path));
            }
        } else if prefix.is_empty()
            && path.is_dir()
            && let Some(name) = path.file_name().and_then(OsStr::to_str)
        {
            collect(&path, &format!("{name}-"), files);
        }
    }
}

fn read_app(path: &Path, id: &str, given: Option<Given<'_>>) -> Option<InstalledApp> {
    let mut raw = String::new();
    // `is_file` first: opening a FIFO planted here would block.
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > MAX_ENTRY_BYTES {
        return None;
    }
    std::fs::File::open(path)
        .ok()?
        .take(MAX_ENTRY_BYTES)
        .read_to_string(&mut raw)
        .ok()?;
    parse(&raw, path, id, given)
}

/// Parses one `.desktop` file; `None` if it may not be launched.
#[must_use]
pub fn parse_app(contents: &str, path: &Path, id: &str) -> Option<InstalledApp> {
    parse(contents, path, id, None)
}

fn parse(contents: &str, path: &Path, id: &str, given: Option<Given<'_>>) -> Option<InstalledApp> {
    let mut keys: BTreeMap<&str, &str> = BTreeMap::new();
    let mut in_main = false;
    for line in contents.lines().map(str::trim) {
        if line.starts_with('[') {
            in_main = line == "[Desktop Entry]";
        } else if in_main
            && !line.starts_with('#')
            && let Some((key, value)) = line.split_once('=')
        {
            keys.entry(key.trim()).or_insert_with(|| value.trim());
        }
    }
    let get = |key: &str| keys.get(key).copied().filter(|v| !v.is_empty());
    let is_true = |key: &str| get(key).is_some_and(|v| v.eq_ignore_ascii_case("true"));
    if get("Type") != Some("Application") || is_true("Hidden") || is_true("NoDisplay") {
        return None;
    }
    let name = get("Name")?.to_owned();
    let (exec, ctx) = (
        get("Exec")?,
        ExecContext {
            name: Some(name.clone()),
            icon: get("Icon").map(ToOwned::to_owned),
            desktop_file: Some(path.to_string_lossy().into_owned()),
        },
    );
    let argv = match given {
        Some(Given::File(file)) => expand_exec_for_file(exec, &ctx, file)?,
        Some(Given::Page(page)) => expand_exec_for_page(exec, &ctx, page)?,
        None => expand_exec(exec, &ctx),
    };
    argv.first().filter(|program| !program.is_empty())?;
    Some(InstalledApp {
        id: id.to_owned(),
        name,
        description: get("GenericName")
            .or_else(|| get("Comment"))
            .unwrap_or_default()
            .to_owned(),
        argv,
        terminal: is_true("Terminal"),
        is_terminal: get("Categories").is_some_and(|list| {
            list.split(';')
                .any(|name| name.trim() == "TerminalEmulator")
        }),
        window_class: get("StartupWMClass").map(ToOwned::to_owned),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn a_terminal_is_known_and_a_class_goes_before_the_program() {
        let read = |more: &str| {
            let text =
                format!("[Desktop Entry]\nType=Application\nName=X\nExec=/opt/Brave %U\n{more}");
            parse_app(&text, Path::new("/x.desktop"), "Page").ok_or("not read")
        };
        let own = |more: &str| read(more).map(|app| app.own_window_names());
        assert_eq!(own(""), Ok(vec!["page".to_owned(), "brave".to_owned()]));
        let class = own("StartupWMClass=Crx_1");
        assert_eq!(class, Ok(vec!["page".to_owned(), "crx_1".to_owned()]));
        let terminal = |more: &str| read(more).map(|app| app.is_terminal);
        assert_eq!(terminal("Categories=System;TerminalEmulator;"), Ok(true));
        assert_eq!(
            terminal("Categories=System;X-TerminalEmulatorX;"),
            Ok(false)
        );
        assert_eq!(terminal(""), Ok(false));
    }

    struct Dirs(PathBuf);

    impl Dirs {
        fn new(name: &str) -> std::io::Result<Self> {
            let root =
                std::env::temp_dir().join(format!("trellis-apps-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            std::fs::create_dir_all(&root)?;
            Ok(Self(root))
        }

        fn put(&self, relative: &str, body: &str) -> std::io::Result<()> {
            let path = self.0.join(relative);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(path, format!("[Desktop Entry]\n{body}\n"))
        }

        fn list(&self) -> Vec<PathBuf> {
            vec![self.0.join("user"), self.0.join("system")]
        }
    }

    impl Drop for Dirs {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    const APP: &str = "Type=Application\nName=Foot\nExec=foot %U";

    #[test]
    fn an_app_is_launchable_exactly_when_it_is_listed() -> TestResult {
        let d = Dirs::new("listed")?;
        d.put("system/foot.desktop", APP)?;
        d.put(
            "system/kde/org.kde-files.desktop",
            "Type=Application\nName=Files\nGenericName=File Manager\nExec=\"/opt/My Files/run\" --new",
        )?;
        d.put(
            "system/btop.desktop",
            "Type=Application\nName=btop\nExec=btop\nTerminal=true\nComment=Monitor",
        )?;
        d.put(
            "system/nodisplay.desktop",
            "Type=Application\nName=N\nExec=n\nNoDisplay=true",
        )?;
        d.put("system/link.desktop", "Type=Link\nName=L\nExec=l")?;
        d.put("system/noexec.desktop", "Type=Application\nName=X")?;
        d.put(
            "system/onlycodes.desktop",
            "Type=Application\nName=X\nExec=%U",
        )?;
        // The user deleted one system app and replaced another.
        d.put("system/gone.desktop", APP)?;
        d.put("user/gone.desktop", &format!("{APP}\nHidden=true"))?;
        d.put("system/mine.desktop", APP)?;
        d.put(
            "user/mine.desktop",
            "Type=Application\nName=Mine\nExec=mine",
        )?;

        let dirs = d.list();
        let apps = list_apps(&dirs);
        let ids: Vec<&str> = apps.iter().map(|a| a.id.as_str()).collect();
        assert_eq!(ids, ["btop", "kde-org.kde-files", "foot", "mine"]);
        for app in &apps {
            assert_eq!(find_app(&dirs, &app.id).as_ref(), Some(app));
        }
        for refused in ["nodisplay", "link", "noexec", "onlycodes", "gone", "absent"] {
            assert_eq!(find_app(&dirs, refused), None, "{refused}");
        }
        let files = find_app(&dirs, "kde-org.kde-files").ok_or("no files app")?;
        assert_eq!(files.argv, ["/opt/My Files/run", "--new"]);
        assert_eq!(files.description, "File Manager");
        assert!(find_app(&dirs, "btop").is_some_and(|a| a.terminal));
        assert_eq!(
            find_app(&dirs, "mine").map(|a| a.argv),
            Some(vec!["mine".to_owned()])
        );
        Ok(())
    }

    #[test]
    fn ids_cannot_leave_the_applications_directories() -> TestResult {
        let d = Dirs::new("escape")?;
        d.put("outside.desktop", APP)?;
        d.put("system/deep/er/app.desktop", APP)?;
        let dirs = d.list();
        for hostile in [
            "../outside",
            "..-outside",
            "/usr/share/applications/foot",
            "foot; rm -rf ~",
            "foot\n",
            "",
            " ",
            "-foot",
            ".foot",
            "deep-er-app",
            "deep/er/app",
        ] {
            assert_eq!(find_app(&dirs, hostile), None, "{hostile:?}");
        }
        assert!(is_app_id(&"a".repeat(MAX_APP_ID_BYTES)));
        assert!(!is_app_id(&"a".repeat(MAX_APP_ID_BYTES + 1)));
        assert!(is_app_id("Baldur's Gate 3"));
        Ok(())
    }

    #[test]
    fn directories_follow_the_xdg_order() {
        let paths = |v: &[&str]| v.iter().map(PathBuf::from).collect::<Vec<_>>();
        assert_eq!(
            application_dirs_from(None, Some("/h".into()), None),
            paths(&[
                "/h/.local/share/applications",
                "/usr/local/share/applications",
                "/usr/share/applications"
            ])
        );
        assert_eq!(
            application_dirs_from(
                Some("/d".into()),
                Some("/h".into()),
                Some(OsStr::new("rel:/a:/b"))
            ),
            paths(&["/d/applications", "/a/applications", "/b/applications"])
        );
        assert_eq!(
            application_dirs_from(Some("rel".into()), None, Some(OsStr::new("/a"))),
            paths(&["/a/applications"])
        );
    }
}
