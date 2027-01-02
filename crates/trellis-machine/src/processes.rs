//! The processes of the machine, and which programs keep the processor busiest.
//!
//! # Sources
//! `proc_pid_stat(5)` for the name, state, parent, start and processor time, `proc_pid_statm(5)`
//! for the memory. As in the application lists of GNOME System Monitor and KDE's System Monitor,
//! processes of one program count together: a browser has dozens. Memory leaves out what is shared
//! with others, which would otherwise be counted once for every process.

use std::collections::{BTreeMap, HashMap};
use std::os::unix::fs::MetadataExt as _;
use std::path::Path;

/// The process that starts the kernel's own workers.
const KERNEL: u32 = 2;

/// Longest name of a program, in characters.
const MAX_NAME: usize = 15;

/// Which process, for good: a number alone is used again.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Identity {
    /// Its number.
    pub id: u32,
    /// When it started, in ticks since the machine did.
    pub started: u64,
}

/// What a process is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// It runs or waits for its turn.
    Running,
    /// It waits for something to happen.
    Sleeping,
    /// It waits for the disk or a driver, and no signal reaches it until that is over.
    Stuck,
    /// It has been stopped and can go on.
    Stopped,
    /// It has ended; its parent has not asked how. It holds no memory and cannot be ended again.
    Zombie,
}

/// One process.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Process {
    /// Its number.
    pub id: u32,
    /// The user it belongs to.
    pub user: u32,
    /// The program's name as the kernel knows it: at most 15 characters.
    pub name: String,
    /// What it is doing.
    pub state: State,
    /// The number of the process that started it or has taken it over.
    pub parent: u32,
    /// See [`Identity::started`].
    pub started: u64,
    /// Processor time it has used, in ticks.
    pub ticks: u64,
}

impl Process {
    /// Which one it is.
    #[must_use]
    pub const fn identity(&self) -> Identity {
        Identity {
            id: self.id,
            started: self.started,
        }
    }

    /// Whole seconds between the start of the machine and its own.
    #[must_use]
    pub fn started_after(&self) -> u64 {
        self.started
            .checked_div(rustix::param::clock_ticks_per_second())
            .unwrap_or_default()
    }
}

/// All processes in `proc` that can be read.
#[must_use]
pub fn all(proc: &Path) -> Vec<Process> {
    let Ok(entries) = std::fs::read_dir(proc) else {
        return Vec::new();
    };
    entries
        .filter_map(|entry| one(proc, entry.ok()?.file_name().to_str()?.parse().ok()?))
        .collect()
}

/// Process `id`. `None` if there is none (any more).
#[must_use]
pub fn one(proc: &Path, id: u32) -> Option<Process> {
    let dir = proc.join(id.to_string());
    let user = std::fs::metadata(&dir).ok()?.uid();
    // A name need not be valid text.
    let stat = std::fs::read(dir.join("stat")).ok()?;
    parse(id, user, &String::from_utf8_lossy(&stat))
}

/// A process from its `stat`. The name is in brackets and may have brackets itself.
fn parse(id: u32, user: u32, stat: &str) -> Option<Process> {
    let (before, after) = stat.rsplit_once(')')?;
    let (_, name) = before.split_once('(')?;
    let fields: Vec<&str> = after.split_whitespace().collect();
    // Field 3 of the manual page is the first one here.
    let field = |number: usize| fields.get(number.checked_sub(3)?).copied();
    let number = |at: usize| field(at)?.parse::<u64>().ok();
    let parent = field(4)?.parse().ok()?;
    // The kernel's own workers say there what they work on, at any length: `kworker/u32:1-kcryptd`.
    let name = match parent {
        KERNEL => name.split(['/', ':']).next().unwrap_or(name),
        _ => name,
    };
    let name = name.chars().filter(|c| !c.is_control());
    Some(Process {
        id,
        user,
        name: name.take(MAX_NAME).collect(),
        state: match field(3)? {
            "R" => State::Running,
            "D" => State::Stuck,
            "T" | "t" => State::Stopped,
            "Z" | "X" => State::Zombie,
            _ => State::Sleeping,
        },
        parent,
        started: number(22)?,
        ticks: number(14)?.saturating_add(number(15)?),
    })
}

