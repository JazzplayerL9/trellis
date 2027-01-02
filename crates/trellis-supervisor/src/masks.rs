//! Takes what is personal out of lines of a log, before the user is shown what the AI would get.
//!
//! What is left out or replaced is a guess by shape, and the user reads the result. So this is a
//! help against oversights, not a guarantee.
//!
//! | Found | Becomes |
//! | :--- | :--- |
//! | A secret ([`looks_like_secret`]), the name of a wireless network, anything of a private program ([`is_private_process`]) | the whole line is left out |
//! | Files in a home folder or on a drive | `~/...` |
//! | Web, mail, network and hardware addresses, names of computers on the internet | `<address>` |
//! | Names of the people with an account here, and of this computer | `<name>` |
//! | Serial numbers and other long ids | `<id>` |
//!
//! # Research (Rule #0); see `ATTRIBUTION.md`
//! `sos` of Red Hat cleans the logs that go to its support (`sos report --clean`, GPL-2.0): a parser
//! each for addresses, names of computers and accounts, which also finds them inside a word. Taken
//! from it: what to look for, and that names come from the system's own list of accounts. Instead of
//! one placeholder for all it gives each address one of its own, so that a log stays readable; here
//! a few lines are read by the user before they go, and a number for each would say more about the
//! network. No code was copied.

use std::net::IpAddr;
use std::path::Path;

use trellis_proto::private_windows::is_private_process;
use trellis_proto::secrets::{Secret, looks_like_secret};

/// Where the files of people are.
const PERSONAL_FOLDERS: [&str; 6] = ["~/", "/home/", "/root/", "/run/media/", "/media/", "/mnt/"];

/// What a path goes up to, or any other word: these come between words in a log.
const BETWEEN: &str = "\"'`()[]{}<>,;=|";

/// Last parts of names with two letters that are kinds of files rather than countries.
const KINDS_OF_FILES: [&str; 14] = [
    "cc", "db", "go", "gz", "hh", "js", "ko", "md", "pl", "py", "rs", "sh", "so", "ts",
];

/// Last parts of names of computers, apart from countries.
const NETWORKS: [&str; 26] = [
    "box",
    "corp",
    "example",
    "intranet",
    "private",
    "test",
    "app",
    "arpa",
    "biz",
    "cloud",
    "com",
    "dev",
    "edu",
    "gov",
    "home",
    "info",
    "int",
    "internal",
    "lan",
    "local",
    "localdomain",
    "mil",
    "net",
    "online",
    "org",
    "xyz",
];

/// What a line has in it that is better left out, in lower case: words for secrets, whatever comes
/// after them, and for wireless networks, whose names can be anything.
const TELLING: [&str; 16] = [
    "authorization",
    "cookie",
    "passw",
    "psk",
    "secret",
    "token",
    "credential",
    "apikey",
    "api_key",
    "ssid",
    "wifi",
    "wi-fi",
    "policy: set",
    "to network",
    "network '",
    "connection '",
];

/// After these comes the name of a computer, whatever its last part is.
const BEFORE_HOSTS: [&str; 6] = [
    "resolve ",
    "connect to ",
    "connecting to ",
    "host ",
    "server ",
    "lookup ",
];

/// Fewest characters of a line of a key: those of base64, in one piece.
const KEY_LINE: usize = 40;

/// Shortest name that is looked for: a shorter one is part of too much else.
const SHORTEST_NAME: usize = 3;

/// Fewest digits and letters of an id.
const SHORTEST_ID: usize = 12;

/// What is known about the people here.
#[derive(Debug, Clone, Default)]
pub struct Masks {
    /// Their names and that of the computer, in lower case, the longest first.
    names: Vec<String>,
    /// Home folders elsewhere than usual, each with a `/` at its end.
    homes: Vec<String>,
    /// More programs that are never named.
    private: Vec<String>,
}

