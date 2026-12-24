//! The user's voice and pronunciations.
//!
//! `~/.config/cadenzia/say.conf` holds arguments of cadenzia's `speak` program, one per line
//! (`--voice`, `af_bella`, `--speed`, `1.2`, …), and `lexicon.tsv` next to it one
//! `word<TAB>IPA` per line. `trellis-say` reads the same two files, so both sound alike.
//! `--model` and `--voices` name the model files; without them cadenzia's own search is used
//! (`$CADENZIA_MODEL_DIR`, `~/.cache/cadenzia/kokoro-v1.0`).
//!
//! [`Watched`] reads them again when they change, so a pronunciation added while the voice runs
//! is used from the next sentence on. The model files and thread count are read only at the start.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use cadenzia::VoiceParams;

use crate::lexicon::Lexicon;

/// Threads the model may use. More makes the first sound earlier; this laptop has four cores.
pub const DEFAULT_THREADS: usize = 4;

const CONF: &str = "say.conf";
const LEXICON: &str = "lexicon.tsv";

/// Everything that shapes the voice.
#[derive(Debug, Clone)]
pub struct Settings {
    /// Voice, blends, speed and pauses.
    pub params: VoiceParams,
    /// The speech model, if named.
    pub model: Option<PathBuf>,
    /// The voices file, if named.
    pub voices: Option<PathBuf>,
    /// Threads the model may use.
    pub threads: usize,
    /// Pronunciations.
    pub lexicon: Lexicon,
}

impl Settings {
    /// The settings in `dir` (normally `~/.config/cadenzia`). Missing files mean the defaults.
    #[must_use]
    pub fn load(dir: &Path, home: Option<&Path>) -> Self {
        // A stray byte spoils its line, not the file.
        let read = |name: &str| {
            let bytes = std::fs::read(dir.join(name)).unwrap_or_default();
            String::from_utf8_lossy(&bytes).into_owned()
        };
        Self::parse(&read(CONF), &read(LEXICON), home)
    }

    /// Reads both files' contents. Values that make no sense are skipped.
    #[must_use]
    pub fn parse(conf: &str, lexicon: &str, home: Option<&Path>) -> Self {
        let mut out = Self {
            params: VoiceParams::default(),
            model: None,
            voices: None,
            threads: DEFAULT_THREADS,
            lexicon: Lexicon::parse(lexicon),
        };
        let mut words = conf
            .lines()
            .filter(|line| !line.starts_with('#'))
            .flat_map(str::split_whitespace);
        while let Some(option) = words.next() {
            let known = matches!(
                option,
                "--voice"
                    | "--blend"
                    | "--speed"
                    | "--pause-scale"
                    | "--threads"
                    | "--model"
                    | "--voices"
            );
            if known && let Some(value) = words.next() {
                out.set(option, value, home);
            }
        }
        out
    }

    fn set(&mut self, option: &str, value: &str, home: Option<&Path>) {
        let number = |range: std::ops::RangeInclusive<f32>| {
            value.parse::<f32>().ok().filter(|n| range.contains(n))
        };
        match option {
            "--voice" => {
                value.clone_into(&mut self.params.voice);
                self.params.blends.clear();
            }
            "--blend" => {
                if let Some((voice, weight)) = value.split_once(':')
                    && let Ok(weight) = weight.parse::<f32>()
                    && weight.is_finite()
                {
                    self.params.blends.push((voice.to_owned(), weight));
                }
            }
            "--speed" => self.params.speed = number(0.25..=3.0).unwrap_or(self.params.speed),
            "--pause-scale" => {
                self.params.pause_scale = number(0.0..=5.0).unwrap_or(self.params.pause_scale);
            }
            "--threads" => {
                self.threads = value.parse().unwrap_or(self.threads).clamp(1, 16);
            }
            "--model" => self.model = Some(expand(value, home)),
            "--voices" => self.voices = Some(expand(value, home)),
            _ => {}
        }
    }
}

/// When a file was changed and how long it is; `None` if it is not there.
type Stamp = Option<(SystemTime, u64)>;

fn stamps(dir: &Path) -> [Stamp; 2] {
    [CONF, LEXICON].map(|name| {
        let meta = std::fs::metadata(dir.join(name)).ok()?;
        Some((meta.modified().ok()?, meta.len()))
    })
}

