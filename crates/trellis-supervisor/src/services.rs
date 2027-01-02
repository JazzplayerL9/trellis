//! Reads which services have failed, and the end of the log of one of them, for a system report.
//! See [`trellis_proto::system_report`] for who gets it and when.
//!
//! # Research (Rule #0); see `ATTRIBUTION.md`
//! `systemctl --failed` and Cockpit's page of services go from the failed units to the log of one.
//! So does this. They show the lines as they are; what goes to a model is masked first ([`Masks`]).
//!
//! `systemctl show` and `journalctl --output=json` are made to be read by programs; both come with
//! `systemd`. They run as the user, who sees of the system's log what the system lets them see.

use std::ffi::OsStr;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use chrono::{DateTime, Local};
use serde_json::Value;
use trellis_proto::private_windows::is_private_process;
use trellis_proto::system_report::{MAX_LINE_BYTES, MAX_LINES};

use crate::masks::Masks;
use crate::report::{Reading, time};

/// Longest either program may take.
const PATIENCE: Duration = Duration::from_secs(5);

/// Most services listed.
const MOST: usize = MAX_LINES - 1;

/// Lines of a log that are read. More than are shown, as some may be left out.
const READ: &str = "60";

/// Most characters of a line that are looked at; fewer are shown.
const LOOKED_AT: usize = 400;

/// Mounts that every system has. The names of others are those of folders and drives.
const USUAL_MOUNTS: [&str; 8] = [
    "-", "boot", "boot-efi", "efi", "home", "tmp", "var", "var-log",
];

/// Most lines of a log that are shown: the first line says what they are, the last how many were
/// left out.
const MOST_LINES: usize = MAX_LINES - 2;

/// A service that failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Service {
    /// What `systemd` calls it.
    unit: String,
    /// Whether the user's `systemd` runs it, rather than the system's.
    users: bool,
    /// What the AI and the user were told it is called.
    shown: String,
}

/// The programs that tell about services.
#[derive(Debug, Clone)]
pub struct ServiceReader {
    systemctl: PathBuf,
    journalctl: PathBuf,
}

impl Default for ServiceReader {
    fn default() -> Self {
        Self::new("/usr/bin/systemctl", "/usr/bin/journalctl")
    }
}

/// What `systemctl show` says of one.
#[derive(Debug, Default)]
struct Failed {
    unit: String,
    why: String,
    status: String,
    /// Seconds since 1970.
    at: u64,
}

impl ServiceReader {
    /// Asks these programs.
    #[must_use]
    pub fn new(systemctl: impl Into<PathBuf>, journalctl: impl Into<PathBuf>) -> Self {
        Self {
            systemctl: systemctl.into(),
            journalctl: journalctl.into(),
        }
    }

    /// The services that have failed, the newest first. No lines if they cannot be told.
    pub async fn failed(&self, private: &[String]) -> Reading {
        let masks = Masks::here(private);
        let (system, users) = tokio::join!(self.failed_of(false), self.failed_of(true));
        if system.is_none() && users.is_none() {
            return Reading::default();
        }
        let of = |all: Option<Vec<Failed>>, users| {
            all.into_iter().flatten().map(move |one| (one, users))
        };
        let mut all: Vec<_> = of(system, false).chain(of(users, true)).collect();
        all.retain(|(one, _)| !is_private_process(&one.unit, private));
        all.sort_by_key(|(one, _)| std::cmp::Reverse(one.at));
        let now = SystemTime::now().duration_since(UNIX_EPOCH);
        list(&all, now.unwrap_or_default().as_secs(), &masks)
    }

    async fn failed_of(&self, users: bool) -> Option<Vec<Failed>> {
        let mut arguments = vec!["show", "*", "--state=failed", "--timestamp=unix"];
        arguments.push("--property=Id,Result,ExecMainStatus,InactiveEnterTimestamp");
        if users {
            arguments.push("--user");
        }
        let text = run(&self.systemctl, &arguments).await?;
        Some(text.split("\n\n").filter_map(failed).collect())
    }

    /// The end of the log of `service`. No lines if it cannot be read.
    pub async fn log(&self, service: &Service, private: &[String]) -> Reading {
        let unit = if service.users {
            format!("--user-unit={}", service.unit)
        } else {
            format!("--unit={}", service.unit)
        };
        let mut arguments = vec!["--lines", READ, "--output=json", "--no-pager", "--quiet"];
        arguments.extend(["--output-fields=MESSAGE,SYSLOG_IDENTIFIER,_COMM", &unit]);
        let Some(text) = run(&self.journalctl, &arguments).await else {
            return Reading::default();
        };
        Reading {
            lines: excerpt(&text, service, &Masks::here(private)),
            ..Reading::default()
        }
    }
}

