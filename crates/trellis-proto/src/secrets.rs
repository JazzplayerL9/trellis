//! Refusing to remember secrets: passwords, keys, tokens, card numbers.
//!
//! Memory is plain text on disk that is copied into prompts, and most prompts go to a cloud
//! provider, so a secret must never get in. [`looks_like_secret`] is checked before anything
//! is saved, whichever way it arrives, and again before an entry is put into a prompt, so an
//! entry typed into the file by hand is held back too.
//!
//! # What is detected
//! * credentials with a recognisable shape: private-key blocks, and the token prefixes that
//!   `GitHub`, `GitLab`, Slack, AWS, Google, Stripe, `OpenAI`, Anthropic and others give
//!   their keys ([`TOKEN_PREFIXES`]), and JSON Web Tokens;
//! * a secret word followed by a value: `password is hunter2`, `passphrase: ...`,
//!   `api key = ...`, `PIN 4821`, `door code is 4821` ([`SECRET_WORDS`]), also with a few
//!   words between them (`the password for the router is tulip42`);
//! * an address with a password in it (`scheme://user:password@host`) or with a
//!   `token=`, `key=`, `secret=` or `password=` query value;
//! * a long random-looking word: 24 or more characters of the base64 alphabet mixing lower
//!   case, upper case and digits, or 32 or more hexadecimal digits;
//! * a payment card number: 13 to 19 digits that pass the Luhn check.
//!
//! # What it cannot catch
//! It reads shapes, not meaning. A short or ordinary-looking password with no telling word
//! next to it ("the garage is tulip42"), a passphrase of plain words, a secret described
//! rather than written ("my PIN is my birth year"), a secret word in another language, an
//! answer to a security question, or a key split over several entries all pass. It also
//! refuses some harmless text (a git commit id, "my bus pass is valid", "the secret to good
//! bread is patience"); the user can reword those, and refusing too much costs little here. So this is a guard against accidents, not a guarantee: do not tell the
//! AI secrets.
//!
//! # Research
//! The prefixes and the "keyword then value" and entropy rules follow what secret scanners
//! do: `GitHub`'s documented token formats (`ghp_`, `github_pat_`, ...), gitleaks' default
//! rules and `TruffleHog`'s detectors. No code was copied; the table here is our own and far
//! smaller, since an entry is one short line rather than a repository.

/// Why some text was taken for a secret. Carries no part of the text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Secret {
    /// A private-key block.
    #[error("a private key")]
    PrivateKey,
    /// A token with a known prefix, or a JSON Web Token.
    #[error("an access token or API key")]
    Token,
    /// A secret word followed by its value.
    #[error("a password, PIN or key written out")]
    Named,
    /// A long random-looking word.
    #[error("a long random-looking string, as keys and tokens are")]
    Random,
    /// A payment card number.
    #[error("a payment card number")]
    Card,
}

/// Prefixes that mark a credential, with the fewest characters that must follow.
pub const TOKEN_PREFIXES: &[(&str, usize)] = &[
    ("ghp_", 20),
    ("gho_", 20),
    ("ghu_", 20),
    ("ghs_", 20),
    ("ghr_", 20),
    ("github_pat_", 20),
    ("glpat-", 16),
    ("xoxb-", 10),
    ("xoxp-", 10),
    ("xoxa-", 10),
    ("xoxs-", 10),
    ("xapp-", 10),
    ("sk-", 16),
    ("sk_live_", 10),
    ("sk_test_", 10),
    ("rk_live_", 10),
    ("pk_live_", 10),
    ("AKIA", 16),
    ("ASIA", 16),
    ("AIza", 30),
    ("ya29.", 20),
    ("hf_", 20),
    ("npm_", 20),
    ("pypi-", 20),
    ("dop_v1_", 20),
    ("shpat_", 20),
    ("SG.", 20),
    ("age-secret-key-", 10),
    ("AGE-SECRET-KEY-", 10),
];

