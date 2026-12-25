//! What the user agreed to for good: that the AI opens plain documents without asking.
//!
//! One small file, `consent/open-documents.json` in Trellis's state folder, written when the user
//! approves the first document ([`trellis_proto::documents::DocumentOffer::standing`]) and read
//! before each one. So **deleting it takes the yes back at once**, without a restart. Anything
//! unexpected about it (a link, a file others may write, other content) counts as no.
//!
//! # Who can write it
//! No action of the AI writes files, and the AI's own programs do not run in that folder. What
//! runs as the user can write it, as it can everything else: a terminal command the user
//! approves, too. Commands that name the folder are turned away
//! ([`trellis_proto::terminal_command`]), which is a hurdle, not a boundary.

use std::fs::{DirBuilder, OpenOptions};
use std::io::{self, Read as _, Write as _};
use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _, PermissionsExt as _};
use std::path::PathBuf;

use serde_json::{Value, json};

/// The folder below Trellis's state folder.
pub const CONSENT_DIR: &str = "consent";

/// The file in [`CONSENT_DIR`].
pub const OPEN_DOCUMENTS_FILE: &str = "open-documents.json";

/// The largest file read.
const MAX_BYTES: u64 = 1024;

/// Where the answer is kept. [`Self::default`] keeps none, so the user is asked every time.
#[derive(Debug, Clone, Default)]
pub struct Consent {
    dir: Option<PathBuf>,
}

impl Consent {
    /// Keeps it in `dir`, created with mode 0700 when first needed.
    #[must_use]
    pub const fn new(dir: PathBuf) -> Self {
        Self { dir: Some(dir) }
    }

    /// Whether the user has agreed.
    #[must_use]
    pub fn is_given(&self) -> bool {
        self.read()
            .is_ok_and(|kept| kept.get("open_documents") == Some(&Value::Bool(true)))
    }

    fn read(&self) -> io::Result<Value> {
        let dir = self.dir.as_ref().ok_or(io::ErrorKind::NotFound)?;
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(dir.join(OPEN_DOCUMENTS_FILE))?;
        let meta = file.metadata()?;
        if !meta.is_file() || meta.permissions().mode() & 0o022 != 0 {
            return Err(io::Error::other("not a private file"));
        }
        let mut text = String::new();
        file.take(MAX_BYTES).read_to_string(&mut text)?;
        Ok(serde_json::from_str(&text)?)
    }

    /// Remembers a yes.
    ///
    /// # Errors
    /// Any I/O error; the user is then asked again next time.
    pub fn give(&self) -> io::Result<()> {
        let dir = self.dir.as_ref().ok_or(io::ErrorKind::NotFound)?;
        DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
        // Written aside, so that a crash leaves no half file.
        let part = dir.join(format!("{OPEN_DOCUMENTS_FILE}.new"));
        match std::fs::remove_file(&part) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&part)?;
        file.write_all(json!({ "open_documents": true }).to_string().as_bytes())?;
        file.sync_all()?;
        std::fs::rename(&part, dir.join(OPEN_DOCUMENTS_FILE))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_yes_is_kept_until_the_file_is_gone() -> io::Result<()> {
        let dir = std::env::temp_dir().join(format!("trellis-consent-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let consent = Consent::new(dir.join("consent"));
        assert!(!consent.is_given());
        consent.give()?;
        consent.give()?;
        assert!(consent.is_given());
        // After a restart.
        assert!(Consent::new(dir.join("consent")).is_given());
        let file = dir.join("consent").join(OPEN_DOCUMENTS_FILE);
        let mode = |path: &PathBuf| Ok::<_, io::Error>(path.metadata()?.permissions().mode());
        assert_eq!(mode(&file)? & 0o777, 0o600);
        assert_eq!(mode(&dir.join("consent"))? & 0o777, 0o700);

        for other in ["", "true", "{\"open_documents\":false}", "{\"other\":true}"] {
            std::fs::write(&file, other)?;
            assert!(!consent.is_given(), "{other}");
        }
        consent.give()?;
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o666))?;
        assert!(!consent.is_given(), "others may write it");
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600))?;
        std::fs::rename(&file, dir.join("elsewhere"))?;
        assert!(!consent.is_given(), "taken back");
        std::os::unix::fs::symlink(dir.join("elsewhere"), &file)?;
        assert!(!consent.is_given(), "a link");

        assert!(!Consent::default().is_given());
        assert!(Consent::default().give().is_err());
        std::fs::remove_dir_all(&dir)
    }
}
