//! What the voice process goes by: the chosen voice, the model's files and pronunciations.
//!
//! Which voice speaks is in [`crate::voices`]. The one from `~/.config/cadenzia/say.conf` is among
//! them: that file holds arguments of cadenzia's `speak` program, one per line (`--voice`,
//! `af_bella`, `--speed`, `1.2`, …), and `lexicon.tsv` next to it one `word<TAB>IPA` per line.
//! `--model` and `--voices` name the model files, whichever voice is chosen; without them
//! cadenzia's own search is used (`$CADENZIA_MODEL_DIR`, `~/.cache/cadenzia/kokoro-v1.0`).
//!
//! [`Watched`] reads the files again when they change, so a voice chosen or a pronunciation added
//! while the voice runs is used from the next sentence on. The model files and thread count are
//! read only at the start.

use std::path::{Path, PathBuf};

use crate::lexicon::Lexicon;
use crate::profile::{Mix, Profile};
use crate::store::{Places, Stamp, Store, stamp};

/// Threads the model may use. More makes the first sound earlier; this laptop has four cores.
pub const DEFAULT_THREADS: usize = 4;

const CONF: &str = "say.conf";
const LEXICON: &str = "lexicon.tsv";

/// Everything that shapes the voice.
#[derive(Debug, Clone)]
pub struct Settings {
    /// How the chosen voice sounds.
    pub profile: Profile,
    /// The speech model, if named.
    pub model: Option<PathBuf>,
    /// The voices file, if named.
    pub voices: Option<PathBuf>,
    /// Threads the model may use.
    pub threads: usize,
    /// Pronunciations.
    pub lexicon: Lexicon,
    /// Why the chosen voice cannot be used, for the user. `profile` is then another one.
    pub problem: Option<String>,
}

/// A stray byte spoils its line, not the file.
fn read(dir: &Path, name: &str) -> String {
    let bytes = std::fs::read(dir.join(name)).unwrap_or_default();
    String::from_utf8_lossy(&bytes).into_owned()
}

/// The voice of the `say.conf` in `dir`; `None` if that says nothing at all.
#[must_use]
pub fn my_voice(dir: &Path) -> Option<Profile> {
    let conf = read(dir, CONF);
    let mut says = Conf::default();
    says.parse(&conf, None).then_some(says.profile)
}

/// The model and voices files that `say.conf` names.
#[must_use]
pub fn named_files(places: &Places) -> (Option<PathBuf>, Option<PathBuf>) {
    let mut conf = Conf::default();
    conf.parse(&read(&places.cadenzia, CONF), places.home.as_deref());
    (conf.model, conf.voices)
}

impl Settings {
    /// The settings in `places`. Missing files mean the defaults.
    #[must_use]
    pub fn load(places: &Places) -> Self {
        let mut conf = Conf::default();
        conf.parse(&read(&places.cadenzia, CONF), places.home.as_deref());
        let (profile, problem) = match Store::new(places.clone()).voices() {
            Ok(voices) => (voices.active().profile, None),
            Err(why) => {
                let why = why.trim_end();
                (
                    conf.profile,
                    Some(format!("Your voices cannot be used: {why}")),
                )
            }
        };
        Self {
            profile,
            model: conf.model,
            voices: conf.voices,
            threads: conf.threads,
            lexicon: Lexicon::parse(&read(&places.cadenzia, LEXICON)),
            problem,
        }
    }
}

/// What `say.conf` says.
#[derive(Debug)]
struct Conf {
    profile: Profile,
    model: Option<PathBuf>,
    voices: Option<PathBuf>,
    threads: usize,
}

impl Default for Conf {
    fn default() -> Self {
        Self {
            profile: Profile::default(),
            model: None,
            voices: None,
            threads: DEFAULT_THREADS,
        }
    }
}

