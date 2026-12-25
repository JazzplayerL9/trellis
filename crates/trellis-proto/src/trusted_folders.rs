//! The two folders in the user's home that the AI may work in without asking first:
//! `~/Projects` and `~/TrellisWorkspace`. They are fixed, not a setting.

use std::io;
use std::os::unix::fs::DirBuilderExt as _;
use std::path::Path;

/// Where the user keeps projects.
pub const PROJECTS_FOLDER: &str = "Projects";

/// The folder made for working with the AI: created the first time it is named.
pub const WORKSPACE_FOLDER: &str = "TrellisWorkspace";

/// Both.
pub const TRUSTED_FOLDERS: [&str; 2] = [PROJECTS_FOLDER, WORKSPACE_FOLDER];

/// Creates [`WORKSPACE_FOLDER`] in `home`, private to the user, if `named` is it or in it and
/// nothing has that name yet.
///
/// # Errors
/// The I/O error if it cannot be created.
pub fn create_workspace_for(home: &Path, named: &Path) -> io::Result<()> {
    let workspace = home.join(WORKSPACE_FOLDER);
    if !named.starts_with(&workspace) {
        return Ok(());
    }
    match std::fs::DirBuilder::new().mode(0o700).create(workspace) {
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt as _;

    use super::*;

    #[test]
    fn the_workspace_is_private_and_made_once_when_it_is_named() -> io::Result<()> {
        let home = std::env::temp_dir().join(format!("trellis-workspace-{}", std::process::id()));
        std::fs::create_dir_all(&home)?;
        let made = home.join(WORKSPACE_FOLDER);
        create_workspace_for(&home, &home.join("Projects/a"))?;
        create_workspace_for(&home, &home.join("TrellisWorkspace2"))?;
        assert!(!made.exists());
        create_workspace_for(&home, &made.join("lamp"))?;
        let access = std::fs::metadata(&made)?.permissions().mode();
        assert_eq!(access & 0o777, 0o700);
        std::fs::write(made.join("a"), "kept")?;
        create_workspace_for(&home, &made)?;
        assert!(made.join("a").exists());
        let missing = home.join("missing");
        assert!(create_workspace_for(&missing, &missing.join(WORKSPACE_FOLDER)).is_err());
        std::fs::remove_dir_all(home)
    }
}