/// The settings of a folder, kept up to date.
#[derive(Debug)]
pub struct Watched {
    dir: PathBuf,
    home: Option<PathBuf>,
    seen: [Stamp; 2],
    settings: Settings,
}

impl Watched {
    /// Reads the settings in `dir`.
    #[must_use]
    pub fn new(dir: PathBuf, home: Option<PathBuf>) -> Self {
        // Looked at before reading: a change in between is then seen as one next time.
        let seen = stamps(&dir);
        let settings = Settings::load(&dir, home.as_deref());
        Self {
            dir,
            home,
            seen,
            settings,
        }
    }

    /// The settings as the files say now.
    pub fn current(&mut self) -> &Settings {
        let now = stamps(&self.dir);
        if now != self.seen {
            self.seen = now;
            self.settings = Settings::load(&self.dir, self.home.as_deref());
        }
        &self.settings
    }
}

/// `path` with a leading `~/` meaning the home folder.
fn expand(path: &str, home: Option<&Path>) -> PathBuf {
    match (path.strip_prefix("~/"), home) {
        (Some(rest), Some(home)) => home.join(rest),
        _ => PathBuf::from(path),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_files_of_trellis_say_are_understood() {
        let conf = "# peppy\n--voice\naf_bella\n--blend\naf_heart:0.25\n--blend\naf_sky:0.2\n\
                    --speed\n1.2\n--pause-scale\n0.65\n--model\n~/m/k.onnx\n--voices /v.bin\n";
        let lexicon = "# notes\nzach\tzˈæk\n\nbroken line\n\tx\nbemenu\tbˈiːmˌɛnjuː\n";
        let s = Settings::parse(conf, lexicon, Some(Path::new("/home/u")));
        assert_eq!(s.params.voice, "af_bella");
        assert_eq!(
            s.params.blends,
            [("af_heart".to_owned(), 0.25), ("af_sky".to_owned(), 0.2)]
        );
        assert!((s.params.speed - 1.2).abs() < 1e-6);
        assert!((s.params.pause_scale - 0.65).abs() < 1e-6);
        assert_eq!(s.model.as_deref(), Some(Path::new("/home/u/m/k.onnx")));
        assert_eq!(s.voices.as_deref(), Some(Path::new("/v.bin")));
        assert_eq!(s.threads, DEFAULT_THREADS);
        assert_eq!(s.lexicon.len(), 2);
        assert_eq!(s.lexicon.apply("Zach."), "[Zach](/zˈæk/).");
    }

    #[test]
    fn changes_are_noticed_and_missing_or_broken_files_are_no_problem() -> std::io::Result<()> {
        let dir = std::env::temp_dir().join(format!("trellis-voice-conf-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut watched = Watched::new(dir.clone(), None);
        assert!(watched.current().lexicon.is_empty());
        std::fs::create_dir_all(&dir)?;
        std::fs::write(dir.join(LEXICON), "zach\tZ\n")?;
        assert_eq!(watched.current().lexicon.apply("Zach"), "[Zach](/Z/)");
        std::fs::write(dir.join(LEXICON), b"zach\tZ\n\xff\xfe\nfoot\tF\n")?;
        std::fs::write(dir.join(CONF), "--speed 1.5")?;
        let now = watched.current();
        assert_eq!(now.lexicon.apply("Zach foot"), "[Zach](/Z/) [foot](/F/)");
        assert!((now.params.speed - 1.5).abs() < 1e-6);
        std::fs::remove_dir_all(&dir)?;
        assert!(watched.current().lexicon.is_empty());
        Ok(())
    }

    #[test]
    fn nonsense_is_skipped() {
        let s = Settings::parse(
            "--speed\nfast\n--pause-scale\n99\n--threads\n0\n--blend\nx\n--blend\ny:nan\n--play\n--speed",
            "",
            None,
        );
        let d = VoiceParams::default();
        assert!((s.params.speed - d.speed).abs() < 1e-6);
        assert!((s.params.pause_scale - d.pause_scale).abs() < 1e-6);
        assert_eq!(s.params.blends, d.blends);
        assert_eq!(s.threads, 1);
        assert_eq!(expand("~/x", None), Path::new("~/x"));
    }
}
