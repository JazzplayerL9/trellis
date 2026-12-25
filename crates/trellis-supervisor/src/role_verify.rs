//! Best-effort verification of privileged [`ClientRole`] claims using Unix peer credentials.
//!
//! A client announces its role in its first `Hello` frame. Without verification any local
//! process could claim [`ClientRole::Compositor`] and publish fake WM state or switch
//! Privacy Blackout off. This module raises the bar: for every role that may publish
//! WM, privacy, or system state (and for [`ClientRole::Shell`], which is exempt from
//! Privacy Blackout severance), the supervisor reads the peer's PID via `SO_PEERCRED`
//! (`tokio::net::UnixStream::peer_cred`), resolves `/proc/<pid>/exe`, and requires the
//! executable's file name to match the binary that legitimately owns the role.
//!
//! # What this is NOT
//! This is **not a security boundary**. Any process running under the same UID can defeat
//! it, for example by executing the real `trellis-comp` binary with crafted inputs, by
//! `ptrace`-attaching to a legitimate process, by `LD_PRELOAD`, or by copying any binary to
//! a file named `trellis-comp`. PIDs can also be recycled between `SO_PEERCRED` capture and
//! the `/proc` lookup if the peer exits in between. The check only stops casual or buggy
//! clients (e.g. an AI tool naively sending `"role":"compositor"`) from escalating.
//! Unprivileged roles ([`ClientRole::AiAgent`], [`ClientRole::ExternalMcp`],
//! [`ClientRole::Cli`]) are accepted without verification because claiming them grants no
//! additional capability.
//!
//! The real boundary for AI/MCP code is [`crate::helpers`]: such helpers run in
//! `trellis-sandbox` (Landlock + seccomp), cannot reach the public socket this module guards,
//! and receive a connection whose role the supervisor assigned. This check only matters for
//! the desktop's own components, which connect to the public socket.

use std::ffi::OsStr;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use trellis_proto::ClientRole;

/// Suffix the kernel appends to `/proc/<pid>/exe` targets whose file was unlinked
/// (e.g. after a package upgrade replaced the binary while it was running).
const DELETED_SUFFIX: &str = " (deleted)";

/// Returns `true` if claiming `role` must be verified against the peer executable.
///
/// [`ClientRole::Compositor`] controls WM/privacy state, [`ClientRole::SystemDaemon`] may
/// publish audio/power telemetry, and [`ClientRole::Shell`] is never severed by Privacy
/// Blackout, so an AI client claiming it would evade severance. [`ClientRole::AiActions`] can
/// change the desktop, so only Trellis's own AI programs may claim it.
#[must_use]
pub const fn role_requires_verification(role: ClientRole) -> bool {
    matches!(
        role,
        ClientRole::Compositor
            | ClientRole::Shell
            | ClientRole::SystemDaemon
            | ClientRole::AiActions
    )
}

/// Executable file names permitted to claim `role` under the production policy.
///
/// [`ClientRole::SystemDaemon`] maps to `trellis-supervisor` because today every system
/// bridge (`logind`, `UPower`, `PipeWire`) runs in-process; an out-of-process helper must be
/// the supervisor binary itself. Unverified roles return an empty slice.
#[must_use]
pub const fn expected_binary_names(role: ClientRole) -> &'static [&'static str] {
    match role {
        ClientRole::Compositor => &["trellis-comp"],
        ClientRole::Shell => &["trellis-shell", "trellis-safe-shell"],
        ClientRole::SystemDaemon => &["trellis-supervisor"],
        ClientRole::AiActions => &[
            "trellis-desktop-mcp",
            "trellis-workbench-mcp",
            "trellis-ai",
        ],
        ClientRole::AiAgent | ClientRole::ExternalMcp | ClientRole::Cli => &[],
    }
}

/// Extracts the executable file name from a `/proc/<pid>/exe` link target, stripping the
/// kernel's `" (deleted)"` suffix. Returns `None` for paths without a UTF-8 file name.
#[must_use]
pub fn exe_file_name(exe_path: &Path) -> Option<&str> {
    let name = exe_path.file_name().and_then(OsStr::to_str)?;
    Some(name.strip_suffix(DELETED_SUFFIX).unwrap_or(name))
}

