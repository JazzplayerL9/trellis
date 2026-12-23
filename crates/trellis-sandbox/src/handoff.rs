//! Handing the pre-connected supervisor socket to a sandboxed helper.
//!
//! The supervisor creates a `socketpair`, keeps one end (whose role it fixes server-side) and
//! starts `trellis-sandbox-exec` with the other end as **stdin**, which `std::process` can do
//! without any `unsafe`. The launcher then:
//!
//! 1. [`move_stdin_to_ipc_fd`]: checks that stdin really is a socket, duplicates it to the
//!    lowest free descriptor ≥ 3, and points stdin at `/dev/null`.
//! 2. [`seal_descriptors_for_exec`], immediately before `exec`: marks **every** descriptor
//!    ≥ 3 close-on-exec, then clears the flag on the IPC socket alone. Landlock does not
//!    restrict descriptors a process already holds, so anything else leaking through `exec`
//!    would be a hole in the sandbox.
//!
//! The helper learns the descriptor number from [`IPC_FD_ENV`] (`TRELLIS_SUPERVISOR_FD`),
//! the same convention as `WAYLAND_SOCKET`, and claims it once with [`take_inherited_ipc_fd`].

use std::fs::File;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, OwnedFd, RawFd};
use std::sync::atomic::{AtomicBool, Ordering};

use rustix::fs::FileType;
use rustix::io::FdFlags;

use crate::SandboxError;

/// Environment variable naming the inherited supervisor socket's descriptor number.
pub const IPC_FD_ENV: &str = "TRELLIS_SUPERVISOR_FD";

/// The lowest descriptor number the IPC socket may occupy (above stdin/stdout/stderr).
pub const MIN_IPC_FD: RawFd = 3;

fn handoff(message: impl Into<String>) -> SandboxError {
    SandboxError::Handoff(message.into())
}

fn ensure_socket(fd: BorrowedFd<'_>) -> Result<(), SandboxError> {
    let stat = rustix::fs::fstat(fd).map_err(|e| handoff(format!("fstat: {e}")))?;
    if FileType::from_raw_mode(stat.st_mode) == FileType::Socket {
        Ok(())
    } else {
        Err(handoff("descriptor is not a socket"))
    }
}

/// Launcher side: moves the socket on stdin to a descriptor ≥ [`MIN_IPC_FD`] (still
/// close-on-exec) and replaces stdin with `/dev/null`.
///
/// # Errors
/// Returns [`SandboxError::Handoff`] if stdin is not a socket or a descriptor operation fails.
pub fn move_stdin_to_ipc_fd() -> Result<OwnedFd, SandboxError> {
    let stdin = std::io::stdin();
    ensure_socket(stdin.as_fd())?;
    let ipc = rustix::io::fcntl_dupfd_cloexec(stdin.as_fd(), MIN_IPC_FD)
        .map_err(|e| handoff(format!("dup stdin: {e}")))?;
    let null = File::open("/dev/null").map_err(|e| handoff(format!("open /dev/null: {e}")))?;
    rustix::stdio::dup2_stdin(&null).map_err(|e| handoff(format!("replace stdin: {e}")))?;
    Ok(ipc)
}

/// Launcher side, the last step before `exec`: makes every descriptor ≥ 3 close-on-exec
/// except `keep`.
///
/// # Errors
/// Returns [`SandboxError::Handoff`] if `close_range(2)` (Linux ≥ 5.11) or `fcntl` fails.
pub fn seal_descriptors_for_exec(keep: Option<&OwnedFd>) -> Result<(), SandboxError> {
    // SAFETY: with CLOSE_RANGE_CLOEXEC, close_range only sets the FD_CLOEXEC flag on open
    // descriptors in the range; it closes nothing, so no owned descriptor is invalidated and
    // no Rust I/O object is affected. The arguments are plain integers.
    let rc = unsafe {
        libc::close_range(
            MIN_IPC_FD.unsigned_abs(),
            libc::c_uint::MAX,
            libc::CLOSE_RANGE_CLOEXEC.cast_signed(),
        )
    };
    if rc != 0 {
        return Err(handoff(format!(
            "close_range: {}",
            std::io::Error::last_os_error()
        )));
    }
    if let Some(fd) = keep {
        rustix::io::fcntl_setfd(fd, FdFlags::empty())
            .map_err(|e| handoff(format!("clear close-on-exec: {e}")))?;
    }
    Ok(())
}

/// Parses an [`IPC_FD_ENV`] value: a decimal descriptor number ≥ [`MIN_IPC_FD`].
#[must_use]
pub fn parse_ipc_fd(value: &str) -> Option<RawFd> {
    if value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    value.parse::<RawFd>().ok().filter(|fd| *fd >= MIN_IPC_FD)
}

static IPC_FD_TAKEN: AtomicBool = AtomicBool::new(false);

/// Helper side: claims the inherited supervisor socket named by [`IPC_FD_ENV`].
///
/// Returns `Ok(None)` when the variable is unset (the helper was not started with a socket).
/// The returned descriptor is made close-on-exec, so it does not leak into processes the
/// helper starts.
///
/// # Errors
/// Returns [`SandboxError::Handoff`] if the variable is malformed, the descriptor is not an
/// open socket, or the socket was already claimed in this process.
pub fn take_inherited_ipc_fd() -> Result<Option<OwnedFd>, SandboxError> {
    let Some(raw) = std::env::var_os(IPC_FD_ENV) else {
        return Ok(None);
    };
    let fd = raw
        .to_str()
        .and_then(parse_ipc_fd)
        .ok_or_else(|| handoff(format!("{IPC_FD_ENV} is not a descriptor number ≥ 3")))?;
    if IPC_FD_TAKEN.swap(true, Ordering::SeqCst) {
        return Err(handoff(
            "the inherited supervisor socket was already claimed",
        ));
    }
    // SAFETY: `fd` is only borrowed for the duration of the fstat/fcntl checks below; if it is
    // not open they fail with EBADF and we return without taking ownership.
    let borrowed = unsafe { BorrowedFd::borrow_raw(fd) };
    ensure_socket(borrowed)?;
    // SAFETY: the launcher contract places the socket at exactly this descriptor and nothing
    // else in a freshly exec'd helper owns it; we checked above that it is an open socket, and
    // IPC_FD_TAKEN guarantees this ownership claim happens at most once per process.
    let owned = unsafe { OwnedFd::from_raw_fd(borrowed.as_raw_fd()) };
    rustix::io::fcntl_setfd(&owned, FdFlags::CLOEXEC)
        .map_err(|e| handoff(format!("set close-on-exec: {e}")))?;
    Ok(Some(owned))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ipc_fd_values_are_strict_decimal_and_above_stdio() {
        assert_eq!(parse_ipc_fd("3"), Some(3));
        assert_eq!(parse_ipc_fd("17"), Some(17));
        for bad in [
            "",
            "0",
            "1",
            "2",
            "-3",
            "+3",
            " 3",
            "3 ",
            "0x3",
            "3a",
            "99999999999",
        ] {
            assert_eq!(parse_ipc_fd(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn non_socket_descriptors_are_refused() -> Result<(), Box<dyn std::error::Error>> {
        let file = File::open("/dev/null")?;
        assert!(matches!(
            ensure_socket(file.as_fd()),
            Err(SandboxError::Handoff(_))
        ));
        let (a, _b) = std::os::unix::net::UnixStream::pair()?;
        assert!(ensure_socket(a.as_fd()).is_ok());
        Ok(())
    }
}
