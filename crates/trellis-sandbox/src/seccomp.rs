//! The seccomp-bpf layer: closes the doors Landlock does not (or might not) cover.
//!
//! Landlock is the primary filesystem and IPC boundary, but seccomp adds a second, ABI-
//! independent layer that works even on kernels whose Landlock lacks newer access rights:
//!
//! - **No new Unix sockets** (`socket(AF_UNIX, ..)` fails with `EPERM`). A helper keeps the
//!   one pre-connected supervisor socket it inherited, but cannot open another connection to
//!   any pathname or abstract socket (supervisor, Wayland, D-Bus, `PipeWire`, X11, keyring,
//!   `ssh-agent`). `socketpair(2)` stays allowed: it can only connect a process to itself.
//! - **No `AF_INET`/`AF_INET6` sockets** when [`NetworkAccess::Denied`], covering UDP, which
//!   Landlock's network rules (TCP only) do not.
//! - **No `io_uring`**: its `IORING_OP_SOCKET`/`IORING_OP_CONNECT` operations never pass
//!   through the `socket(2)` filter, so leaving it open would bypass the rules above.
//! - **No `ptrace` or `process_vm_readv`/`process_vm_writev`.** Landlock already confines
//!   these to the sandbox's own processes; this keeps them off even inside it.
//! - **No x32 system calls** (x86-64 only). An x32 call reports the x86-64 audit
//!   architecture but sets bit 30 of the syscall number, so a filter keyed on exact x86-64
//!   numbers would never match it. Any syscall number with that bit set kills the process.
//!   (`CONFIG_X86_X32_ABI=y` is common, for example on `linux-zen`.)
//!
//! Calls from any other architecture (for example the 32-bit `int 0x80` ABI) kill the process:
//! `seccompiler`'s architecture check does that before any rule runs.
//!
//! Denials return `EPERM` so well-behaved programs see an ordinary error, except the x32 and
//! foreign-architecture cases, which have no legitimate use here.

use std::collections::BTreeMap;

use seccompiler::{
    BpfProgram, SeccompAction, SeccompCmpArgLen, SeccompCmpOp, SeccompCondition, SeccompFilter,
    SeccompRule, TargetArch, sock_filter,
};

use crate::SandboxError;
use crate::policy::NetworkAccess;

/// `AF_UNIX` from `<sys/socket.h>`.
pub const AF_UNIX: u64 = 1;
/// `AF_INET` from `<sys/socket.h>`.
pub const AF_INET: u64 = 2;
/// `AF_INET6` from `<sys/socket.h>`.
pub const AF_INET6: u64 = 10;

/// `AF_NETLINK` from `<sys/socket.h>`.
const AF_NETLINK: u64 = 16;
/// `SOCK_STREAM` from `<sys/socket.h>`.
const SOCK_STREAM: u64 = 1;
/// `IPPROTO_TCP` from `<netinet/in.h>`.
const IPPROTO_TCP: u64 = 6;
/// `MSG_FASTOPEN` from `<sys/socket.h>`.
const MSG_FASTOPEN: u64 = 0x2000_0000;

/// `EPERM`, returned for every denied call.
const EPERM: u32 = 1;

/// Bit 30, set in every x32 syscall number (`__X32_SYSCALL_BIT`).
pub const X32_SYSCALL_BIT: u32 = 0x4000_0000;

/// `SECCOMP_RET_KILL_PROCESS` from `<linux/seccomp.h>`.
const SECCOMP_RET_KILL_PROCESS: u32 = 0x8000_0000;

/// Offset of `nr` in `struct seccomp_data`.
const SECCOMP_DATA_NR_OFFSET: u32 = 0;
/// Offset of `arch` in `struct seccomp_data`.
const SECCOMP_DATA_ARCH_OFFSET: u32 = 4;

// BPF opcodes from `<linux/bpf_common.h>`.
/// `BPF_LD | BPF_W | BPF_ABS` (`0x00 | 0x00 | 0x20`).
const BPF_LD_W_ABS: u16 = 0x20;
/// `BPF_JMP | BPF_JEQ | BPF_K` (`0x05 | 0x10 | 0x00`).
const BPF_JMP_JEQ_K: u16 = 0x15;
/// `BPF_JMP | BPF_JGE | BPF_K` (`0x05 | 0x30 | 0x00`).
const BPF_JMP_JGE_K: u16 = 0x35;
const BPF_RET_K: u16 = 0x06;

