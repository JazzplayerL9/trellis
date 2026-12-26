//! Runs a program that can read the system but not your files, sockets or network.
//!
//! ```text
//! cargo run -p trellis-sandbox --example run_confined -- ls /usr      # works
//! cargo run -p trellis-sandbox --example run_confined -- ls ~         # permission denied
//! ```
//!
//! It confines itself and then becomes the program, so no other process is involved. This has to
//! happen while there is only one thread: the restrictions apply to the calling thread and to
//! what it starts.

use std::error::Error;
use std::os::unix::process::CommandExt as _;
use std::process::Command;

use trellis_sandbox::{HostLayout, SandboxPolicy, child_environment, enforce, handoff, seccomp};

fn main() -> Result<(), Box<dyn Error>> {
    let mut args = std::env::args_os().skip(1);
    let program = args.next().ok_or("usage: run_confined PROGRAM [ARG]..")?;

    // The one place the program may write to. Ours to choose, and nothing else is in it.
    let scratch = std::env::temp_dir().join(format!("run-confined-{}", std::process::id()));
    std::fs::create_dir(&scratch)?;

    // System folders to read and run from, the scratch folder, no network. `validate` refuses
    // grants that would make the sandbox pointless, such as a whole home directory.
    let policy = SandboxPolicy::baseline(&scratch).validate(&HostLayout::from_env()?)?;
    let filter = seccomp::build_filter(policy.network)?;

    // Nothing of the environment is passed on but locale, time zone and terminal type.
    let environment = child_environment(Some(&scratch), None, &[], |name| std::env::var_os(name));
    let mut command = Command::new(program);
    command
        .args(args)
        .env_clear()
        .envs(environment)
        .current_dir(&scratch);

    enforce::restrict_self(&policy)?; // files, sockets, signals; fails on a kernel too old
    seccomp::install(&filter)?; // system calls
    handoff::seal_descriptors_for_exec(None)?; // no open file comes along

    // Returns only if the program could not be started.
    Err(command.exec().into())
}
