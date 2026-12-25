//! `trellis-sandbox-exec`: sandbox this process, then `exec` an AI/MCP helper in its place.
//!
//! Started by `trellis-supervisor` with the [`trellis_sandbox::args`] contract. The order of
//! operations matters and is deliberate:
//!
//! 1. Parse and validate everything (no restriction yet, so errors are easy to report).
//! 2. Move the supervisor socket off stdin ([`trellis_sandbox::handoff`]).
//! 3. Compile the seccomp program (allocation happens before any restriction).
//! 4. Apply Landlock, which also sets `PR_SET_NO_NEW_PRIVS`; refuse if the kernel is too weak.
//! 5. Install seccomp.
//! 6. Seal every descriptor but the socket, then `exec`.
//!
//! The launcher is single-threaded, which matters: Landlock and seccomp apply to the calling
//! thread, so no other thread may exist to escape them. Any failure exits with status 125
//! and the helper never runs.

use std::io::Write as _;
use std::os::fd::AsRawFd;
use std::os::unix::process::CommandExt as _;
use std::process::{Command, ExitCode};

use trellis_sandbox::{
    EXIT_SANDBOX_FAILED, HostLayout, LaunchSpec, SandboxError, child_environment, enforce, handoff,
    seccomp,
};

/// Status when the helper program exists but cannot be executed.
const EXIT_CANNOT_EXEC: u8 = 126;
/// Status when the helper program cannot be found.
const EXIT_NOT_FOUND: u8 = 127;

fn report(message: &str) {
    let _ = writeln!(std::io::stderr(), "trellis-sandbox-exec: {message}");
}

fn run() -> Result<std::io::Error, SandboxError> {
    let spec = LaunchSpec::parse(std::env::args_os().skip(1))?;
    let host = HostLayout::from_env()?;
    let policy = spec.policy.validate(&host)?;
    let scratch = match &spec.scratch {
        Some(dir) => {
            Some(
                std::fs::canonicalize(dir).map_err(|e| SandboxError::PathUnavailable {
                    path: dir.clone(),
                    error: e.to_string(),
                })?,
            )
        }
        None => None,
    };

    let ipc = if spec.ipc_stdin {
        Some(handoff::move_stdin_to_ipc_fd()?)
    } else {
        None
    };
    let env = child_environment(
        scratch.as_deref(),
        ipc.as_ref().map(AsRawFd::as_raw_fd),
        &spec.env_passthrough,
        |name: &str| std::env::var_os(name),
    );
    let filter = seccomp::build_filter(policy.network)?;
    let mut command = Command::new(&spec.program);
    command.args(&spec.args).env_clear().envs(env);
    if let Some(dir) = &scratch {
        command.current_dir(dir);
    } else {
        command.current_dir("/");
    }

    // A helper killed by seccomp (or crashing) must not leave a core dump: it may hold API
    // keys or desktop state. A hard limit of 0 cannot be raised again without privileges.
    rustix::process::setrlimit(
        rustix::process::Resource::Core,
        rustix::process::Rlimit {
            current: Some(0),
            maximum: Some(0),
        },
    )
    .map_err(|e| SandboxError::Handoff(format!("disable core dumps: {e}")))?;

    let enforcement = enforce::restrict_self(&policy)?;
    seccomp::install(&filter)?;
    if spec.report {
        report(&format!(
            "landlock_abi={} kernel_abi={} fully_enforced={} resolve_unix={} network={}",
            enforcement.abi,
            enforcement
                .kernel_abi
                .map_or_else(|| enforcement.abi.to_string(), |v| v.to_string()),
            enforcement.fully_enforced,
            enforcement.resolve_unix,
            policy.network.to_wire(),
        ));
    }
    handoff::seal_descriptors_for_exec(ipc.as_ref())?;
    // Only returns on failure.
    Ok(command.exec())
}

fn main() -> ExitCode {
    match run() {
        Ok(exec_error) => {
            report(&format!("cannot execute helper: {exec_error}"));
            if exec_error.kind() == std::io::ErrorKind::NotFound {
                ExitCode::from(EXIT_NOT_FOUND)
            } else {
                ExitCode::from(EXIT_CANNOT_EXEC)
            }
        }
        Err(err) => {
            report(&format!("refusing to start helper: {err}"));
            ExitCode::from(EXIT_SANDBOX_FAILED)
        }
    }
}