/// x86-64 syscall numbers the filter denies (from `<asm/unistd_64.h>`).
#[cfg(target_arch = "x86_64")]
mod nr {
    pub const SOCKET: i64 = 41;
    pub const CONNECT: i64 = 42;
    pub const ACCEPT: i64 = 43;
    pub const SENDTO: i64 = 44;
    pub const SENDMSG: i64 = 46;
    pub const LISTEN: i64 = 50;
    pub const ACCEPT4: i64 = 288;
    pub const SENDMMSG: i64 = 307;
    pub const PTRACE: i64 = 101;
    pub const PROCESS_VM_READV: i64 = 310;
    pub const PROCESS_VM_WRITEV: i64 = 311;
    pub const IO_URING_SETUP: i64 = 425;
    pub const IO_URING_ENTER: i64 = 426;
    pub const IO_URING_REGISTER: i64 = 427;
}

/// The socket domains `policy` forbids creating.
#[must_use]
pub fn denied_socket_domains(network: NetworkAccess) -> Vec<u64> {
    match network {
        NetworkAccess::Denied => vec![AF_UNIX, AF_INET, AF_INET6],
        NetworkAccess::Allowed => vec![AF_UNIX],
    }
}

/// Compiles the filter for `network` on the running architecture.
///
/// # Errors
/// Returns [`SandboxError::Seccomp`] if the architecture is unsupported or `seccompiler`
/// rejects the rules, and if the compiled program does not start with the architecture check
/// this module splices the x32 guard behind (fail closed rather than mis-splice).
#[cfg(target_arch = "x86_64")]
pub fn build_filter(network: NetworkAccess) -> Result<BpfProgram, SandboxError> {
    let err = |what: &str, e: &dyn std::fmt::Display| SandboxError::Seccomp(format!("{what}: {e}"));

    let mut socket_rules = Vec::new();
    for domain in denied_socket_domains(network) {
        let condition = SeccompCondition::new(0, SeccompCmpArgLen::Dword, SeccompCmpOp::Eq, domain)
            .map_err(|e| err("socket condition", &e))?;
        socket_rules.push(SeccompRule::new(vec![condition]).map_err(|e| err("socket rule", &e))?);
    }

    let mut rules: BTreeMap<i64, Vec<SeccompRule>> = BTreeMap::new();
    rules.insert(nr::SOCKET, socket_rules);
    compile(rules)
}

/// Compiles the filter for a process that keeps the sockets it has and gets no others.
///
/// On top of what every filter here denies: no `socket(2)` of any kind, and nothing that gives a socket
/// another end. That is `connect(2)`, which can dissolve a TCP connection and make another one,
/// the calls that can carry an address (`MSG_FASTOPEN` connects with one), and listening.
/// `send(2)` and `write(2)` on a connected socket stay.
///
/// # Errors
/// As [`build_filter`].
#[cfg(target_arch = "x86_64")]
pub fn build_sealed_filter() -> Result<BpfProgram, SandboxError> {
    let err = |e: &dyn std::fmt::Display| SandboxError::Seccomp(format!("sendto rule: {e}"));
    // `send(2)` is `sendto(2)` without an address, the fifth argument.
    let with_address = SeccompCondition::new(4, SeccompCmpArgLen::Qword, SeccompCmpOp::Ne, 0)
        .and_then(|condition| SeccompRule::new(vec![condition]))
        .map_err(|e| err(&e))?;
    let mut rules: BTreeMap<i64, Vec<SeccompRule>> = BTreeMap::new();
    rules.insert(nr::SENDTO, vec![with_address]);
    for unconditional in [
        nr::SOCKET,
        nr::CONNECT,
        nr::LISTEN,
        nr::ACCEPT,
        nr::ACCEPT4,
        nr::SENDMSG,
        nr::SENDMMSG,
    ] {
        rules.insert(unconditional, Vec::new());
    }
    compile(rules)
}

