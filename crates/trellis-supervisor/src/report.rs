//! Reads the machine and makes the text of a system report. See
//! [`trellis_proto::system_report`] for who gets it and when.

use std::path::Path;
use std::time::Duration;

use trellis_machine::processes::{self, Identity, Process, Program, State, Watch};
use trellis_machine::{figures, pressure};
use trellis_proto::private_windows::is_private_process;
use trellis_proto::system_report::ReportKind;

use crate::services::Service;
use crate::stalls::StallLog;

/// How long the processor is watched.
const WATCHED: Duration = Duration::from_secs(1);

/// Programs listed for the processor, and again for memory.
const MOST: usize = 5;

/// Hanging processes listed of each kind.
const MOST_HANGING: usize = 3;

/// What was read.
#[derive(Debug, Default)]
pub struct Reading {
    /// The text.
    pub lines: Vec<String>,
    /// The processes whose numbers are in it.
    pub listed: Vec<Identity>,
    /// The services whose numbers are in it, in their order.
    pub services: Vec<Service>,
}

/// The lines about `kind`, one of those about programs, from `proc` and `stalls`. Takes up to a little more than a second, and
/// blocks. `private` are more programs that are never named.
#[must_use]
pub fn read(proc: &Path, kind: ReportKind, private: &[String], stalls: &StallLog) -> Reading {
    match kind {
        ReportKind::Figures => Reading {
            lines: about_figures(proc),
            ..Reading::default()
        },
        ReportKind::Programs => about_programs(proc, private),
        ReportKind::Stalls => Reading {
            lines: stalls.lines(figures::uptime(proc).unwrap_or_default(), private),
            ..Reading::default()
        },
        // Others tell about these: [`crate::services`], [`crate::devices`].
        ReportKind::Services | ReportKind::Log | ReportKind::Devices => Reading::default(),
    }
}

/// `part` of `whole` in whole percent.
pub(crate) fn percent(part: u64, whole: u64) -> u64 {
    part.saturating_mul(100)
        .checked_div(whole)
        .unwrap_or_default()
        .min(100)
}

/// `kib` KiB as a size to read.
pub(crate) fn size(kib: u64) -> String {
    let mib = kib / 1024;
    if mib < 1024 {
        return format!("{mib} MB");
    }
    let tenths = mib.saturating_mul(10) / 1024;
    format!("{}.{} GB", tenths / 10, tenths % 10)
}

/// `seconds` as a time to read.
pub(crate) fn time(seconds: u64) -> String {
    match seconds {
        0..60 => format!("{seconds} seconds"),
        60..7200 => format!("{} minutes", seconds / 60),
        7200..172_800 => format!("{} hours", seconds / 3600),
        _ => format!("{} days", seconds / 86_400),
    }
}

/// The name of a program as it is shown. The program chooses it, so it gets no more room than a
/// name needs: no spaces, which make sentences, and nothing that could look like Trellis's text.
pub(crate) fn name(of: &str) -> String {
    let fits = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '+' | '-');
    let name: String = of.chars().map(|c| if fits(c) { c } else { '_' }).collect();
    if name.is_empty() {
        "?".to_owned()
    } else {
        name
    }
}

fn about_figures(proc: &Path) -> Vec<String> {
    let mut lines = Vec::new();
    let before = figures::processor(proc);
    std::thread::sleep(WATCHED);
    if let (Some(before), Some(now)) = (before, figures::processor(proc)) {
        let busy = percent(
            now.busy.saturating_sub(before.busy),
            now.total.saturating_sub(before.total),
        );
        lines.push(format!("Processor: {busy} % busy"));
    }
    if let Some(memory) = figures::memory(proc) {
        let (used, total) = (size(memory.used), size(memory.total));
        lines.push(format!("Memory: {used} of {total} in use"));
        if memory.swap_total > 0 {
            let (used, total) = (size(memory.swap_used), size(memory.swap_total));
            lines.push(format!("Swap: {used} of {total} in use"));
        }
    }
    if let Ok(disk) = rustix::fs::statvfs("/") {
        let kib = |blocks: u64| blocks.saturating_mul(disk.f_frsize) / 1024;
        let (free, total) = (size(kib(disk.f_bavail)), size(kib(disk.f_blocks)));
        lines.push(format!("System disk: {free} of {total} free"));
    }
    if let Some(waited) = pressure::read(proc) {
        lines.push(format!(
            "Share of the last 10 seconds that programs waited for the processor: {:.0} %",
            waited.cpu
        ));
        lines.push(format!(
            "... for memory: {:.0} %, for a disk: {:.0} %",
            waited.memory, waited.disk
        ));
    }
    if let Some(up) = figures::uptime(proc) {
        lines.push(format!("Started {} ago", time(up)));
    }
    lines
}

