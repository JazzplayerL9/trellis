//! Moving the bytes of a copy through pipes without ever waiting for the other side.
//!
//! A program can deliver slowly, endlessly or never, and a program that pastes can stop
//! reading. Both ends here are non-blocking and are stepped from the keeper's loop: a step
//! does what is possible now and returns. Limits on size live here; limits on time are the
//! keeper's, which drops a transfer when its time is up.
//!
//! Buffers never leave stale copies behind: they grow into a fresh allocation and zero the
//! old one, and are zeroed when dropped. They are kept out of swap where the system allows
//! ([`crate::shield::buffer`]).

use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::rc::Rc;

use rustix::fs::{OFlags, fcntl_setfl};
use rustix::io::Errno;
use rustix::pipe::{PipeFlags, pipe_with};
use zeroize::Zeroizing;

/// How much is read per step at most, so that one fast sender cannot hold the loop.
const STEP_BYTES: usize = 1024 * 1024;

/// What a step of a [`Reading`] came to.
#[derive(Debug)]
pub enum ReadStep {
    /// Nothing more for now; the other side still has the pipe open.
    Wait,
    /// The other side closed the pipe: this is all of it.
    Done(Zeroizing<Vec<u8>>),
    /// More than the limit arrived. What was read is dropped.
    TooBig,
    /// The pipe failed.
    Failed,
}

/// Appends `chunk` to `buf` without letting `Vec` reallocate: a bigger buffer is made, and
/// the old one is zeroed as it is dropped.
fn append(buf: &mut Zeroizing<Vec<u8>>, chunk: &[u8]) {
    let needed = buf.len().saturating_add(chunk.len());
    if needed > buf.capacity() {
        let roomy = needed.max(buf.capacity().saturating_mul(2)).max(4096);
        let mut bigger = crate::shield::buffer(roomy);
        bigger.extend_from_slice(buf);
        *buf = bigger;
    }
    buf.extend_from_slice(chunk);
}

/// One type of a copy on its way in.
#[derive(Debug)]
pub struct Reading {
    fd: OwnedFd,
    buf: Zeroizing<Vec<u8>>,
    limit: usize,
}

impl Reading {
    /// Opens a pipe. Returns the reading side, which accepts at most `limit` bytes, and the
    /// end to hand to the program that delivers.
    ///
    /// # Errors
    /// Returns the OS error if no pipe can be made.
    pub fn open(limit: usize) -> std::io::Result<(Self, OwnedFd)> {
        let (read, write) = pipe_with(PipeFlags::CLOEXEC)?;
        fcntl_setfl(&read, OFlags::NONBLOCK)?;
        let reading = Self {
            fd: read,
            buf: Zeroizing::new(Vec::new()),
            limit,
        };
        Ok((reading, write))
    }

    /// The descriptor to wait on for reading.
    #[must_use]
    pub fn fd(&self) -> BorrowedFd<'_> {
        self.fd.as_fd()
    }

    /// Reads what is there now.
    pub fn step(&mut self) -> ReadStep {
        let mut chunk = Zeroizing::new([0_u8; 16 * 1024]);
        let mut this_step = 0_usize;
        while this_step < STEP_BYTES {
            match rustix::io::read(&self.fd, chunk.as_mut_slice()) {
                Ok(0) => return ReadStep::Done(std::mem::take(&mut self.buf)),
                Ok(count) => {
                    let got = chunk.get(..count).unwrap_or_default();
                    if self.buf.len().saturating_add(got.len()) > self.limit {
                        self.buf = Zeroizing::new(Vec::new());
                        return ReadStep::TooBig;
                    }
                    append(&mut self.buf, got);
                    this_step = this_step.saturating_add(count);
                }
                Err(Errno::AGAIN) => return ReadStep::Wait,
                Err(Errno::INTR) => {}
                Err(_) => return ReadStep::Failed,
            }
        }
        ReadStep::Wait
    }
}

/// One type of a kept entry on its way out to a program that pastes.
#[derive(Debug)]
pub struct Writing {
    fd: OwnedFd,
    data: Rc<Zeroizing<Vec<u8>>>,
    at: usize,
}

