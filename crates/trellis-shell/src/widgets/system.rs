//! Machine readings for widgets, taken by the host from `/proc` and `/sys`.
//!
//! Scripts never read files; they get [`SystemReadings`]. The widget process samples only while
//! some widget uses `state.system`, at most once a second however many do.
//!
//! # Sources
//! `proc_stat(5)`, `proc_meminfo(5)`, `proc_loadavg(5)`, `proc_uptime(5)`; memory in use is
//! `MemTotal - MemAvailable`, what `free(1)` and GNOME System Monitor report. The temperature
//! comes from the processor's hwmon driver (`coretemp`, `k10temp`, `zenpower`, `cpu_thermal`:
//! kernel `Documentation/hwmon`), the first being the package sensor. The disk is the one the
//! system is on, and its free room what an ordinary user may fill (`statvfs(3)`, as `df(1)`).

use std::path::{Path, PathBuf};

use trellis_machine::processes::{Program, Watch};
use trellis_rhai_host::SystemReadings;
use trellis_rhai_host::api::state::{BusyProgram, MAX_BUSY_PROGRAMS, MAX_HISTORY};

/// hwmon drivers of processors.
const CPU_SENSORS: [&str; 4] = ["coretemp", "k10temp", "zenpower", "cpu_thermal"];

/// Reads the machine, remembering what rates and histories need.
#[derive(Debug)]
pub struct Sampler {
    root: PathBuf,
    /// Busy and total processor time at the last sample, in ticks.
    cpu: (u64, u64),
    sensor: Option<PathBuf>,
    processes: Watch,
    readings: SystemReadings,
}

impl Default for Sampler {
    fn default() -> Self {
        Self::new(Path::new("/"))
    }
}

impl Sampler {
    /// A sampler for the system mounted at `root` (tests use a made-up one).
    #[must_use]
    pub fn new(root: &Path) -> Self {
        Self {
            root: root.to_path_buf(),
            cpu: (0, 0),
            sensor: find_sensor(&root.join("sys/class/hwmon")),
            processes: Watch::default(),
            readings: SystemReadings::default(),
        }
    }

    /// The last sample.
    #[must_use]
    pub const fn readings(&self) -> &SystemReadings {
        &self.readings
    }

    /// Takes a sample. The first one gives the processor's average since boot, so there is
    /// always a number. With `programs` also the busiest programs, which means reading about
    /// every process; those take two samples.
    pub fn sample(&mut self, programs: bool) {
        let read = |path: &str| std::fs::read_to_string(self.root.join(path)).unwrap_or_default();
        let first_number = |text: &str| text.split_whitespace().next()?.parse::<f64>().ok();
        let r = &mut self.readings;

        if let Some((busy, total)) = cpu_times(&read("proc/stat")) {
            let (was_busy, was_total) = self.cpu;
            let passed = total.saturating_sub(was_total);
            if passed > 0 {
                r.cpu_pct = Some(percent(busy.saturating_sub(was_busy), passed));
            }
            self.cpu = (busy, total);
            r.busy_programs = if programs {
                let busiest = self
                    .processes
                    .busiest(&self.root.join("proc"), MAX_BUSY_PROGRAMS);
                busiest.map(|all| all.into_iter().map(|p| shown(p, passed)).collect())
            } else {
                self.processes.forget();
                None
            };
        }
        let memory = memory_kib(&read("proc/meminfo"));
        r.memory_pct = memory.map(|(used, total)| percent(used, total));
        r.memory_used_gb = memory.map(|(used, _)| gib(used));
        r.memory_total_gb = memory.map(|(_, total)| gib(total));
        let disk = rustix::fs::statvfs(&self.root).ok();
        let disk = disk.filter(|disk| disk.f_blocks > 0);
        let blocks =
            |disk: &rustix::fs::StatVfs, n: u64| gib(n.saturating_mul(disk.f_frsize) / 1024);
        r.disk_free_gb = disk.as_ref().map(|disk| blocks(disk, disk.f_bavail));
        r.disk_total_gb = disk.as_ref().map(|disk| blocks(disk, disk.f_blocks));
        r.disk_pct = disk.as_ref().map(|disk| {
            let used = disk.f_blocks.saturating_sub(disk.f_bfree);
            percent(used, used.saturating_add(disk.f_bavail))
        });
        r.load = first_number(&read("proc/loadavg"));
        // Uptimes are far below 2^53.
        #[allow(clippy::cast_possible_truncation)]
        let uptime = first_number(&read("proc/uptime")).map(|secs| secs as i64);
        r.uptime_secs = uptime;
        r.temperature_c = self
            .sensor
            .as_ref()
            .and_then(|path| std::fs::read_to_string(path).ok())
            .and_then(|text| text.trim().parse::<f64>().ok())
            .map(|milli| tenth(milli / 1000.0));

        for (history, value) in [
            (&mut r.cpu_history, r.cpu_pct),
            (&mut r.memory_history, r.memory_pct),
            (&mut r.temperature_history, r.temperature_c),
        ] {
            if let Some(value) = value {
                history.push(value);
                let extra = history.len().saturating_sub(MAX_HISTORY);
                history.drain(..extra);
            }
        }
    }
}