/// Words that name a secret. Matched as whole words, case-insensitively; two-word names are
/// written with a space and also match joined or with `_` or `-`.
pub const SECRET_WORDS: &[&str] = &[
    "password",
    "passwd",
    "passcode",
    "passphrase",
    "pwd",
    "pw",
    "pass",
    "passkey",
    "login",
    "credential",
    "combination",
    "bearer",
    "door code",
    "alarm code",
    "gate code",
    "garage code",
    "pin",
    "secret",
    "token",
    "api key",
    "access key",
    "secret key",
    "private key",
    "recovery code",
    "recovery key",
    "seed phrase",
    "cvv",
    "cvc",
];

/// Words that may stand between a secret word and its value ("password **is** x").
const LINKS: &[&str] = &["is", "was", "are", "to", "=", ":", "-", "of"];

/// Links that say "the value comes now" even some words after the secret word.
const STRONG_LINKS: &[&str] = &["is", "was", "are", "=", ":"];

/// Words that begin what a secret is for ("password **for** the router is x").
const FOR_WORDS: &[&str] = &["for", "to", "on", "of", "at"];

/// How many words may stand between a secret word and a strong link.
const MAX_BETWEEN: usize = 4;

/// Query keys in an address whose value is a credential.
const QUERY_KEYS: &[&str] = &[
    "token=",
    "key=",
    "secret=",
    "password=",
    "passwd=",
    "pwd=",
    "signature=",
    "sig=",
];

/// Words after "password is ..." that are not a value: the sentence talks *about* the
/// secret ("my password is in my keyring", "the token is not needed").
const NOT_VALUES: &[&str] = &[
    "a",
    "an",
    "the",
    "in",
    "on",
    "at",
    "not",
    "no",
    "never",
    "always",
    "kept",
    "stored",
    "saved",
    "managed",
    "my",
    "your",
    "too",
    "very",
    "long",
    "short",
    "weak",
    "strong",
    "expired",
    "wrong",
    "required",
    "needed",
    "optional",
    "there",
    "here",
    "that",
    "this",
    "what",
    "something",
    "written",
    "with",
    "from",
    "by",
    "for",
    "it",
    "safe",
    "secret",
];

/// What kind of secret `text` looks like, if any. See the module docs for what this can and
/// cannot tell.
#[must_use]
pub fn looks_like_secret(text: &str) -> Option<Secret> {
    if text.contains("-----BEGIN") && text.contains("PRIVATE KEY") {
        return Some(Secret::PrivateKey);
    }
    let words: Vec<&str> = text.split_whitespace().collect();
    if words.iter().any(|word| is_token(word)) {
        return Some(Secret::Token);
    }
    if names_a_secret(text, |_, rest| value_follows(rest)) {
        return Some(Secret::Named);
    }
    if is_card(text) {
        return Some(Secret::Card);
    }
    words
        .iter()
        .any(|word| looks_random(word))
        .then_some(Secret::Random)
}

/// Words after "password is ..." that say how it is, besides [`NOT_VALUES`].
const STATES: &[&str] = &[
    "blank",
    "broken",
    "correct",
    "different",
    "empty",
    "forgotten",
    "gone",
    "ignored",
    "invalid",
    "lost",
    "missing",
    "none",
    "null",
    "rejected",
    "right",
    "stale",
    "unknown",
    "valid",
    "visible",
];

/// Secret words that mean something else so often that a value counts only after a link.
const NEED_LINK: &[&str] = &[
    "login",
    "combination",
    "secret",
    "pass",
    "bearer",
    "pwd",
    "pw",
];

/// Secrets made of several plain words.
const PHRASES: &[&str] = &["passphrase", "seed phrase", "recovery key", "recovery code"];

/// What the name of a setting with a secret in it ends with (`PGPASSWORD=x`).
const SETTING_ENDS: &[&str] = &["password", "passwd", "token", "secret"];