/// Compiles the filter for a process that makes its own TCP connections and has no other use
/// for the internet ([`crate::dialing`]).
///
/// Only Unix, netlink and internet sockets can be made: a list of what is allowed, because others
/// reach the network too (`AF_SMC` turns into TCP without Landlock seeing it). Internet sockets can
/// only be TCP streams: every other type (UDP, raw) and every other protocol that is a stream too
/// (MPTCP, SCTP) is refused, because Landlock's port rules do not see them. So is `MSG_FASTOPEN`,
/// which connects without `connect(2)`.
///
/// # Errors
/// As [`build_filter`].
#[cfg(target_arch = "x86_64")]
pub fn build_dialing_filter() -> Result<BpfProgram, SandboxError> {
    let err = |e: &dyn std::fmt::Display| SandboxError::Seccomp(format!("dialing rule: {e}"));
    let when = |argument: u8, operator: SeccompCmpOp, value: u64| {
        SeccompCondition::new(argument, SeccompCmpArgLen::Dword, operator, value)
            .map_err(|e| err(&e))
    };
    let rule = |conditions| SeccompRule::new(conditions).map_err(|e| err(&e));
    let other = [AF_UNIX, AF_NETLINK, AF_INET, AF_INET6].map(|d| when(0, SeccompCmpOp::Ne, d));
    let mut sockets = vec![rule(other.into_iter().collect::<Result<_, _>>()?)?];
    for domain in [AF_INET, AF_INET6] {
        let domain = || when(0, SeccompCmpOp::Eq, domain);
        // The type has flags above its lowest four bits.
        for kind in (0..=0xf).filter(|kind| *kind != SOCK_STREAM) {
            let kind = when(1, SeccompCmpOp::MaskedEq(0xf), kind)?;
            sockets.push(rule(vec![domain()?, kind])?);
        }
        sockets.push(rule(vec![
            domain()?,
            when(2, SeccompCmpOp::Ne, 0)?,
            when(2, SeccompCmpOp::Ne, IPPROTO_TCP)?,
        ])?);
    }
    let fast = |argument| -> Result<Vec<SeccompRule>, SandboxError> {
        let flag = SeccompCmpOp::MaskedEq(MSG_FASTOPEN);
        Ok(vec![rule(vec![when(argument, flag, MSG_FASTOPEN)?])?])
    };
    compile(BTreeMap::from([
        (nr::SOCKET, sockets),
        (nr::SENDTO, fast(3)?),
        (nr::SENDMSG, fast(2)?),
        (nr::SENDMMSG, fast(3)?),
    ]))
}

/// Compiles `rules` together with what every filter denies.
#[cfg(target_arch = "x86_64")]
fn compile(mut rules: BTreeMap<i64, Vec<SeccompRule>>) -> Result<BpfProgram, SandboxError> {
    let err = |what: &str, e: &dyn std::fmt::Display| SandboxError::Seccomp(format!("{what}: {e}"));
    // An empty rule list matches the syscall unconditionally.
    for unconditional in [
        nr::PTRACE,
        nr::PROCESS_VM_READV,
        nr::PROCESS_VM_WRITEV,
        nr::IO_URING_SETUP,
        nr::IO_URING_ENTER,
        nr::IO_URING_REGISTER,
    ] {
        rules.insert(unconditional, Vec::new());
    }

    let filter = SeccompFilter::new(
        rules,
        SeccompAction::Allow,
        SeccompAction::Errno(EPERM),
        TargetArch::x86_64,
    )
    .map_err(|e| err("filter", &e))?;
    let program: BpfProgram = filter.try_into().map_err(|e| err("compile", &e))?;
    splice_x32_guard(program)
}

/// Builds the filter on architectures this crate does not support: always an error, so the
/// launcher refuses to run a helper unsandboxed.
///
/// # Errors
/// Always returns [`SandboxError::Seccomp`].
#[cfg(not(target_arch = "x86_64"))]
pub fn build_sealed_filter() -> Result<BpfProgram, SandboxError> {
    build_filter(NetworkAccess::Denied)
}

/// Builds the filter on architectures this crate does not support: always an error.
///
/// # Errors
/// Always returns [`SandboxError::Seccomp`].
#[cfg(not(target_arch = "x86_64"))]
pub fn build_dialing_filter() -> Result<BpfProgram, SandboxError> {
    build_filter(NetworkAccess::Denied)
}

/// Builds the filter on architectures this crate does not support: always an error, so the
/// launcher refuses to run a helper unsandboxed.
///
/// # Errors
/// Always returns [`SandboxError::Seccomp`].
#[cfg(not(target_arch = "x86_64"))]
pub fn build_filter(_network: NetworkAccess) -> Result<BpfProgram, SandboxError> {
    Err(SandboxError::Seccomp(
        "the seccomp layer is only implemented for x86-64".to_owned(),
    ))
}

const fn stmt(code: u16, k: u32) -> sock_filter {
    sock_filter {
        code,
        jt: 0,
        jf: 0,
        k,
    }
}

/// The three-instruction architecture check `seccompiler` emits first.
const fn expected_arch_prefix() -> [sock_filter; 3] {
    // AUDIT_ARCH_X86_64 = EM_X86_64 (0x3e) | __AUDIT_ARCH_64BIT | __AUDIT_ARCH_LE
    let audit_arch_x86_64 = 0xC000_003E;
    [
        stmt(BPF_LD_W_ABS, SECCOMP_DATA_ARCH_OFFSET),
        sock_filter {
            code: BPF_JMP_JEQ_K,
            jt: 1,
            jf: 0,
            k: audit_arch_x86_64,
        },
        stmt(BPF_RET_K, SECCOMP_RET_KILL_PROCESS),
    ]
}