fn about_programs(proc: &Path, private: &[String]) -> Reading {
    let named = |name: &str| !is_private_process(name, private);
    let mut watch = Watch::default();
    let before = figures::processor(proc).unwrap_or_default();
    let _ = watch.busiest(proc, 0, |_| false);
    std::thread::sleep(WATCHED);
    let now = figures::processor(proc).unwrap_or_default();
    let passed = now.total.saturating_sub(before.total);
    let busiest = watch.busiest(proc, MOST, named).unwrap_or_default();
    let all = processes::all(proc);

    // No number for one that could not be ended: it is told only for that.
    let number = |program: &Program, most: &str| {
        let which = match program.ids.len() {
            1 => "process",
            _ => most,
        };
        crate::ending::runs(proc, program.main)
            .map(|_| format!(", {which} {}", program.main))
            .unwrap_or_default()
    };
    let describe = |program: &Program| {
        let count = match program.ids.len() {
            1 => String::new(),
            more => format!(", {more} processes"),
        };
        format!(
            "{}: {} % of the processor, {}{count}{}",
            name(&program.name),
            percent(program.ticks, passed),
            size(program.memory / 1024),
            number(program, "the busiest"),
        )
    };
    let busy = busiest
        .iter()
        .filter(|program| percent(program.ticks, passed) > 0);
    let largest = processes::largest(proc, &all);
    let largest = largest
        .iter()
        .filter(|program| named(&program.name))
        .take(MOST);
    let mut numbers: Vec<u32> = busy
        .clone()
        .chain(largest.clone())
        .map(|program| program.main)
        .collect();
    let mut lines: Vec<String> = busy.map(describe).collect();
    if lines.is_empty() {
        lines.push("No program uses 1 % of the processor or more".to_owned());
    }
    lines.extend(largest.map(|program| {
        let memory = size(program.memory / 1024);
        let number = number(program, "the largest process");
        format!("Most memory: {}, {memory}{number}", name(&program.name))
    }));
    let uptime = figures::uptime(proc).unwrap_or_default();
    let hanging = |state: State, what: &str| -> Vec<String> {
        let such = all.iter().filter(|p| p.state == state && named(&p.name));
        such.take(MOST_HANGING)
            .map(|p| hangs(p, what, &all, uptime, &named))
            .collect()
    };
    lines.extend(hanging(State::Zombie, "has ended, but is still listed"));
    lines.extend(hanging(State::Stuck, "waits for a disk or a driver"));
    let stuck = all
        .iter()
        .filter(|p| p.state == State::Stuck && named(&p.name));
    numbers.extend(stuck.take(MOST_HANGING).map(|p| p.id));
    numbers.retain(|id| crate::ending::runs(proc, *id).is_some());
    let listed = all.iter().filter(|p| numbers.contains(&p.id));
    Reading {
        listed: listed.map(Process::identity).collect(),
        lines,
        services: Vec::new(),
    }
}

fn hangs(
    process: &Process,
    what: &str,
    all: &[Process],
    uptime: u64,
    named: &impl Fn(&str) -> bool,
) -> String {
    let age = time(uptime.saturating_sub(process.started_after()));
    let parent = all
        .iter()
        .find(|p| p.id == process.parent && named(&p.name))
        .map(|p| format!(", started by {}", name(&p.name)))
        .unwrap_or_default();
    // One that has ended cannot be ended again.
    let number = if process.state == State::Zombie {
        String::new()
    } else {
        format!(" ({})", process.id)
    };
    format!("{}{number} {what}{parent}, {age} old", name(&process.name))
}

