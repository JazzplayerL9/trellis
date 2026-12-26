//! How the chat panel talks to its resident voice (`trellis-speak`): JSON lines over pipes.
//!
//! The panel writes one [`SpeechRequest`] per line to the voice's stdin and reads
//! [`SpeechEvent`]s from its stdout. Closing stdin ends the voice, so it can never outlive the
//! panel. The two are built and installed together, and an unknown line is ignored, so there is
//! no version negotiation: a line that means something new needs a new name.

use serde::{Deserialize, Serialize, de::DeserializeOwned};

/// Longest line either side accepts, in bytes. The panel sends at most a few hundred
/// characters per sentence.
pub const MAX_SPEECH_LINE_BYTES: usize = 16 * 1024;

/// What the panel asks for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "do", rename_all = "snake_case")]
pub enum SpeechRequest {
    /// Speak this after everything asked for before it.
    Say {
        /// Plain sentences, without markup.
        text: String,
        /// Smooth speech matters more than an early start: nobody is waiting for an answer.
        /// (A voice from before this existed ignores it and speaks the text all the same.)
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        announcement: bool,
    },
    /// Be silent at once and forget what was still to be said.
    Stop,
}

/// What the voice reports.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum SpeechEvent {
    /// The model is loaded.
    Ready,
    /// Everything asked for has been heard. (Not said by a voice that passes requests on to
    /// another one, nor by one from before this existed.)
    Silent,
    /// Something went wrong; `message` is for the user.
    Failed {
        /// One sentence, saying what to do if anything can be done.
        message: String,
    },
}

/// `message` as one line, newline included.
#[must_use]
pub fn encode<T: Serialize>(message: &T) -> String {
    // These types always serialize; an empty line is ignored by the reader.
    let mut line = serde_json::to_string(message).unwrap_or_default();
    line.push('\n');
    line
}

/// Reads a line; `None` if it is not a known message.
#[must_use]
pub fn parse<T: DeserializeOwned>(line: &str) -> Option<T> {
    if line.len() > MAX_SPEECH_LINE_BYTES {
        return None;
    }
    serde_json::from_str(line.trim()).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_round_trip_as_single_lines() {
        for request in [
            SpeechRequest::Say {
                text: "One \"line\"\nand é".into(),
                announcement: true,
            },
            SpeechRequest::Stop,
        ] {
            let line = encode(&request);
            assert_eq!(line.matches('\n').count(), 1);
            assert_eq!(parse(&line), Some(request));
        }
        let failed = SpeechEvent::Failed {
            message: "no model".into(),
        };
        assert_eq!(parse(&encode(&failed)), Some(failed));
        assert_eq!(encode(&SpeechEvent::Ready), "{\"event\":\"ready\"}\n");
        assert_eq!(encode(&SpeechRequest::Stop), "{\"do\":\"stop\"}\n");
        // What the panel and an older `trellis-speak` write.
        let plain = "{\"do\":\"say\",\"text\":\"Hi.\"}\n";
        let request = SpeechRequest::Say {
            text: "Hi.".into(),
            announcement: false,
        };
        assert_eq!(encode(&request), plain);
        assert_eq!(parse(plain), Some(request));
    }

    #[test]
    fn unknown_and_oversize_lines_are_ignored() {
        assert_eq!(parse::<SpeechRequest>(""), None);
        assert_eq!(parse::<SpeechRequest>("{\"do\":\"sing\"}"), None);
        let say = |len: usize| {
            encode(&SpeechRequest::Say {
                text: "x".repeat(len),
                announcement: false,
            })
        };
        assert!(parse::<SpeechRequest>(&say(1000)).is_some());
        assert_eq!(parse::<SpeechRequest>(&say(MAX_SPEECH_LINE_BYTES)), None);
    }
}
