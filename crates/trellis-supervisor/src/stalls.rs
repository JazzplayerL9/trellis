//! What held programs up lately, for "why did it stutter just now?".
//!
//! A report of this moment does not help when the moment is over. So the supervisor remembers the
//! last few times at which programs had to wait, and which ones were busy then. The kernel wakes
//! it for that ([`trellis_machine::stalls`]); while nothing is held up, nothing runs.
//!
//! - It stays in memory: nothing is written to a disk, and it is gone with the session.
//! - Nothing is remembered in Privacy Blackout, on the lock screen, or while the AI is not
//!   allowed to ask about the system at all.
//! - Password managers are never remembered. What the user has made private since then is left out
//!   when the text is made.
//! - The AI gets it only as a report on a card ([`trellis_proto::system_report`]).
//!
//! # Research
//! `systemd-oomd` and `atop` (behaviour only): the first decides by the same figures of the
//! kernel, the second keeps what was busy at the time, which is what one wants to know later.

use std::collections::VecDeque;
use std::path::Path;
use std::time::Duration;

use tracing::{debug, info};
use trellis_machine::processes::{self, Watch};
use trellis_machine::stalls::{Alarm, Want};
use trellis_machine::{figures, pressure};
use trellis_proto::private_windows::is_private_process;

use crate::broker::SupervisorBroker;
use crate::report::{name, percent, size, time};

/// How many are remembered. Each takes up to three lines of a report.
const MOST: usize = 5;
/// Programs remembered for each.
const PROGRAMS: usize = 3;
/// Two that are less than this many seconds apart are one.
const SAME: u64 = 30;
/// How long the programs are watched after a wake.
const WATCHED: Duration = Duration::from_secs(1);
/// The pause after that: a long build must not be watched all the time.
const PAUSE: Duration = Duration::from_secs(9);

/// A time at which programs were held up. Times are seconds since the machine started.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Stall {
    began: u64,
    last: u64,
    /// Percent of the time in which something waited.
    processor: u64,
    memory: u64,
    disk: u64,
    /// The busiest programs, with percent of the whole processor.
    busy: Vec<(String, u64)>,
    /// Those that held most memory, with KiB. Only if memory was short.
    large: Vec<(String, u64)>,
}

/// Puts `new` into `known`, which keeps the highest figure of every program.
fn merge(known: &mut Vec<(String, u64)>, new: Vec<(String, u64)>) {
    for (name, figure) in new {
        match known.iter_mut().find(|(own, _)| *own == name) {
            Some((_, most)) => *most = figure.max(*most),
            None => known.push((name, figure)),
        }
    }
    known.sort_by_key(|(_, figure)| std::cmp::Reverse(*figure));
    known.truncate(PROGRAMS);
}

/// The last few.
#[derive(Debug, Clone, Default)]
pub struct StallLog {
    /// Since when it is kept. `None`: the kernel does not say when programs are held up.
    since: Option<u64>,
    stalls: VecDeque<Stall>,
}

impl StallLog {
    fn note(&mut self, seen: Stall) {
        if let Some(last) = self.stalls.back_mut()
            && seen.began <= last.last.saturating_add(SAME)
        {
            last.last = seen.last;
            last.processor = last.processor.max(seen.processor);
            last.memory = last.memory.max(seen.memory);
            last.disk = last.disk.max(seen.disk);
            merge(&mut last.busy, seen.busy);
            merge(&mut last.large, seen.large);
            return;
        }
        self.stalls.push_back(seen);
        if self.stalls.len() > MOST {
            self.stalls.pop_front();
        }
    }

