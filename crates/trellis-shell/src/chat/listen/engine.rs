//! Turning sound into text, on this computer.
//!
//! [`Engine`] is the seam: the panel only knows that a WAV goes in and text comes out later.
//! The one implementation runs an external program, `whisper-cli` from `whisper.cpp` unless
//! `[ai.voice] engine_command` names another. The sound goes to its stdin, never to a file.
//!
//! # Never the GPU
//! Offloading to this kind of integrated GPU has frozen a desktop, so it is ruled out twice:
//! `--no-gpu`, and an empty `GGML_VK_VISIBLE_DEVICES`, because `whisper-cli` loads every
//! installed `ggml` backend at start, and the Vulkan one opens the GPU unless that list exists.
//!
//! # Research
//! `whisper.cpp` 1.9 (MIT): `examples/cli/cli.cpp` (`-f -` reads a WAV from stdin and turns
//! printing off unless an output format is asked for; `-np` leaves only the text on stdout) and
//! `ggml-vulkan.cpp` (device selection).

use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use trellis_proto::ai_voice_config::AiVoiceConfig;

use super::super::group::Group;
use super::audio::Sound;
use super::program::configured;

/// Longest a recognition may take. A minute of speech needs a few seconds.
const TIMEOUT: Duration = Duration::from_secs(90);

/// Most output read, in bytes.
const MAX_OUTPUT: u64 = 64 * 1024;

/// `whisper-cli`'s arguments.
///
/// `--output-txt` is what makes it print: with `-f -` its output name is `-`, too, which turns
/// the usual printing off and sends the chosen formats to stdout instead of to files.
const WHISPER_ARGS: [&str; 13] = [
    "-m",
    "{model}",
    "-f",
    "-",
    "-t",
    "{threads}",
    "-l",
    "{language}",
    "--no-gpu",
    "--no-prints",
    "--no-timestamps",
    "--suppress-nst",
    "--output-txt",
];

/// Extra arguments for recordings of up to [`SHORT`] bytes. The model always works through 30
/// seconds, silence included; 1024 steps are the first 20. That took 1.7 s instead of 2.4 s
/// with two more wrong words in 240; 512 steps repeated the end of longer sentences.
const SHORT_ARGS: [&str; 2] = ["--audio-ctx", "1024"];

/// 17 seconds as a WAV: well within what [`SHORT_ARGS`] hears.
const SHORT: usize = 44 + 17 * 2 * super::audio::RATE;

/// The engine nobody chose.
const USUAL: &str = "whisper-cli";

/// Takes the recognised text, or a sentence on what went wrong. Called from another thread.
pub type Done = Box<dyn FnOnce(Result<String, String>) + Send>;

/// Something that recognises speech.
pub trait Engine: Send + Sync {
    /// Whether it can work, checked before the microphone is opened.
    ///
    /// # Errors
    /// What to install, for the user.
    fn ready(&self) -> Result<(), String>;

    /// Starts recognising `wav`; `done` gets the text unless the job is dropped first.
    ///
    /// # Errors
    /// A sentence if it cannot be started.
    fn recognise(&self, wav: Sound<u8>, done: Done) -> Result<Job, String>;
}

/// A recognition under way. Dropping it ends it.
#[derive(Debug)]
pub struct Job {
    group: Group,
    cancelled: Arc<AtomicBool>,
}

impl Job {
    /// A job whose processes are `group`.
    #[must_use]
    pub fn new(group: Group) -> Self {
        Self {
            group,
            cancelled: Arc::default(),
        }
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Release);
        self.group.stop(Duration::ZERO);
    }
}

/// An external program such as `whisper-cli`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Program {
    argv: Vec<String>,
    model: PathBuf,
    timeout: Duration,
    /// Its arguments are ours, so [`SHORT_ARGS`] may be added.
    ours: bool,
}

impl Program {
    /// The arguments for `bytes` of WAV that only depend on its length.
    const fn short_args(&self, bytes: usize) -> &'static [&'static str] {
        if self.ours && bytes <= SHORT {
            &SHORT_ARGS
        } else {
            &[]
        }
    }

    /// The program `config` asks for; `home` replaces a leading `~/`.
    #[must_use]
    pub fn from_config(config: &AiVoiceConfig, home: Option<&Path>) -> Self {
        let model = in_home(&config.model, home);
        let fill = Fill {
            model: model.to_string_lossy().into_owned(),
            threads: config.threads.to_string(),
            language: &config.language,
            words: prompt(&config.words),
        };
        let (usual, hints): (&[&str], &[&str]) =
            match (config.engine_has_placeholders(), config.words.is_empty()) {
                (true, _) => (&[], &[]),
                (false, true) => (&WHISPER_ARGS, &[]),
                (false, false) => (&WHISPER_ARGS, &["--prompt", "{words}"]),
            };
        let own = config.engine_command.iter().map(String::as_str);
        let mut argv: Vec<String> = own
            .chain(usual.iter().chain(hints).copied())
            .map(|word| fill.word(word))
            .collect();
        if let Some(program) = argv.first_mut() {
            *program = in_home(program, home).to_string_lossy().into_owned();
        }
        Self {
            argv,
            model,
            timeout: TIMEOUT,
            ours: !config.engine_has_placeholders(),
        }
    }
}

