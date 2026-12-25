//! A folder for one test that goes away with it, also when the test fails.

use std::io;
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

/// Numbers the folders of this process.
static NEXT: AtomicU32 = AtomicU32::new(0);

/// A new, empty folder in the temporary folder, removed on drop.
#[derive(Debug)]
pub struct ScratchDir(PathBuf);

impl ScratchDir {
    /// Makes `trellis-<tag>-<process>-<number>`. The path has no links in it.
    ///
    /// # Errors
    /// If the folder cannot be made, or is there already.
    pub fn new(tag: &str) -> io::Result<Self> {
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = format!("trellis-{tag}-{}-{number}", std::process::id());
        let path = std::env::temp_dir().canonicalize()?.join(name);
        std::fs::create_dir(&path)?;
        Ok(Self(path))
    }
}

impl Deref for ScratchDir {
    type Target = Path;

    fn deref(&self) -> &Path {
        &self.0
    }
}

impl Drop for ScratchDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_is_new_and_leaves_with_what_is_in_it() -> io::Result<()> {
        let (one, two) = (ScratchDir::new("scratch")?, ScratchDir::new("scratch")?);
        assert_ne!(*one, *two);
        std::fs::write(one.join("file"), "x")?;
        let path = one.to_path_buf();
        drop(one);
        assert!(!path.exists() && two.is_dir());
        Ok(())
    }
}