    /// The text for a report at `now`, the latest first, without the programs in `private`.
    #[must_use]
    pub fn lines(&self, now: u64, private: &[String]) -> Vec<String> {
        let Some(since) = self.since else {
            return vec!["This computer does not say when programs are held up".to_owned()];
        };
        if self.stalls.is_empty() {
            let watched = time(now.saturating_sub(since));
            return vec![format!(
                "No program was held up for long in the last {watched}"
            )];
        }
        let mut lines = Vec::new();
        for stall in self.stalls.iter().rev() {
            let waited: Vec<String> = [
                ("the processor", stall.processor),
                ("memory", stall.memory),
                ("a disk", stall.disk),
            ]
            .into_iter()
            .filter(|(_, share)| *share > 0)
            .map(|(what, share)| format!("{what} {share} %"))
            .collect();
            lines.push(format!(
                "{} ago, for {}: waited for {}",
                time(now.saturating_sub(stall.last)),
                time(stall.last.saturating_sub(stall.began)),
                waited.join(", "),
            ));
            let list = |of: &[(String, u64)], figure: fn(u64) -> String| {
                of.iter()
                    .filter(|(name, _)| !is_private_process(name, private))
                    .map(|(own, most)| format!("{} {}", name(own), figure(*most)))
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            let busy = list(&stall.busy, |share| format!("{share} %"));
            if !busy.is_empty() {
                lines.push(format!("- busiest then: {busy}"));
            }
            let large = list(&stall.large, size);
            if !large.is_empty() {
                lines.push(format!("- most memory then: {large}"));
            }
        }
        lines
    }
}

/// Looks for a second at who is busy, now that programs wait for `wants`.
fn look(proc: &Path, wants: &[Want]) -> Option<Stall> {
    let named = |name: &str| !is_private_process(name, &[]);
    let began = figures::uptime(proc)?;
    let mut watch = Watch::default();
    let before = figures::processor(proc)?;
    let _ = watch.busiest(proc, 0, |_| false);
    std::thread::sleep(WATCHED);
    let passed = figures::processor(proc)?.total.saturating_sub(before.total);
    let busy = watch.busiest(proc, PROGRAMS, named).unwrap_or_default();
    let busy = busy
        .into_iter()
        .map(|program| (program.name, percent(program.ticks, passed)))
        .filter(|(_, share)| *share > 0);
    let large = if wants.contains(&Want::Memory) {
        processes::largest(proc, &processes::all(proc))
    } else {
        Vec::new()
    };
    let large = large
        .into_iter()
        .filter(|program| named(&program.name))
        .take(PROGRAMS);
    let waited = pressure::read(proc).unwrap_or_default();
    // What woke us counts, even if its average has only begun to rise.
    let share = |want: Want, share: f64| {
        let whole = format!("{share:.0}").parse().unwrap_or_default();
        if wants.contains(&want) {
            u64::max(whole, 1)
        } else {
            0
        }
    };
    Some(Stall {
        began,
        last: figures::uptime(proc)?,
        processor: share(Want::Processor, waited.cpu),
        memory: share(Want::Memory, waited.memory),
        disk: share(Want::Disk, waited.disk_all),
        busy: busy.collect(),
        large: large.map(|p| (p.name, p.memory / 1024)).collect(),
    })
}

/// Keeps the log of `broker` from now on, in a thread of its own.
pub fn watch(broker: SupervisorBroker) {
    let started = std::thread::Builder::new()
        .name("trellis-stalls".to_owned())
        .spawn(move || {
            let proc = Path::new("/proc");
            let alarm = match Alarm::set(proc) {
                Ok(alarm) => alarm,
                Err(err) => {
                    info!(error = %err, "the kernel does not tell when programs are held up");
                    return;
                }
            };
            broker.with_stalls(|log| log.since = figures::uptime(proc));
            while let Ok(wants) = alarm.wait(None) {
                // Asked again after the look: the user may have gone private meanwhile.
                if broker.may_remember_programs()
                    && let Some(seen) = look(proc, &wants)
                    && broker.may_remember_programs()
                {
                    debug!(?wants, "programs are held up");
                    broker.with_stalls(|log| log.note(seen));
                }
                std::thread::sleep(PAUSE);
            }
            broker.with_stalls(|log| *log = StallLog::default());
        });
    if let Err(err) = started {
        info!(error = %err, "could not start to watch for programs that are held up");
    }
}

#[cfg(test)]
mod tests {
    use trellis_proto::system_report::{ReportKind, SystemReport};

    use super::*;

    fn stall(began: u64, busy: &[(&str, u64)]) -> Stall {
        Stall {
            began,
            last: began + 2,
            processor: 60,
            busy: busy.iter().map(|(n, s)| ((*n).to_owned(), *s)).collect(),
            ..Stall::default()
        }
    }

    #[test]
    fn what_goes_on_is_one_and_only_the_last_few_are_kept() {
        let mut log = StallLog {
            since: Some(0),
            ..StallLog::default()
        };
        assert_eq!(
            log.lines(600, &[]),
            ["No program was held up for long in the last 10 minutes"]
        );
        log.note(stall(100, &[("cargo", 20), ("browser", 9)]));
        log.note(stall(110, &[("rustc", 70), ("cargo", 5), ("ld", 30)]));
        assert_eq!(
            log.lines(232, &[]),
            [
                "2 minutes ago, for 12 seconds: waited for the processor 60 %",
                "- busiest then: rustc 70 %, ld 30 %, cargo 20 %",
            ]
        );
        // Made private since.
        let text = log.lines(232, &["org.example.Rustc".to_owned()]).join("\n");
        assert!(!text.contains("rustc") && text.contains("cargo"), "{text}");
        for at in 1..20_u64 {
            log.note(stall(at * 1000, &[("x", 1)]));
        }
        assert_eq!(log.stalls.len(), MOST);
        let latest = log.lines(20_000, &[]).into_iter().next();
        assert!(latest.is_some_and(|line| line.starts_with("16 minutes ago")));
    }

    #[test]
    fn the_longest_text_fits_a_card() {
        let name = |c: &str| c.repeat(15);
        let most = |figure| {
            vec![
                (name("w"), figure),
                (name("x"), figure),
                (name("y"), figure),
            ]
        };
        let mut log = StallLog {
            since: Some(0),
            ..StallLog::default()
        };
        for at in 0..9_u64 {
            log.note(Stall {
                began: at * 10_000,
                last: at * 10_000 + 7199,
                processor: 100,
                memory: 100,
                disk: 100,
                busy: most(100),
                large: most(1_073_741_823),
            });
        }
        let lines = log.lines(172_799, &[]);
        let report = SystemReport::new(ReportKind::Stalls, lines.clone(), true);
        assert_eq!(report.validate(), Ok(()));
        assert_eq!(report.lines, lines, "nothing is cut off");
        assert!(!report.again, "names are shown every time");
    }

    #[test]
    fn this_machine_can_be_looked_at() {
        let seen = look(Path::new("/proc"), &[Want::Memory]);
        assert!(
            seen.is_some_and(|s| s.last > s.began && s.memory > 0 && !s.large.is_empty()),
            "a second passes, and something holds memory"
        );
    }
}
