//! What the panel says about a web lookup ([`WebEvent`]): lines in the reply, in Trellis's own
//! words around what was searched for and found.
//!
//! They come over the panel's connection to the supervisor, not out of the reply, so the model
//! cannot leave one out or make one up. Titles and addresses are from strangers: they are
//! cleaned, and shown but never opened.

use trellis_proto::web::{WebEvent, WordsKnown};

/// The lines for `event`.
pub(super) fn lines(event: &WebEvent) -> Vec<String> {
    match event {
        WebEvent::Searching { with } => vec![format!(
            "Web search with {}; the words go to {}",
            with.name, with.goes_to
        )],
        WebEvent::Words {
            words: Some(words),
            known,
        } => vec![match known {
            WordsKnown::Before => format!("Searching for: {words}"),
            WordsKnown::Afterwards => format!("Searched for: {words}"),
        }],
        WebEvent::Words { words: None, .. } => {
            vec!["Searched the web, but the words cannot be told".to_owned()]
        }
        WebEvent::Opening { url } => vec![format!("Opening {url}")],
        WebEvent::Found {
            sources,
            searches,
            reworded,
        } => {
            let mut lines: Vec<String> = sources
                .iter()
                .map(|source| {
                    if source.title.is_empty() {
                        format!("Found: {}", source.url)
                    } else {
                        format!("Found: {} ({})", source.title, source.url)
                    }
                })
                .collect();
            if lines.is_empty() {
                lines.push("The search named no pages".to_owned());
            }
            if *reworded {
                let count = match searches {
                    Some(1) => "One search was made".to_owned(),
                    Some(count) => format!("{count} searches were made"),
                    None => "It is not known how many searches were made".to_owned(),
                };
                lines.push(format!("{count}; they may have been worded differently"));
            }
            lines
        }
        WebEvent::Failed { why } => vec![format!("Web lookup: {why}")],
    }
}

#[cfg(test)]
mod tests {
    use trellis_proto::web::{SearchAbout, WebSource};

    use super::*;

    #[test]
    fn the_user_reads_who_searches_for_what_and_what_was_found() {
        let with = |words| SearchAbout {
            name: "Example Search".to_owned(),
            goes_to: "Example Ltd".to_owned(),
            words,
        };
        for known in [WordsKnown::Before, WordsKnown::Afterwards] {
            assert_eq!(
                lines(&WebEvent::Searching { with: with(known) }),
                ["Web search with Example Search; the words go to Example Ltd"]
            );
        }
        let words = |words: Option<&str>, known| {
            lines(&WebEvent::Words {
                words: words.map(str::to_owned),
                known,
            })
        };
        assert_eq!(
            words(Some("m6 torque"), WordsKnown::Before),
            ["Searching for: m6 torque"]
        );
        assert_eq!(
            words(Some("m6 torque"), WordsKnown::Afterwards),
            ["Searched for: m6 torque"]
        );
        assert_eq!(
            words(None, WordsKnown::Afterwards),
            ["Searched the web, but the words cannot be told"]
        );
        let source = |title: &str| WebSource {
            title: title.to_owned(),
            url: "https://example.com/a".to_owned(),
        };
        let found = |sources, searches, reworded| {
            lines(&WebEvent::Found {
                sources,
                searches,
                reworded,
            })
        };
        assert_eq!(
            found(vec![source("A"), source("")], Some(3), true),
            [
                "Found: A (https://example.com/a)",
                "Found: https://example.com/a",
                "3 searches were made; they may have been worded differently"
            ]
        );
        assert_eq!(
            found(Vec::new(), None, true),
            [
                "The search named no pages",
                "It is not known how many searches were made; they may have been worded differently"
            ]
        );
        assert_eq!(found(vec![source("A")], Some(1), false).len(), 1);
    }
}
