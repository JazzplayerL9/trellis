//! What the keeper's process does to itself before it holds anything, so that what was copied
//! stays in it.
//!
//! - [`harden_process`]: no core dump, no debugger, no new privileges. For every way to run it.
//! - [`confine`]: no files, no new sockets, no signals to other processes (Landlock and
//!   seccomp, from `trellis-sandbox`). Only for a keeper that was handed its connection, as
//!   one that connects by itself needs its socket again after a restart of the compositor.
//! - [`buffer`]: memory for content, kept out of swap as far as the system's limit for locked
//!   memory goes (`RLIMIT_MEMLOCK`, often 8 MiB: enough for text, not for a large picture).
//!
//! Each is best effort and says what did not take: a keeper with one shield less is still
//! better than losing every copy, and the content is in the reach of the same user's programs
//! anyway while its own program offers it.

use rustix::process::{DumpableBehavior, Resource, Rlimit, set_dumpable_behavior, setrlimit};
use trellis_sandbox::{NetworkAccess, SandboxError, SandboxPolicy};
use zeroize::Zeroizing;

/// Makes this process harder to read from outside: no core dumps, no debugger or
/// `/proc/<pid>/mem` for other programs of the same user, and no way to gain privileges.
///
/// Call it once, first thing. The result names what did not take, for a log line.
#[must_use]
pub fn harden_process() -> Vec<&'static str> {
    let mut failed = Vec::new();
    let no_core = Rlimit {
        current: Some(0),
        maximum: Some(0),
    };
    if setrlimit(Resource::Core, no_core).is_err() {
        failed.push("core dump limit");
    }
    if set_dumpable_behavior(DumpableBehavior::NotDumpable).is_err() {
        failed.push("not dumpable");
    }
    if rustix::thread::set_no_new_privs(true).is_err() {
        failed.push("no new privileges");
    }
    failed
}

/// Takes away from this process, for good, everything but the descriptors it has: it opens no
/// file, makes no socket but netlink, and signals and traces nobody.
///
/// Call it when everything needed is open and before a second thread exists.
///
/// # Errors
/// [`SandboxError`] if the kernel enforces less. The process may be restricted in part then,
/// which harms nothing it does.
pub fn confine() -> Result<(), SandboxError> {
    let nothing = SandboxPolicy {
        read_exec: Vec::new(),
        read_only: Vec::new(),
        read_write: Vec::new(),
        network: NetworkAccess::Denied,
    };
    let landlock = trellis_sandbox::enforce::restrict_self(&nothing);
    // The second layer works without the first.
    let filter = trellis_sandbox::seccomp::build_filter(NetworkAccess::Denied)?;
    trellis_sandbox::seccomp::install(&filter)?;
    landlock.map(|_| ())
}

/// An empty buffer with room for `capacity` bytes of content: zeroed when dropped, and not
/// written to swap if the system lets the process lock that much memory.
#[must_use]
pub fn buffer(capacity: usize) -> Zeroizing<Vec<u8>> {
    let mut buffer = Zeroizing::new(Vec::<u8>::with_capacity(capacity));
    if capacity > 0 {
        let start = buffer.as_mut_ptr().cast();
        // SAFETY: `start` and `capacity` describe one live allocation of this vector. `mlock`
        // changes neither its content nor who may use it, and rounding to whole pages only
        // locks neighbours too, which harms nothing. The lock is not taken back by hand; it
        // ends when the allocator returns the pages.
        let _ = unsafe { rustix::mm::mlock(start, buffer.capacity()) };
    }
    buffer
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_buffer_is_locked_in_memory() -> Result<(), Box<dyn std::error::Error>> {
        let locked = || -> Result<u64, Box<dyn std::error::Error>> {
            let status = std::fs::read_to_string("/proc/self/status")?;
            let line = status
                .lines()
                .find_map(|line| line.strip_prefix("VmLck:"))
                .ok_or("no VmLck")?;
            Ok(line.trim().trim_end_matches(" kB").parse()?)
        };
        let limit = rustix::process::getrlimit(Resource::Memlock).current;
        let before = locked()?;
        let content = buffer(256 * 1024);
        assert!(content.is_empty());
        assert!(content.capacity() >= 256 * 1024);
        if limit.is_none_or(|bytes| bytes >= 1024 * 1024) {
            assert!(locked()? >= before + 256, "the buffer is not locked");
        }
        assert_eq!(buffer(0).capacity(), 0);
        Ok(())
    }
}
