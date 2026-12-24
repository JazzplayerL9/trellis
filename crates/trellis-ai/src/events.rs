//! `trellis-ai ask --events`: the chain's progress as the JSON lines of
//! [`trellis_proto::ai_events`].
//!
//! [`EventStream`] is a [`ChainObserver`] that writes each [`BrainEvent`] as one line, and
//! [`outcome_event`] is the line that ends the stream. The provider's own `Done` event is not
//! forwarded: the chain may still move on after it, so only the chain's outcome is final.
//!
//! # Nothing outlives its reader
//! The chat panel stops a reply by signalling `trellis-ai`'s process group, which ends the
//! provider too ([`crate::watch::Watch::end_on_signals`]). If the panel dies instead, nobody is left to send that signal, so
//! [`stop_when_reader_leaves`] watches stdout: `poll(2)` reports `POLLERR` on a pipe as soon as
//! its last reader closes, even while there is nothing to write (`pipe(7)`, `poll(2)`).

use std::io::Write;
use std::os::fd::AsFd;

use rustix::event::{PollFd, PollFlags, poll};
use rustix::process::{Signal, getpgrp, getpid, kill_process_group};
use trellis_proto::ai_events::{AiErrorKind, AiEvent, encode_line};

use crate::chain::{ChainError, ChainObserver};
use crate::provider::{AiProvider, BrainEvent, Outcome, describe_tool};
use crate::watch::Paused;

/// Writes events as they happen.
#[derive(Debug)]
pub struct EventStream<W> {
    out: W,
}

impl<W: Write> EventStream<W> {
    /// A stream to `out`.
    pub const fn new(out: W) -> Self {
        Self { out }
    }

    /// Writes one event and flushes. A reader that is gone is not an error here; see
    /// [`stop_when_reader_leaves`].
    pub fn emit(&mut self, event: &AiEvent) {
        let _ = self.out.write_all(encode_line(event).as_bytes());
        let _ = self.out.flush();
    }
}

impl<W: Write> ChainObserver for EventStream<W> {
    fn skipped(&mut self, provider: AiProvider, reason: &str) {
        self.emit(&AiEvent::Skipped {
            provider,
            reason: reason.to_owned(),
        });
    }

    fn event(&mut self, event: &BrainEvent) {
        let line = match event {
            BrainEvent::Started {
                provider,
                session_id,
            } => AiEvent::Started {
                provider: *provider,
                session_id: session_id.clone(),
            },
            BrainEvent::TextDelta(text) => AiEvent::Delta { text: text.clone() },
            BrainEvent::Text(text) => AiEvent::Text { text: text.clone() },
            BrainEvent::ToolUse { name, input } => AiEvent::Tool {
                name: name.clone(),
                label: describe_tool(name, input),
            },
            BrainEvent::ConversationLost { provider } => AiEvent::NewConversation {
                provider: *provider,
            },
            BrainEvent::Done { .. } => return,
        };
        self.emit(&line);
    }
}

/// The event that ends the stream.
#[must_use]
pub fn outcome_event(answer: &Result<Outcome, ChainError>) -> AiEvent {
    match answer {
        Ok(outcome) if outcome.is_error => AiEvent::Error {
            kind: AiErrorKind::Failed,
            provider: Some(outcome.provider),
            message: if outcome.result.trim().is_empty() {
                "it stopped without saying why".to_owned()
            } else {
                outcome.result.clone()
            },
        },
        Ok(outcome) => AiEvent::Done {
            provider: Some(outcome.provider),
            result: outcome.result.clone(),
            cost_usd: outcome.cost_usd,
        },
        Err(error) => AiEvent::Error {
            kind: match error {
                ChainError::Paused(Paused::Blackout | Paused::Unreadable) => AiErrorKind::Blackout,
                ChainError::NoneAvailable(_) => AiErrorKind::Unavailable,
                ChainError::Paused(Paused::Interrupted | Paused::TooLong)
                | ChainError::Failed { .. } => AiErrorKind::Failed,
            },
            provider: match error {
                ChainError::Failed { provider, .. } => Some(*provider),
                ChainError::Paused(_) | ChainError::NoneAvailable(_) => None,
            },
            message: match error {
                ChainError::Failed { reason, .. } => reason.clone(),
                ChainError::Paused(_) | ChainError::NoneAvailable(_) => error.to_string(),
            },
        },
    }
}

