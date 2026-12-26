//! `trellis-speak`: the resident voice of the chat panel, and the voices it can speak with.
//!
//! ```text
//! trellis-speak                       # requests on stdin, events on stdout (trellis_proto::speech)
//! trellis-speak --say "Build done."   # speak one text (for trellis-say)
//! trellis-speak --measure "A reply."  # first sound, cuts and gaps, played to nobody
//!
//! trellis-speak list                  # the voices there are
//! trellis-speak sample cheerleader    # hear one
//! trellis-speak use cheerleader       # speak with it from now on
//! trellis-speak set speed 1.1         # change it; show, reset, save, undo: see --help
//! ```
//!
//! Only one of them speaks in a session; the others pass their requests on to it
//! ([`trellis_speak::share`]). It ends when stdin closes (the panel is gone) or after five idle
//! minutes. `--say` returns at once if it could pass the text on; otherwise it is the voice from
//! then on, so callers run it in the background. `sample` returns when it has been heard.

use std::io::{self, BufRead as _, Read as _, Write as _};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::{Arc, mpsc};
use std::time::Duration;

use clap::Parser;
use trellis_proto::runtime_paths::runtime_base_dir;
use trellis_proto::speech::{MAX_SPEECH_LINE_BYTES, SpeechEvent, SpeechRequest, encode, parse};
use trellis_speak::command::{Outcome, VoiceCommand, run};
use trellis_speak::measure::measure;
use trellis_speak::player::{Output, default_player};
use trellis_speak::settings::Watched;
use trellis_speak::share::{Ownership, Passed, Relay, pass_on};
use trellis_speak::store::{Places, Store};
use trellis_speak::worker::{Answer, Cadenzia, Event, IDLE_EXIT, Requests, Voice};

/// How long `sample` waits for more after its text, if it had to load the model itself.
const SAMPLE_IDLE: Duration = Duration::from_millis(300);

/// Command-line arguments.
#[derive(Debug, Parser)]
#[command(
    name = "trellis-speak",
    version,
    about = "The voice of Trellis: choose one, change it, or let it speak sentences from stdin"
)]
struct Cli {
    /// Folder with say.conf and lexicon.tsv (default: ~/.config/cadenzia).
    #[arg(long, global = true)]
    config: Option<PathBuf>,
    /// Program that plays raw 16-bit mono samples from its stdin, and its arguments, separated
    /// by spaces (default: pw-cat).
    #[arg(long, global = true)]
    player: Option<String>,
    /// Speak this text after whatever is being said, instead of reading requests.
    #[arg(
        long,
        value_name = "TEXT",
        conflicts_with = "measure",
        allow_hyphen_values = true
    )]
    say: Option<String>,
    /// Speak this text to nobody, each line as a sentence of a reply, and print when the first
    /// sound came, how it was cut and what gaps there were.
    #[arg(long, value_name = "TEXT")]
    measure: Option<String>,
    /// Measure as if --say had been used.
    #[arg(long, requires = "measure")]
    announcement: bool,
    /// Choose, change or hear a voice.
    #[command(subcommand)]
    voices: Option<VoiceCommand>,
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
    let mut places = Places::standard();
    if let Some(folder) = cli.config {
        places.cadenzia = folder;
    }
    if let Some(command) = cli.voices {
        return match choose(&places, command, cli.player.as_deref()) {
            Ok(()) => ExitCode::SUCCESS,
            Err(why) => {
                let _ = writeln!(io::stderr(), "trellis-speak: {why}");
                ExitCode::FAILURE
            }
        };
    }
    let mut settings = Watched::new(places);
    if let Some(text) = cli.measure {
        return match Cadenzia::load(settings) {
            Ok(voice) => report(&voice, &text, cli.announcement),
            Err(why) => {
                failed(why);
                ExitCode::FAILURE
            }
        };
    }
    if let Some(why) = settings.current().problem.clone() {
        failed(why);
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
    let output = Output::start(
        player(cli.player.as_deref(), &voice),
        voice.sample_rate(),
        failed,
    );
    tell(&SpeechEvent::Ready);
    requests.run(&voice, &output, IDLE_EXIT, &|event| match event {
        Event::Failed(why) => failed(why),
        Event::Silent => tell(&SpeechEvent::Silent),
        Event::Piece(_) => {}
    });
    ExitCode::SUCCESS
}

/// The program to play with, as argv.
fn player(given: Option<&str>, voice: &Cadenzia) -> Vec<String> {
    given.map_or_else(
        || default_player(voice.sample_rate()),
        |player| player.split_whitespace().map(str::to_owned).collect(),
    )
}

/// Tells the panel what a sample does.
fn telling() -> Answer {
    Arc::new(tell)
}