/// What the places in a command's words stand for.
struct Fill<'c> {
    model: String,
    threads: String,
    language: &'c str,
    words: String,
}

impl Fill<'_> {
    /// `word` with its places filled in once: what is filled in is not searched again.
    fn word(&self, word: &str) -> String {
        let places: [(&str, &str); 4] = [
            ("{model}", &self.model),
            ("{threads}", &self.threads),
            ("{language}", self.language),
            ("{words}", &self.words),
        ];
        let mut out = String::with_capacity(word.len());
        let mut rest = word;
        while let Some((at, place, value)) = places
            .iter()
            .filter_map(|(place, value)| Some((rest.find(place)?, *place, *value)))
            .min_by_key(|(at, ..)| *at)
        {
            out.push_str(rest.get(..at).unwrap_or(""));
            out.push_str(value);
            rest = rest.get(at + place.len()..).unwrap_or("");
        }
        out.push_str(rest);
        out
    }
}

/// `words` the way `whisper` takes hints: as text that seems to have come before.
fn prompt(words: &[String]) -> String {
    let mut text = words.join(", ");
    if !text.is_empty() {
        text.push('.');
    }
    text
}

/// `path` with a leading `~/` replaced by `home`.
fn in_home(path: &str, home: Option<&Path>) -> PathBuf {
    match (path.strip_prefix("~/"), home) {
        (Some(rest), Some(home)) => home.join(rest),
        _ => path.into(),
    }
}

/// Whether `program` is there: a path, or a name on `$PATH`.
fn is_installed(program: &str) -> bool {
    if program.contains('/') {
        return Path::new(program).is_file();
    }
    std::env::var_os("PATH")
        .is_some_and(|path| std::env::split_paths(&path).any(|dir| dir.join(program).is_file()))
}

impl Engine for Program {
    fn ready(&self) -> Result<(), String> {
        let program = self.argv.first().map_or("", String::as_str);
        if !is_installed(&configured(program, USUAL)) {
            return Err(if program == USUAL {
                "Listening needs whisper.cpp. In a terminal, run:\nsudo pacman -S whisper-cpp"
                    .to_owned()
            } else {
                format!(
                    "Listening needs {program}, which is not installed ([ai.voice] engine_command)."
                )
            });
        }
        if !self.model.is_file() {
            return Err(format!(
                "Listening needs a speech model (60 MB). In a terminal, run:\n\
                 trellis-voice-setup\n\
                 It downloads the model to {} and checks it.",
                self.model.display()
            ));
        }
        Ok(())
    }

    fn recognise(&self, wav: Sound<u8>, done: Done) -> Result<Job, String> {
        let (program, args) = self.argv.split_first().ok_or("No engine is set.")?;
        let mut command = Command::new(configured(program, USUAL));
        command
            .args(args)
            .args(self.short_args(wav.len()))
            .env("GGML_VK_VISIBLE_DEVICES", "")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let (group, mut child) = Group::spawn_bound(&mut command)
            .map_err(|e| format!("Cannot recognise speech with {program}: {e}"))?;
        let job = Job::new(group.clone());
        let cancelled = Arc::clone(&job.cancelled);
        let (ended, watch) = std::sync::mpsc::channel::<()>();
        let (late, timeout, watched) = (
            Arc::new(AtomicBool::new(false)),
            self.timeout,
            group.clone(),
        );
        let too_late = Arc::clone(&late);
        std::thread::spawn(move || {
            if watch.recv_timeout(timeout) == Err(std::sync::mpsc::RecvTimeoutError::Timeout) {
                too_late.store(true, Ordering::Release);
                watched.stop(Duration::ZERO);
            }
        });
        let program = program.clone();
        std::thread::spawn(move || {
            if let Some(mut stdin) = child.stdin.take() {
                let _ = stdin.write_all(&wav);
            }
            drop(wav);
            let mut output = Vec::new();
            if let Some(stdout) = child.stdout.take() {
                let _ = stdout.take(MAX_OUTPUT).read_to_end(&mut output);
            }
            let status = group.wait(&mut child);
            drop(ended);
            if cancelled.load(Ordering::Acquire) {
                return;
            }
            done(match status {
                _ if late.load(Ordering::Acquire) => {
                    Err("Recognising that took too long, so it was stopped.".to_owned())
                }
                Ok(status) if status.success() => Ok(String::from_utf8_lossy(&output).into_owned()),
                Ok(status) => Err(format!("{program} could not recognise that ({status}).")),
                Err(e) => Err(format!("{program}: {e}")),
            });
        });
        Ok(job)
    }
}