impl Masks {
    /// For this computer. `private` are more programs that are never named.
    #[must_use]
    pub fn here(private: &[String]) -> Self {
        let accounts = std::fs::read_to_string("/etc/passwd").unwrap_or_default();
        let computer = rustix::system::uname();
        let computer = computer.nodename().to_string_lossy();
        let user = std::env::var("USER").unwrap_or_default();
        let home = std::env::var("HOME").unwrap_or_default();
        Self::new(&accounts, &[&computer, &user], &home, private)
    }

    /// From a file like `/etc/passwd`, more names and one more home folder.
    fn new(accounts: &str, names: &[&str], home: &str, private: &[String]) -> Self {
        let mut all: Vec<String> = names.iter().map(|name| name.to_ascii_lowercase()).collect();
        let mut homes = vec![home.to_owned()];
        for account in accounts.lines() {
            let fields: Vec<&str> = account.split(':').collect();
            let [name, _, number, _, full, home, ..] = fields.as_slice() else {
                continue;
            };
            // Those of people, by the convention of all distributions.
            if !number
                .parse()
                .is_ok_and(|n: u32| (1000..60_000).contains(&n))
            {
                continue;
            }
            all.push(name.to_ascii_lowercase());
            let words = full.split(|c: char| !c.is_alphanumeric());
            all.extend(words.map(str::to_ascii_lowercase));
            homes.push((*home).to_owned());
        }
        all.retain(|name| name.chars().count() >= SHORTEST_NAME && name != "root");
        all.sort_unstable_by_key(|name| std::cmp::Reverse(name.len()));
        all.dedup();
        homes.retain(|home| home.len() > 1 && Path::new(home).is_absolute());
        for home in &mut homes {
            let bare = home.trim_end_matches('/').len();
            home.truncate(bare);
            home.push('/');
        }
        Self {
            names: all,
            homes,
            private: private.to_vec(),
        }
    }

    /// `line` without what is personal, or `None` if it is better left out.
    #[must_use]
    pub fn mask(&self, line: &str) -> Option<String> {
        if self.must_stay(line) {
            return None;
        }
        // Other ways to write the home folder.
        let line = ["${HOME}", "$HOME", "%h"]
            .iter()
            .fold(line.to_owned(), |line, home| line.replace(home, "~"));
        let mut masked = String::with_capacity(line.len());
        let mut rest = line.as_str();
        while let Some(first) = rest.chars().next() {
            if first.is_whitespace() || BETWEEN.contains(first) {
                masked.push(first);
                rest = rest.get(first.len_utf8()..).unwrap_or_default();
                continue;
            }
            let (word, after) = self.replaced(rest, &masked);
            masked.push_str(&word);
            rest = after;
        }
        Some(masked)
    }

    /// Whether nothing of `text`, one line or several, may be told.
    #[must_use]
    pub fn must_stay(&self, text: &str) -> bool {
        let lower = text.to_ascii_lowercase();
        let of_private = |word: &str| !word.is_empty() && is_private_process(word, &self.private);
        let parts = |c: char| !(c.is_alphanumeric() || matches!(c, '-' | '_' | '.'));
        // Logs glue them to other things: `{"id":"..."}`.
        let between = |c: char| BETWEEN.contains(c) || c == ':';
        let apart: String = text
            .chars()
            .map(|c| if between(c) { ' ' } else { c })
            .collect();
        looks_like_secret(text).is_some()
            // A date and a time without what is between them look like the number of a card.
            || looks_like_secret(&apart).is_some_and(|kind| kind != Secret::Card)
            || text.split(|c: char| !is_base64(c)).any(is_key_line)
            || TELLING.iter().any(|word| lower.contains(word))
            || lower.split(parts).any(of_private)
            || lower.split(|c: char| !c.is_alphanumeric()).any(of_private)
    }

    /// Whether the program called `name` is one that nothing is told of.
    #[must_use]
    pub fn is_private(&self, name: &str) -> bool {
        is_private_process(name, &self.private)
    }

