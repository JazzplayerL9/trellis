//! The sprouts folder: reading the user's scripts and writing kept ones, a file each.

use std::fs;
use std::io::{ErrorKind, Read as _, Write as _};
use std::path::{Path, PathBuf};

use crate::error::{Result, RhaiHostError};
use crate::sandbox::MAX_SCRIPT_BYTES;

use super::MAX_TOOLS;

/// A script file in the folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ScriptFile {
    /// File name, `cpu.rhai`.
    pub name: String,
    /// Its contents, or `None` if it exists but cannot be used (too large, not UTF-8).
    pub script: Option<String>,
}

/// The `.rhai` files in `dir` in name order, or `None` if the folder does not exist.
///
/// # Errors
/// [`RhaiHostError::Io`] when the folder exists but cannot be listed: that must not look like
/// an empty one, or every kept widget would be put away.
pub(super) fn read(dir: &Path) -> Result<Option<Vec<ScriptFile>>> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
        Err(source) => return Err(io(dir, source)),
    };
    let mut names = Vec::new();
    for entry in entries {
        let name = entry.map_err(|source| io(dir, source))?.file_name();
        if let Some(name) = name.to_str()
            && Path::new(name).extension().is_some_and(|e| e == "rhai")
            && !name.starts_with('.')
        {
            names.push(name.to_owned());
        }
    }
    names.sort();
    names.truncate(MAX_TOOLS);
    Ok(Some(
        names
            .into_iter()
            .map(|name| ScriptFile {
                script: read_script(&dir.join(&name)),
                name,
            })
            .collect(),
    ))
}

fn read_script(path: &Path) -> Option<String> {
    // A fifo here would block the open; anything but a file is ignored.
    if !fs::metadata(path).ok()?.is_file() {
        return None;
    }
    let limit = u64::try_from(MAX_SCRIPT_BYTES).ok()?;
    let mut script = String::new();
    fs::File::open(path)
        .ok()?
        .take(limit.saturating_add(1))
        .read_to_string(&mut script)
        .ok()?;
    (script.len() <= MAX_SCRIPT_BYTES).then_some(script)
}

/// The script in the file `name`, if there is a usable one.
pub(super) fn script(dir: &Path, name: &str) -> Option<String> {
    read_script(&dir.join(name))
}

/// Whether there is certainly no file `name`: any other trouble must not look like a deletion.
pub(super) fn is_gone(dir: &Path, name: &str) -> bool {
    matches!(dir.join(name).symlink_metadata(), Err(err) if err.kind() == ErrorKind::NotFound)
}

/// Writes `script` to `name` in `dir`, all or nothing. With `replace`, over what is there;
/// without, an existing file with other contents is left alone.
///
/// # Errors
/// [`RhaiHostError::WidgetLimit`] if the name is taken, [`RhaiHostError::Io`] otherwise.
pub(super) fn write(dir: &Path, name: &str, script: &str, replace: bool) -> Result<()> {
    let path = dir.join(name);
    if !replace && path.symlink_metadata().is_ok() {
        if read_script(&path).as_deref() == Some(script) {
            return Ok(());
        }
        return Err(RhaiHostError::WidgetLimit(format!(
            "{} already exists and is a different script; rename one of them",
            path.display()
        )));
    }
    fs::create_dir_all(dir).map_err(|source| io(dir, source))?;
    // The leading dot keeps a half-written file from being read as a widget. Following a
    // link would replace it, so an edited symlink (dotfiles kept elsewhere) is written through.
    let target = fs::canonicalize(&path).unwrap_or(path);
    let temporary: PathBuf = target.with_file_name(format!(".{name}.{}.tmp", std::process::id()));
    let written = fs::File::create(&temporary)
        .and_then(|mut file| {
            file.write_all(script.as_bytes())?;
            file.sync_all()
        })
        .and_then(|()| fs::rename(&temporary, &target));
    written.map_err(|source| {
        let _ = fs::remove_file(&temporary);
        io(&target, source)
    })
}

/// Deletes `name` from `dir`; already gone is fine.
///
/// # Errors
/// [`RhaiHostError::Io`].
pub(super) fn remove(dir: &Path, name: &str) -> Result<()> {
    let path = dir.join(name);
    match fs::remove_file(&path) {
        Err(err) if err.kind() != ErrorKind::NotFound => Err(io(&path, err)),
        _ => Ok(()),
    }
}

fn io(path: &Path, source: std::io::Error) -> RhaiHostError {
    RhaiHostError::Io {
        path: path.to_path_buf(),
        source,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_file_that_is_certainly_missing_is_gone() {
        let here = Path::new(env!("CARGO_MANIFEST_DIR"));
        assert!(is_gone(here, "no-such-file.rhai"));
        assert!(!is_gone(here, "Cargo.toml"));
        // The folder cannot be looked into: here because it is a file.
        assert!(!is_gone(&here.join("Cargo.toml"), "x.rhai"));
    }
}