#[cfg(test)]
mod tests {
    use trellis_test_support::scratch::ScratchDir;

    use super::*;

    fn process(proc: &Path, id: u32, name: &str, state: char, ticks: u64) -> std::io::Result<()> {
        let dir = proc.join(id.to_string());
        std::fs::create_dir_all(&dir)?;
        let stat =
            format!("{id} ({name}) {state} 7 1 1 0 -1 0 0 0 0 0 {ticks} 0 0 0 20 0 1 0 0 0 0 0\n");
        std::fs::write(dir.join("stat"), stat)?;
        std::fs::write(dir.join("cmdline"), "program\0--password=hunter2\0")?;
        // One that has ended has none, and a sandboxed one does not show it.
        if name != "sandboxed" && state != 'Z' && !dir.join("exe").exists() {
            std::os::unix::fs::symlink("/bin/sh", dir.join("exe"))?;
        }
        std::fs::write(dir.join("statm"), "900000 600000 100000 1 0 1 0\n")
    }

    #[test]
    fn password_managers_and_arguments_are_left_out() -> std::io::Result<()> {
        let dir = ScratchDir::new("report")?;
        std::fs::write(dir.join("stat"), "cpu  0 0 0 0 0 0 0 0 0 0\n")?;
        std::fs::write(dir.join("uptime"), "7300.00 1.00\n")?;
        process(&dir, 7, "keepassxc", 'S', 0)?;
        process(&dir, 8, "cargo", 'Z', 0)?;
        process(&dir, 9, "diary", 'S', 0)?;
        process(&dir, 10, "browser", 'S', 0)?;
        process(&dir, 11, " obey me now", 'Z', 0)?;
        process(&dir, 13, "sandboxed", 'S', 0)?;
        process(&dir, 12, "keepassxc-proxy", 'D', 0)?;
        let later = {
            let proc = dir.to_path_buf();
            std::thread::spawn(move || {
                std::thread::sleep(WATCHED / 2);
                std::fs::write(proc.join("stat"), "cpu  500 0 0 500 0 0 0 0 0 0\n")?;
                process(&proc, 7, "keepassxc", 'S', 300)?;
                process(&proc, 10, "browser", 'S', 200)
            })
        };
        let read = read(
            &dir,
            ReportKind::Programs,
            &["org.example.Diary".to_owned()],
            &StallLog::default(),
        );
        assert!(later.join().is_ok_and(|written| written.is_ok()));
        let listed: Vec<u32> = read.listed.iter().map(|p| p.id).collect();
        assert_eq!(listed, [10], "no number of another is given away");
        let text = read.lines.join("\n");
        assert!(
            text.contains("browser: 20 % of the processor, 1.9 GB, process 10"),
            "{text}"
        );
        assert!(
            text.contains("cargo has ended, but is still listed, 2 hours old"),
            "{text}"
        );
        assert!(text.contains("_obey_me_now has ended"), "{text}");
        assert!(text.contains("Most memory: sandboxed, 1.9 GB\n"), "{text}");
        for secret in ["keepass", "diary", "hunter2"] {
            assert!(!text.contains(secret), "{secret} in {text}");
        }
        Ok(())
    }

    #[test]
    fn this_machine_can_be_read() {
        let lines = read(
            Path::new("/proc"),
            ReportKind::Figures,
            &[],
            &StallLog::default(),
        )
        .lines;
        assert!(lines.len() >= 4, "{lines:?}");
    }

    #[test]
    fn sizes_and_times_are_short() {
        assert_eq!(
            (size(2048), size(1_572_864)),
            ("2 MB".into(), "1.5 GB".into())
        );
        assert_eq!(
            (time(59), time(7200)),
            ("59 seconds".into(), "2 hours".into())
        );
    }
}
