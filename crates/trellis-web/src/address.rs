//! Web addresses that may be fetched.
//!
//! An address can carry a message, and can name something in the user's own network. So this
//! takes a narrow set and refuses the rest, instead of repairing it: `https`, port 443, a host
//! name of ordinary labels (no IP addresses, no user names, nothing outside ASCII) under a
//! top-level domain that is not set aside for private use. What is requested is the text the user
//! typed, byte by byte, without the fragment.
//!
//! # Research
//! - **RFC 3986** (generic syntax, relative references §5.2), **RFC 1123 §2.1** (host names).
//! - **IANA "Special-Use Domain Names"** and RFC 6762, 8375, 9476: the suffixes in [`PRIVATE`].
//! - **WHATWG URL Standard**, behaviour only: browsers accept `0x7f.1` and `127.1` as IPv4
//!   addresses, because the last label is a number. A last label has to be alphabetic here.

/// Longest address, in bytes.
pub const MAX_ADDRESS_BYTES: usize = 600;

/// Most addresses taken from one message.
pub const MAX_ADDRESSES: usize = 3;

/// Top-level domains after which a bare `example.com` in a message is taken for an address.
/// Few on purpose: `main.rs` and `notes.md` are files.
const BARE: [&str; 7] = ["com", "org", "net", "edu", "gov", "io", "dev"];

/// Endings of names that are not on the internet.
const PRIVATE: [&str; 18] = [
    "local",
    "localhost",
    "localdomain",
    "internal",
    "intranet",
    "private",
    "corp",
    "home",
    "lan",
    "arpa",
    "onion",
    "test",
    "example",
    "invalid",
    "alt",
    "i2p",
    "home.arpa",
    "fritz.box",
];

/// Why an address is not fetched.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refused {
    /// Longer than [`MAX_ADDRESS_BYTES`].
    TooLong,
    /// Another scheme than `https` or `http`.
    Scheme,
    /// A user name or password in it.
    UserInfo,
    /// Another port than 443.
    Port,
    /// The host is not a plain name on the internet.
    Host,
    /// Characters that do not belong there.
    Characters,
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::TooLong => "the address is too long",
            Self::Scheme => "only https addresses can be opened",
            Self::UserInfo => "the address has a user name in it",
            Self::Port => "only the usual port can be opened",
            Self::Host => "that is not the name of a computer on the internet",
            Self::Characters => "the address has unusual characters",
        })
    }
}

impl std::error::Error for Refused {}

/// An address that may be fetched, if its host is somewhere public ([`crate::public_ip`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Address {
    host: String,
    /// Path and query, beginning with `/`.
    target: String,
}

impl Address {
    /// Checks `text`, which begins with a scheme. `http` is taken for `https`: nothing is ever
    /// requested without encryption.
    ///
    /// # Errors
    /// Why it is not fetched.
    pub fn parse(text: &str) -> Result<Self, Refused> {
        if text.len() > MAX_ADDRESS_BYTES {
            return Err(Refused::TooLong);
        }
        // Printable ASCII without what could end or escape a request line.
        if !text
            .bytes()
            .all(|b| b.is_ascii_graphic() && !matches!(b, b'"' | b'<' | b'>' | b'\\' | b'`'))
        {
            return Err(Refused::Characters);
        }
        let (scheme, rest) = text.split_once("://").ok_or(Refused::Scheme)?;
        if !["https", "http"].contains(&scheme.to_ascii_lowercase().as_str()) {
            return Err(Refused::Scheme);
        }
        let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
        let (authority, target) = rest.split_at_checked(end).ok_or(Refused::Characters)?;
        if authority.contains('@') {
            return Err(Refused::UserInfo);
        }
        let host = match authority.split_once(':') {
            Some((host, "443")) => host,
            // What an `http` address has without saying so.
            Some((host, "80")) if scheme.eq_ignore_ascii_case("http") => host,
            Some(_) => return Err(Refused::Port),
            None => authority,
        };
        let host = host.to_ascii_lowercase();
        if !is_public_name(&host) {
            return Err(Refused::Host);
        }
        let target = target.split('#').next().unwrap_or_default();
        let target = if target.starts_with('/') {
            target.to_owned()
        } else {
            format!("/{target}")
        };
        Ok(Self { host, target })
    }