/// Carries out one of the commands about voices.
fn choose(places: &Places, command: VoiceCommand, player: Option<&str>) -> Result<(), String> {
    match run(&Store::new(places.clone()), command)? {
        Outcome::Say(text) => {
            let _ = writeln!(io::stdout(), "{text}");
            Ok(())
        }
        Outcome::Stop => {
            // Without a voice there is nothing to stop.
            let dir = runtime_base_dir().map_err(|e| e.to_string())?;
            pass_on(&dir, &SpeechRequest::EndSample)
                .map(drop)
                .map_err(|e| format!("Cannot reach the voice: {e}"))
        }
        Outcome::Sample(profile, text) => {
            let voice = serde_json::to_value(profile).map_err(|e| e.to_string())?;
            let request = SpeechRequest::Sample { id: 1, text, voice };
            sample(places, request, player)
        }
    }
}

/// Lets the session's voice speak `request`, or does it here, and returns when it is over.
fn sample(places: &Places, request: SpeechRequest, given: Option<&str>) -> Result<(), String> {
    let unreachable = |e: io::Error| format!("Cannot reach the voice: {e}");
    let (tx, events) = mpsc::channel();
    let dir = runtime_base_dir().map_err(unreachable)?;
    let hear = tx.clone();
    let relay = Relay::new(&dir, move |event| {
        let _ = hear.send(event);
    })
    .map_err(unreachable)?;
    if let Passed::TakeOver(ownership) = relay.send(&request).map_err(unreachable)? {
        let requests = Arc::new(Requests::default());
        let answer: Answer = Arc::new(move |event| {
            let _ = tx.send(event.clone());
        });
        requests.take(request, &answer);
        let _ownership = serve(ownership, &requests).map_err(unreachable)?;
        let voice = Cadenzia::load(Watched::new(places.clone()))?;
        let output = Output::start(player(given, &voice), voice.sample_rate(), move |why| {
            answer(&SpeechEvent::Failed { message: why });
        });
        requests.run(&voice, &output, SAMPLE_IDLE, &|_| {});
    }
    // The first failure is the reason; the end comes after it.
    loop {
        match events.recv() {
            Ok(SpeechEvent::Failed { message }) => return Err(message),
            Ok(SpeechEvent::SampleEnded { .. }) | Err(_) => return Ok(()),
            Ok(SpeechEvent::Ready | SpeechEvent::Silent) => {}
        }
    }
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
    ownership.listen(move |request, answer| taking.take(request, &answer))?;
    Ok(Role::Voice(ownership))
}

/// `--say`: passes `text` on, or becomes the voice with it.
fn say_or_own(requests: &Arc<Requests>, text: String) -> io::Result<Role> {
    let request = SpeechRequest::Say {
        text,
        announcement: true,
    };
    match pass_on(&runtime_base_dir()?, &request)? {
        Passed::On => Ok(Role::Done),
        Passed::TakeOver(ownership) => {
            requests.take(request, &telling());
            serve(ownership, requests)
        }
    }
}

/// The panel's voice: speaks itself, or passes the panel's requests on for as long as another
/// voice is there.
fn own_or_relay(requests: &Arc<Requests>) -> io::Result<Role> {
    let dir = runtime_base_dir()?;
    let mut ownership = Ownership::claim(&dir)?;
    let (mut said, mut tried) = (false, false);
    if ownership.is_none() {
        let relay = Relay::new(&dir, |event| tell(&event))?;
        tell(&SpeechEvent::Ready);
        while let Some(request) = read_request() {
            said |= matches!(request, SpeechRequest::Say { .. });
            tried |= matches!(request, SpeechRequest::Sample { .. });
            if let Passed::TakeOver(own) = relay.send(&request)? {
                requests.take(request, &telling());
                ownership = Some(own);
                break;
            }
        }
    }
    let Some(ownership) = ownership else {
        // The panel is gone, and so is its wish to be heard; what others wanted said is not.
        for (asked, stop) in [
            (said, SpeechRequest::Stop),
            (tried, SpeechRequest::EndSample),
        ] {
            if asked {
                let _ = pass_on(&dir, &stop);
            }
        }
        return Ok(Role::Done);
    };
    // Requests are taken while the model loads, so none is lost, and a panel that goes away
    // ends the process even then.
    let reading = Arc::clone(requests);
    std::thread::spawn(move || {
        while let Some(request) = read_request() {
            reading.take(request, &telling());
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

/// `--measure`: each line of `text` is one request.
fn report(voice: &Cadenzia, text: &str, announcement: bool) -> ExitCode {
    let sink = ["sh", "-c", "exec cat >/dev/null"].map(str::to_owned);
    let output = Output::start(sink.to_vec(), voice.sample_rate(), failed);
    let requests = text.lines().map(|line| SpeechRequest::Say {
        text: line.to_owned(),
        announcement,
    });
    match measure(voice, &output, requests.collect()) {
        Ok(report) => {
            let _ = io::stdout().write_all(report.as_bytes());
            ExitCode::SUCCESS
        }
        Err(why) => {
            failed(why);
            ExitCode::FAILURE
        }
    }
}
