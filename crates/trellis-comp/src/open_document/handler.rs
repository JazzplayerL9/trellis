//! The user's default application for a document, from `mimeapps.list` as the
//! [MIME Applications Associations] specification says, without running `xdg-mime` or
//! `xdg-open` (shell scripts).
//!
//! The first usable application wins: defaults of all files first, then added associations, then
//! what the applications themselves say (`mimeinfo.cache`). Usable means that `launch_app` could
//! start it too ([`trellis_proto::desktop_apps`]) and that its `Exec=` takes a file.
//!
//! [MIME Applications Associations]: https://specifications.freedesktop.org/mime-apps-spec/latest/

use std::io::Read as _;
use std::path::{Path, PathBuf};

use trellis_proto::desktop_apps::{InstalledApp, find_app, find_app_for_file, find_app_for_page};

/// Largest list read.
const MAX_LIST_BYTES: u64 = 1024 * 1024;

/// Most applications tried for one type.
const MAX_TRIED: usize = 64;

/// Where the associations are.
#[derive(Debug, Clone, Default)]
pub struct Handlers {
    /// `mimeapps.list` files, most important first.
    lists: Vec<PathBuf>,
    app_dirs: Vec<PathBuf>,
}

/// The associations of one type.
#[derive(Debug, Default)]
struct Associations {
    defaults: Vec<String>,
    others: Vec<String>,
    removed: Vec<String>,
}

impl Handlers {
    /// Lists in `config_dirs`, then those beside the applications in `app_dirs`.
    #[must_use]
    pub fn new(config_dirs: &[PathBuf], app_dirs: Vec<PathBuf>) -> Self {
        let lists = config_dirs
            .iter()
            .chain(&app_dirs)
            .flat_map(|dir| ["trellis-mimeapps.list", "mimeapps.list"].map(|name| dir.join(name)))
            .collect();
        Self { lists, app_dirs }
    }

    /// The user's own: `$XDG_CONFIG_HOME`, then `$XDG_CONFIG_DIRS`.
    #[must_use]
    pub fn live(app_dirs: Vec<PathBuf>) -> Self {
        let own = trellis_proto::xdg::base_dir(trellis_proto::xdg::BaseDir::Config);
        let system = std::env::var_os("XDG_CONFIG_DIRS")
            .filter(|dirs| !dirs.is_empty())
            .unwrap_or_else(|| "/etc/xdg".into());
        let dirs: Vec<PathBuf> = own
            .into_iter()
            .chain(std::env::split_paths(&system))
            .filter(|dir| dir.is_absolute())
            .collect();
        Self::new(&dirs, app_dirs)
    }

    /// The installed application with this id, without a file.
    #[must_use]
    pub fn installed(&self, id: &str) -> Option<InstalledApp> {
        find_app(&self.app_dirs, id)
    }

    /// The application for `file`, which is of the first type in `mimes` that has one. Its
    /// command line contains `file` once.
    #[must_use]
    pub fn for_file(&self, mimes: &[&str], file: &Path) -> Option<InstalledApp> {
        mimes
            .iter()
            .find_map(|mime| self.first_for(mime, |id| find_app_for_file(&self.app_dirs, id, file)))
    }

    /// The application for web pages, with the address `page` in its command line.
    #[must_use]
    pub fn for_page(&self, page: &str) -> Option<InstalledApp> {
        let scheme = page.split_once("://")?.0;
        self.first_for(&format!("x-scheme-handler/{scheme}"), |id| {
            find_app_for_page(&self.app_dirs, id, page)
        })
    }

    /// The first application for `mime` that `start` finds a command line for.
    fn first_for(
        &self,
        mime: &str,
        start: impl Fn(&str) -> Option<InstalledApp>,
    ) -> Option<InstalledApp> {
        let found = self.associations(mime);
        let others = found.others.iter().filter(|id| !found.removed.contains(id));
        let all = found.defaults.iter().chain(others).take(MAX_TRIED);
        all.into_iter().find_map(|id| start(id))
    }

    fn associations(&self, mime: &str) -> Associations {
        let mut found = Associations::default();
        for list in &self.lists {
            for (section, ids) in entries(list, mime) {
                match section.as_str() {
                    "[Default Applications]" => found.defaults.extend(ids),
                    "[Added Associations]" => found.others.extend(ids),
                    "[Removed Associations]" => found.removed.extend(ids),
                    _ => {}
                }
            }
        }
        for dir in &self.app_dirs {
            for (section, ids) in entries(&dir.join("mimeinfo.cache"), mime) {
                if section == "[MIME Cache]" {
                    found.others.extend(ids);
                }
            }
        }
        found
    }
}

/// The lines for `mime` in the file at `path`: the section, and desktop-file ids without
/// `.desktop`. Nothing if it cannot be read.
fn entries(path: &Path, mime: &str) -> Vec<(String, Vec<String>)> {
    // `is_file` first: opening a FIFO planted here would block.
    let readable = std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() <= MAX_LIST_BYTES);
    let mut text = String::new();
    let read = readable
        && std::fs::File::open(path)
            .and_then(|file| file.take(MAX_LIST_BYTES).read_to_string(&mut text))
            .is_ok();
    if !read {
        return Vec::new();
    }
    let mut section = String::new();
    let mut found = Vec::new();
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            line.clone_into(&mut section);
        } else if let Some((key, value)) = line.split_once('=')
            && key.trim() == mime
        {
            let ids = value
                .split(';')
                .filter_map(|id| id.trim().strip_suffix(".desktop"))
                .map(str::to_owned)
                .collect();
            found.push((section.clone(), ids));
        }
    }
    found
}