    /// Where `location`, from a response to a request for this address, leads.
    ///
    /// # Errors
    /// As for [`Self::parse`].
    pub fn follow(&self, location: &str) -> Result<Self, Refused> {
        let location = location.trim();
        let at = location.find(['/', '?', '#', ':']);
        let names_scheme = at.is_some_and(|at| location.get(at..=at) == Some(":"));
        if names_scheme {
            return Self::parse(location);
        }
        if location.starts_with("//") {
            return Self::parse(&format!("https:{location}"));
        }
        let path = self.target.split('?').next().unwrap_or("/");
        let target = if location.starts_with('/') {
            location.to_owned()
        } else if location.is_empty() || location.starts_with('#') {
            self.target.clone()
        } else if location.starts_with('?') {
            format!("{path}{location}")
        } else {
            let folder = path.rfind('/').and_then(|at| path.get(..=at));
            format!("{}{location}", folder.unwrap_or("/"))
        };
        Self::parse(&format!("https://{}{target}", self.host))
    }

    /// The host, in lower case.
    #[must_use]
    pub fn host(&self) -> &str {
        &self.host
    }

    /// The whole address, as it is requested and as the user is shown it.
    #[must_use]
    pub fn url(&self) -> String {
        format!("https://{}{}", self.host, self.target)
    }
}

/// Whether `host` (lower case) can be the name of a computer on the internet.
fn is_public_name(host: &str) -> bool {
    let labels: Vec<&str> = host.split('.').collect();
    let plain = |label: &&str| {
        (1..=63).contains(&label.len())
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_'))
    };
    let last = labels.last().copied().unwrap_or_default();
    host.len() <= 253
        && labels.len() >= 2
        && labels.iter().all(plain)
        && last.len() >= 2
        && last.bytes().all(|b| b.is_ascii_lowercase())
        && !PRIVATE.iter().any(|private| {
            host.strip_suffix(private)
                .is_some_and(|before| before.ends_with('.'))
        })
}

/// The addresses in a message the user typed, in order, at most [`MAX_ADDRESSES`], each once.
/// One that is refused is an error in its place: it was meant as an address.
#[must_use]
pub fn in_message(text: &str) -> Vec<Result<Address, Refused>> {
    let mut found: Vec<Result<Address, Refused>> = Vec::new();
    for word in text.split(|c: char| c.is_whitespace() || matches!(c, '<' | '>' | '"' | '`')) {
        let Some(address) = in_word(word) else {
            continue;
        };
        if !found.contains(&address) {
            found.push(address);
        }
        if found.len() == MAX_ADDRESSES {
            break;
        }
    }
    found
}

fn in_word(word: &str) -> Option<Result<Address, Refused>> {
    let word = word.trim_start_matches(['(', '[', '{', '\'', '*', ',']);
    let word = without_ending(word);
    let lower = word.to_ascii_lowercase();
    if lower.starts_with("https://") || lower.starts_with("http://") {
        return Some(Address::parse(word));
    }
    if lower.starts_with("www.") && lower.matches('.').count() >= 2 {
        return Some(Address::parse(&format!("https://{word}")));
    }
    let host = lower.split(['/', '?', '#', ':']).next().unwrap_or_default();
    let (_, last) = host.rsplit_once('.')?;
    // An e-mail address has its `@` before the first of those.
    (BARE.contains(&last) && is_public_name(host))
        .then(|| Address::parse(&format!("https://{word}")))
}

