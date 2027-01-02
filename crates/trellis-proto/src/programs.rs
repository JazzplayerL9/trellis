//! Which programs are installed, and where.

use std::ffi::OsStr;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};

/// Where the program `name` is that would run.
///
/// That is `name` itself if it has a `/`, otherwise the first of that name in the folders of
/// `path_var` (a `PATH` value). Folders that are not
/// absolute are skipped: what runs must not depend on where one is.
#[must_use]
pub fn find_program(name: &str, path_var: Option<&OsStr>) -> Option<PathBuf> {
    let executable = |path: &Path| {
        std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    };
    if name.is_empty() {
        return None;
    }
    if name.contains('/') {
        return Some(PathBuf::from(name)).filter(|path| executable(path));
    }
    std::env::split_paths(path_var?)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(name))
        .find(|path| executable(path))
}

/// Whether [`find_program`] finds `name`.
#[must_use]
pub fn program_on_path(name: &str, path_var: Option<&OsStr>) -> bool {
    find_program(name, path_var).is_some()
}

/// The same with the `PATH` of this process.
#[must_use]
pub fn is_installed(name: &str) -> bool {
    program_on_path(name, std::env::var_os("PATH").as_deref())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_can_be_run_is_a_program() -> std::io::Result<()> {
        let dir = std::env::temp_dir().join(format!("trellis-programs-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("folder"))?;
        for (name, mode) in [("tool", 0o755), ("text", 0o644)] {
            std::fs::write(dir.join(name), "")?;
            std::fs::set_permissions(dir.join(name), std::fs::Permissions::from_mode(mode))?;
        }
        let path =
            std::env::join_paths([Path::new("relative"), &dir]).map_err(std::io::Error::other)?;
        let find = |name: &str| find_program(name, Some(&path));
        assert_eq!(find("tool"), Some(dir.join("tool")));
        for other in ["text", "folder", "missing", "", "folder/tool"] {
            assert_eq!(find(other), None, "{other}");
        }
        let (tool, text) = (dir.join("tool"), dir.join("text"));
        assert!(program_on_path(&tool.to_string_lossy(), None));
        assert!(!program_on_path(&text.to_string_lossy(), None));
        assert!(!program_on_path("tool", None));
        assert!(is_installed("sh"));
        std::fs::remove_dir_all(&dir)
    }
}
