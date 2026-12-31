//! Tells the user on screen that `trellis.toml` was not taken over, and where the mistake is.
//!
//! A file with a mistake changes nothing, which looks as if a setting did not work. Hyprland
//! shows its configuration errors in a bar at the top of the screen (behaviour only); here a
//! notification does it, once per saved file. A file is judged only once it has been the same
//! for a moment, because some editors write it in several steps.

use std::time::{Duration, Instant};

use trellis_proto::ProtoError;

/// How long a mistake must stay in the file.
const SETTLE: Duration = Duration::from_millis(1500);

/// How long after the start of the session notifications can be shown.
const START: Duration = Duration::from_secs(5);

/// A mistake in the file, until it is told or gone.
#[derive(Debug, Clone, Default)]
pub struct ConfigNotice(Option<(Instant, String)>);

impl ConfigNotice {
    /// The file was read when the session started.
    pub fn at_start(&mut self, mistake: Option<String>, now: Instant) {
        self.0 = mistake.map(|mistake| (now + START, mistake));
    }

    /// The file was read because it has changed.
    pub fn at_change(&mut self, mistake: Option<String>, now: Instant) {
        self.0 = mistake.map(|mistake| (now + SETTLE, mistake));
    }

    /// The text of the notification that is due, once.
    pub fn take_due(&mut self, now: Instant) -> Option<String> {
        self.0.take_if(|(due, _)| *due <= now).map(|(_, text)| text)
    }
}

/// What is wrong with the file `text`, for the user: the line or the setting, and why, as
/// [`plain`] words.
#[must_use]
pub fn mistake(text: &str, error: &ProtoError) -> String {
    let words = match error {
        ProtoError::TomlParse(error) => {
            let line = error
                .span()
                .and_then(|span| text.get(..span.start))
                .map(|before| before.matches('\n').count() + 1);
            let why = error.message();
            line.map_or_else(|| why.to_owned(), |line| format!("Line {line}: {why}"))
        }
        ProtoError::Validation { field, reason } => format!("{field}: {reason}"),
        other => other.to_string(),
    };
    plain(&words)
}

/// `words` without markup, which notifications would read.
#[must_use]
pub fn plain(words: &str) -> String {
    words
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

#[cfg(test)]
mod tests {
    use trellis_proto::TrellisConfig;

    use super::*;

    fn of(text: &str) -> Option<String> {
        TrellisConfig::parse_and_validate(text)
            .err()
            .map(|error| mistake(text, &error))
    }

    #[test]
    fn it_names_the_line_or_the_setting() {
        assert_eq!(of("[bar]\nenabled = true\n"), None);
        let typo = of("# mine\n[bar]\nenabeld = true\n").unwrap_or_default();
        assert!(typo.starts_with("Line 3: "), "{typo}");
        assert!(typo.contains("enabeld"), "{typo}");
        let syntax = of("[bar]\n\nenabled = \n").unwrap_or_default();
        assert!(syntax.starts_with("Line 3: "), "{syntax}");
        let range = of("[tiling]\nmfact = 7.0\n").unwrap_or_default();
        assert!(range.starts_with("tiling.mfact: "), "{range}");
        let markup = of("\"<b>&\" = 1\n").unwrap_or_default();
        assert!(!markup.contains('<'), "{markup}");
    }

    #[test]
    fn it_is_told_once_and_not_if_the_file_is_right_again() {
        let start = Instant::now();
        let mut notice = ConfigNotice::default();
        notice.at_change(Some("half".to_owned()), start);
        assert_eq!(notice.take_due(start), None);
        // The editor has written the rest.
        notice.at_change(None, start + Duration::from_secs(1));
        assert_eq!(notice.take_due(start + START), None);

        notice.at_change(Some("typo".to_owned()), start);
        assert_eq!(notice.take_due(start + SETTLE).as_deref(), Some("typo"));
        assert_eq!(notice.take_due(start + START), None);

        notice.at_start(Some("typo".to_owned()), start);
        assert_eq!(notice.take_due(start + SETTLE), None);
        assert_eq!(notice.take_due(start + START).as_deref(), Some("typo"));
    }
}
