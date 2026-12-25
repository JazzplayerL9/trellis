//! Locks the calling process into what it already holds.
//!
//! `trellis-printer-link` calls [`lock`] before it reads a byte from the printer. From then on
//! the kernel refuses it every file, every program, every new socket of any kind, and
//! giving the ones it has another end: a TCP socket could otherwise be disconnected and connected
//! to another machine, or listen. What is left is the connection to the one printer, and the pair of
//! sockets to the gateway.
//!
//! ## Research notes (AGENTS.md Rule #5)
//! * **`connect(2)`**: `AF_UNSPEC` dissolves an association, after which another can be made.
//! * Landlock and seccomp as in `trellis-sandbox`. Landlock's TCP rules know ports, not
//!   addresses, so they alone could not name one printer.

use trellis_sandbox::{NetworkAccess, SandboxPolicy, enforce, seccomp};

/// Locks this process. It must have one thread only.
///
/// # Errors
/// Why the kernel did not. Nothing may be done then.
pub fn lock() -> Result<(), String> {
    let nothing = SandboxPolicy {
        read_exec: Vec::new(),
        read_only: Vec::new(),
        read_write: Vec::new(),
        network: NetworkAccess::Denied,
    };
    let filter = seccomp::build_sealed_filter().map_err(|e| e.to_string())?;
    // A crash must not write a key to a core dump, and no other program may read this one's
    // memory. The gateway cannot do the second: the supervisor would no longer see which
    // program it is, and refuse its cards.
    rustix::process::set_dumpable_behavior(rustix::process::DumpableBehavior::NotDumpable)
        .map_err(|e| e.to_string())?;
    no_core_dump()?;
    enforce::restrict_self(&nothing).map_err(|e| e.to_string())?;
    seccomp::install(&filter).map_err(|e| e.to_string())
}

/// No core dumps of this process or its children.
///
/// # Errors
/// Why not.
pub fn no_core_dump() -> Result<(), String> {
    let none = rustix::process::Rlimit {
        current: Some(0),
        maximum: Some(0),
    };
    rustix::process::setrlimit(rustix::process::Resource::Core, none).map_err(|e| e.to_string())
}
