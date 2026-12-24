//! `trellis-speak`: the resident voice of the chat panel.
//!
//! ```text
//! trellis-speak                       # requests on stdin, events on stdout (trellis_proto::speech)
//! trellis-speak --say "Build done."   # speak one text (for trellis-say)
//! trellis-speak --measure "A reply."  # how long until the first sound, played to nobody
//! ```
//!
//! Only one of them speaks in a session; the others pass their requests on to it
//! ([`trellis_speak::share`]). It ends when stdin closes (the panel is gone) or after five idle
//! minutes. `--say` returns at once if it could pass the text on; otherwise it is the voice from
//! then on, so callers run it in the background.

use std::io::{self, BufRead as _, Read as _, Write as _};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::{Duration, Instant};

use clap::Parser;
use trellis_proto::runtime_paths::runtime_base_dir;
use trellis_proto::speech::{MAX_SPEECH_LINE_BYTES, SpeechEvent, SpeechRequest, encode, parse};
use trellis_speak::player::{Output, default_player};
use trellis_speak::settings::Watched;
use trellis_speak::share::{Ownership, Passed, pass_on};
use trellis_speak::worker::{Cadenzia, IDLE_EXIT, Requests, Voice};

/// Command-line arguments.
#[derive(Debug, Parser)]
#[command(
    name = "trellis-speak",
    version,
    about = "Resident voice for Trellis: speaks sentences as they arrive on stdin"
)]
struct Cli {
    /// Folder with say.conf and lexicon.tsv (default: ~/.config/cadenzia).
    #[arg(long)]
    config: Option<PathBuf>,
    /// Program that plays raw 16-bit mono samples from its stdin, and its arguments, separated
    /// by spaces (default: pw-cat).
    #[arg(long)]
    player: Option<String>,
    /// Speak this text after whatever is being said, instead of reading requests.
    #[arg(
        long,
        value_name = "TEXT",
        conflicts_with = "measure",
        allow_hyphen_values = true
    )]
    say: Option<String>,
    /// Print how long loading and the first sound of this text take, without playing it.
    #[arg(long, value_name = "TEXT")]
    measure: Option<String>,
}

/// Prints `event`; a panel that has gone away does not matter here.
fn tell(event: &SpeechEvent) {
    let mut out = std::io::stdout().lock();
    let _ = out.write_all(encode(event).as_bytes());
    let _ = out.flush();
}

fn failed(message: String) {
    tell(&SpeechEvent::Failed { message });
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let folder = cli.config.unwrap_or_else(|| {
        let config = std::env::var_os("XDG_CONFIG_HOME").filter(|dir| !dir.is_empty());
        config
            .map(PathBuf::from)
            .or_else(|| home.as_ref().map(|home| home.join(".config")))
            .unwrap_or_default()
            .join("cadenzia")
    });
    let settings = Watched::new(folder, home);
    if let Some(text) = cli.measure {
        return measure(settings, text);
    }
    let requests = Arc::new(Requests::default());
    let ownership = cli.say.map_or_else(
        || own_or_relay(&requests),
        |text| say_or_own(&requests, text),
    );
    // Kept until the end: while it lives, this is the session's voice.
    let _ownership = match ownership {
        Ok(Role::Voice(ownership)) => ownership,
        Ok(Role::Done) => return ExitCode::SUCCESS,
        Err(why) => {
            failed(format!("Cannot reach the voice: {why}"));
            return ExitCode::FAILURE;
        }
    };
    let voice = match Cadenzia::load(settings) {
        Ok(voice) => voice,
        Err(why) => {
            failed(why);
            return ExitCode::FAILURE;
        }
    };
    let player = cli.player.map_or_else(
        || default_player(voice.sample_rate()),
        |player| player.split_whitespace().map(str::to_owned).collect(),
    );
    let output = Output::start(player, voice.sample_rate(), failed);
    tell(&SpeechEvent::Ready);
    requests.run(&voice, &output, IDLE_EXIT, &failed);
    ExitCode::SUCCESS
}