#[cfg(test)]
mod tests {
    use super::super::super::group::tests::{eventually, running};
    use super::*;
    use std::sync::mpsc::{Receiver, channel};

    type TestResult = Result<(), Box<dyn std::error::Error>>;
    const WAIT: Duration = Duration::from_secs(10);

    fn sh(script: &str) -> Program {
        Program {
            argv: ["/bin/sh", "-c", script].map(str::to_owned).to_vec(),
            model: "/dev/null".into(),
            timeout: WAIT,
            ours: false,
        }
    }

    fn run(program: &Program) -> Result<(Job, Receiver<Result<String, String>>), String> {
        let (tx, rx) = channel();
        let wav = vec![b'x'; 300_000].into();
        let job = program.recognise(
            wav,
            Box::new(move |text| {
                let _ = tx.send(text);
            }),
        )?;
        Ok((job, rx))
    }

    #[test]
    fn sound_goes_in_on_stdin_and_text_comes_out() -> TestResult {
        let (_job, text) = run(&sh("wc -c; echo \"gpu:${GGML_VK_VISIBLE_DEVICES-any}.\""))?;
        assert_eq!(text.recv_timeout(WAIT)??, "300000\ngpu:.\n");
        let (_job, text) = run(&sh("cat > /dev/null; echo no; exit 3"))?;
        assert!(text.recv_timeout(WAIT)?.is_err_and(|e| e.contains('3')));
        // It need not read everything.
        let (_job, text) = run(&sh("echo early"))?;
        assert_eq!(text.recv_timeout(WAIT)??, "early\n");
        // What a short recording adds arrives as separate words.
        let mut short = sh("echo \"$0 $1\"");
        short.ours = true;
        let (_job, text) = run(&short)?;
        assert_eq!(text.recv_timeout(WAIT)??, "--audio-ctx 1024\n");
        Ok(())
    }

    #[test]
    fn dropped_and_slow_jobs_are_ended() -> TestResult {
        let file = std::env::temp_dir().join(format!("trellis-eng-{}", std::process::id()));
        let slow = format!("echo $$ > '{}'; exec sleep 60", file.display());
        let pid = || {
            let mut pid = String::new();
            eventually(|| {
                pid = std::fs::read_to_string(&file).unwrap_or_default();
                pid.ends_with('\n')
            });
            let _ = std::fs::remove_file(&file);
            pid.trim().to_owned()
        };
        let (job, text) = run(&sh(&slow))?;
        let first = pid();
        assert!(running(&first));
        drop(job);
        assert!(eventually(|| !running(&first)));
        assert!(text.recv_timeout(Duration::from_millis(200)).is_err());

        let mut limited = sh(&slow);
        limited.timeout = Duration::from_millis(300);
        let (_job, text) = run(&limited)?;
        let second = pid();
        assert!(
            text.recv_timeout(WAIT)?
                .is_err_and(|e| e.contains("too long"))
        );
        assert!(!running(&second));
        Ok(())
    }

    #[test]
    fn the_command_line_never_allows_the_gpu() {
        let home = Path::new("/home/x");
        let built = Program::from_config(&AiVoiceConfig::default(), Some(home));
        assert_eq!(
            built.argv.join(" "),
            "whisper-cli -m /home/x/.local/share/trellis/whisper/ggml-base.en-q5_1.bin -f - -t 3 \
             -l en --no-gpu --no-prints --no-timestamps --suppress-nst --output-txt \
             --prompt Trellis, btop, conjure."
        );
        assert_eq!(built.short_args(SHORT), SHORT_ARGS);
        assert_eq!(built.short_args(SHORT + 1), [""; 0]);
        let plain = AiVoiceConfig {
            words: Vec::new(),
            ..AiVoiceConfig::default()
        };
        let argv = Program::from_config(&plain, Some(home)).argv;
        assert!(!argv.iter().any(|word| word == "--prompt"));
        let own = AiVoiceConfig {
            engine_command: ["~/bin/stt", "--model={model}", "{language}", "{words}"]
                .map(str::to_owned)
                .to_vec(),
            model: "/m".to_owned(),
            words: vec!["{model}".to_owned()],
            ..AiVoiceConfig::default()
        };
        let own = Program::from_config(&own, Some(home));
        assert_eq!(own.short_args(SHORT), [""; 0]);
        assert_eq!(
            own.argv,
            ["/home/x/bin/stt", "--model=/m", "en", "{model}."]
        );
    }

    #[test]
    fn what_is_missing_is_named_before_recording() {
        let mut program = sh("true");
        assert!(
            program
                .ready()
                .is_err_and(|e| e.contains("trellis-voice-setup")),
            "no file"
        );
        program.model = "/bin/sh".into();
        assert_eq!(program.ready(), Ok(()));
        program.argv = vec!["trellis-no-such-program".to_owned()];
        assert!(
            program
                .ready()
                .is_err_and(|e| e.contains("trellis-no-such-program"))
        );
        assert!(is_installed("sh") && !is_installed(""));
    }
}
