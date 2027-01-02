//! How long programs had to wait, from `/proc/pressure` (kernel `Documentation/accounting/psi`).
//!
//! Use alone does not say that anything is slow: a busy processor is a good thing while nobody
//! waits. This is what `systemd-oomd` decides by.

use std::path::Path;

/// Shares of the last ten seconds, in percent, in which something waited.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Pressure {
    /// At least one program waited for the processor.
    pub cpu: f64,
    /// At least one waited for memory: the machine is moving memory to the disk and back.
    pub memory: f64,
    /// None got on because of it.
    pub memory_all: f64,
    /// At least one waited for a disk.
    pub disk: f64,
    /// None got on because of it.
    pub disk_all: f64,
}

/// The pressure now. `None` if the kernel does not measure it.
#[must_use]
pub fn read(proc: &Path) -> Option<Pressure> {
    let of = |name: &str| std::fs::read_to_string(proc.join("pressure").join(name)).ok();
    let (cpu, memory, disk) = (of("cpu")?, of("memory")?, of("io")?);
    Some(Pressure {
        cpu: last_ten(&cpu, "some")?,
        memory: last_ten(&memory, "some")?,
        memory_all: last_ten(&memory, "full").unwrap_or_default(),
        disk: last_ten(&disk, "some")?,
        disk_all: last_ten(&disk, "full").unwrap_or_default(),
    })
}

fn last_ten(text: &str, who: &str) -> Option<f64> {
    let line = text.lines().find_map(|line| line.strip_prefix(who))?;
    let share = line
        .split_whitespace()
        .find_map(|part| part.strip_prefix("avg10="))?;
    share.parse().ok()
}

#[cfg(test)]
mod tests {
    use trellis_test_support::scratch::ScratchDir;

    use super::*;

    #[test]
    fn the_last_ten_seconds_are_read() -> std::io::Result<()> {
        let dir = ScratchDir::new("pressure")?;
        assert_eq!(read(&dir), None);
        std::fs::create_dir(dir.join("pressure"))?;
        let some = |share: &str| format!("some avg10={share} avg60=9.00 avg300=9.00 total=1\n");
        let both = |a: &str, b: &str| some(a) + &format!("full avg10={b} avg60=9.00 total=1\n");
        std::fs::write(dir.join("pressure/cpu"), some("21.48"))?;
        std::fs::write(dir.join("pressure/memory"), both("3.50", "1.25"))?;
        std::fs::write(dir.join("pressure/io"), both("0.50", "0.00"))?;
        let expected = Pressure {
            cpu: 21.48,
            memory: 3.5,
            memory_all: 1.25,
            disk: 0.5,
            disk_all: 0.0,
        };
        assert_eq!(read(&dir), Some(expected));
        Ok(())
    }
}
