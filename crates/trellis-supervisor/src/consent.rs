//! What the user agreed to for good: that the AI opens plain documents without asking, and which
//! scenes it may start ([`trellis_proto::scene_plan`]).
//!
//! Two small files. `consent/scenes.json` has the stamps of those scenes, written when the user
//! approves one. The other, `consent/open-documents.json` in Trellis's state folder, written when the user
//! approves the first document ([`trellis_proto::documents::DocumentOffer::standing`]) and read
//! before each one. So **deleting one takes the yes back at once**, without a restart. Anything
//! unexpected about them (a link, a file others may write, other content) counts as no.
//!
//! # Who can write them
//! No action of the AI writes files, and the AI's own programs do not run in that folder. What
//! runs as the user can write it, as it can everything else: a terminal command the user
//! approves, too. Commands that name the folder are turned away
//! ([`trellis_proto::terminal_command`]), which is a hurdle, not a boundary.

use std::fs::{DirBuilder, OpenOptions};
use std::io::{self, Read as _, Write as _};
use std::os::unix::fs::{
    DirBuilderExt as _, MetadataExt as _, OpenOptionsExt as _, PermissionsExt as _,
};
use std::path::PathBuf;

use serde_json::{Value, json};
use trellis_proto::runtime_paths::verify_private_dir;
use trellis_proto::scene_plan::is_stamp;

/// The folder below Trellis's state folder.
pub const CONSENT_DIR: &str = "consent";

/// The file in [`CONSENT_DIR`].
pub const OPEN_DOCUMENTS_FILE: &str = "open-documents.json";

/// The other file in [`CONSENT_DIR`].
pub const SCENES_FILE: &str = "scenes.json";

/// The largest file read.
const MAX_BYTES: u64 = 8 * 1024;

/// Most scenes remembered; the one allowed longest ago is asked about again.
const MAX_SCENES: usize = 64;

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
        self.read(OPEN_DOCUMENTS_FILE)
            .is_ok_and(|kept| kept.get("open_documents") == Some(&Value::Bool(true)))
    }

    /// Whether the user has agreed that the AI starts the scene with this `stamp`.
    #[must_use]
    pub fn allows_scene(&self, stamp: &str) -> bool {
        is_stamp(stamp) && self.scenes().iter().any(|known| known == stamp)
    }

    fn scenes(&self) -> Vec<String> {
        let Ok(mut kept) = self.read(SCENES_FILE) else {
            return Vec::new();
        };
        let scenes = kept.get_mut("scenes").map(Value::take);
        scenes
            .and_then(|scenes| serde_json::from_value(scenes).ok())
            .unwrap_or_default()
    }

    /// Remembers that the AI may start the scene with this `stamp`.
    ///
    /// # Errors
    /// As for [`Self::give`].
    pub fn allow_scene(&self, stamp: &str) -> io::Result<()> {
        if !is_stamp(stamp) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let mut scenes = self.scenes();
        scenes.retain(|known| known != stamp);
        scenes.push(stamp.to_owned());
        let first = scenes.len().saturating_sub(MAX_SCENES);
        self.write(SCENES_FILE, &json!({ "scenes": scenes.split_off(first) }))
    }

    fn read(&self, name: &str) -> io::Result<Value> {
        let dir = self.dir.as_ref().ok_or(io::ErrorKind::NotFound)?;
        verify_private_dir(dir)?;
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(dir.join(name))?;
        let meta = file.metadata()?;
        if meta.uid() != dir.metadata()?.uid()
            || !meta.is_file()
            || meta.permissions().mode() & 0o022 != 0
        {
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
        self.write(OPEN_DOCUMENTS_FILE, &json!({ "open_documents": true }))
    }

    fn write(&self, name: &str, kept: &Value) -> io::Result<()> {
        let dir = self.dir.as_ref().ok_or(io::ErrorKind::NotFound)?;
        DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
        // What could not be read again must not look remembered.
        verify_private_dir(dir)?;
        // Written aside, so that a crash leaves no half file.
        let part = dir.join(format!("{name}.new"));
        match std::fs::remove_file(&part) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&part)?;
        file.write_all(kept.to_string().as_bytes())?;
        file.sync_all()?;
        std::fs::rename(&part, dir.join(name))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_scene_is_allowed_by_itself() -> io::Result<()> {
        let dir = std::env::temp_dir().join(format!("trellis-consent-s{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let consent = Consent::new(dir.join("consent"));
        let stamp = |n: usize| format!("{n:064x}");
        assert!(!consent.allows_scene(&stamp(0)));
        consent.allow_scene(&stamp(0))?;
        consent.allow_scene(&stamp(1))?;
        assert!(consent.allows_scene(&stamp(0)) && consent.allows_scene(&stamp(1)));
        assert!(!consent.allows_scene(&stamp(2)) && !consent.is_given());
        assert!(consent.allow_scene("no stamp").is_err());
        for n in 2..=MAX_SCENES {
            consent.allow_scene(&stamp(n))?;
        }
        assert!(!consent.allows_scene(&stamp(0)), "the oldest makes room");
        assert!(consent.allows_scene(&stamp(1)) && consent.allows_scene(&stamp(MAX_SCENES)));
        let file = dir.join("consent").join(SCENES_FILE);
        for other in ["", "[]", "{\"scenes\":true}", "{\"scenes\":[1]}"] {
            std::fs::write(&file, other)?;
            assert!(!consent.allows_scene(&stamp(1)), "{other}");
        }
        assert!(Consent::default().allow_scene(&stamp(1)).is_err());
        std::fs::remove_dir_all(&dir)
    }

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
