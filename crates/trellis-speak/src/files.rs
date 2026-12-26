//! Whether the speech model is on this computer, and where a download puts it.
//!
//! For programs that do without the `engine` feature. The search is cadenzia's
//! (`discover_assets`), which a test compares it with.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use crate::settings::named_files;
use crate::store::Places;

/// The speech model's file name.
pub const MODEL: &str = "kokoro-v1.0.int8.onnx";
/// The name of the file with the voices.
pub const VOICES: &str = "voices-v1.0.bin";
/// How many bytes both have, for showing how far a download is.
pub const BYTES: u64 = 92_361_271 + 28_214_398;

/// The environment, or a stand-in for it.
pub type Env<'a> = &'a dyn Fn(&str) -> Option<OsString>;

/// Whether the voice can load its model.
#[must_use]
pub fn found(places: &Places, env: Env<'_>) -> bool {
    let (model, voices) = named_files(places);
    let elsewhere = search(env);
    [model, voices]
        .into_iter()
        .all(|named| named.is_some_and(|file| file.is_file()) || elsewhere)
}

fn search(env: Env<'_>) -> bool {
    let var = |name: &str| env(name).filter(|v| !v.is_empty()).map(PathBuf::from);
    if let (Some(model), Some(voices)) = (var("CADENZIA_MODEL_PATH"), var("CADENZIA_VOICES_PATH"))
        && model.is_file()
        && voices.is_file()
    {
        return true;
    }
    let cache = var("CADENZIA_CACHE_DIR");
    let folders = [
        var("CADENZIA_MODEL_DIR"),
        Some("models".into()),
        cache.as_ref().map(|dir| dir.join("kokoro-v1.0")),
        cache,
        usual(env),
    ];
    let both = |dir: PathBuf| dir.join(MODEL).is_file() && dir.join(VOICES).is_file();
    folders.into_iter().flatten().any(both)
}

/// `~/.cache/cadenzia/kokoro-v1.0`.
fn usual(env: Env<'_>) -> Option<PathBuf> {
    let var = |name: &str| env(name).filter(|v| !v.is_empty()).map(PathBuf::from);
    let cache = var("XDG_CACHE_HOME").or_else(|| Some(var("HOME")?.join(".cache")))?;
    Some(cache.join("cadenzia/kokoro-v1.0"))
}

/// The folder `trellis-voice-setup --speak` downloads to.
#[must_use]
pub fn download_folder(env: Env<'_>) -> Option<PathBuf> {
    let named = env("CADENZIA_MODEL_DIR").filter(|v| !v.is_empty());
    named.map(PathBuf::from).or_else(|| usual(env))
}

/// How many bytes of the two files have arrived in `folder`.
#[must_use]
pub fn arrived(folder: &Path) -> u64 {
    let size = |name: String| std::fs::metadata(folder.join(name)).map_or(0, |meta| meta.len());
    [MODEL, VOICES]
        .iter()
        .map(|name| size((*name).to_owned()).max(size(format!("{name}.part"))))
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Dir;

    #[test]
    fn the_model_is_found_where_the_voice_looks() -> std::io::Result<()> {
        let dir = Dir::new("files")?;
        let places = Places::inside(&dir.0);
        let home = dir.0.clone();
        let env = move |name: &str| (name == "HOME").then(|| home.clone().into_os_string());
        assert!(!found(&places, &env));
        let folder = dir.0.join(".cache/cadenzia/kokoro-v1.0");
        assert_eq!(download_folder(&env), Some(folder.clone()));
        std::fs::create_dir_all(&folder)?;
        std::fs::write(folder.join(format!("{VOICES}.part")), "12345")?;
        assert_eq!(arrived(&folder), 5);
        assert!(!found(&places, &env), "half a download");
        std::fs::rename(folder.join(format!("{VOICES}.part")), folder.join(VOICES))?;
        assert!(!found(&places, &env), "one of two");
        std::fs::write(folder.join(MODEL), "123")?;
        assert_eq!(arrived(&folder), 8);
        assert!(found(&places, &env));

        // Named in say.conf, wherever they are.
        let nowhere = |_: &str| None;
        assert!(!found(&places, &nowhere));
        std::fs::create_dir_all(&places.cadenzia)?;
        let at = folder.display();
        let conf = format!("--model {at}/{MODEL}\n--voices {at}/{VOICES}\n");
        std::fs::write(places.cadenzia.join("say.conf"), conf)?;
        assert!(found(&places, &nowhere));
        Ok(())
    }

    #[cfg(feature = "engine")]
    #[test]
    fn cadenzia_looks_for_the_same_files() {
        assert_eq!(MODEL, cadenzia::DEFAULT_MODEL_FILENAME);
        assert_eq!(VOICES, cadenzia::DEFAULT_VOICES_FILENAME);
        let env = |name: &str| std::env::var_os(name);
        assert_eq!(search(&env), cadenzia::discover_assets().is_some());
    }
}