/// `word` without the punctuation of the sentence around it. A closing bracket stays if it was
/// opened in the address, as in Wikipedia's.
fn without_ending(word: &str) -> &str {
    let mut word = word;
    loop {
        let Some(last) = word.chars().last() else {
            return word;
        };
        let opening = match last {
            '.' | ',' | ';' | ':' | '!' | '?' | '\'' | '*' => None,
            ')' => Some('('),
            ']' => Some('['),
            '}' => Some('{'),
            _ => return word,
        };
        if opening.is_some_and(|open| word.matches(open).count() >= word.matches(last).count()) {
            return word;
        }
        word = word.get(..word.len() - last.len_utf8()).unwrap_or_default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn urls(text: &str) -> Vec<Result<String, Refused>> {
        in_message(text)
            .into_iter()
            .map(|found| found.map(|a| a.url()))
            .collect()
    }

    fn url(text: &str) -> Vec<Result<String, Refused>> {
        vec![Ok(text.to_owned())]
    }

    #[test]
    fn typed_addresses_are_found_as_they_were_typed() {
        for (text, want) in [
            (
                "read https://Example.com/A%20b?q=1&r=%2F#top now",
                "https://example.com/A%20b?q=1&r=%2F",
            ),
            ("http://example.com", "https://example.com/"),
            ("http://example.com:80/x", "https://example.com/x"),
            ("https://example.com:443/x", "https://example.com/x"),
            ("www.nist.gov/pml.", "https://www.nist.gov/pml"),
            (
                "(see docs.rs.example.org/a_(b))",
                "https://docs.rs.example.org/a_(b)",
            ),
            ("what does nist.gov say?", "https://nist.gov/"),
            ("\"https://example.com/a,b\",", "https://example.com/a,b"),
            ("https://example.com?q=1", "https://example.com/?q=1"),
            (
                "https://example.com/../a/./b",
                "https://example.com/../a/./b",
            ),
        ] {
            assert_eq!(urls(text), url(want), "{text}");
        }
        assert_eq!(urls("a.com b.org a.com c.net d.io").len(), 3);
    }

    #[test]
    fn files_mail_and_words_are_no_addresses() {
        for text in [
            "open main.rs and notes.md",
            "write to someone@example.com",
            "M6x20 at 9.81 m/s2",
            "e.g. this",
            "~/Projects/site.com-old",
            "torque...com",
            "",
        ] {
            assert_eq!(urls(text), [], "{text}");
        }
    }

    #[test]
    fn everything_unusual_is_refused_and_not_repaired() {
        for (text, why) in [
            ("https://127.0.0.1/", Refused::Host),
            ("https://127.1/", Refused::Host),
            ("https://10.0.0.12/", Refused::Host),
            ("https://a.example.0x7f/", Refused::Host),
            ("https://0x7f.1/", Refused::Host),
            ("https://2130706433/", Refused::Host),
            ("https://[::1]/", Refused::Port),
            ("https://[fe80]/", Refused::Host),
            ("https://localhost/", Refused::Host),
            ("https://printer/", Refused::Host),
            ("https://voron.local/", Refused::Host),
            ("https://nas.home.arpa/", Refused::Host),
            ("https://box.lan/", Refused::Host),
            ("https://a.localhost/", Refused::Host),
            ("https://x.onion/", Refused::Host),
            ("https://example.com./", Refused::Host),
            ("https://ex..com/", Refused::Host),
            ("https://-a.com/", Refused::Host),
            ("https://user@example.com/", Refused::UserInfo),
            ("https://example.com:pw@10.0.0.1/", Refused::UserInfo),
            ("https://example.com:8443/", Refused::Port),
            ("http://example.com:443x/", Refused::Port),
            ("https://example.com:80/", Refused::Port),
            ("https://exämple.com/", Refused::Characters),
            ("https://example.com/\u{202e}x", Refused::Characters),
            ("https://example.com/a\\b", Refused::Characters),
            ("https:///x", Refused::Host),
        ] {
            assert_eq!(urls(text), [Err(why)], "{text}");
        }
        let long = format!("https://example.com/{}", "a".repeat(MAX_ADDRESS_BYTES));
        assert_eq!(urls(&long), [Err(Refused::TooLong)]);
        for text in [
            "ftp://example.com/",
            "file:///etc/passwd",
            "javascript:alert(1)",
        ] {
            assert_eq!(Address::parse(text).err(), Some(Refused::Scheme), "{text}");
        }
    }

    #[test]
    fn a_redirect_is_checked_like_a_typed_address() -> Result<(), Refused> {
        let from = Address::parse("https://example.com/a/b?q=1")?;
        for (location, want) in [
            ("https://example.org/x#y", "https://example.org/x"),
            ("http://example.org/x", "https://example.org/x"),
            ("//example.org/x", "https://example.org/x"),
            ("/c?u=http://z.com", "https://example.com/c?u=http://z.com"),
            ("c/d", "https://example.com/a/c/d"),
            ("?q=2", "https://example.com/a/b?q=2"),
            ("", "https://example.com/a/b?q=1"),
        ] {
            assert_eq!(from.follow(location)?.url(), want, "{location}");
        }
        for location in [
            "http://192.168.1.1/admin",
            "https://router.lan/",
            "//localhost/x",
            "file:///etc/passwd",
            "https://example.org:22/",
            "gopher://example.org/",
            "/a\r\nHost: b",
        ] {
            assert!(from.follow(location).is_err(), "{location}");
        }
        Ok(())
    }
}
