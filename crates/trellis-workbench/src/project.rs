//! Which folder a workshop chat is bound to.
//!
//! The user names it when they start the chat; nothing the model does can choose or change it.
//! [`Project::at`] turns what they typed into the folder's real path once, and refuses folders
//! that are more than a project. From then on the folder is opened by that path without
//! following links ([`crate::confined`]).

use std::ffi::OsString;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};

use sha2::{Digest as _, Sha256};
use trellis_proto::trusted_folders::TRUSTED_FOLDERS;
use trellis_proto::xdg::{BaseDir, base_dir_from};

use crate::confined::has_hidden_part;

/// System folders that are never a project, with everything in them.
const SYSTEM: &[&str] = &[
    "/bin", "/boot", "/dev", "/etc", "/lib", "/lib64", "/opt", "/proc", "/root", "/run", "/sbin",
    "/sys", "/usr", "/var",
];

/// The user's own folders a project may not be or contain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Surroundings {
    /// The home folder.
    pub home: PathBuf,
    /// Configuration, state, data, cache and runtime folders.
    pub private: Vec<PathBuf>,
}

impl Surroundings {
    /// Read from environment variables through `lookup`.
    ///
    /// # Errors
    /// A sentence if `HOME` is not set.
    pub fn from(lookup: impl Fn(&str) -> Option<OsString>) -> Result<Self, String> {
        let home = lookup("HOME")
            .map(PathBuf::from)
            .filter(|home| home.is_absolute())
            .ok_or("HOME is not set, so the project folder cannot be checked.")?;
        let xdg = [
            (BaseDir::Config, "XDG_CONFIG_HOME"),
            (BaseDir::State, "XDG_STATE_HOME"),
        ]
        .into_iter()
        .filter_map(|(kind, name)| {
            base_dir_from(kind, lookup(name), Some(home.clone().into_os_string()))
        });
        let named = ["XDG_DATA_HOME", "XDG_CACHE_HOME", "XDG_RUNTIME_DIR"]
            .into_iter()
            .filter_map(|name| lookup(name).map(PathBuf::from));
        let private = xdg.chain(named).filter(|path| path.is_absolute()).collect();
        Ok(Self { home, private })
    }
}

/// A project folder that passed the checks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Project {
    path: PathBuf,
}

impl Project {
    /// The project at `path`.
    ///
    /// # Errors
    /// A sentence saying why that folder cannot be one.
    pub fn at(path: &Path, around: &Surroundings) -> Result<Self, String> {
        let shown = path.display();
        let real = std::fs::canonicalize(path).map_err(|e| format!("{shown}: {e}"))?;
        let meta = std::fs::metadata(&real).map_err(|e| format!("{shown}: {e}"))?;
        if !meta.is_dir() {
            return Err(format!("{shown} is not a folder."));
        }
        let me = trellis_proto::runtime_paths::current_euid().map_err(|e| e.to_string())?;
        if meta.uid() != me {
            return Err(format!("{shown} belongs to another user."));
        }
        if real.to_str().is_none() {
            return Err(format!("{shown} has a name that is not UTF-8."));
        }
        let resolved = |path: &Path| std::fs::canonicalize(path).unwrap_or_else(|_| path.into());
        if real.parent().is_none() || resolved(&around.home).starts_with(&real) {
            return Err(format!(
                "{shown} is too much: a workshop chat needs one project folder, not the home folder."
            ));
        }
        let all_projects = |name: &&&str| resolved(&around.home.join(name)) == real;
        if let Some(name) = TRUSTED_FOLDERS.iter().find(all_projects) {
            return Err(format!(
                "~/{name} holds all your projects. Name the folder of one of them, like ~/{name}/lamp."
            ));
        }
        if has_hidden_part(&real) {
            return Err(format!(
                "{shown} is in a hidden folder; those hold settings and secrets, not projects."
            ));
        }
        if SYSTEM.iter().any(|system| real.starts_with(system)) {
            return Err(format!("{shown} is a system folder."));
        }
        if around.private.iter().any(|private| {
            let private = resolved(private);
            private.starts_with(&real) || real.starts_with(&private)
        }) {
            return Err(format!(
                "{shown} holds settings or data of programs, not a project."
            ));
        }
        Ok(Self { path: real })
    }