/// The x32 guard: load `nr`, and kill the process if bit 30 is set.
const fn x32_guard() -> [sock_filter; 3] {
    [
        stmt(BPF_LD_W_ABS, SECCOMP_DATA_NR_OFFSET),
        sock_filter {
            code: BPF_JMP_JGE_K,
            jt: 0,
            jf: 1,
            k: X32_SYSCALL_BIT,
        },
        stmt(BPF_RET_K, SECCOMP_RET_KILL_PROCESS),
    ]
}

/// Inserts the x32 guard (load `nr`; kill the process if bit 30 is set) right after the
/// architecture check.
///
/// Every BPF jump is relative and forward, and the architecture check's only jump (`jt: 1`)
/// lands on the first instruction after it, which becomes the guard. The guard leaves the
/// syscall number in the accumulator, which is what the original next instruction reloads
/// anyway, so the rest of the program behaves exactly as compiled.
///
/// # Errors
/// Returns [`SandboxError::Seccomp`] if `program` does not begin with the expected
/// architecture check.
pub fn splice_x32_guard(mut program: BpfProgram) -> Result<BpfProgram, SandboxError> {
    let prefix = expected_arch_prefix();
    if program.get(..prefix.len()) != Some(prefix.as_slice()) {
        return Err(SandboxError::Seccomp(
            "unexpected seccompiler program layout; refusing to splice the x32 guard".to_owned(),
        ));
    }
    let tail = program.split_off(prefix.len());
    program.extend(x32_guard());
    program.extend(tail);
    Ok(program)
}

/// Installs `program` for the calling thread and its future children.
///
/// Call this from the single-threaded launcher just before `exec`. `PR_SET_NO_NEW_PRIVS`
/// must already be set (Landlock's `restrict_self` sets it).
///
/// # Errors
/// Returns [`SandboxError::Seccomp`] if the kernel rejects the filter.
pub fn install(program: &BpfProgram) -> Result<(), SandboxError> {
    seccompiler::apply_filter(program).map_err(|e| SandboxError::Seccomp(format!("install: {e}")))
}

#[cfg(all(test, target_arch = "x86_64"))]
mod tests {
    use super::*;

    #[test]
    fn denied_domains_always_include_unix_and_inet_only_when_network_denied() {
        assert_eq!(
            denied_socket_domains(NetworkAccess::Denied),
            vec![AF_UNIX, AF_INET, AF_INET6]
        );
        assert_eq!(denied_socket_domains(NetworkAccess::Allowed), vec![AF_UNIX]);
    }

    #[test]
    fn x32_guard_sits_directly_after_the_arch_check() -> Result<(), Box<dyn std::error::Error>> {
        let program = build_filter(NetworkAccess::Denied)?;
        assert_eq!(program.get(..3), Some(expected_arch_prefix().as_slice()));
        assert_eq!(program.get(3..6), Some(x32_guard().as_slice()));
        // The original program reloads `nr` next, so the guard leaves nothing inconsistent.
        assert_eq!(
            program.get(6),
            Some(&stmt(BPF_LD_W_ABS, SECCOMP_DATA_NR_OFFSET))
        );
        Ok(())
    }

    #[test]
    fn bpf_constants_match_the_kernel_headers() {
        // <linux/bpf_common.h>: BPF_JMP=0x05, BPF_JEQ=0x10, BPF_JGE=0x30, BPF_K=0x00.
        assert_eq!(BPF_JMP_JEQ_K, 0x15);
        assert_eq!(BPF_JMP_JGE_K, 0x35);
        assert_eq!(BPF_LD_W_ABS, 0x20);
        // <linux/audit.h>: AUDIT_ARCH_X86_64, as seccompiler emits it.
        assert_eq!(expected_arch_prefix()[1].k, 0xC000_003E);
        assert_eq!(X32_SYSCALL_BIT, 1 << 30);
    }

    #[test]
    fn splice_refuses_an_unexpected_layout() {
        let bogus = vec![stmt(BPF_RET_K, 0); 5];
        assert!(matches!(
            splice_x32_guard(bogus),
            Err(SandboxError::Seccomp(_))
        ));
        assert!(matches!(
            splice_x32_guard(Vec::new()),
            Err(SandboxError::Seccomp(_))
        ));
    }

    #[test]
    fn network_policy_changes_the_compiled_program() -> Result<(), Box<dyn std::error::Error>> {
        let denied = build_filter(NetworkAccess::Denied)?;
        let allowed = build_filter(NetworkAccess::Allowed)?;
        assert_ne!(denied, allowed);
        let mentions = |p: &BpfProgram, k: u64| p.iter().any(|i| u64::from(i.k) == k);
        assert!(mentions(&denied, AF_INET6));
        assert!(!mentions(&allowed, AF_INET6));
        Ok(())
    }
}
