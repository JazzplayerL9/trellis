//! The figures of the whole machine: processor time, memory, time since it started.
//!
//! `proc_stat(5)`, `proc_meminfo(5)`, `proc_uptime(5)`. Memory in use is
//! `MemTotal - MemAvailable`, what `free(1)` and GNOME System Monitor report.

use std::path::Path;

/// Processor time since the machine started, in ticks.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Processor {
    /// Spent working.
    pub busy: u64,
    /// All of it.
    pub total: u64,
}

/// Memory in KiB.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Memory {
    /// In use.
    pub used: u64,
    /// All there is.
    pub total: u64,
    /// Swap in use.
    pub swap_used: u64,
    /// All swap there is.
    pub swap_total: u64,
}

/// The processor time. Waiting for I/O counts as idle, and guest time is already part of user
/// time.
#[must_use]
pub fn processor(proc: &Path) -> Option<Processor> {
    let stat = std::fs::read_to_string(proc.join("stat")).ok()?;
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
    Some(Processor {
        busy: total.saturating_sub(idle),
        total,
    })
}

/// The memory.
#[must_use]
pub fn memory(proc: &Path) -> Option<Memory> {
    let meminfo = std::fs::read_to_string(proc.join("meminfo")).ok()?;
    let field = |name: &str| -> Option<u64> {
        let line = meminfo.lines().find_map(|line| line.strip_prefix(name))?;
        line.split_whitespace().next()?.parse().ok()
    };
    let total = field("MemTotal:")?;
    let swap_total = field("SwapTotal:").unwrap_or_default();
    Some(Memory {
        used: total.saturating_sub(field("MemAvailable:")?),
        total,
        swap_used: swap_total.saturating_sub(field("SwapFree:").unwrap_or_default()),
        swap_total,
    })
}

/// Whole seconds since the machine started.
#[must_use]
pub fn uptime(proc: &Path) -> Option<u64> {
    let text = std::fs::read_to_string(proc.join("uptime")).ok()?;
    text.split(['.', ' ']).next()?.trim().parse().ok()
}

#[cfg(test)]
mod tests {
    use trellis_test_support::scratch::ScratchDir;

    use super::*;

    #[test]
    fn figures_come_from_the_kernels_files() -> std::io::Result<()> {
        let dir = ScratchDir::new("figures")?;
        assert_eq!(
            (processor(&dir), memory(&dir), uptime(&dir)),
            (None, None, None)
        );
        std::fs::write(
            dir.join("stat"),
            "cpu  100 0 100 700 100 0 0 0 50 0\ncpu0 1 1\n",
        )?;
        let text = "MemTotal: 100 kB\nMemFree: 1 kB\nMemAvailable: 60 kB\nSwapTotal: 50 kB\n\
                    SwapFree: 20 kB\n";
        std::fs::write(dir.join("meminfo"), text)?;
        std::fs::write(dir.join("uptime"), "7509.55 1000.00\n")?;
        let expected = Processor {
            busy: 200,
            total: 1000,
        };
        assert_eq!(processor(&dir), Some(expected));
        let expected = Memory {
            used: 40,
            total: 100,
            swap_used: 30,
            swap_total: 50,
        };
        assert_eq!(memory(&dir), Some(expected));
        assert_eq!(uptime(&dir), Some(7509));
        Ok(())
    }
}