/// What `program` prints, or `None` if it fails or takes too long.
pub(crate) async fn run(
    program: &PathBuf,
    arguments: &[impl AsRef<OsStr> + Sync],
) -> Option<String> {
    let output = tokio::process::Command::new(program)
        .args(arguments)
        .env("LC_ALL", "C")
        .env("SYSTEMD_COLORS", "0")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .output();
    let output = tokio::time::timeout(PATIENCE, output).await.ok()?.ok()?;
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    output.status.success().then_some(text)
}

fn failed(block: &str) -> Option<Failed> {
    let mut one = Failed::default();
    for (key, value) in block.lines().filter_map(|line| line.split_once('=')) {
        match key {
            "Id" => value.clone_into(&mut one.unit),
            "Result" => value.clone_into(&mut one.why),
            "ExecMainStatus" => value.clone_into(&mut one.status),
            "InactiveEnterTimestamp" => {
                one.at = value.trim_start_matches('@').parse().unwrap_or_default();
            }
            _ => {}
        }
    }
    // It becomes an argument; `systemd` allows no others in a name.
    let fits = |b: u8| b.is_ascii_alphanumeric() || b":-_.\\@".contains(&b);
    (!one.unit.is_empty() && one.unit.bytes().all(fits)).then_some(one)
}

/// The list of `all`, each a service and whether it is the user's, as it is at the time `now`.
fn list(all: &[(Failed, bool)], now: u64, masks: &Masks) -> Reading {
    if all.is_empty() {
        return Reading {
            lines: vec!["No service has failed".to_owned()],
            ..Reading::default()
        };
    }
    // Several of one template are one to the user; what tells them apart may be personal.
    let mut kinds: Vec<(String, &Failed, bool, usize)> = Vec::new();
    for (one, users) in all {
        let name = match (one.unit.split_once('@'), one.unit.rsplit_once('.')) {
            (Some((name, _)), Some((_, kind))) => format!("{name}@.{kind}"),
            _ => one.unit.clone(),
        };
        // Names of private programs stand anywhere in it: app-org.keepassxc.KeePassXC@autostart.
        let Some(name) = shown_name(&name, masks) else {
            continue;
        };
        let known = kinds
            .iter_mut()
            .find(|(other, _, of_user, _)| *other == name && of_user == users);
        match known {
            Some((.., count)) => *count += 1,
            None => kinds.push((name, one, *users, 1)),
        }
    }
    if kinds.is_empty() {
        return Reading {
            lines: vec!["No service that can be told has failed".to_owned()],
            ..Reading::default()
        };
    }
    let mut reading = Reading::default();
    let more = kinds.len().saturating_sub(MOST);
    for (number, (name, one, users, count)) in kinds.iter().take(MOST).enumerate() {
        let shown = short(name, MAX_LINE_BYTES / 2);
        let times = match count {
            1 => String::new(),
            _ => format!(", {count} of them"),
        };
        let status = match one.status.as_str() {
            "" | "0" => String::new(),
            status => format!(" {status}"),
        };
        let ago = time(now.saturating_sub(one.at));
        reading.lines.push(format!(
            "{}: {shown}{times}: {}{status}, {ago} ago",
            number + 1,
            one.why
        ));
        reading.services.push(Service {
            unit: one.unit.clone(),
            users: *users,
            shown,
        });
    }
    if more > 0 {
        reading.lines.push(format!("... and {more} more"));
    }
    reading
}

/// What the unit `name` is called on the card. `None` if nothing may be told of it.
fn shown_name(name: &str, masks: &Masks) -> Option<String> {
    let masked = masks.mask(name)?;
    let (what, kind) = name.rsplit_once('.')?;
    let of_disks = matches!(kind, "mount" | "automount" | "swap" | "device");
    if of_disks && !USUAL_MOUNTS.contains(&what) {
        return Some(format!("<a {kind}>"));
    }
    Some(masked)
}

/// Whether the program that wrote `entry` is a private one.
fn is_of_private(entry: &Value, masks: &Masks) -> bool {
    ["SYSLOG_IDENTIFIER", "_COMM"].iter().any(|field| {
        let name = entry.get(field).and_then(Value::as_str);
        name.is_some_and(|name| masks.is_private(name))
    })
}