/// The same for what a person writes to somebody: a question or an order, or the title of a window.
///
/// [`looks_like_secret`] refuses much that is harmless, which costs little for a note to keep; a
/// warning that comes with every second message is not read any more. So here a value has to look
/// like one: a digit or a sign in it, a `:` or `=` before it, or the last word of a sentence after
/// "is". The id of a git commit does not count.
#[must_use]
pub fn secret_in_message(text: &str) -> Option<Secret> {
    let is_commit = |word: &str| {
        let digit = |c: char| c.is_ascii_digit() || ('a'..='f').contains(&c);
        word.len() == 40 && word.chars().all(digit)
    };
    let digits = |word: &str| word.chars().filter(char::is_ascii_digit).count();
    let in_use = |kind: Secret, word: &str| match kind {
        Secret::Token if word.contains("://") => !is_short_query(word),
        Secret::Token => digits(word) > 0,
        Secret::Random => !is_commit(core(word)) && digits(word) > 1,
        _ => true,
    };
    if text.contains("-----BEGIN") && text.contains("PRIVATE KEY") {
        return Some(Secret::PrivateKey);
    }
    let words = || text.split_whitespace();
    if words().any(|word| is_token(word) && in_use(Secret::Token, word)) {
        Some(Secret::Token)
    } else if names_a_secret(text, value_in_message) {
        Some(Secret::Named)
    } else if is_card(text) {
        Some(Secret::Card)
    } else {
        words()
            .any(|word| looks_random(word) && in_use(Secret::Random, word))
            .then_some(Secret::Random)
    }
}

/// Whether what the query of an address calls a key is too short for one. Not if the address has a
/// password in it.
fn is_short_query(word: &str) -> bool {
    const LEAST: usize = 8;
    let (place, query) = word.split_once('?').unwrap_or((word, ""));
    !in_address(place)
        && query.split(['&', '#']).all(|pair| {
            let value = pair.split_once('=').map_or("", |(_, value)| value);
            value.len() < LEAST || !in_address(&format!("?{pair}"))
        })
}

/// [`value_follows`] for [`secret_in_message`], after the secret word `name`.
fn value_in_message(name: &str, rest: &[&str]) -> bool {
    const LEAST_WORD: usize = 5;
    let shortest = match name {
        "cvv" | "cvc" => 3,
        "bearer" => 8,
        _ => 4,
    };
    let is_link = |word: &&&str| STRONG_LINKS.contains(*word) || STRONG_LINKS.contains(&bare(word));
    // "password - hunter2": too often what a window is called to be a link.
    let rest = rest.strip_prefix(&["-"]).unwrap_or(rest);
    let links = rest.iter().take_while(is_link).count();
    let written = rest
        .iter()
        .take(links)
        .any(|word| matches!(*word, ":" | "="));
    let Some(next) = rest.get(links) else {
        return false;
    };
    let word = bare(next);
    // A place or a variable.
    let elsewhere = next.starts_with(['/', '~', '$', '<']);
    if word.is_empty() || elsewhere || NOT_VALUES.contains(&word) {
        return false;
    }
    let last = rest.len() == links.saturating_add(1);
    if links > 0 && !last && PHRASES.contains(&name) {
        return true;
    }
    if STATES.contains(&word) {
        return false;
    }
    let long = word.len() >= shortest;
    let has_digit = long && word.chars().any(|c| c.is_ascii_digit());
    let is_sign = |c: char| !c.is_alphanumeric() && !matches!(c, '-' | '/' | '\'' | '’');
    let has_sign = long && word.chars().any(is_sign);
    let ends = last || next.ends_with([',', '.', ';', '!']);
    written
        || (has_digit && (links > 0 || name == "bearer" || !NEED_LINK.contains(&name)))
        || (links > 0 && (has_sign || (ends && word.len() >= LEAST_WORD)))
}

/// The part of `word` between any quotes, brackets and sentence punctuation around it.
fn core(word: &str) -> &str {
    word.trim_matches(|c: char| !(c.is_alphanumeric() || matches!(c, '_' | '-' | '+' | '/')))
}

