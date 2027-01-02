//! Which programs keep the processor busiest, for widgets.
//!
//! # Sources
//! `proc_pid_stat(5)` for the name and the processor time, `proc_pid_statm(5)` for the memory. As
//! in the application lists of GNOME System Monitor and KDE's System Monitor, processes of one
//! program count together: a browser has dozens. Memory leaves out what is shared with others,
//! which would otherwise be counted once for every process.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;

use trellis_rhai_host::api::state::{BusyProgram, MAX_BUSY_PROGRAMS};

/// Processor time by process, as of the last look.
#[derive(Debug, Default)]
pub struct Processes {
    /// Ticks used by `(process, when it started)`: numbers of processes are used again.
    ticks: HashMap<(u32, u64), u64>,
}

/// One process.
struct Process {
    id: u32,
    name: String,
    started: u64,
    ticks: u64,
}

/// What the processes of one program take together.
#[derive(Default)]
struct Sum {
    ticks: u64,
    ids: Vec<u32>,
}

impl Processes {
    /// Forgets the last look, so that the next one starts afresh.
    pub fn forget(&mut self) {
        self.ticks.clear();
    }

    /// The busiest programs since the last look, during which the whole machine had `passed`
    /// ticks. `None` the first time: there is nothing to compare with.
    pub fn busiest(&mut self, proc: &Path, passed: u64) -> Option<Vec<BusyProgram>> {
        let mut programs: BTreeMap<String, Sum> = BTreeMap::new();
        let mut now = HashMap::new();
        for process in list(proc) {
            let key = (process.id, process.started);
            // One that is new did all its work since the last look.
            let before = self.ticks.get(&key).copied().unwrap_or(0);
            now.insert(key, process.ticks);
            let sum = programs.entry(process.name).or_default();
            let used = process.ticks.saturating_sub(before);
            sum.ticks = sum.ticks.saturating_add(used);
            sum.ids.push(process.id);
        }
        let first = self.ticks.is_empty();
        self.ticks = now;
        if first || passed == 0 {
            return None;
        }
        let mut programs: Vec<_> = programs.into_iter().filter(|(_, s)| s.ticks > 0).collect();
        programs.sort_by_key(|(_, sum)| std::cmp::Reverse(sum.ticks));
        programs.truncate(MAX_BUSY_PROGRAMS);
        let page = u64::try_from(rustix::param::page_size()).unwrap_or(4096);
        let busy = programs.into_iter().map(|(name, sum)| {
            let pages = sum.ids.iter().filter_map(|id| own_pages(proc, *id));
            let bytes = pages.fold(0_u64, u64::saturating_add).saturating_mul(page);
            BusyProgram {
                name,
                cpu_pct: super::system::percent(sum.ticks, passed),
                memory_gb: super::system::gib(bytes / 1024),
            }
        });
        Some(busy.collect())
    }
}

/// All processes that can be read.
fn list(proc: &Path) -> Vec<Process> {
    let Ok(entries) = std::fs::read_dir(proc) else {
        return Vec::new();
    };
    entries
        .filter_map(|entry| {
            let entry = entry.ok()?;
            let id = entry.file_name().to_str()?.parse().ok()?;
            // It may be gone by now. A name may be no valid text.
            let stat = std::fs::read(entry.path().join("stat")).ok()?;
            parse(id, &String::from_utf8_lossy(&stat))
        })
        .collect()
}

/// A process from its `stat`. The name is in brackets and may have brackets itself.
fn parse(id: u32, stat: &str) -> Option<Process> {
    let (before, after) = stat.rsplit_once(')')?;
    let (_, name) = before.split_once('(')?;
    let fields: Vec<&str> = after.split_whitespace().collect();
    // Field 3 of the manual page is the first one here.
    let field = |number: usize| fields.get(number.checked_sub(3)?)?.parse::<u64>().ok();
    Some(Process {
        id,
        name: name.chars().filter(|c| !c.is_control()).collect(),
        started: field(22)?,
        ticks: field(14)?.saturating_add(field(15)?),
    })
}

/// Pages in memory that belong to process `id` alone.
fn own_pages(proc: &Path, id: u32) -> Option<u64> {
    let statm = std::fs::read_to_string(proc.join(id.to_string()).join("statm")).ok()?;
    let mut fields = statm.split_whitespace().skip(1);
    let resident: u64 = fields.next()?.parse().ok()?;
    let shared: u64 = fields.next()?.parse().ok()?;
    Some(resident.saturating_sub(shared))
}

#[cfg(test)]
mod tests {
    use trellis_test_support::scratch::ScratchDir;

    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn process(proc: &Path, id: u32, name: &str, started: u64, ticks: u64) -> std::io::Result<()> {
        let dir = proc.join(id.to_string());
        std::fs::create_dir_all(&dir)?;
        let stat = format!(
            "{id} ({name}) S 1 1 1 0 -1 0 0 0 0 0 {ticks} 0 0 0 20 0 1 0 {started} 0 0 0\n"
        );
        std::fs::write(dir.join("stat"), stat)?;
        std::fs::write(dir.join("statm"), "900000 300000 37856 1 0 1 0\n")
    }

    #[test]
    fn processes_of_a_program_count_together_since_the_last_look() -> TestResult {
        let dir = ScratchDir::new("busy-programs")?;
        let proc: &Path = &dir;
        process(proc, 10, "browser", 5, 1000)?;
        process(proc, 11, "browser", 6, 2000)?;
        process(proc, 12, "odd) (name", 7, 50)?;
        process(proc, 13, "idle", 8, 9000)?;
        std::fs::create_dir_all(proc.join("self"))?;
        let mut processes = Processes::default();
        assert_eq!(
            processes.busiest(proc, 100),
            None,
            "nothing to compare with"
        );
        process(proc, 10, "browser", 5, 1010)?;
        process(proc, 11, "browser", 6, 2010)?;
        // The number of a process that ended, used again.
        process(proc, 12, "odd) (name", 99, 30)?;
        let busy = processes.busiest(proc, 200).unwrap_or_default();
        let shown: Vec<_> = busy.iter().map(|b| (b.name.as_str(), b.cpu_pct)).collect();
        assert_eq!(shown, [("odd) (name", 15.0), ("browser", 10.0)]);
        if rustix::param::page_size() == 4096 {
            let memory: Vec<_> = busy.iter().map(|b| b.memory_gb).collect();
            assert_eq!(memory, [1.0, 2.0]);
        }
        processes.forget();
        assert_eq!(processes.busiest(proc, 200), None);
        Ok(())
    }

    #[test]
    fn what_is_no_process_is_passed_over() {
        assert!(parse(1, "").is_none());
        assert!(parse(1, "1 (short) S 1").is_none());
        let mut nothing = Processes::default();
        assert_eq!(nothing.busiest(Path::new("/nonexistent"), 10), None);
    }
}
