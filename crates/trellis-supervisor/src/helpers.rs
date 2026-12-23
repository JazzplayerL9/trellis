//! Launching sandboxed AI/MCP helpers whose role is assigned by the connection.
//!
//! This is the trust boundary for model-written code. A helper is never handed the path to
//! the public supervisor socket. Instead:
//!
//! 1. The supervisor creates a `socketpair` and keeps one end, served with a fixed
//!    [`AssignedRole`] ([`crate::server::serve_assigned_connection`]). The role is in force
//!    from the first byte, and a `Hello` claiming anything else is refused.
//! 2. It starts `trellis-sandbox-exec` (from `trellis-sandbox`) with the other end as stdin.
//!    The launcher confines itself with Landlock and seccomp, moves the socket to
//!    `TRELLIS_SUPERVISOR_FD`, and `exec`s the helper with a scrubbed environment and a private
//!    scratch directory as `HOME`.
//! 3. Inside the sandbox the helper cannot reach the public socket (or Wayland, D-Bus,
//!    `PipeWire`), cannot write config or dotfiles, and cannot signal or trace the desktop's
//!    processes, so the assigned connection is the only one it can ever have.
//!
//! Privacy Blackout applies from the start: no helper is launched while one is active, and
//! running helpers' connections are severed when one begins (as for every unverified role).
//! The helper process itself keeps running, confined, until it exits or is dropped; freezing
//! it (cgroup freezer) is planned.
//!
//! Dropping a [`RunningHelper`] kills the helper process.

use std::ffi::OsString;
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use thiserror::Error;
use tokio::task::JoinHandle;
use trellis_sandbox::{LaunchSpec, NetworkAccess, SandboxPolicy};

use crate::broker::SupervisorBroker;
use crate::server::{AssignedRole, serve_assigned_connection};

/// Longest helper name, which is also its scratch directory's name.
pub const MAX_HELPER_NAME_LEN: usize = 64;

/// What to run, and what it may touch beyond the sandbox baseline.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HelperSpec {
    /// Stable name (`[a-z0-9][a-z0-9-]*`, at most [`MAX_HELPER_NAME_LEN`] bytes). Also the
    /// name of its scratch directory, so the same helper keeps its files across runs.
    pub name: String,
    /// The role its connection is fixed to.
    pub role: AssignedRole,
    /// The program to run inside the sandbox.
    pub program: PathBuf,
    /// Arguments for `program`.
    pub args: Vec<OsString>,
    /// Whether IPv4/IPv6 sockets are allowed.
    pub network: NetworkAccess,
    /// Extra read+execute grants (for example a toolchain outside `/usr`).
    pub read_exec: Vec<PathBuf>,
    /// Extra read-only grants (for example a project directory shared with a tool).
    pub read_only: Vec<PathBuf>,
    /// Environment variables to pass through (for example an API key).
    pub env_passthrough: Vec<String>,
}

/// Why a helper was not started. Every variant means no helper process exists.
#[derive(Debug, Error)]
pub enum HelperError {
    /// The name is not a valid slug.
    #[error("invalid helper name `{0}`: use 1-64 of [a-z0-9-], starting with a letter or digit")]
    InvalidName(String),
    /// Privacy Blackout is active.
    #[error("helpers cannot start while Privacy Blackout Mode is active")]
    PrivacyBlackout,
    /// The scratch directory could not be prepared.
    #[error("cannot prepare scratch directory `{}`: {source}", path.display())]
    Scratch {
        /// The scratch directory.
        path: PathBuf,
        /// The underlying error.
        #[source]
        source: std::io::Error,
    },
    /// Creating the socket pair or starting the launcher failed.
    #[error("cannot start helper launcher `{}`: {source}", launcher.display())]
    Spawn {
        /// The launcher binary.
        launcher: PathBuf,
        /// The underlying error.
        #[source]
        source: std::io::Error,
    },
    /// The host layout (home, state directory) could not be determined.
    #[error("cannot locate the helper sandbox root: {0}")]
    HostLayout(String),
}

/// `true` if `name` is a valid helper name.
#[must_use]
pub fn valid_helper_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= MAX_HELPER_NAME_LEN
        && bytes
            .first()
            .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        && bytes
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
}