/// Production policy: returns `true` if `exe_path` names a binary allowed to claim `role`.
///
/// Unverified roles always return `true`.
#[must_use]
pub fn exe_matches_role(role: ClientRole, exe_path: &Path) -> bool {
    if !role_requires_verification(role) {
        return true;
    }
    exe_file_name(exe_path).is_some_and(|name| expected_binary_names(role).contains(&name))
}

/// Reason a privileged role claim was rejected.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RoleRejection {
    /// The kernel did not report a peer PID for the socket.
    NoPeerPid,
    /// `/proc/<pid>/exe` could not be resolved (peer exited, or `/proc` unavailable).
    ExeUnresolvable {
        /// PID whose executable lookup failed.
        pid: i32,
        /// Human-readable I/O error.
        error: String,
    },
    /// The peer executable is not permitted to claim the role.
    ExeMismatch {
        /// Resolved executable path of the peer.
        exe: PathBuf,
    },
}

impl fmt::Display for RoleRejection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoPeerPid => f.write_str("peer PID unavailable from SO_PEERCRED"),
            Self::ExeUnresolvable { pid, error } => {
                write!(f, "cannot resolve /proc/{pid}/exe: {error}")
            }
            Self::ExeMismatch { exe } => {
                write!(
                    f,
                    "peer executable `{}` may not claim this role",
                    exe.display()
                )
            }
        }
    }
}

/// Policy closure deciding whether an executable path may claim a role.
type ExePolicy = dyn Fn(ClientRole, &Path) -> bool + Send + Sync;

/// Injectable verifier for privileged role claims.
///
/// The server is constructed with a `RoleVerifier`; production uses
/// [`RoleVerifier::default`] (the `/proc/<pid>/exe` file-name check described in the
/// [module docs](self)). Tests run inside the cargo test harness binary, so they inject a
/// policy via [`RoleVerifier::with_exe_policy`] while still exercising the real
/// `SO_PEERCRED` + `/proc` resolution path.
#[derive(Clone)]
pub struct RoleVerifier {
    policy: Arc<ExePolicy>,
    proc_root: PathBuf,
}

impl fmt::Debug for RoleVerifier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RoleVerifier")
            .field("proc_root", &self.proc_root)
            .finish_non_exhaustive()
    }
}

impl Default for RoleVerifier {
    fn default() -> Self {
        Self::with_exe_policy(exe_matches_role)
    }
}

impl RoleVerifier {
    /// Builds a verifier that resolves `/proc/<pid>/exe` and asks `policy` whether the
    /// executable may claim the role. `policy` is only consulted for roles where
    /// [`role_requires_verification`] is `true`.
    #[must_use]
    pub fn with_exe_policy<F>(policy: F) -> Self
    where
        F: Fn(ClientRole, &Path) -> bool + Send + Sync + 'static,
    {
        Self {
            policy: Arc::new(policy),
            proc_root: PathBuf::from("/proc"),
        }
    }

    /// Overrides the procfs root (default `/proc`); intended for tests using a temp dir.
    #[must_use]
    pub fn with_proc_root(mut self, proc_root: impl Into<PathBuf>) -> Self {
        self.proc_root = proc_root.into();
        self
    }

