//! Pronunciation fixes: words rewritten to `[word](/IPA/)`, which cadenzia speaks as written.
//!
//! The rules are those of `trellis-say`, so a fix made for one works for both: whole words (or
//! phrases), in any letter case, and never inside brackets that are already there. The first
//! line that fits wins.

/// The list from `lexicon.tsv`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Lexicon {
    /// Lower-case characters of the word, and its IPA.
    entries: Vec<(Vec<char>, String)>,
}

impl Lexicon {
    /// Reads lines of `word<TAB>IPA`. Comments (`#`) and lines of any other shape are skipped.
    #[must_use]
    pub fn parse(text: &str) -> Self {
        let entries = text
            .lines()
            .filter(|line| !line.starts_with('#'))
            .filter_map(|line| line.split_once('\t'))
            .filter(|(word, ipa)| !word.is_empty() && !ipa.is_empty() && !ipa.contains('\t'))
            .map(|(word, ipa)| {
                let word = word.chars().flat_map(char::to_lowercase).collect();
                (word, ipa.trim().trim_matches('/').to_owned())
            })
            .collect();
        Self { entries }
    }

    /// Number of words.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether there is nothing to rewrite.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// `text` with every listed word marked with its pronunciation.
    #[must_use]
    pub fn apply(&self, text: &str) -> String {
        let mut out = String::with_capacity(text.len());
        let mut before = None;
        let mut rest = text;
        while let Some(c) = rest.chars().next() {
            let starts = before.is_none_or(|b| !is_word(b) && b != '[');
            let found = starts.then(|| self.at_start(rest)).flatten();
            let used = if let Some((len, ipa)) = found {
                let word = rest.get(..len).unwrap_or("");
                out.extend(["[", word, "](/", ipa, "/)"]);
                before = word.chars().next_back();
                len
            } else {
                out.push(c);
                before = Some(c);
                c.len_utf8()
            };
            rest = rest.get(used..).unwrap_or("");
        }
        out
    }

    /// The listed word at the start of `text`: its length in bytes and its IPA.
    fn at_start(&self, text: &str) -> Option<(usize, &str)> {
        self.entries.iter().find_map(|(word, ipa)| {
            let mut chars = text.char_indices();
            let mut wanted = word.iter();
            let mut end = 0;
            while !wanted.as_slice().is_empty() {
                let (at, c) = chars.next()?;
                if !c.to_lowercase().all(|c| wanted.next() == Some(&c)) {
                    return None;
                }
                end = at + c.len_utf8();
            }
            let next = text.get(end..)?.chars().next();
            next.is_none_or(|n| !is_word(n) && n != ']')
                .then_some((end, ipa.as_str()))
        })
    }
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list() -> Lexicon {
        Lexicon::parse(
            "# notes\nbemenu\tB\nfern\t/Z/\nfoot client\tF\nA+\tP\nbroken\n\tx\ny\t\na\tb\tc\n",
        )
    }

    #[test]
    fn whole_words_in_any_case_are_marked() {
        let l = list();
        assert_eq!(l.len(), 4);
        for (text, want) in [
            ("Fern, look.", "[Fern](/Z/), look."),
            ("Hi fern", "Hi [fern](/Z/)"),
            ("(FERN)", "([FERN](/Z/))"),
            ("Is it Fern's bemenu?", "Is it [Fern](/Z/)'s [bemenu](/B/)?"),
            (
                "Fernary's refern fern_1 bemenu2",
                "Fernary's refern fern_1 bemenu2",
            ),
            ("a Foot Client.", "a [Foot Client](/F/)."),
            ("foot clients", "foot clients"),
            ("An A+!", "An [A+](/P/)!"),
            ("fern-bemenu", "[fern](/Z/)-[bemenu](/B/)"),
            ("é fern é", "é [fern](/Z/) é"),
            ("", ""),
        ] {
            assert_eq!(l.apply(text), want);
        }
    }

    #[test]
    fn marked_words_are_left_alone() {
        let l = list();
        assert_eq!(l.apply("[Fern](/own/) ok"), "[Fern](/own/) ok");
        assert_eq!(l.apply(&l.apply("Fern.")), "[Fern](/Z/).");
        assert!(Lexicon::parse("nothing useful").is_empty());
        assert_eq!(Lexicon::default().apply("Fern"), "Fern");
    }
}