/// Memory in bytes that belongs to process `id` alone.
#[must_use]
pub fn own_memory(proc: &Path, id: u32) -> Option<u64> {
    let statm = std::fs::read_to_string(proc.join(id.to_string()).join("statm")).ok()?;
    let mut fields = statm.split_whitespace().skip(1);
    let resident: u64 = fields.next()?.parse().ok()?;
    let shared: u64 = fields.next()?.parse().ok()?;
    let page = u64::try_from(rustix::param::page_size()).unwrap_or(4096);
    Some(resident.saturating_sub(shared).saturating_mul(page))
}

/// What the processes of one program take together.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Program {
    /// Its name.
    pub name: String,
    /// Processor time since the last look, in ticks.
    pub ticks: u64,
    /// Memory in bytes, see [`own_memory`].
    pub memory: u64,
    /// The numbers of its processes.
    pub ids: Vec<u32>,
    /// The one of them that takes most of what the list is about: memory or processor time.
    pub main: u32,
}

/// The programs of `all`, listed in `proc`, by the memory they take, the largest first.
#[must_use]
pub fn largest(proc: &Path, all: &[Process]) -> Vec<Program> {
    let mut programs: BTreeMap<&str, Program> = BTreeMap::new();
    let mut most: HashMap<&str, u64> = HashMap::new();
    for process in all {
        let program = programs.entry(&process.name).or_default();
        let memory = own_memory(proc, process.id).unwrap_or_default();
        program.memory = program.memory.saturating_add(memory);
        program.ids.push(process.id);
        let most = most.entry(&process.name).or_default();
        if program.main == 0 || memory > *most {
            (program.main, *most) = (process.id, memory);
        }
    }
    let named = programs.into_iter().map(|(name, program)| Program {
        name: name.to_owned(),
        ..program
    });
    let mut programs: Vec<_> = named.filter(|program| program.memory > 0).collect();
    programs.sort_by_key(|program| std::cmp::Reverse(program.memory));
    programs
}

/// Compares the processor time of all processes from one look to the next.
#[derive(Debug, Default)]
pub struct Watch {
    ticks: HashMap<Identity, u64>,
}

impl Watch {
    /// Forgets the last look, so that the next one starts afresh.
    pub fn forget(&mut self) {
        self.ticks.clear();
    }

    /// The at most `count` programs in `proc`, of those `wanted` by name, that used the processor most since the last look,
    /// the busiest first. `None` the first time: there is nothing to compare with.
    pub fn busiest(
        &mut self,
        proc: &Path,
        count: usize,
        wanted: impl Fn(&str) -> bool,
    ) -> Option<Vec<Program>> {
        let mut programs: BTreeMap<String, Program> = BTreeMap::new();
        let mut now = HashMap::new();
        let mut most: HashMap<String, u64> = HashMap::new();
        for process in all(proc) {
            // One that is new did all its work since the last look.
            let before = self.ticks.get(&process.identity()).copied().unwrap_or(0);
            now.insert(process.identity(), process.ticks);
            let used = process.ticks.saturating_sub(before);
            let most = most.entry(process.name.clone()).or_default();
            let program = programs.entry(process.name).or_default();
            program.ticks = program.ticks.saturating_add(used);
            program.ids.push(process.id);
            if program.main == 0 || used > *most {
                (program.main, *most) = (process.id, used);
            }
        }
        let first = self.ticks.is_empty();
        self.ticks = now;
        if first {
            return None;
        }
        let named = programs
            .into_iter()
            .filter(|(name, p)| p.ticks > 0 && wanted(name));
        let mut busy: Vec<_> = named.map(|(name, p)| Program { name, ..p }).collect();
        busy.sort_by_key(|program| std::cmp::Reverse(program.ticks));
        busy.truncate(count);
        for program in &mut busy {
            let sizes = program.ids.iter().filter_map(|id| own_memory(proc, *id));
            program.memory = sizes.fold(0, u64::saturating_add);
        }
        Some(busy)
    }
}