fn is_token(word: &str) -> bool {
    let word = core(word);
    let is_key_char = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.');
    let prefixed = TOKEN_PREFIXES.iter().any(|(prefix, least)| {
        word.strip_prefix(prefix)
            .is_some_and(|rest| rest.len() >= *least && rest.chars().all(is_key_char))
    });
    // A JSON Web Token: three base64url parts, the first two starting as `{"` encodes.
    let mut parts = word.split('.');
    let jwt = matches!(
        (parts.next(), parts.next(), parts.next()),
        (Some(head), Some(body), Some(_))
            if head.starts_with("eyJ") && body.starts_with("eyJ") && word.len() >= 30
    );
    prefixed || jwt || in_address(word)
}

/// Whether `word` is an address that carries a credential: `scheme://user:password@host`,
/// or a query value named like one (`?token=...`, `&key=...`).
fn in_address(word: &str) -> bool {
    let userinfo = word.split_once("://").is_some_and(|(_, rest)| {
        let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
        authority
            .rsplit_once('@')
            .and_then(|(user, _)| user.split_once(':'))
            .is_some_and(|(_, password)| !password.is_empty())
    });
    let lower = word.to_lowercase();
    let query = lower.contains(['?', '&', '#'])
        && QUERY_KEYS.iter().any(|key| {
            lower.match_indices(key).any(|(at, _)| {
                let value = lower
                    .get(at.saturating_add(key.len())..)
                    .unwrap_or_default();
                value.chars().next().is_some_and(|c| c != '&' && c != '#')
            })
        });
    userinfo || query
}

/// Whether `text` has a secret word followed (after at most one linking word) by something
/// that reads as its value, which `follows` says of the secret word and the words after it.
fn names_a_secret(text: &str, follows: impl Fn(&str, &[&str]) -> bool) -> bool {
    let lower = text.to_lowercase();
    // `api_key`, `api-key` and `apikey` all become `api key`; `=` and `:` become words.
    let spaced: String = lower
        .chars()
        .flat_map(|c| match c {
            '_' => vec![' '],
            '=' | ':' => vec![' ', c, ' '],
            c => vec![c],
        })
        .collect();
    let spaced = spaced
        .replace("apikey", "api key")
        .replace("api-key", "api key")
        .replace("pass word", "password")
        .replace("pass phrase", "passphrase");
    let words: Vec<&str> = spaced.split_whitespace().collect();
    SECRET_WORDS.iter().any(|secret| {
        let name: Vec<&str> = secret.split(' ').collect();
        (0..words.len()).any(|at| {
            let here = words.iter().skip(at);
            let is_part = |word: &str, part: &str| {
                let more = bare(word).strip_prefix(part);
                more.is_some_and(|more| matches!(more, "" | "s" | "'s" | "’s"))
            };
            let set = words.get(at.saturating_add(1));
            let setting = SETTING_ENDS.contains(secret)
                && here
                    .clone()
                    .next()
                    .is_some_and(|word| word.ends_with(secret))
                && set.is_some_and(|sign| matches!(*sign, "=" | ":"));
            let named = setting
                || here
                    .clone()
                    .zip(&name)
                    .filter(|(word, part)| is_part(word, part))
                    .count()
                    == name.len();
            let rest = words
                .get(at.saturating_add(name.len())..)
                .unwrap_or_default();
            let follows = |rest: &[&str]| follows(secret, rest);
            named && (follows(rest) || value_follows_later(rest, follows))
        })
    })
}

/// `word` without the punctuation around it.
fn bare(word: &str) -> &str {
    word.trim_matches(|c: char| !c.is_alphanumeric())
}