impl Writing {
    /// Starts sending `data` into `fd`, the end a pasting program gave.
    ///
    /// # Errors
    /// Returns the OS error if `fd` cannot be made non-blocking; nothing is sent then.
    pub fn start(fd: OwnedFd, data: Rc<Zeroizing<Vec<u8>>>) -> std::io::Result<Self> {
        fcntl_setfl(&fd, OFlags::NONBLOCK)?;
        Ok(Self { fd, data, at: 0 })
    }

    /// The descriptor to wait on for writing.
    #[must_use]
    pub fn fd(&self) -> BorrowedFd<'_> {
        self.fd.as_fd()
    }

    /// Writes what fits now. `true` when this transfer is over: all was sent, or the other
    /// side is gone.
    pub fn step(&mut self) -> bool {
        loop {
            let rest = self.data.get(self.at..).unwrap_or_default();
            if rest.is_empty() {
                return true;
            }
            match rustix::io::write(&self.fd, rest) {
                Ok(0) => return true,
                Ok(count) => self.at = self.at.saturating_add(count),
                Err(Errno::AGAIN) => return false,
                Err(Errno::INTR) => {}
                Err(_) => return true,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Read as _, Write as _};

    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn a_slow_sender_is_waited_for_and_its_end_is_the_end() -> TestResult {
        let (mut reading, write) = Reading::open(100)?;
        assert!(matches!(reading.step(), ReadStep::Wait));
        let mut write = std::fs::File::from(write);
        write.write_all(b"git ")?;
        assert!(matches!(reading.step(), ReadStep::Wait));
        write.write_all(b"status")?;
        drop(write);
        match reading.step() {
            ReadStep::Done(data) => assert_eq!(data.as_slice(), b"git status"),
            other => return Err(format!("{other:?}").into()),
        }
        Ok(())
    }

    #[test]
    fn exactly_the_limit_is_taken_and_one_byte_more_is_not() -> TestResult {
        let (mut reading, write) = Reading::open(8)?;
        let mut write = std::fs::File::from(write);
        write.write_all(b"12345678")?;
        drop(write);
        assert!(matches!(reading.step(), ReadStep::Done(data) if data.len() == 8));

        let (mut reading, write) = Reading::open(8)?;
        let mut write = std::fs::File::from(write);
        write.write_all(b"123456789")?;
        assert!(matches!(reading.step(), ReadStep::TooBig));
        Ok(())
    }

    #[test]
    fn growing_keeps_every_byte_in_order() -> TestResult {
        let (mut reading, write) = Reading::open(1 << 20)?;
        let sent: Vec<u8> = (0..200_000_u32).map(|n| (n % 251) as u8).collect();
        let to_send = sent.clone();
        let writer = std::thread::spawn(move || std::fs::File::from(write).write_all(&to_send));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let got = loop {
            match reading.step() {
                ReadStep::Done(data) => break data,
                ReadStep::Wait if std::time::Instant::now() < deadline => {
                    std::thread::sleep(std::time::Duration::from_millis(1));
                }
                other => return Err(format!("{other:?}").into()),
            }
        };
        writer.join().map_err(|_| "writer panicked")??;
        assert!(got.as_slice() == sent.as_slice());
        Ok(())
    }

    #[test]
    fn a_reader_that_stops_reading_never_blocks_and_one_that_left_ends_it() -> TestResult {
        let (read, write) = pipe_with(PipeFlags::CLOEXEC)?;
        // More than a pipe holds.
        let data = Rc::new(Zeroizing::new(vec![7_u8; 1 << 20]));
        let mut writing = Writing::start(write, Rc::clone(&data))?;
        assert!(
            !writing.step(),
            "the pipe is full, the transfer is not over"
        );
        assert!(!writing.step());
        let mut read = std::fs::File::from(read);
        let mut got = vec![0_u8; 4096];
        read.read_exact(&mut got)?;
        assert!(got.iter().all(|byte| *byte == 7));
        drop(read);
        assert!(writing.step(), "nobody reads any more");

        let (read, write) = pipe_with(PipeFlags::CLOEXEC)?;
        let mut writing = Writing::start(write, Rc::new(Zeroizing::new(b"pwd".to_vec())))?;
        assert!(writing.step());
        drop(writing);
        let mut all = Vec::new();
        std::fs::File::from(read).read_to_end(&mut all)?;
        assert_eq!(all, b"pwd");
        Ok(())
    }
}