/// What this process turned out to be.
enum Role {
    /// The session's voice.
    Voice(Ownership),
    /// Everything was passed on; there is nothing left to do.
    Done,
}

/// Takes requests from other processes from now on.
fn serve(ownership: Ownership, requests: &Arc<Requests>) -> io::Result<Role> {
    let taking = Arc::clone(requests);
    ownership.listen(move |request| taking.take(request))?;
    Ok(Role::Voice(ownership))
}

/// `--say`: passes `text` on, or becomes the voice with it.
fn say_or_own(requests: &Arc<Requests>, text: String) -> io::Result<Role> {
    let request = SpeechRequest::Say { text };
    match pass_on(&runtime_base_dir()?, &request)? {
        Passed::On => Ok(Role::Done),
        Passed::TakeOver(ownership) => {
            requests.take(request);
            serve(ownership, requests)
        }
    }
}

/// The panel's voice: speaks itself, or passes the panel's requests on for as long as another
/// voice is there.
fn own_or_relay(requests: &Arc<Requests>) -> io::Result<Role> {
    let dir = runtime_base_dir()?;
    let mut ownership = Ownership::claim(&dir)?;
    if ownership.is_none() {
        tell(&SpeechEvent::Ready);
        while let Some(request) = read_request() {
            if let Passed::TakeOver(own) = pass_on(&dir, &request)? {
                requests.take(request);
                ownership = Some(own);
                break;
            }
        }
    }
    let Some(ownership) = ownership else {
        // The panel is gone, and so is its wish to be heard.
        let _ = pass_on(&dir, &SpeechRequest::Stop);
        return Ok(Role::Done);
    };
    // Requests are taken while the model loads, so none is lost, and a panel that goes away
    // ends the process even then.
    let reading = Arc::clone(requests);
    std::thread::spawn(move || {
        while let Some(request) = read_request() {
            reading.take(request);
        }
        reading.close();
        // The model's thread may be deep in loading or in a piece nobody will hear.
        std::thread::sleep(Duration::from_millis(100));
        std::process::exit(0);
    });
    serve(ownership, requests)
}

/// The next request on stdin; `None` at its end. A line that is too long ends it too: it can
/// only come from a broken peer.
fn read_request() -> Option<SpeechRequest> {
    let most = u64::try_from(MAX_SPEECH_LINE_BYTES).unwrap_or(u64::MAX);
    let mut stdin = io::stdin().lock();
    loop {
        let mut line = String::new();
        let read = stdin.by_ref().take(most).read_line(&mut line).ok()?;
        if read == 0 || !line.ends_with('\n') {
            return None;
        }
        if let Some(request) = parse(&line) {
            return Some(request);
        }
    }
}

/// `--measure`: the whole path with a player that discards the sound.
fn measure(settings: Watched, text: String) -> ExitCode {
    let began = Instant::now();
    let voice = match Cadenzia::load(settings) {
        Ok(voice) => voice,
        Err(why) => {
            failed(why);
            return ExitCode::FAILURE;
        }
    };
    let loaded = began.elapsed();
    let sink = ["sh", "-c", "exec cat >/dev/null"].map(str::to_owned);
    let output = Output::start(sink.to_vec(), voice.sample_rate(), failed);
    let requests = Arc::new(Requests::default());
    let (waiting, out) = (Arc::clone(&requests), Arc::clone(&output));
    let asked = Instant::now();
    let watcher = std::thread::spawn(move || {
        while asked.elapsed() < Duration::from_mins(1) {
            if let Some(sound) = out.first_sound() {
                waiting.close();
                return Some(sound.saturating_duration_since(asked));
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        waiting.close();
        None
    });
    requests.say(text);
    requests.run(&voice, &output, IDLE_EXIT, &failed);
    let first = watcher.join().ok().flatten();
    let shown = first.map_or_else(
        || "never".to_owned(),
        |t| format!("{:.2} s", t.as_secs_f32()),
    );
    let line = format!(
        "loaded in {:.2} s, first sound after {shown}\n",
        loaded.as_secs_f32()
    );
    let _ = std::io::stdout().write_all(line.as_bytes());
    if first.is_some() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