/// `program`, while the whole machine had `passed` ticks.
fn shown(program: Program, passed: u64) -> BusyProgram {
    BusyProgram {
        name: program.name,
        cpu_pct: percent(program.ticks, passed),
        memory_gb: gib(program.memory / 1024),
    }
}

// Counters stay far below 2^52, where the conversion is exact.
#[allow(clippy::cast_precision_loss)]
fn ratio(part: u64, whole: u64) -> f64 {
    part as f64 / whole.max(1) as f64
}

fn percent(part: u64, whole: u64) -> f64 {
    tenth((ratio(part, whole) * 100.0).clamp(0.0, 100.0))
}

/// `kib` KiB in GiB.
fn gib(kib: u64) -> f64 {
    tenth(ratio(kib, 1024 * 1024))
}

/// `value` to one decimal, so readings that barely move do not cause redraws.
fn tenth(value: f64) -> f64 {
    (value * 10.0).round() / 10.0
}

/// Busy and total ticks from `/proc/stat`'s first line. Waiting for I/O counts as idle, and
/// guest time is already part of user time.
fn cpu_times(stat: &str) -> Option<(u64, u64)> {
    let fields: Vec<u64> = stat
        .lines()
        .next()?
        .strip_prefix("cpu ")?
        .split_whitespace()
        .take(8)
        .map_while(|n| n.parse().ok())
        .collect();
    let total: u64 = fields.iter().fold(0, |sum, n| sum.saturating_add(*n));
    let idle = fields.get(3)?.saturating_add(*fields.get(4)?);
    Some((total.saturating_sub(idle), total))
}

/// Used and total memory in KiB.
fn memory_kib(meminfo: &str) -> Option<(u64, u64)> {
    let field = |name: &str| {
        meminfo.lines().find_map(|line| {
            line.strip_prefix(name)?
                .split_whitespace()
                .next()?
                .parse()
                .ok()
        })
    };
    let total: u64 = field("MemTotal:")?;
    let available: u64 = field("MemAvailable:")?;
    Some((total.saturating_sub(available), total))
}

fn find_sensor(hwmon: &Path) -> Option<PathBuf> {
    let mut found: Vec<(usize, PathBuf)> = std::fs::read_dir(hwmon)
        .ok()?
        .filter_map(|entry| {
            let dir = entry.ok()?.path();
            let name = std::fs::read_to_string(dir.join("name")).ok()?;
            let rank = CPU_SENSORS.iter().position(|known| *known == name.trim())?;
            let input = dir.join("temp1_input");
            input.exists().then_some((rank, input))
        })
        .collect();
    found.sort();
    found.into_iter().next().map(|(_, path)| path)
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn readings_come_from_the_kernels_files() -> TestResult {
        let root = std::env::temp_dir().join(format!("trellis-sampler-{}", std::process::id()));
        let write = |path: &str, text: &str| -> std::io::Result<()> {
            let path = root.join(path);
            std::fs::create_dir_all(path.parent().unwrap_or(&root))?;
            std::fs::write(path, text)
        };
        write(
            "proc/stat",
            "cpu  100 0 100 700 100 0 0 0 50 0\ncpu0 1 1 1 1\n",
        )?;
        write(
            "proc/meminfo",
            "MemTotal: 16777216 kB\nMemFree: 1 kB\nMemAvailable: 12582912 kB\n",
        )?;
        write("proc/loadavg", "1.25 0.9 0.8 1/900 1234\n")?;
        write("proc/uptime", "7509.55 1000.00\n")?;
        write("sys/class/hwmon/hwmon0/name", "nvme\n")?;
        write("sys/class/hwmon/hwmon0/temp1_input", "30000\n")?;
        write("sys/class/hwmon/hwmon3/name", "coretemp\n")?;
        write("sys/class/hwmon/hwmon3/temp1_input", "61250\n")?;
        let mut sampler = Sampler::new(&root);
        sampler.sample(false);
        let r = sampler.readings().clone();
        assert_eq!(r.cpu_pct, Some(20.0), "average since boot");
        assert_eq!(r.memory_pct, Some(25.0));
        assert_eq!(
            (r.memory_used_gb, r.memory_total_gb),
            (Some(4.0), Some(16.0))
        );
        assert_eq!((r.load, r.uptime_secs), (Some(1.25), Some(7509)));
        assert_eq!(r.temperature_c, Some(61.3));
        assert!(r.disk_free_gb <= r.disk_total_gb && r.disk_total_gb.is_some());
        assert!(r.disk_pct.is_some_and(|pct| (0.0..=100.0).contains(&pct)));
        assert_eq!(r.busy_programs, None, "nobody asked");

        write("proc/stat", "cpu  150 0 100 750 100 0 0 0 50 0\n")?;
        sampler.sample(false);
        assert_eq!(
            sampler.readings().cpu_pct,
            Some(50.0),
            "since the last sample"
        );
        assert_eq!(sampler.readings().cpu_history, [20.0, 50.0]);
        for _ in 0..100 {
            sampler.sample(false);
        }
        assert_eq!(sampler.readings().memory_history.len(), MAX_HISTORY);
        std::fs::remove_dir_all(&root)?;

        let mut nothing = Sampler::new(&root);
        nothing.sample(false);
        assert_eq!(nothing.readings(), &SystemReadings::default());
        Ok(())
    }
}