/// Starts a thread that ends this process group when the last reader of `out` goes away.
///
/// Does nothing unless this process leads its own group (as it does under the chat panel):
/// otherwise the signal would also hit whatever shell or script started it.
pub fn stop_when_reader_leaves(out: impl AsFd + Send + 'static) {
    if getpgrp() != getpid() {
        return;
    }
    std::thread::spawn(move || {
        loop {
            // No events requested: only POLLERR/POLLHUP/POLLNVAL, which are always reported.
            let mut fds = [PollFd::new(&out, PollFlags::empty())];
            match poll(&mut fds, None) {
                Ok(_) => break,
                Err(rustix::io::Errno::INTR) => {}
                Err(_) => return,
            }
        }
        let _ = kill_process_group(getpgrp(), Signal::TERM);
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use trellis_proto::ai_events::{EventReader, ParsedLine};

    #[test]
    fn brain_events_become_lines_and_a_providers_done_does_not() {
        let mut out = Vec::new();
        let mut stream = EventStream::new(&mut out);
        stream.skipped(AiProvider::Claude, "not installed");
        for event in [
            BrainEvent::Started {
                provider: AiProvider::Gemini,
                session_id: "g".into(),
            },
            BrainEvent::TextDelta("H".into()),
            BrainEvent::Text("Hi".into()),
            BrainEvent::ToolUse {
                name: "mcp__trellis__screenshot".into(),
                input: json!({ "window_id": 4, "secret": "typed text" }),
            },
            BrainEvent::Done {
                provider: AiProvider::Gemini,
                session_id: None,
                is_error: false,
                result: "Hi".into(),
                cost_usd: None,
            },
        ] {
            stream.event(&event);
        }
        assert!(
            !String::from_utf8_lossy(&out).contains("typed text"),
            "tool arguments stay private"
        );
        assert_eq!(
            EventReader::default().push(&out),
            [
                AiEvent::Skipped {
                    provider: AiProvider::Claude,
                    reason: "not installed".into()
                },
                AiEvent::Started {
                    provider: AiProvider::Gemini,
                    session_id: "g".into()
                },
                AiEvent::Delta { text: "H".into() },
                AiEvent::Text { text: "Hi".into() },
                AiEvent::Tool {
                    name: "mcp__trellis__screenshot".into(),
                    label: "screenshot of window 4".into()
                },
            ]
            .map(ParsedLine::Event)
        );
    }

    #[test]
    fn every_outcome_ends_the_stream_with_its_kind() {
        let outcome = |is_error, result: &str| {
            Ok(Outcome {
                provider: AiProvider::Claude,
                result: result.to_owned(),
                is_error,
                cost_usd: Some(0.5),
            })
        };
        assert_eq!(
            outcome_event(&outcome(false, "Hi")),
            AiEvent::Done {
                provider: Some(AiProvider::Claude),
                result: "Hi".into(),
                cost_usd: Some(0.5)
            }
        );
        assert!(matches!(
            outcome_event(&outcome(true, " ")),
            AiEvent::Error { kind: AiErrorKind::Failed, provider: Some(AiProvider::Claude), message }
                if message == "it stopped without saying why"
        ));
        let kind = |error| match outcome_event(&Err(error)) {
            AiEvent::Error { kind, message, .. } => Some((kind, message)),
            _ => None,
        };
        assert_eq!(
            kind(ChainError::Paused(Paused::Blackout)),
            Some((
                AiErrorKind::Blackout,
                "Privacy Blackout is on or the screen is locked; the AI is paused".into()
            ))
        );
        assert_eq!(
            kind(ChainError::NoneAvailable(Vec::new())).map(|k| k.0),
            Some(AiErrorKind::Unavailable)
        );
        assert_eq!(
            kind(ChainError::Failed {
                provider: AiProvider::Local,
                reason: "broke".into()
            }),
            Some((AiErrorKind::Failed, "broke".into()))
        );
    }
}