/// The card's lines from what `journalctl` printed of `service`.
fn excerpt(json: &str, service: &Service, masks: &Masks) -> Vec<String> {
    let shown = &service.shown;
    let mut lines: Vec<String> = Vec::new();
    let mut left_out = 0_usize;
    let mut last: Option<(String, usize)> = None;
    // A key that is printed line by line makes as many entries.
    let mut in_key = false;
    for entry in json.lines() {
        let Ok(entry) = serde_json::from_str::<Value>(entry) else {
            continue;
        };
        let at = clock(&entry);
        let Some(message) = message(&entry) else {
            left_out += 1;
            continue;
        };
        // systemd begins its lines with the whole name, also where the list has only a part.
        let message = message.replace(&service.unit, shown);
        let (begins, ends) = (message.contains("-----BEGIN"), message.contains("-----END"));
        if ends && !begins && !in_key {
            // It began before what was read.
            left_out += lines.len();
            lines.clear();
            last = None;
        }
        let of_key = in_key || begins || ends;
        in_key = (in_key || begins) && !ends;
        // A secret can go over several lines.
        let whole = message.replace('\n', " ");
        if of_key || is_of_private(&entry, masks) || masks.must_stay(&whole) {
            left_out += 1;
            continue;
        }
        for line in message.lines().map(str::trim).filter(|l| !l.is_empty()) {
            let line: String = line.chars().take(LOOKED_AT).collect();
            let Some(line) = masks.mask(&line) else {
                left_out += 1;
                continue;
            };
            match &mut last {
                Some((before, count)) if *before == line => {
                    *count += 1;
                    lines.pop();
                    let times = format!(" ({count} times)");
                    let room = MAX_LINE_BYTES.saturating_sub(at.len() + 1 + times.len());
                    lines.push(format!("{at} {}{times}", short(&line, room)));
                }
                _ => {
                    let room = MAX_LINE_BYTES.saturating_sub(at.len() + 1);
                    lines.push(format!("{at} {}", short(&line, room)));
                    last = Some((line, 1));
                }
            }
        }
    }
    lines.drain(..lines.len().saturating_sub(MOST_LINES));
    let mut all = vec![if lines.is_empty() {
        format!("{shown} has nothing in its log that can be told")
    } else {
        format!("The end of the log of {shown}:")
    }];
    all.append(&mut lines);
    if left_out > 0 {
        all.push(format!(
            "({left_out} left out: they may have a secret in them, or are about a private program)"
        ));
    }
    all
}

/// `text` in printable ASCII and at most `room` bytes. No row of spaces stays: on the card the rest
/// could look like a line of its own.
pub(crate) fn short(text: &str, room: usize) -> String {
    let fits = |c: char| if matches!(c, ' '..='~') { c } else { '?' };
    let text: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let text: String = text.chars().map(fits).collect();
    if text.len() <= room {
        return text.trim_end().to_owned();
    }
    let kept: String = text.chars().take(room.saturating_sub(3)).collect();
    format!("{kept}...")
}

/// What an entry says. Text that is not UTF-8 or has control characters comes as numbers; text
/// that is too long does not come.
fn message(entry: &Value) -> Option<String> {
    match entry.get("MESSAGE")? {
        Value::String(text) => Some(text.clone()),
        Value::Array(bytes) => {
            let bytes = bytes.iter().map(|b| u8::try_from(b.as_u64()?).ok());
            let bytes: Option<Vec<u8>> = bytes.collect();
            Some(String::from_utf8_lossy(&bytes?).into_owned())
        }
        _ => None,
    }
}