    /// What stands for the word `rest` begins with, and what comes after it. `before` is the
    /// line up to there.
    fn replaced<'a>(&self, rest: &'a str, before: &str) -> (String, &'a str) {
        let up_to = |end: fn(char) -> bool| rest.split_at(rest.find(end).unwrap_or(rest.len()));
        let (_, after_spaced) = up_to(char::is_whitespace);
        let (word, after) = up_to(|c| c.is_whitespace() || BETWEEN.contains(c));
        if let Some(at) = word.find("://") {
            // With all that is asked there, which has signs of its own in it.
            let scheme = word.get(..at).unwrap_or_default();
            let scheme = self.without_names(scheme);
            return (format!("{scheme}://<address>"), after_spaced);
        }
        let personal = PERSONAL_FOLDERS
            .into_iter()
            .chain(self.homes.iter().map(String::as_str))
            .filter_map(|folder| {
                let bare = folder.trim_end_matches('/');
                // The folder itself, too.
                word.find(folder)
                    .or_else(|| word.ends_with(bare).then(|| word.len() - bare.len()))
            })
            .min();
        if let Some(at) = personal {
            let front = self.without_names(word.get(..at).unwrap_or_default());
            // It may have spaces: the quotation mark ends it, or the colon before what went wrong,
            // or else the line.
            let quoted = before
                .chars()
                .next_back()
                .filter(|quote| matches!(quote, '"' | '\'' | '`'))
                .and_then(|quote| rest.find(quote));
            let end = quoted.or_else(|| rest.find(": "));
            let after = end.and_then(|end| rest.get(end..)).unwrap_or_default();
            return (format!("{front}~/..."), after);
        }
        let bare = word.trim_end_matches(['.', ':', '!', '?']);
        let end = word.get(bare.len()..).unwrap_or_default();
        let before = before.to_ascii_lowercase();
        let called = BEFORE_HOSTS.iter().any(|word| before.ends_with(word));
        if is_address(bare) || (called && bare.contains('.') && !bare.starts_with('/')) {
            return (format!("<address>{end}"), after);
        }
        let id = |part: &str| {
            if is_id(part) {
                "<id>".to_owned()
            } else {
                self.without_names(part)
            }
        };
        // Ids stand in names and paths, too.
        let mut masked = String::new();
        for part in bare.split_inclusive(['/', '_', '.', ':', '@', '\\', '%', '+', '#']) {
            let whole = part.trim_end_matches(['/', '_', '.', ':', '@', '\\', '%', '+', '#']);
            masked.push_str(&id(whole));
            masked.push_str(part.get(whole.len()..).unwrap_or_default());
        }
        (self.without_names(&masked) + end, after)
    }

    /// `text` with `<name>` for each name that stands there as a word of its own.
    fn without_names(&self, text: &str) -> String {
        let mut text = text.to_owned();
        for name in &self.names {
            let mut from = 0;
            loop {
                let lower = text.to_ascii_lowercase();
                let Some(found) = lower.get(from..).and_then(|rest| rest.find(name.as_str()))
                else {
                    break;
                };
                let (start, end) = (from + found, from + found + name.len());
                let joined = |c: Option<char>| c.is_some_and(char::is_alphabetic);
                let before = text.get(..start).and_then(|t| t.chars().next_back());
                let after = text.get(end..).and_then(|t| t.chars().next());
                if joined(before) || joined(after) {
                    from = end;
                } else {
                    text.replace_range(start..end, "<name>");
                    from = start + "<name>".len();
                }
            }
        }
        text
    }
}

const fn is_base64(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '+' | '/')
}

/// Whether `word` could be a line of a key: a path of that length has other signs in it.
fn is_key_line(word: &str) -> bool {
    word.len() >= KEY_LINE
        && word.bytes().any(|b| b.is_ascii_uppercase())
        && word.bytes().any(|b| b.is_ascii_lowercase())
        && word.bytes().any(|b| b.is_ascii_digit())
}