#[cfg(test)]
mod tests {
    use trellis_test_support::scratch::ScratchDir;

    use super::*;

    fn process(proc: &Path, id: u32, name: &str, started: u64, ticks: u64) -> std::io::Result<()> {
        let dir = proc.join(id.to_string());
        std::fs::create_dir_all(&dir)?;
        let stat = format!(
            "{id} ({name}) S 1 1 1 0 -1 0 0 0 0 0 {ticks} 0 0 0 20 0 1 0 {started} 0 0 0\n"
        );
        std::fs::write(dir.join("stat"), stat)?;
        std::fs::write(dir.join("statm"), "900 300 100 1 0 1 0\n")
    }

    #[test]
    fn processes_of_a_program_count_together_since_the_last_look() -> std::io::Result<()> {
        let dir = ScratchDir::new("busy-programs")?;
        process(&dir, 10, "browser", 5, 1000)?;
        process(&dir, 11, "browser", 6, 2000)?;
        process(&dir, 12, "odd) (name", 7, 50)?;
        process(&dir, 13, "idle", 8, 9000)?;
        std::fs::create_dir_all(dir.join("self"))?;
        let mut watch = Watch::default();
        assert_eq!(
            watch.busiest(&dir, 5, |_| true),
            None,
            "nothing to compare with"
        );
        process(&dir, 10, "browser", 5, 1010)?;
        process(&dir, 11, "browser", 6, 2020)?;
        // The number of a process that ended, used again.
        process(&dir, 12, "odd) (name", 99, 40)?;
        let busy = watch.busiest(&dir, 5, |_| true).unwrap_or_default();
        let shown: Vec<_> = busy.iter().map(|p| (p.name.as_str(), p.ticks)).collect();
        assert_eq!(shown, [("odd) (name", 40), ("browser", 30)]);
        assert_eq!(busy.iter().map(|p| p.main).collect::<Vec<_>>(), [12, 11]);
        let pages: Vec<_> = busy.iter().map(|p| p.memory / 200).collect();
        let page = u64::try_from(rustix::param::page_size()).unwrap_or(4096);
        assert_eq!(pages, [page, 2 * page]);
        watch.forget();
        assert_eq!(watch.busiest(&dir, 5, |_| true), None);
        Ok(())
    }

    #[test]
    fn what_is_no_process_is_passed_over() {
        assert_eq!(parse(1, 0, ""), None);
        assert_eq!(parse(1, 0, "1 (short) S 1"), None);
        let named = |stat: &str| parse(9, 0, stat).map(|process| process.name);
        let rest = "0 0 0 -1 0 0 0 0 0 5 0 0 0 20 0 1 0 7 0 0 0";
        let worker = named(&format!(
            "9 (kworker/u32:10-ext4-rsv-conversion) I 2 {rest}"
        ));
        assert_eq!(worker.as_deref(), Some("kworker"));
        let other = named(&format!("9 (a/b:c-longer-than-any) S 1 {rest}"));
        assert_eq!(other.as_deref(), Some("a/b:c-longer-th"));
        assert_eq!(all(Path::new("/nonexistent")), []);
    }

    #[test]
    fn the_test_itself_is_a_process() {
        let me = one(Path::new("/proc"), std::process::id());
        assert!(me.as_ref().is_some_and(|me| me.parent > 0), "{me:?}");
        assert!(own_memory(Path::new("/proc"), std::process::id()).is_some_and(|m| m > 0));
    }
}
