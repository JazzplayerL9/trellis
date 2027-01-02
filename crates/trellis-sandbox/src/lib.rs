//! # `trellis-sandbox` — the boundary between the desktop and AI/MCP helper code
//!
//! Runs a program so that it cannot reach files, desktop sockets or the network beyond what it
//! was granted. It works on its own, without the rest of Trellis:
//!
//! - in your own process, just before `exec`: [`SandboxPolicy::baseline`],
//!   [`SandboxPolicy::validate`], [`enforce::restrict_self`], [`seccomp::install`]
//!   (`examples/run_confined.rs` is a complete program);
//! - or through the `trellis-sandbox-exec` program, whose arguments [`LaunchSpec::to_args`] writes.
//!
//! ## What it needs
//! Linux on x86-64 with Landlock ABI 6 (kernel 6.12) or newer, and no privileges. On anything less
//! it refuses instead of running the program with a weaker sandbox. It uses no crate of ours. Two
//! names say Trellis: scratch folders in `$HOME` must be below `$XDG_STATE_HOME/trellis/sandboxes`
//! for the launcher, and a socket handed over is announced in [`IPC_FD_ENV`].
//!
//! The crate is not API-stable: pin the version.
//!
//! ## Why
//! Trellis's long-term plan is software made on demand: AI agents, MCP servers and
//! short-lived generated tools. That code is written by a model and read by nobody, so it
//! must not be able to do what an ordinary same-UID process can: rewrite
//! `~/.config/trellis` or dotfiles, connect to the Wayland/D-Bus/`PipeWire` sockets, signal or
//! `ptrace` the compositor, or claim a privileged role on the supervisor socket.
//!
//! ## What this crate owns
//! - **Policy ([`policy`])**: what a helper may touch, and validation that refuses grants
//!   which would quietly void the sandbox (`/`, `$HOME`, the runtime directory, writable
//!   paths in `$HOME` outside the scratch root).
//! - **Landlock ([`enforce`])**: filesystem, pathname-socket (`ResolveUnix`, ABI 9), TCP,
//!   abstract-socket and signal restrictions. Fails closed below ABI 6.
//! - **seccomp ([`seccomp`])**: a second, kernel-version-independent layer: no new Unix
//!   sockets, no `AF_INET`/`AF_INET6` unless allowed, no `io_uring`, no `ptrace`, no x32.
//! - **Descriptor handoff ([`handoff`])**: moves the supervisor's pre-connected socket from
//!   stdin to fd ≥ 3, seals every other descriptor before `exec`, and lets the helper claim it.
//! - **Hardening ([`harden`])**: for a process that holds something private (what was copied):
//!   no core dump, no debugger, no new privileges. It is not applied to helpers.
//! - **Dialing ([`dialing`])**: for a trusted process that connects to known TCP ports itself.
//! - **Launcher contract ([`args`])**: the versioned command line of `trellis-sandbox-exec`.
//! - **The launcher binary (`trellis-sandbox-exec`)**: applies all of the above to itself,
//!   single-threaded, and then `exec`s the helper with a scrubbed environment.
//!
//! ## What it does NOT own
//! - Deciding *which* helpers run or what their role is: that is `trellis-supervisor`,
//!   which assigns the role to the connection it hands over, so a helper never claims one.
//! - Protecting helpers *from* other same-UID processes (they can still `ptrace` the helper,
//!   subject to Yama). The sandbox protects the desktop from the helper, not the reverse.
//! - Resource limits (CPU, memory, process count) and Wayland access; both are planned.
//!
//! ## Research notes
//! Surveyed per Rule #5 (see `ATTRIBUTION.md`): GNOME Mutter hands clients it spawns a
//! pre-tagged `socketpair` (`WAYLAND_SOCKET`) and gates globals by that tag, which is the model
//! for the supervisor's role-by-connection design. `KWin` and COSMIC trust any unsandboxed
//! client and restrict only those tagged through `wp_security_context_v1` (Flatpak tags the
//! listener it bind-mounts into the sandbox). Hyprland identifies clients by
//! `/proc/<pid>/exe`, which its own docs note an external sandbox must back up; that is the
//! weak pattern `trellis-supervisor`'s old role check used. Niri exposes a second
//! `-restricted` socket for sandboxes. dwl and xfwm4 have no per-client isolation. No GPL code
//! was copied; only the ideas above are used.

pub mod args;
pub mod dialing;
pub mod enforce;
pub mod handoff;
pub mod harden;
pub mod policy;
pub mod seccomp;
pub mod shield;

use std::ffi::OsString;
use std::path::PathBuf;

use thiserror::Error;

pub use args::{LaunchSpec, SANDBOX_CONTRACT_VERSION};
pub use handoff::{IPC_FD_ENV, take_inherited_ipc_fd};
pub use policy::{HostLayout, NetworkAccess, SandboxPolicy};

/// The fixed `PATH` inside the sandbox: only the system directories the baseline grants.
pub const SANDBOX_PATH: &str = "/usr/local/bin:/usr/bin:/bin";

/// File name of the launcher binary, installed next to `trellis-supervisor`.
pub const LAUNCHER_BINARY: &str = "trellis-sandbox-exec";

/// Exit status of the launcher when it refuses to run the helper (sandbox setup failed).
/// Chosen like `env(1)` and `chroot(1)`: 125 means "the wrapper failed, not the program".
pub const EXIT_SANDBOX_FAILED: u8 = 125;