/// Whether `word` says where something is on a network, or is the number of a network device. It
/// may have more in front and behind: `tcp:192.0.2.1:80`.
fn is_address(word: &str) -> bool {
    if has_ip(word) || has_hardware_address(word) {
        return true;
    }
    if let Some((who, host)) = word.split_once('@') {
        let unit = [
            ".service", ".socket", ".slice", ".timer", ".mount", ".scope", ".target",
        ];
        if !who.is_empty() && !host.is_empty() && !unit.iter().any(|kind| host.ends_with(kind)) {
            return true;
        }
    }
    // A path has files in it, whose names end in much the same.
    let paths = if word.starts_with('/') { ':' } else { '/' };
    word.split([':', '@', paths]).any(is_host)
}

fn has_ip(word: &str) -> bool {
    // These mean the computer itself, or nobody.
    let other = |ip: IpAddr| !(ip.is_loopback() || ip.is_unspecified());
    let of_numbers = word
        .split(|c: char| !(c.is_ascii_digit() || c == '.'))
        .filter_map(|part| part.trim_matches('.').parse().ok());
    if of_numbers.map(IpAddr::V4).any(other) {
        return true;
    }
    // After the first colon at the latest, if a word comes before it.
    let bare = word.split(['/', '%']).next().unwrap_or_default();
    let starts = std::iter::once(bare).chain(bare.split_once(':').map(|(_, rest)| rest));
    starts
        .filter_map(|text| text.parse().ok())
        .map(IpAddr::V6)
        .any(other)
}

fn has_hardware_address(word: &str) -> bool {
    let hex = |part: Option<&str>| {
        part.is_some_and(|p| p.len() == 2 && p.bytes().all(|b| b.is_ascii_hexdigit()))
    };
    [':', '-', '_'].into_iter().any(|sign| {
        let parts: Vec<&str> = word.split(sign).collect();
        parts.windows(6).any(|six| {
            let [first, middle @ .., last] = six else {
                return false;
            };
            hex(first.get(first.len().saturating_sub(2)..))
                && middle.iter().all(|part| hex(Some(part)))
                && hex(last.get(..2))
        })
    })
}

/// Whether `name` is that of a computer on a network, as far as its last part tells.
fn is_host(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    let parts: Vec<&str> = name.split('.').collect();
    let [first, .., last] = parts.as_slice() else {
        return false;
    };
    let fits = |part: &&str| {
        !part.is_empty()
            && part
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    };
    let country = last.len() == 2
        && last.bytes().all(|b| b.is_ascii_alphabetic())
        && !KINDS_OF_FILES.contains(last);
    // Programs are called the other way round: org.freedesktop.systemd1.
    parts.iter().all(fits)
        && !matches!(*first, "org" | "com" | "net")
        && (country || NETWORKS.contains(last))
}