/// Whether the words after a secret word start with a value: optionally one of [`LINKS`],
/// then a word that is not one of [`NOT_VALUES`]. A value needs a link before it unless it
/// has a digit or symbol in it ("pin 4821"), so "password manager" is not a value.
fn value_follows(rest: &[&str]) -> bool {
    let mut rest = rest.iter();
    let Some(mut next) = rest.next().copied() else {
        return false;
    };
    let mut linked = false;
    while LINKS.contains(&next) || LINKS.contains(&bare(next)) {
        linked = true;
        match rest.next() {
            Some(word) => next = *word,
            None => return false,
        }
    }
    let word = bare(next);
    if word.is_empty() || NOT_VALUES.contains(&word) {
        return false;
    }
    linked || word.chars().any(|c| !c.is_alphabetic())
}

/// "the password **for the router is** tulip42": after the secret word comes one of
/// [`FOR_WORDS`], then within [`MAX_BETWEEN`] words one of [`STRONG_LINKS`] and a value.
fn value_follows_later(rest: &[&str], follows: impl Fn(&[&str]) -> bool) -> bool {
    if !rest
        .first()
        .is_some_and(|word| FOR_WORDS.contains(&bare(word)))
    {
        return false;
    }
    (1..=MAX_BETWEEN).any(|at| {
        rest.get(at)
            .is_some_and(|word| STRONG_LINKS.contains(word) || STRONG_LINKS.contains(&bare(word)))
            && follows(rest.get(at..).unwrap_or_default())
    })
}

fn looks_random(word: &str) -> bool {
    let word = core(word);
    let chars = word.chars().count();
    // As long as a secret key of AWS, which may have slashes in it.
    let is_aws = chars == 40
        && !word.starts_with('/')
        && word.chars().filter(char::is_ascii_digit).count() > 1;
    if word.contains('/') && !word.contains('+') && !is_aws {
        // A path or an address, not a key.
        return false;
    }
    if chars >= 32 && word.chars().all(|c| c.is_ascii_hexdigit()) {
        return true;
    }
    let base64 = |c: char| c.is_ascii_alphanumeric() || matches!(c, '+' | '/' | '_' | '-' | '=');
    chars >= 24
        && word.chars().all(base64)
        && word.chars().any(|c| c.is_ascii_lowercase())
        && word.chars().any(|c| c.is_ascii_uppercase())
        && word.chars().any(|c| c.is_ascii_digit())
}

/// Whether `text` holds a run of 13 to 19 digits (spaces and dashes allowed between them)
/// that passes the Luhn check, as payment card numbers do.
fn is_card(text: &str) -> bool {
    let mut run: Vec<u32> = Vec::new();
    let mut found = false;
    let mut close = |run: &mut Vec<u32>| {
        found |= (13..=19).contains(&run.len()) && luhn(run);
        run.clear();
    };
    let mut gap = false;
    for c in text.chars() {
        if let Some(digit) = c.to_digit(10) {
            run.push(digit);
            gap = false;
        } else if matches!(c, ' ' | '-') && !gap && !run.is_empty() {
            gap = true;
        } else {
            close(&mut run);
            gap = false;
        }
    }
    close(&mut run);
    found
}