/// A started helper. Dropping it kills the helper process.
#[derive(Debug)]
pub struct RunningHelper {
    /// The launcher process, which becomes the helper after `exec`.
    pub child: tokio::process::Child,
    /// The task serving the helper's assigned connection.
    pub connection: JoinHandle<()>,
}

/// Starts helpers through `trellis-sandbox-exec`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HelperLauncher {
    launcher: PathBuf,
    sandbox_root: PathBuf,
}

impl HelperLauncher {
    /// The production launcher: `trellis-sandbox-exec` next to the running supervisor binary,
    /// and scratch directories under `$XDG_STATE_HOME/trellis/sandboxes`.
    ///
    /// # Errors
    /// Returns [`HelperError::HostLayout`] if the executable path or home directory cannot be
    /// determined.
    pub fn installed() -> Result<Self, HelperError> {
        let exe = std::env::current_exe().map_err(|e| HelperError::HostLayout(e.to_string()))?;
        let dir = exe
            .parent()
            .ok_or_else(|| HelperError::HostLayout("supervisor binary has no parent".into()))?;
        let host = trellis_sandbox::HostLayout::from_env()
            .map_err(|e| HelperError::HostLayout(e.to_string()))?;
        Ok(Self::new(
            dir.join(trellis_sandbox::LAUNCHER_BINARY),
            host.sandbox_root,
        ))
    }

    /// A launcher at an explicit path with an explicit scratch root (used by tests).
    #[must_use]
    pub fn new(launcher: impl Into<PathBuf>, sandbox_root: impl Into<PathBuf>) -> Self {
        Self {
            launcher: launcher.into(),
            sandbox_root: sandbox_root.into(),
        }
    }

    /// The scratch directory `spec` gets.
    #[must_use]
    pub fn scratch_dir(&self, spec: &HelperSpec) -> PathBuf {
        self.sandbox_root.join(&spec.name)
    }

    /// Builds the launcher contract for `spec`: the sandbox baseline, the spec's extra grants,
    /// its scratch directory as `HOME`, and the socket handoff on stdin.
    ///
    /// # Errors
    /// Returns [`HelperError::InvalidName`] for an invalid name.
    pub fn launch_spec(&self, spec: &HelperSpec) -> Result<LaunchSpec, HelperError> {
        if !valid_helper_name(&spec.name) {
            return Err(HelperError::InvalidName(spec.name.clone()));
        }
        let scratch = self.scratch_dir(spec);
        let mut policy = SandboxPolicy::baseline(&scratch);
        policy.read_exec.extend(spec.read_exec.iter().cloned());
        policy.read_only.extend(spec.read_only.iter().cloned());
        policy.network = spec.network;
        Ok(LaunchSpec {
            policy,
            scratch: Some(scratch),
            env_passthrough: spec.env_passthrough.clone(),
            ipc_stdin: true,
            report: true,
            program: spec.program.clone().into_os_string(),
            args: spec.args.clone(),
        })
    }

    /// Starts `spec` and serves its assigned connection on `broker`.
    ///
    /// # Errors
    /// Returns a [`HelperError`] (and starts nothing) for an invalid name, an active Privacy
    /// Blackout, a scratch directory that cannot be made private, or a launcher that cannot
    /// be started. A sandbox the kernel cannot enforce is refused by the launcher itself,
    /// which exits with status 125 before the helper runs.
    pub async fn spawn(
        &self,
        broker: &SupervisorBroker,
        spec: &HelperSpec,
    ) -> Result<RunningHelper, HelperError> {
        let launch = self.launch_spec(spec)?;
        if broker.is_privacy_active().await {
            return Err(HelperError::PrivacyBlackout);
        }
        let scratch = self.scratch_dir(spec);
        ensure_scratch(&scratch)?;

        let spawn_err = |source| HelperError::Spawn {
            launcher: self.launcher.clone(),
            source,
        };
        let (ours, theirs) = std::os::unix::net::UnixStream::pair().map_err(spawn_err)?;
        ours.set_nonblocking(true).map_err(spawn_err)?;
        let ours = tokio::net::UnixStream::from_std(ours).map_err(spawn_err)?;

        let child = tokio::process::Command::new(&self.launcher)
            .args(launch.to_args())
            .stdin(Stdio::from(OwnedFd::from(theirs)))
            .kill_on_drop(true)
            .spawn()
            .map_err(spawn_err)?;
        let connection = serve_assigned_connection(ours, broker.clone(), spec.role);
        tracing::info!(
            helper = %spec.name,
            role = ?spec.role,
            pid = child.id(),
            "started sandboxed helper"
        );
        Ok(RunningHelper { child, connection })
    }
}

