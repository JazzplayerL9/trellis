//! For a process that has to make TCP connections itself, but only to known ports.
//!
//! Not a sandbox: files and programs stay as they are. After [`only_tcp_to`] the process and
//! everything it starts can connect over TCP to the given ports and nowhere else, and can open
//! no other kind of internet socket: no UDP (so no DNS packets of its own and no QUIC), no raw one,
//! no listener.
//!
//! What it does **not** do:
//! * Landlock's rules name ports, not addresses. Every machine with one of these ports open can be
//!   reached, the printers included, also by what the process starts, such as a program that runs
//!   the AI's scripts. Which machine is dialled is up to whoever dials.
//! * Unix sockets stay. Names still resolve, through systemd-resolved's socket, and a lookup can
//!   carry data out. The session bus can be reached, and what listens there has no such limits.
//!
//! Landlock's network rules only know TCP, so the seccomp filter ([`crate::seccomp::build_dialing_filter`])
//! refuses the protocols next to it, such as MPTCP, and connecting while sending.

use landlock::{
    ABI, Access, AccessNet, CompatLevel, Compatible, NetPort, Ruleset, RulesetAttr,
    RulesetCreatedAttr, RulesetStatus,
};

use crate::{SandboxError, seccomp};

/// The first Landlock ABI with rules for TCP.
const TCP_ABI: ABI = ABI::V4;

/// Leaves this process only TCP connections to `ports`. It must have one thread only.
///
/// # Errors
/// [`SandboxError`] if the kernel cannot do that; part of it may then hold already.
pub fn only_tcp_to(ports: &[u16]) -> Result<(), SandboxError> {
    let err =
        |what: &str, e: &dyn std::fmt::Display| SandboxError::Landlock(format!("{what}: {e}"));
    let filter = seccomp::build_dialing_filter()?;
    let rules = ports
        .iter()
        .map(|port| Ok::<_, landlock::RulesetError>(NetPort::new(*port, AccessNet::ConnectTcp)));
    let status = Ruleset::default()
        .set_compatibility(CompatLevel::HardRequirement)
        .handle_access(AccessNet::from_all(TCP_ABI))
        .map_err(|e| err("network rights", &e))?
        .create()
        .map_err(|e| err("create", &e))?
        .add_rules(rules)
        .map_err(|e| err("ports", &e))?
        .restrict_self()
        .map_err(|e| err("restrict_self", &e))?;
    if status.ruleset != RulesetStatus::FullyEnforced || !status.no_new_privs {
        return Err(SandboxError::Landlock("not enforced".to_owned()));
    }
    seccomp::install(&filter)
}
