//! Being woken when programs are held up, instead of looking again and again.
//!
//! The kernel can wake a program when others wait too long for the processor, memory or a disk
//! (kernel `Documentation/accounting/psi`, "Monitoring for pressure thresholds"). Until then this
//! costs nothing. Since Linux 6.5 every user may ask for it, with windows of whole two seconds.

use std::fs::File;
use std::io::{self, Write as _};
use std::path::Path;
use std::time::Duration;

use rustix::event::{PollFd, PollFlags, Timespec, poll};

/// What programs wait for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Want {
    /// Their turn on the processor.
    Processor,
    /// Memory: the machine moves it to a disk and back.
    Memory,
    /// A disk.
    Disk,
}

/// When to wake for what, in microseconds of every two seconds.
///
/// - Processor: half of the time. Something always waits a little on a machine that works.
/// - Memory: a tenth. Waiting for it is felt at once.
/// - Disk: a quarter, counting only the time in which nobody got on. A large copy holds up
///   itself and nobody else.
const TRIGGERS: [(Want, &str, &str); 3] = [
    (Want::Processor, "cpu", "some 1000000 2000000\0"),
    (Want::Memory, "memory", "some 200000 2000000\0"),
    (Want::Disk, "io", "full 500000 2000000\0"),
];

/// Wakes who waits for it when programs are held up.
#[derive(Debug)]
pub struct Alarm {
    files: Vec<(Want, File)>,
}

impl Alarm {
    /// Asks the kernel to be woken.
    ///
    /// # Errors
    /// The kernel does not measure it, or does not let this user ask.
    pub fn set(proc: &Path) -> io::Result<Self> {
        let set = |(want, name, when): (Want, &str, &str)| {
            let path = proc.join("pressure").join(name);
            let mut file = File::options().read(true).write(true).open(path)?;
            // In one piece: it is an order, not a text.
            file.write_all(when.as_bytes())?;
            Ok((want, file))
        };
        let files = TRIGGERS.into_iter().map(set).collect::<io::Result<_>>()?;
        Ok(Self { files })
    }

    /// Waits until programs are held up and says by what. Empty after `at_most`.
    ///
    /// # Errors
    /// The kernel has stopped measuring.
    pub fn wait(&self, at_most: Option<Duration>) -> io::Result<Vec<Want>> {
        let mut polled: Vec<PollFd<'_>> = self
            .files
            .iter()
            .map(|(_, file)| PollFd::new(file, PollFlags::PRI))
            .collect();
        let limit = at_most.and_then(|time| Timespec::try_from(time).ok());
        // A signal is no answer.
        while let Err(err) = poll(&mut polled, limit.as_ref()) {
            if err != rustix::io::Errno::INTR {
                return Err(err.into());
            }
        }
        if polled.iter().any(|f| f.revents().contains(PollFlags::ERR)) {
            return Err(io::Error::other("the kernel stopped measuring"));
        }
        let woken = self.files.iter().zip(&polled);
        Ok(woken
            .filter(|(_, polled)| polled.revents().contains(PollFlags::PRI))
            .map(|((want, _), _)| *want)
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_can_be_set_here_or_says_why_not() -> io::Result<()> {
        assert!(Alarm::set(Path::new("/nonexistent")).is_err());
        // Not every kernel and container lets a user ask.
        let Ok(alarm) = Alarm::set(Path::new("/proc")) else {
            return Ok(());
        };
        let _ = alarm.wait(Some(Duration::from_millis(1)))?;
        Ok(())
    }
}
