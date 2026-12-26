//! The Landlock layer: filesystem, pathname-socket, TCP, abstract-socket and signal limits.
//!
//! [`restrict_self`] turns a validated [`SandboxPolicy`] into a Landlock ruleset and applies
//! it to the calling process (and everything it later `exec`s or forks). It requests every
//! right this crate knows (up to ABI 9's `ResolveUnix`) on a best-effort basis, then **fails
//! closed** unless the kernel enforced at least [`MINIMUM_ABI`]:
//!
//! | Kernel Landlock ABI | What is enforced |
//! |---|---|
//! | < 6 | Refused: no signal or abstract-socket scoping, so a helper could signal the compositor or reach abstract-socket services. |
//! | 6–8 | Filesystem, TCP, abstract-socket and signal scoping. Pathname Unix sockets are covered only by the seccomp layer (`socket(AF_UNIX)` denied). |
//! | ≥ 9 | All of the above plus `ResolveUnix`, so `connect(2)` to any pathname socket outside the sandbox fails in Landlock too. |
//!
//! A Landlock domain also stops the helper from `ptrace`-attaching to (or reading the
//! `/proc/<pid>/mem` and `environ` of) any process outside the domain. It does **not** protect
//! the helper from other same-UID processes, which can still trace it (subject to Yama).

use landlock::{
    ABI, Access, AccessFs, AccessNet, CompatLevel, Compatible, LandlockStatus, NetPort, Ruleset,
    RulesetAttr, RulesetCreatedAttr, RulesetError, RulesetStatus, Scope, path_beneath_rules,
};

use crate::SandboxError;
use crate::policy::{NetworkAccess, SandboxPolicy};

/// The newest ABI whose rights this crate requests. Pinned (not "latest") so a crate upgrade
/// never silently changes what the sandbox restricts.
pub const TARGET_ABI: ABI = ABI::V9;

/// The oldest kernel ABI the launcher accepts (signal and abstract-socket scoping).
pub const MINIMUM_ABI: ABI = ABI::V6;

/// What the kernel actually enforced, for logging and tests.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Enforcement {
    /// The ABI the restrictions were applied with (the lower of the kernel's and
    /// [`TARGET_ABI`]).
    pub abi: ABI,
    /// The kernel's own ABI when it is newer than any this crate knows, for information.
    pub kernel_abi: Option<i32>,
    /// Whether the ruleset was fully enforced at [`TARGET_ABI`].
    pub fully_enforced: bool,
    /// Whether pathname-socket `connect(2)` is restricted by Landlock (ABI ≥ 9).
    pub resolve_unix: bool,
}

/// Access rights for executable system paths.
fn read_exec_rights(abi: ABI) -> landlock::BitFlags<AccessFs> {
    AccessFs::from_read(abi)
}

/// Access rights for read-only paths: reading files and listing directories, no execute.
fn read_only_rights(abi: ABI) -> landlock::BitFlags<AccessFs> {
    AccessFs::from_read(abi) & !AccessFs::Execute
}

/// Access rights for writable paths: everything except execute (W^X) and except connecting to
/// pathname sockets, which is never granted.
fn read_write_rights(abi: ABI) -> landlock::BitFlags<AccessFs> {
    AccessFs::from_all(abi) & !AccessFs::Execute & !AccessFs::ResolveUnix
}