    /// Its real path.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Its folder name.
    #[must_use]
    pub fn name(&self) -> String {
        self.path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default()
    }

    /// A short name for this folder's own conversation and scratch folder: 16 hexadecimal
    /// digits from its path.
    #[must_use]
    pub fn id(&self) -> String {
        use std::os::unix::ffi::OsStrExt as _;
        hex(&Sha256::digest(self.path.as_os_str().as_bytes()))
            .chars()
            .take(16)
            .collect()
    }
}

/// `bytes` in lower-case hexadecimal.
pub(crate) fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes.iter().fold(String::new(), |mut text, byte| {
        let _ = write!(text, "{byte:02x}");
        text
    })
}

#[cfg(test)]
mod tests {
    use trellis_test_support::scratch::ScratchDir;

    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn around(home: &Path) -> Surroundings {
        Surroundings {
            home: home.to_owned(),
            private: vec![home.join("state"), home.join("shared/cfg")],
        }
    }

    #[test]
    fn only_a_real_project_folder_is_taken() -> TestResult {
        let base = ScratchDir::new("project")?;
        let home = base.join("home");
        for dir in [
            "keyring",
            "state/x",
            "shared/cfg",
            ".hidden/p",
            "file-dir",
            "Projects/lamp",
            "TrellisWorkspace",
        ] {
            std::fs::create_dir_all(home.join(dir))?;
        }
        std::fs::write(home.join("file"), "x")?;
        std::os::unix::fs::symlink(home.join("keyring"), home.join("link"))?;
        std::os::unix::fs::symlink("/etc", home.join("etc"))?;
        std::os::unix::fs::symlink(home.join("Projects"), home.join("all"))?;
        assert!(Project::at(&home.join("Projects/lamp"), &around(&home)).is_ok());
        std::os::unix::fs::symlink(home.join(".hidden/p"), home.join("open"))?;
        let around = around(&home);

        let project = Project::at(&home.join("keyring"), &around)?;
        assert_eq!(project.path(), home.join("keyring").canonicalize()?);
        assert_eq!(project.name(), "keyring");
        assert_eq!(project.id().len(), 16);
        assert_eq!(
            Project::at(&home.join("link"), &around)?,
            project,
            "a link is resolved once, here"
        );
        assert_ne!(
            Project::at(&home.join("file-dir"), &around)?.id(),
            project.id()
        );
        for (bad, why) in [
            (home.clone(), "too much"),
            (base.to_path_buf(), "too much"),
            (PathBuf::from("/"), "user"),
            (PathBuf::from("/usr"), "user"),
            (home.join("etc"), "user"),
            (home.join("file"), "not a folder"),
            (home.join("missing"), "No such file"),
            (home.join("open"), "hidden"),
            (home.join("state"), "settings"),
            (home.join("state/x"), "settings"),
            (home.join("shared"), "settings"),
            (home.join("Projects"), "one of them"),
            (home.join("all"), "one of them"),
            (home.join("TrellisWorkspace"), "one of them"),
        ] {
            let refused = Project::at(&bad, &around);
            assert!(
                refused.as_ref().is_err_and(|e| e.contains(why)),
                "{}: {refused:?}",
                bad.display()
            );
        }
        Ok(())
    }

    #[test]
    fn the_surroundings_come_from_the_environment() -> TestResult {
        let around = Surroundings::from(|name| match name {
            "HOME" => Some("/h".into()),
            "XDG_CACHE_HOME" => Some("/c".into()),
            "XDG_DATA_HOME" => Some("relative".into()),
            _ => None,
        })?;
        assert_eq!(around.home, PathBuf::from("/h"));
        assert_eq!(
            around.private,
            ["/h/.config", "/h/.local/state", "/c"].map(PathBuf::from)
        );
        assert!(Surroundings::from(|_| None).is_err());
        Ok(())
    }
}