impl Conf {
    /// Reads the file's contents. Values that make no sense are skipped. Returns whether it says
    /// anything.
    fn parse(&mut self, conf: &str, home: Option<&Path>) -> bool {
        let mut words = conf
            .lines()
            .filter(|line| !line.starts_with('#'))
            .flat_map(str::split_whitespace);
        let mut says = false;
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
                self.set(option, value, home);
                says = true;
            }
        }
        says
    }

    fn set(&mut self, option: &str, value: &str, home: Option<&Path>) {
        let number = |range: std::ops::RangeInclusive<f64>| {
            value.parse::<f64>().ok().filter(|n| range.contains(n))
        };
        let profile = &mut self.profile;
        match option {
            "--voice" => {
                value.clone_into(&mut profile.voice);
                profile.mix.clear();
            }
            "--blend" => {
                if let Some((voice, amount)) = value.split_once(':')
                    && let Ok(amount) = amount.parse::<f64>()
                    && amount.is_finite()
                {
                    profile.mix.push(Mix::new(voice, amount));
                }
            }
            "--speed" => profile.speed = number(0.25..=3.0).unwrap_or(profile.speed),
            "--pause-scale" => {
                profile.pauses = number(0.0..=5.0).unwrap_or(profile.pauses);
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

/// The settings of a user, kept up to date.
#[derive(Debug)]
pub struct Watched {
    places: Places,
    seen: [Stamp; 3],
    settings: Settings,
}

fn stamps(places: &Places) -> [Stamp; 3] {
    [
        stamp(&places.cadenzia.join(CONF)),
        stamp(&places.cadenzia.join(LEXICON)),
        stamp(&places.voices),
    ]
}

impl Watched {
    /// Reads the settings in `places`.
    #[must_use]
    pub fn new(places: Places) -> Self {
        // Looked at before reading: a change in between is then seen as one next time.
        let seen = stamps(&places);
        let settings = Settings::load(&places);
        Self {
            places,
            seen,
            settings,
        }
    }

    /// The settings as the files say now. While the voices file has a mistake in it, the voice
    /// stays the one it was.
    pub fn current(&mut self) -> &Settings {
        let now = stamps(&self.places);
        if now != self.seen {
            self.seen = now;
            let new = Settings::load(&self.places);
            let last = std::mem::replace(&mut self.settings, new);
            if self.settings.problem.is_some() {
                self.settings.profile = last.profile;
            }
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
    use crate::testing::Dir;

    #[test]
    fn the_files_of_trellis_say_are_understood() -> std::io::Result<()> {
        let conf = "# peppy\n--voice\naf_bella\n--blend\naf_heart:0.25\n--blend\naf_sky:0.2\n\
                    --speed\n1.2\n--pause-scale\n0.65\n--model\n~/m/k.onnx\n--voices /v.bin\n";
        let lexicon = "# notes\nfern\tfˈɜn\n\nbroken line\n\tx\nbemenu\tbˈiːmˌɛnjuː\n";
        let dir = Dir::new("conf-say")?;
        let mut places = Places::inside(&dir.0);
        places.home = Some("/home/u".into());
        std::fs::create_dir_all(&places.cadenzia)?;
        std::fs::write(places.cadenzia.join(CONF), conf)?;
        std::fs::write(places.cadenzia.join(LEXICON), lexicon)?;
        let s = Settings::load(&places);
        assert_eq!(s.profile.voice, "af_bella");
        assert_eq!(
            s.profile.mix,
            [Mix::new("af_heart", 0.25), Mix::new("af_sky", 0.2)]
        );
        assert!((s.profile.speed - 1.2).abs() < 1e-6);
        assert!((s.profile.pauses - 0.65).abs() < 1e-6);
        assert_eq!(s.model.as_deref(), Some(Path::new("/home/u/m/k.onnx")));
        assert_eq!(s.voices.as_deref(), Some(Path::new("/v.bin")));
        assert_eq!(s.threads, DEFAULT_THREADS);
        assert_eq!(s.lexicon.len(), 2);
        assert_eq!(s.lexicon.apply("Fern."), "[Fern](/fˈɜn/).");
        Ok(())
    }

    #[test]
    fn changes_are_noticed_and_missing_or_broken_files_are_no_problem() -> std::io::Result<()> {
        let dir = Dir::new("conf-live")?;
        let places = Places::inside(&dir.0);
        let mut watched = Watched::new(places.clone());
        assert!(watched.current().lexicon.is_empty());
        std::fs::create_dir_all(&places.cadenzia)?;
        let lexicon = places.cadenzia.join(LEXICON);
        std::fs::write(&lexicon, "fern\tZ\n")?;
        assert_eq!(watched.current().lexicon.apply("Fern"), "[Fern](/Z/)");
        std::fs::write(&lexicon, b"fern\tZ\n\xff\xfe\nfoot\tF\n")?;
        std::fs::write(places.cadenzia.join(CONF), "--speed 1.5")?;
        let now = watched.current();
        assert_eq!(now.lexicon.apply("Fern foot"), "[Fern](/Z/) [foot](/F/)");
        assert!((now.profile.speed - 1.5).abs() < 1e-6);
        std::fs::remove_dir_all(&places.cadenzia)?;
        assert!(watched.current().lexicon.is_empty());
        Ok(())
    }

    #[test]
    fn a_chosen_voice_is_used_at_once_and_a_mistake_changes_nothing()
    -> Result<(), Box<dyn std::error::Error>> {
        let dir = Dir::new("conf-voice")?;
        let places = Places::inside(&dir.0);
        std::fs::create_dir_all(&places.cadenzia)?;
        std::fs::write(places.cadenzia.join(CONF), "--voice am_onyx --model /m")?;
        let mut watched = Watched::new(places.clone());
        assert_eq!(watched.current().profile.voice, "am_onyx");
        let store = Store::new(places.clone());
        store.change("the voice", |v| v.choose("SugarDoll"))?;
        assert_eq!(watched.current().profile.voice, "af_jessica");
        assert_eq!(watched.current().model.as_deref(), Some(Path::new("/m")));
        std::fs::write(&places.voices, "active = \"SugarDolly\"")?;
        assert_eq!(watched.current().profile.voice, "af_jessica");
        assert!(
            watched
                .current()
                .problem
                .as_ref()
                .is_some_and(|p| p.contains("SugarDolly"))
        );
        // Starting with the mistake: the voice from before there were profiles.
        let fresh = Watched::new(places).current().clone();
        assert_eq!(fresh.profile.voice, "am_onyx");
        assert!(fresh.problem.is_some());
        store.set_aside()?;
        assert!(watched.current().problem.is_none());
        Ok(())
    }

    #[test]
    fn nonsense_is_skipped() {
        let mut s = Conf::default();
        assert!(s.parse(
            "--speed\nfast\n--pause-scale\n99\n--threads\n0\n--blend\nx\n--blend\ny:nan\n--play\n--speed",
            None,
        ));
        assert_eq!(s.profile, Profile::default());
        assert_eq!(s.threads, 1);
        assert_eq!(expand("~/x", None), Path::new("~/x"));
        assert!(!Conf::default().parse("# --speed 2\n--play --speed", None));
    }
}