fn ensure_scratch(dir: &Path) -> Result<(), HelperError> {
    trellis_proto::runtime_paths::ensure_private_dir(dir).map_err(|source| HelperError::Scratch {
        path: dir.to_path_buf(),
        source,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(name: &str) -> HelperSpec {
        HelperSpec {
            name: name.to_owned(),
            role: AssignedRole::AiAgent,
            program: PathBuf::from("/usr/bin/agent"),
            args: vec!["--serve".into()],
            network: NetworkAccess::Allowed,
            read_exec: vec![PathBuf::from("/opt/agent")],
            read_only: vec![PathBuf::from("/srv/project")],
            env_passthrough: vec!["ANTHROPIC_API_KEY".to_owned()],
        }
    }

    #[test]
    fn helper_names_are_strict_slugs() {
        for good in [
            "a",
            "0",
            "status-monitor",
            "tool-42",
            &"a".repeat(MAX_HELPER_NAME_LEN),
        ] {
            assert!(valid_helper_name(good), "{good}");
        }
        for bad in [
            "",
            "-lead",
            "Upper",
            "has space",
            "dot.dot",
            "../escape",
            "slash/inside",
            "under_score",
            &"a".repeat(MAX_HELPER_NAME_LEN + 1),
        ] {
            assert!(!valid_helper_name(bad), "{bad}");
        }
    }

    #[test]
    fn launch_spec_confines_scratch_hands_over_ipc_and_keeps_grants()
    -> Result<(), Box<dyn std::error::Error>> {
        let launcher = HelperLauncher::new("/usr/bin/trellis-sandbox-exec", "/state/sandboxes");
        let launch = launcher.launch_spec(&spec("status-monitor"))?;
        let scratch = PathBuf::from("/state/sandboxes/status-monitor");
        assert_eq!(launch.scratch.as_ref(), Some(&scratch));
        assert!(launch.policy.read_write.contains(&scratch));
        assert!(launch.ipc_stdin, "helpers always get the assigned socket");
        assert!(
            launch
                .policy
                .read_exec
                .contains(&PathBuf::from("/opt/agent"))
        );
        assert!(launch.policy.read_exec.contains(&PathBuf::from("/usr")));
        assert!(
            launch
                .policy
                .read_only
                .contains(&PathBuf::from("/srv/project"))
        );
        assert_eq!(launch.policy.network, NetworkAccess::Allowed);
        assert_eq!(launch.env_passthrough, vec!["ANTHROPIC_API_KEY".to_owned()]);
        assert_eq!(launch.program, OsString::from("/usr/bin/agent"));
        // The spec survives the launcher contract unchanged.
        assert_eq!(LaunchSpec::parse(launch.to_args())?, launch);
        Ok(())
    }

    #[test]
    fn invalid_names_never_reach_the_filesystem() {
        let launcher = HelperLauncher::new("/x", "/state/sandboxes");
        assert!(matches!(
            launcher.launch_spec(&spec("../../.config")),
            Err(HelperError::InvalidName(_))
        ));
    }

    #[test]
    fn assigned_roles_are_exactly_the_unprivileged_blocked_ones() {
        for role in [AssignedRole::AiAgent, AssignedRole::ExternalMcp] {
            let wire = role.client_role();
            assert!(wire.blocked_in_privacy_mode());
            assert!(!wire.may_control_privacy());
            assert!(!wire.may_publish_system_telemetry());
            assert!(!crate::role_verify::role_requires_verification(wire));
        }
        assert_eq!(
            AssignedRole::AiAgent.client_role(),
            trellis_proto::ClientRole::AiAgent
        );
        assert_eq!(
            AssignedRole::ExternalMcp.client_role(),
            trellis_proto::ClientRole::ExternalMcp
        );
    }
}