    /// Verifies that the peer identified by `pid` may claim `role`.
    ///
    /// # Errors
    /// Returns a [`RoleRejection`] when `role` requires verification and the PID is missing,
    /// the executable cannot be resolved, or the policy rejects it.
    pub fn verify(&self, role: ClientRole, pid: Option<i32>) -> Result<(), RoleRejection> {
        if !role_requires_verification(role) {
            return Ok(());
        }
        let pid = pid.ok_or(RoleRejection::NoPeerPid)?;
        let link = self.proc_root.join(pid.to_string()).join("exe");
        let exe = std::fs::read_link(&link).map_err(|err| RoleRejection::ExeUnresolvable {
            pid,
            error: err.to_string(),
        })?;
        if (self.policy)(role, &exe) {
            Ok(())
        } else {
            Err(RoleRejection::ExeMismatch { exe })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exe_matching_strips_deleted_suffix_and_requires_exact_name() {
        assert!(exe_matches_role(
            ClientRole::Compositor,
            Path::new("/usr/bin/trellis-comp")
        ));
        assert!(exe_matches_role(
            ClientRole::Compositor,
            Path::new("/usr/bin/trellis-comp (deleted)")
        ));
        assert!(!exe_matches_role(
            ClientRole::Compositor,
            Path::new("/usr/bin/trellis-comp-evil")
        ));
        assert!(!exe_matches_role(
            ClientRole::Compositor,
            Path::new("/usr/bin/trellis-shell")
        ));
        assert!(exe_matches_role(
            ClientRole::Shell,
            Path::new("/opt/x/trellis-shell")
        ));
        assert!(exe_matches_role(
            ClientRole::Shell,
            Path::new("/opt/x/trellis-safe-shell")
        ));
        assert!(!exe_matches_role(
            ClientRole::Shell,
            Path::new("/usr/bin/python3")
        ));
        assert!(exe_matches_role(
            ClientRole::SystemDaemon,
            Path::new("/usr/bin/trellis-supervisor")
        ));
        assert!(!exe_matches_role(
            ClientRole::SystemDaemon,
            Path::new("/usr/bin/trellis-comp")
        ));
        for (exe, allowed) in [
            ("/usr/bin/trellis-desktop-mcp", true),
            ("/usr/bin/trellis-ai", true),
            ("/usr/bin/trellis-workbench-mcp", true),
            ("/usr/bin/trellis-workbench", false),
            ("/usr/bin/trellis-ai-x", false),
            ("/usr/bin/python3", false),
            ("/usr/bin/claude", false),
        ] {
            assert_eq!(
                exe_matches_role(ClientRole::AiActions, Path::new(exe)),
                allowed,
                "{exe}"
            );
        }
        // Unprivileged roles never need a match.
        assert!(exe_matches_role(
            ClientRole::AiAgent,
            Path::new("/usr/bin/python3")
        ));
        assert!(exe_matches_role(ClientRole::Cli, Path::new("")));
    }

    #[test]
    fn the_verified_roles_are_exactly_these() {
        assert!(role_requires_verification(ClientRole::Compositor));
        assert!(role_requires_verification(ClientRole::Shell));
        assert!(role_requires_verification(ClientRole::SystemDaemon));
        assert!(role_requires_verification(ClientRole::AiActions));
        assert!(!role_requires_verification(ClientRole::AiAgent));
        assert!(!role_requires_verification(ClientRole::ExternalMcp));
        assert!(!role_requires_verification(ClientRole::Cli));
    }

    #[test]
    fn verify_resolves_exe_link_under_proc_root() -> Result<(), Box<dyn std::error::Error>> {
        let root = std::env::temp_dir().join(format!(
            "trellis-roleverify-{}-{:?}",
            std::process::id(),
            std::time::SystemTime::now()
        ));
        let pid_dir = root.join("4242");
        std::fs::create_dir_all(&pid_dir)?;
        std::os::unix::fs::symlink("/usr/bin/trellis-comp (deleted)", pid_dir.join("exe"))?;
        let verifier = RoleVerifier::default().with_proc_root(&root);

        assert_eq!(verifier.verify(ClientRole::Compositor, Some(4242)), Ok(()));
        assert_eq!(
            verifier.verify(ClientRole::Shell, Some(4242)),
            Err(RoleRejection::ExeMismatch {
                exe: PathBuf::from("/usr/bin/trellis-comp (deleted)")
            })
        );
        assert_eq!(
            verifier.verify(ClientRole::Compositor, None),
            Err(RoleRejection::NoPeerPid)
        );
        assert!(matches!(
            verifier.verify(ClientRole::Compositor, Some(4243)),
            Err(RoleRejection::ExeUnresolvable { pid: 4243, .. })
        ));
        // Unprivileged roles never touch /proc.
        assert_eq!(verifier.verify(ClientRole::AiAgent, None), Ok(()));
        std::fs::remove_dir_all(&root)?;
        Ok(())
    }
}
