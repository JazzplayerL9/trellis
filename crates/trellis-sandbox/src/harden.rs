//! The other direction: protects a process of the desktop that holds something private from
//! other programs of the same user.

use rustix::process::{DumpableBehavior, Resource, Rlimit, set_dumpable_behavior, setrlimit};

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
