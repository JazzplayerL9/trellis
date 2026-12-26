//! `--measure`: speaks to nobody and reports what a listener would have noticed.
//!
//! It takes the whole path, in real time, with a player that discards the sound: when the first
//! sound comes, how each piece was cut, how long the silence at each join is, and whether
//! playing ran dry while the next piece was being made.

use std::fmt::Write as _;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use trellis_proto::speech::{SpeechEvent, SpeechRequest};

use crate::player::Output;
use crate::worker::{Answer, Event, Requests, Voice};

/// Nothing more was asked for and everything has been played: done after this long.
const DONE: Duration = Duration::from_millis(100);

/// Speaks `requests` with `voice` into `output` and describes what happened, one line per piece.
///
/// # Errors
/// The first failure of the voice, or a sentence if nothing was heard.
pub fn measure(
    voice: &dyn Voice,
    output: &Arc<Output>,
    requests: Vec<SpeechRequest>,
) -> Result<String, String> {
    let events = Mutex::new(Vec::new());
    let queue = Requests::default();
    let asked = Instant::now();
    let unheard: Answer = Arc::new(|_: &SpeechEvent| {});
    for request in requests {
        queue.take(request, &unheard);
    }
    queue.run(voice, output, DONE, &|event| {
        events
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((asked.elapsed(), event));
    });
    let mut report = String::new();
    let (mut joins, mut dry) = (0, Duration::ZERO);
    for (at, event) in events.into_inner().unwrap_or_else(PoisonError::into_inner) {
        let piece = match event {
            Event::Failed(why) => return Err(why),
            Event::Piece(piece) => piece,
            Event::Silent => continue,
        };
        if report.is_empty() {
            let _ = writeln!(
                report,
                "first sound after {:.2} s",
                (at + piece.wait).as_secs_f32()
            );
        }
        joins += usize::from(piece.inside);
        dry += piece.dry;
        let _ = writeln!(
            report,
            "{} silence {:3} ms, wait {:4} ms, dry {:4} ms, made in {:.2} s, lasts {:.2} s: {}",
            if piece.inside { "  join" } else { "start " },
            piece.silence.as_millis(),
            piece.wait.as_millis(),
            piece.dry.as_millis(),
            piece.made.as_secs_f32(),
            piece.length.as_secs_f32(),
            piece.text
        );
    }
    if report.is_empty() {
        return Err("Nothing was heard".into());
    }
    let _ = writeln!(
        report,
        "{joins} joins inside sentences, {} ms run dry",
        dry.as_millis()
    );
    Ok(report)
}