/// Everything that can stop a helper from being sandboxed. Every variant means the helper
/// was **not** started.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum SandboxError {
    /// A policy path does not exist or cannot be resolved.
    #[error("cannot use `{}` in the sandbox policy: {error}", path.display())]
    PathUnavailable {
        /// The path as given.
        path: PathBuf,
        /// The underlying I/O error.
        error: String,
    },
    /// A policy grant would undermine the sandbox.
    #[error("refusing to grant `{}`: {reason}", path.display())]
    PolicyRejected {
        /// The (canonicalized, where possible) path.
        path: PathBuf,
        /// Why the grant is refused.
        reason: &'static str,
    },
    /// The host layout (`$HOME`, runtime directory) could not be determined.
    #[error("cannot determine host layout: {0}")]
    HostLayout(String),
    /// Building or applying the Landlock ruleset failed.
    #[error("landlock: {0}")]
    Landlock(String),
    /// The kernel enforces less than the sandbox requires.
    #[error("kernel sandboxing too weak: found {found}, need {required}")]
    KernelTooOld {
        /// What the kernel provided.
        found: String,
        /// What is required.
        required: String,
    },
    /// Building or installing the seccomp filter failed.
    #[error("seccomp: {0}")]
    Seccomp(String),
    /// The launcher's arguments violate the [`args`] contract.
    #[error("usage: {0}")]
    Usage(String),
    /// Moving or claiming the supervisor socket failed.
    #[error("descriptor handoff: {0}")]
    Handoff(String),
}

/// Builds the helper's complete environment.
///
/// Nothing is inherited implicitly: the result holds the fixed [`SANDBOX_PATH`], `HOME` and
/// `TMPDIR` set to `scratch` (or `/nonexistent` when there is none), [`IPC_FD_ENV`] when a
/// socket is handed over, and the variables named in [`args::DEFAULT_ENV_PASSTHROUGH`] and
/// `passthrough` that `lookup` finds. In particular `WAYLAND_DISPLAY`, `DISPLAY`,
/// `DBUS_SESSION_BUS_ADDRESS`, `XDG_RUNTIME_DIR` and `SSH_AUTH_SOCK` are dropped.
pub fn child_environment<F>(
    scratch: Option<&std::path::Path>,
    ipc_fd: Option<std::os::fd::RawFd>,
    passthrough: &[String],
    lookup: F,
) -> Vec<(OsString, OsString)>
where
    F: Fn(&str) -> Option<OsString>,
{
    let home: OsString = scratch.map_or_else(|| "/nonexistent".into(), |p| p.as_os_str().into());
    let mut env: Vec<(OsString, OsString)> = vec![
        ("PATH".into(), SANDBOX_PATH.into()),
        ("HOME".into(), home.clone()),
        ("TMPDIR".into(), home),
    ];
    if let Some(fd) = ipc_fd {
        env.push((IPC_FD_ENV.into(), fd.to_string().into()));
    }
    let names = args::DEFAULT_ENV_PASSTHROUGH
        .iter()
        .copied()
        .chain(passthrough.iter().map(String::as_str));
    for name in names {
        if !args::env_name_allowed(name) || env.iter().any(|(k, _)| k == name) {
            continue;
        }
        if let Some(value) = lookup(name) {
            env.push((name.into(), value));
        }
    }
    env
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    fn host_env(name: &str) -> Option<OsString> {
        match name {
            "LANG" => Some("en_US.UTF-8".into()),
            "ANTHROPIC_API_KEY" => Some("sk-test".into()),
            "WAYLAND_DISPLAY" => Some("wayland-1".into()),
            "LD_PRELOAD" => Some("/tmp/evil.so".into()),
            _ => None,
        }
    }

    fn get<'a>(env: &'a [(OsString, OsString)], key: &str) -> Option<&'a OsString> {
        env.iter().find(|(k, _)| k == key).map(|(_, v)| v)
    }

    #[test]
    fn environment_is_built_from_scratch_not_inherited() {
        let env = child_environment(
            Some(Path::new("/s/tool")),
            Some(3),
            &["ANTHROPIC_API_KEY".to_owned(), "LD_PRELOAD".to_owned()],
            host_env,
        );
        assert_eq!(get(&env, "PATH"), Some(&OsString::from(SANDBOX_PATH)));
        assert_eq!(get(&env, "HOME"), Some(&OsString::from("/s/tool")));
        assert_eq!(get(&env, "TMPDIR"), Some(&OsString::from("/s/tool")));
        assert_eq!(get(&env, IPC_FD_ENV), Some(&OsString::from("3")));
        assert_eq!(get(&env, "LANG"), Some(&OsString::from("en_US.UTF-8")));
        assert_eq!(
            get(&env, "ANTHROPIC_API_KEY"),
            Some(&OsString::from("sk-test"))
        );
        // Never passed, even when asked for or present on the host.
        assert_eq!(get(&env, "WAYLAND_DISPLAY"), None);
        assert_eq!(get(&env, "LD_PRELOAD"), None);
        // Unset host variables are simply absent.
        assert_eq!(get(&env, "TZ"), None);
    }

    #[test]
    fn without_scratch_or_socket_home_is_nonexistent_and_no_fd_is_advertised() {
        let env = child_environment(None, None, &[], host_env);
        assert_eq!(get(&env, "HOME"), Some(&OsString::from("/nonexistent")));
        assert_eq!(get(&env, IPC_FD_ENV), None);
        // A caller cannot override the launcher's own variables via passthrough.
        let env = child_environment(None, None, &["PATH".to_owned()], |_| Some("x".into()));
        assert_eq!(get(&env, "PATH"), Some(&OsString::from(SANDBOX_PATH)));
        assert_eq!(env.iter().filter(|(k, _)| k == "PATH").count(), 1);
    }
}