/// Whether `word` is a serial number, a UUID or the like: long, and with many digits.
fn is_id(word: &str) -> bool {
    let signs = word.bytes().filter(u8::is_ascii_alphanumeric).count();
    let digits = word.bytes().filter(u8::is_ascii_digit).count();
    signs >= SHORTEST_ID
        && digits * 3 >= signs
        && word.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn masks() -> Masks {
        let accounts = "root:x:0:0:root:/root:/bin/sh\n\
                        robin:x:1000:1000:Robin Example,,,:/data/people/robin:/bin/sh\n\
                        avahi:x:970:970:Avahi daemon:/:/usr/bin/nologin\n";
        Masks::new(
            accounts,
            &["tower", "me"],
            "",
            &["org.example.Diary".to_owned()],
        )
    }

    #[test]
    fn what_is_personal_is_replaced() {
        for (line, expected) in [
            (
                "cannot open /home/robin/Taxes/2026.ods: no such file",
                "cannot open ~/...: no such file",
            ),
            (
                "cannot open '/home/robin/My Taxes/a b.ods': gone",
                "cannot open '~/...': gone",
            ),
            (
                "open /home/robin/My Taxes/a b.ods: gone",
                "open ~/...: gone",
            ),
            (
                "2026-12-31 23:59:59,123 INFO up",
                "2026-12-31 23:59:59,123 INFO up",
            ),
            ("wlan0: carrier lost", "wlan0: carrier lost"),
            ("copy /home/robin/My Taxes to /srv/all", "copy ~/..."),
            ("open ~/Taxes/a b.ods failed", "open ~/..."),
            ("open ${HOME}/a and not $HOME", "open ~/..."),
            ("cannot resolve nas.fritz.box", "cannot resolve <address>"),
            ("connect to mail.acme.health:993", "connect to <address>"),
            ("dir=/data/people/robin, next", "dir=~/..."),
            ("home is /data/people/robin", "home is ~/..."),
            (
                "backup to /run/media/robin/Backup failed",
                "backup to ~/...",
            ),
            (
                "GET https://bank.example/a?user=5&b=[1] failed",
                "GET https://<address> failed",
            ),
            (
                "connect to 192.168.1.20:443 and fe80::1%eth0",
                "connect to <address> and <address>",
            ),
            ("[2001:db8::7]:53: refused", "[<address>]:53: refused"),
            (
                "to tcp:192.0.2.7:80, v4-198.51.100.3",
                "to <address>, <address>",
            ),
            (
                "peer tcp:fe80::7 and host:vpn.example.net:1194",
                "peer <address> and <address>",
            ),
            ("bluez dev_00_1A_7D_DA_71_13", "bluez <address>"),
            ("device 00:1A:7d:da:71:13 left", "device <address> left"),
            ("mail to robin@mail.example.org.", "mail to <address>."),
            ("vpn.company.de:1194 is silent", "<address> is silent"),
            (
                "user robin on Tower (Example)",
                "user <name> on <name> (<name>)",
            ),
            ("robin-backup started", "<name>-backup started"),
            (
                "usb: SerialNumber: 4C530001231120115142",
                "usb: SerialNumber: <id>",
            ),
            (
                "disk 3f2a9c1e-88b1-4d0e-9a51-7c1d2e3f4a5b gone",
                "disk <id> gone",
            ),
        ] {
            assert_eq!(masks().mask(line).as_deref(), Some(expected), "{line}");
        }
    }

    #[test]
    fn what_helps_stays() {
        for line in [
            "14:03:22 main.rs:20: libfoo.so.1: cannot open shared object file",
            "Failed with result 'exit-code', status=1/FAILURE",
            "org.freedesktop.systemd1 is not there",
            "listening on 127.0.0.1:8080 and ::1",
            "foo@1.service: Main process exited, code=killed",
            "/usr/lib/systemd/systemd-sleep took 1200345 us",
            "avahi and meson and robinson",
        ] {
            assert_eq!(masks().mask(line).as_deref(), Some(line), "{line}");
        }
    }

    #[test]
    fn lines_about_secrets_are_left_out() {
        for line in [
            "the password is hunter2",
            "token ghp_abcdefghijklmnopqrstuvwx",
            "Failed password for robin",
            r#"{"id":"ghp_R8kQz2LmVx9TbN4cWd7YpHs1JfGa3EuKoI5t"}"#,
            "x:ghp_R8kQz2LmVx9TbN4cWd7YpHs1JfGa3EuKoI5t sent",
            r#""refreshToken":"1//0gAbCdEfGhIjKlMnOpQrStUvWxYz0123456789""#,
            "UvImZaYMEtKJGF2VDuiBNgkWb2sRPReNbA/TkB/yOaGglfIPk5VlDPk4C47bIkprJIoekk",
            "Authorization: Basic cm9iaW46aHVudGVyMg==",
            "Set-Cookie: SID=g.a000abcdefghijklmnop; Path=/",
            "env: PGPASSWORD=hunter2",
            "psk=\"correct horse battery\"",
            "policy: set 'Our House' (wlan0) as default",
            "wlan0: associated, SSID 'Our House'",
            "keepassxc: database /x/y.kdbx opened",
            "started (keepassxc) again",
            "/usr/bin/diary: entry 5 is broken",
            "ssh-agent: identity added",
        ] {
            assert_eq!(masks().mask(line), None, "{line}");
        }
    }
}