/// Applies `policy` to the calling process. `policy` must come from
/// [`SandboxPolicy::validate`].
///
/// This also sets `PR_SET_NO_NEW_PRIVS`, so set-uid binaries cannot regain privileges and
/// the seccomp layer can be installed afterwards without `CAP_SYS_ADMIN`.
///
/// # Errors
/// Returns [`SandboxError::Landlock`] if building or applying the ruleset fails, and
/// [`SandboxError::KernelTooOld`] if the kernel enforced less than [`MINIMUM_ABI`] or did
/// not set `no_new_privs`. On error the process may already be partially restricted and
/// must not run the helper.
pub fn restrict_self(policy: &SandboxPolicy) -> Result<Enforcement, SandboxError> {
    let err =
        |what: &str, e: &dyn std::fmt::Display| SandboxError::Landlock(format!("{what}: {e}"));
    let abi = TARGET_ABI;

    let mut ruleset = Ruleset::default()
        .set_compatibility(CompatLevel::BestEffort)
        .handle_access(AccessFs::from_all(abi))
        .map_err(|e| err("filesystem rights", &e))?
        .scope(Scope::from_all(abi))
        .map_err(|e| err("scopes", &e))?;
    if policy.network != NetworkAccess::Allowed {
        // Handling TCP rights denies every bind and connect but those a port rule allows.
        ruleset = ruleset
            .handle_access(AccessNet::from_all(abi))
            .map_err(|e| err("network rights", &e))?;
    }

    let port = match policy.network {
        NetworkAccess::ConnectTo(port) => Some(Ok::<_, RulesetError>(NetPort::new(
            port,
            AccessNet::ConnectTcp,
        ))),
        NetworkAccess::Denied | NetworkAccess::Allowed => None,
    };

    let status = ruleset
        .create()
        .map_err(|e| err("create", &e))?
        .add_rules(port)
        .map_err(|e| err("port rule", &e))?
        .add_rules(path_beneath_rules(&policy.read_exec, read_exec_rights(abi)))
        .map_err(|e| err("read+exec rules", &e))?
        .add_rules(path_beneath_rules(&policy.read_only, read_only_rights(abi)))
        .map_err(|e| err("read-only rules", &e))?
        .add_rules(path_beneath_rules(
            &policy.read_write,
            read_write_rights(abi),
        ))
        .map_err(|e| err("read+write rules", &e))?
        .restrict_self()
        .map_err(|e| err("restrict_self", &e))?;

    let (effective, kernel_abi) = match status.landlock {
        LandlockStatus::Available {
            effective_abi,
            kernel_abi,
        } => (effective_abi, kernel_abi),
        LandlockStatus::NotEnabled | LandlockStatus::NotImplemented => (ABI::Unsupported, None),
    };
    // `effective_abi` is the newest ABI both the kernel and the crate know; we only requested
    // rights up to TARGET_ABI, so that is the most that can be in force.
    let effective = effective.min(TARGET_ABI);
    let enforcement = Enforcement {
        abi: effective,
        kernel_abi,
        fully_enforced: status.ruleset == RulesetStatus::FullyEnforced,
        resolve_unix: effective >= ABI::V9,
    };
    check_enforcement(&enforcement, &status.ruleset, status.no_new_privs)?;
    Ok(enforcement)
}

/// The fail-closed decision, separated from the syscalls so it can be tested exhaustively.
///
/// # Errors
/// Returns [`SandboxError::KernelTooOld`] when the effective ABI is below [`MINIMUM_ABI`],
/// nothing was enforced, or `no_new_privs` is not set.
pub fn check_enforcement(
    enforcement: &Enforcement,
    ruleset: &RulesetStatus,
    no_new_privs: bool,
) -> Result<(), SandboxError> {
    if *ruleset == RulesetStatus::NotEnforced || enforcement.abi < MINIMUM_ABI {
        return Err(SandboxError::KernelTooOld {
            found: enforcement.abi.to_string(),
            required: MINIMUM_ABI.to_string(),
        });
    }
    if !no_new_privs {
        return Err(SandboxError::KernelTooOld {
            found: "no_new_privs not set".to_owned(),
            required: "PR_SET_NO_NEW_PRIVS".to_owned(),
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn enforcement(abi: ABI) -> Enforcement {
        Enforcement {
            abi,
            kernel_abi: None,
            fully_enforced: abi >= TARGET_ABI,
            resolve_unix: abi >= ABI::V9,
        }
    }

    #[test]
    fn abi_below_minimum_is_refused_and_minimum_is_accepted() {
        for abi in [ABI::Unsupported, ABI::V1, ABI::V4, ABI::V5] {
            assert!(
                matches!(
                    check_enforcement(&enforcement(abi), &RulesetStatus::PartiallyEnforced, true),
                    Err(SandboxError::KernelTooOld { .. })
                ),
                "{abi}"
            );
        }
        for abi in [ABI::V6, ABI::V8, ABI::V9, ABI::V10] {
            assert!(
                check_enforcement(&enforcement(abi), &RulesetStatus::PartiallyEnforced, true)
                    .is_ok(),
                "{abi}"
            );
        }
    }

    #[test]
    fn not_enforced_or_missing_no_new_privs_is_refused_even_on_new_kernels() {
        assert!(
            check_enforcement(&enforcement(ABI::V9), &RulesetStatus::NotEnforced, true).is_err()
        );
        assert!(
            check_enforcement(&enforcement(ABI::V9), &RulesetStatus::FullyEnforced, false).is_err()
        );
        assert!(
            check_enforcement(&enforcement(ABI::V9), &RulesetStatus::FullyEnforced, true).is_ok()
        );
    }

    #[test]
    fn rights_tiers_never_grant_execute_on_writable_or_socket_connect_anywhere() {
        let abi = TARGET_ABI;
        assert!(read_exec_rights(abi).contains(AccessFs::Execute));
        assert!(!read_only_rights(abi).contains(AccessFs::Execute));
        assert!(read_only_rights(abi).contains(AccessFs::ReadFile));
        assert!(!read_write_rights(abi).contains(AccessFs::Execute));
        assert!(read_write_rights(abi).contains(AccessFs::WriteFile));
        for rights in [
            read_exec_rights(abi),
            read_only_rights(abi),
            read_write_rights(abi),
        ] {
            assert!(!rights.contains(AccessFs::ResolveUnix));
        }
    }
}