fn luhn(digits: &[u32]) -> bool {
    let sum: u32 = digits
        .iter()
        .rev()
        .enumerate()
        .map(|(at, digit)| {
            if at % 2 == 1 {
                let doubled = digit.saturating_mul(2);
                if doubled > 9 {
                    doubled.saturating_sub(9)
                } else {
                    doubled
                }
            } else {
                *digit
            }
        })
        .sum();
    sum.is_multiple_of(10) && digits.iter().any(|d| *d != 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_people_ask_a_desktop_is_no_secret() {
        for text in [
            "pin to workspace 2",
            "pin 3 windows side by side",
            "the pin of the chip is bent",
            "what's the key combination to close a window",
            "what is the combination of keys for a screenshot",
            "login to github in the browser",
            "my login is broken after the update",
            "my password is being rejected by sudo",
            "the token is invalid, what now",
            "tokens are 4 chars on average",
            "my api key is broken",
            "why is pwd = /home/me in this script",
            "pass 2 arguments to the script",
            "the secret to good tiling is gaps",
            "revert commit 3a1a124c7bbdea920eb6a6e487ad59b374aa4800",
            "rename WaylandHeadlessCompositor2Test to something shorter",
            "set npm_config_legacy_peer_deps to true",
            "open https://maps.example.com/maps?q=cafe&key=abc",
            "login - GitHub",
            "Reset password - Browser",
            "API Keys - Example Platform",
            "my token for the build is in the env file",
            "how do I change my password?",
            "the passphrase is wrong",
            "the bearer of this note",
            "my token is valid, so why does it fail",
            "is the password's length enough",
        ] {
            assert_eq!(secret_in_message(text), None, "{text}");
        }
    }

    #[test]
    fn a_secret_in_a_message_is_found() {
        for (text, kind) in [
            ("my wifi password is hunter2", Secret::Named),
            ("the password is swordfish", Secret::Named),
            ("the password for the router is tulip42", Secret::Named),
            ("my PIN is 4821", Secret::Named),
            ("bank pin 4821", Secret::Named),
            ("\"password\": \"hunter\"", Secret::Named),
            (
                "export AWS_SECRET_ACCESS_KEY=wJalrXUtnFEMI/K7MDENG",
                Secret::Named,
            ),
            ("mysql --password=tulip", Secret::Named),
            (
                "use ghp_16C7e42F292c6912E7710c838347Ae178B4a",
                Secret::Token,
            ),
            ("https://me:tulip@example.com/x", Secret::Token),
            ("https://example.com/?token=abcdefgh1", Secret::Token),
            ("aB3dE5gH7jK9mN1pQ3sT5vW7", Secret::Random),
            ("4111 1111 1111 1111", Secret::Card),
            ("Authorization: Bearer abcd1234efgh", Secret::Named),
            (
                "use wJalrXUtnFEMI/K7MDENG/bPxRfiCY1XAMPLEKEY",
                Secret::Random,
            ),
            (
                "use wJalrXUtnFEMIaK7MDENGbbPxRfiCY1XAMPLEKEY",
                Secret::Random,
            ),
            ("the cvv is 123", Secret::Named),
            ("my password is swordfish, please log in", Secret::Named),
            ("my password is tulip", Secret::Named),
            ("my password is tu!ip and it works", Secret::Named),
            ("my seed phrase is abandon ability able", Secret::Named),
            ("the passphrase is correct horse battery", Secret::Named),
            ("PGPASSWORD=tulip psql", Secret::Named),
            ("DBPASSWORD: tulip", Secret::Named),
            ("password - hunter2", Secret::Named),
            ("my password's hunter2", Secret::Named),
            (
                "https://example.com/back#access_token=abcdefgh1",
                Secret::Token,
            ),
        ] {
            assert_eq!(secret_in_message(text), Some(kind), "{text}");
        }
    }

    #[test]
    fn obvious_secrets_are_recognised() {
        let cases = [
            ("my wifi password is hunter2", Secret::Named),
            ("Password: correct-horse", Secret::Named),
            ("the router passwd = admin123", Secret::Named),
            ("my PIN is 4821", Secret::Named),
            ("bank pin 4821", Secret::Named),
            ("API_KEY=abc123def", Secret::Named),
            ("my apikey is zzz9", Secret::Named),
            ("the passphrase was open sesame", Secret::Named),
            ("github token: abc", Secret::Named),
            ("my passwords are tulip and rose", Secret::Named),
            ("recovery code 1234-5678", Secret::Named),
            ("the password for the router is tulip42", Secret::Named),
            ("my password for gmail is hunter2", Secret::Named),
            ("the password to my laptop is correct-horse", Secret::Named),
            ("my pw is hunter2", Secret::Named),
            ("my pass is hunter2", Secret::Named),
            ("my passkey is hunter2", Secret::Named),
            ("gmail login: zach / hunter2", Secret::Named),
            ("credentials: admin/hunter2", Secret::Named),
            ("the door code is 4821", Secret::Named),
            ("alarm code is 9917", Secret::Named),
            ("gate code 77#", Secret::Named),
            ("garage code 4821#", Secret::Named),
            ("safe combination is 12-34-56", Secret::Named),
            ("send Authorization: Bearer abcd1234efgh", Secret::Named),
            (
                "postgres://admin:hunter2@db.example:5432/prod",
                Secret::Token,
            ),
            (
                "see https://example.com/api?token=abcd1234&x=1",
                Secret::Token,
            ),
            ("https://example.com/hook?x=1&key=abcd", Secret::Token),
            ("https://example.com/hook?client_secret=abcd", Secret::Token),
            (
                "use ghp_abcdefghijklmnopqrstuvwxyz0123456789 for pushes",
                Secret::Token,
            ),
            ("key 'sk-ant-api03-abcdefghijklmnop'.", Secret::Token),
            ("AKIAIOSFODNN7EXAMPLE", Secret::Token),
            ("xoxb-1234567890-abcdefghij", Secret::Token),
            (
                "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0In0.c2lnbmF0dXJl",
                Secret::Token,
            ),
            (
                "-----BEGIN OPENSSH PRIVATE KEY----- b3Blbn",
                Secret::PrivateKey,
            ),
            ("card 4111 1111 1111 1111 exp 12/29", Secret::Card),
            ("4111-1111-1111-1111", Secret::Card),
            ("it is dGhpcyBpcyBhIHNlY3JldCBrZXkgMTIz", Secret::Random),
            ("d41d8cd98f00b204e9800998ecf8427e", Secret::Random),
        ];
        for (text, kind) in cases {
            assert_eq!(looks_like_secret(text), Some(kind), "{text}");
        }
    }

    #[test]
    fn ordinary_notes_are_not_secrets() {
        for text in [
            "I prefer dark wallpapers",
            "I keep my passwords in KeePassXC",
            "my password manager is Bitwarden",
            "never ask me for a password",
            "the password is in my keyring",
            "the password for the wifi is in my notebook",
            "the password for the router label has worn off",
            "ask before using my login",
            "docs are at https://user@example.org/path?page=2&sort=name",
            "the site is https://example.org:8443/a?tokens=&x=1",
            "open https://example.org/search?q=door+code",
            "remind me to rotate the API key every March",
            "my token ring network is a joke",
            "pin the terminal to tag 2",
            "my projects live in /home/me/Projects/TrellisDesktop/crates/trellis-ai",
            "docs are at https://example.org/Some/Long/Path/With9Digits/AndMore",
            "my phone number is 555 0100",
            "born 1988-04-12, order 1234567890123",
            "TrellisDesktop is my Wayland desktop",
            "commit 569110d fixed the border",
            "",
        ] {
            assert_eq!(looks_like_secret(text), None, "{text}");
        }
    }

    #[test]
    fn the_edges_of_each_rule() {
        // One character short of a token, of random-looking, of a card.
        assert_eq!(looks_like_secret("ghp_abcdefghijklmnopqrs"), None);
        assert_eq!(
            looks_like_secret("ghp_abcdefghijklmnopqrst"),
            Some(Secret::Token)
        );
        assert_eq!(looks_like_secret("aB3aB3aB3aB3aB3aB3aB3aB"), None);
        assert_eq!(
            looks_like_secret("aB3aB3aB3aB3aB3aB3aB3aB3"),
            Some(Secret::Random)
        );
        assert_eq!(
            looks_like_secret("abcdefabcdefabcdefabcdefabcdefa"),
            None,
            "31 hex"
        );
        assert_eq!(looks_like_secret("411111111111"), None, "12 digits");
        assert_eq!(looks_like_secret("4111111111111112"), None, "fails Luhn");
        assert_eq!(looks_like_secret("0000000000000000"), None);
        assert!(luhn(&[4, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1]));
        // The kind never repeats the text.
        assert_eq!(
            Secret::Named.to_string(),
            "a password, PIN or key written out"
        );
    }
}