/// When an entry was written, as the user's clock shows it.
fn clock(entry: &Value) -> String {
    entry
        .get("__REALTIME_TIMESTAMP")
        .and_then(Value::as_str)
        .and_then(|micros| micros.parse().ok())
        .and_then(DateTime::from_timestamp_micros)
        .map_or_else(
            || "--:--:--".to_owned(),
            |at| at.with_timezone(&Local).format("%H:%M:%S").to_string(),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHOW: &str = "Id=dump@1-77.service\nResult=timeout\nExecMainStatus=15\n\
                        InactiveEnterTimestamp=@900\n\n\
                        Id=dump@2-78.service\nResult=timeout\nExecMainStatus=15\n\
                        InactiveEnterTimestamp=@800\n\n\
                        Id=mail.service\nResult=exit-code\nExecMainStatus=1\n\
                        InactiveEnterTimestamp=@400\n\n\
                        Id=--version x.service\nResult=exit-code\n";

    fn named(unit: &str) -> Service {
        Service {
            unit: unit.to_owned(),
            users: false,
            shown: unit.to_owned(),
        }
    }

    #[test]
    fn the_list_has_numbers_and_one_line_for_each_kind() {
        let all: Vec<_> = SHOW.split("\n\n").filter_map(failed).collect();
        assert_eq!(all.len(), 3, "a name that is none is left out");
        let all: Vec<_> = all.into_iter().map(|one| (one, false)).collect();
        let reading = list(&all, 1000, &Masks::default());
        assert_eq!(
            reading.lines,
            [
                "1: dump@.service, 2 of them: timeout 15, 1 minutes ago".to_owned(),
                "2: mail.service: exit-code 1, 10 minutes ago".to_owned(),
            ]
        );
        let units: Vec<_> = reading.services.iter().map(|s| s.unit.as_str()).collect();
        assert_eq!(
            units,
            ["dump@1-77.service", "mail.service"],
            "the newest of a kind"
        );
        let none = list(&[], 1000, &Masks::default());
        assert_eq!(none.lines, ["No service has failed"]);
    }

    #[test]
    fn no_log_of_a_private_program_can_be_asked_for() {
        let listed = |unit: &str| {
            let unit = failed(&format!("Id={unit}\nResult=exit-code\n"));
            let all: Vec<_> = unit.into_iter().map(|one| (one, true)).collect();
            list(&all, 1000, &Masks::default())
        };
        for unit in [
            "app-org.keepassxc.KeePassXC@autostart.service",
            "app-flatpak-org.keepassxc.KeePassXC-4242.scope",
            "app-bitwarden-9f3c.scope",
            "dbus-:1.2-org.freedesktop.secrets@0.service",
        ] {
            let reading = listed(unit);
            assert!(reading.services.is_empty(), "{unit}: {reading:?}");
            assert_eq!(reading.lines, ["No service that can be told has failed"]);
        }
        let reading = listed(r"run-media-robin-Tax\x20Backup.mount");
        assert!(
            reading
                .lines
                .iter()
                .all(|line| line.starts_with("1: <a mount>: ")),
            "{reading:?}"
        );
        let mount = Service {
            shown: "<a mount>".to_owned(),
            ..named(r"run-media-robin-Tax\x20Backup.mount")
        };
        let entry = serde_json::json!({ "MESSAGE": format!("{}: Failed.", mount.unit) });
        let lines = excerpt(&entry.to_string(), &mount, &Masks::default()).join("\n");
        assert!(lines.ends_with("<a mount>: Failed."), "{lines}");
        let entry = r#"{"MESSAGE":"Entry 'Bank' was modified","_COMM":"keepassxc"}"#;
        let lines = excerpt(entry, &named("sync.service"), &Masks::default());
        assert!(!lines.join("\n").contains("Bank"), "{lines:?}");
    }

    #[test]
    fn a_key_printed_line_by_line_is_left_out_to_its_end() {
        let told = |messages: &[&str]| {
            let log = messages.iter();
            let log = log.map(|text| serde_json::json!({ "MESSAGE": text }).to_string());
            let log: Vec<String> = log.collect();
            excerpt(&log.join("\n"), &named("x.service"), &Masks::default()).join("\n")
        };
        let text = told(&[
            "one",
            "-----BEGIN KEY-----",
            "short",
            "-----END KEY-----",
            "two",
        ]);
        assert!(
            text.contains("one") && text.contains("two") && !text.contains("short"),
            "{text}"
        );
        let text = told(&["short", "-----END KEY-----", "two"]);
        assert!(text.contains("two") && !text.contains("short"), "{text}");
        let text = told(&["a        b"]);
        assert!(text.ends_with("a b"), "{text}");
    }

    #[test]
    fn the_end_of_a_log_fits_on_the_card() {
        let entry = |text: &str| {
            serde_json::json!({ "MESSAGE": text, "__REALTIME_TIMESTAMP": "1000000" }).to_string()
        };
        let mut log: Vec<String> = (0..40).map(|n| entry(&format!("line {n}"))).collect();
        log.push(entry("password: hunter2"));
        log.push(entry(
            "-----BEGIN PRIVATE KEY-----\nabc\n-----END PRIVATE KEY-----",
        ));
        log.push(entry(&"x y ".repeat(200)));
        log.push(entry("again"));
        log.push(entry("again"));
        log.push(r#"{"MESSAGE":[104,105,27],"__REALTIME_TIMESTAMP":"1000000"}"#.to_owned());
        log.push(r#"{"MESSAGE":null}"#.to_owned());
        let lines = excerpt(&log.join("\n"), &named("mail.service"), &Masks::default());
        assert_eq!(lines.len(), MAX_LINES);
        assert!(lines.iter().all(|line| line.len() <= MAX_LINE_BYTES));
        let text = lines.join("\n");
        for part in [
            "log of mail.service",
            "line 39",
            "again (2 times)",
            "hi?",
            "(3 left out",
        ] {
            assert!(text.contains(part), "{part} in {text}");
        }
        for part in ["hunter2", "PRIVATE", "abc", "line 3\n"] {
            assert!(!text.contains(part), "{part} in {text}");
        }
        let empty = excerpt("", &named("mail.service"), &Masks::default());
        assert_eq!(empty.len(), 1);
    }
}
