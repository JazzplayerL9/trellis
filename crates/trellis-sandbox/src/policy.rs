//! What a sandboxed helper may touch, and the validation that refuses over-broad grants.
//!
//! A [`SandboxPolicy`] lists filesystem grants in three tiers (read+execute, read-only,
//! read+write) plus a [`NetworkAccess`] switch. Everything not granted is denied by Landlock.
//! [`SandboxPolicy::validate`] canonicalizes every path (resolving symlinks, so `/home` tricks
//! cannot smuggle in a broader grant) and refuses grants that would quietly void the sandbox:
//!
//! - **`/` itself**, in any tier: it covers everything.
//! - **Any ancestor of (or exactly) `$HOME`**: it would expose every dotfile and credential.
//! - **Anything overlapping the runtime directory** (`$XDG_RUNTIME_DIR`, or its
//!   `/tmp/trellis-<uid>` fallback): that is where the supervisor, Wayland, D-Bus, `PipeWire`
//!   and keyring sockets live.
//! - **Writable paths inside `$HOME`** unless they are strictly inside the per-helper scratch
//!   root (`$XDG_STATE_HOME/trellis/sandboxes`), so a helper can never rewrite
//!   `~/.config/trellis`, shell rc files, or `~/.cargo/bin`.
//!
//! Policies come from trusted code (the supervisor), so validation is a guard rail against
//! mistakes, not against a hostile caller. Read-only grants inside `$HOME` are allowed because
//! the supervisor may legitimately share, say, a project directory with a tool.

use std::ffi::OsString;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};

use crate::SandboxError;

/// Whether a helper may open network sockets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NetworkAccess {
    /// No TCP (Landlock) and no new `AF_INET`/`AF_INET6` sockets of any type (seccomp, so UDP
    /// is covered too). The default.
    Denied,
    /// IPv4/IPv6 sockets are allowed (for example a tool that calls a remote API). Unix
    /// sockets stay denied regardless.
    Allowed,
    /// TCP connections to this one port, to any address, and nothing else: no listening, no
    /// UDP and so no name lookups, and none of TCP's relatives that Landlock does not check.
    /// For a program that is told the address by the one that started it.
    ConnectTo(u16),
}

/// How [`NetworkAccess::ConnectTo`] begins in the launcher contract.
const CONNECT: &str = "connect:";

impl NetworkAccess {
    /// Stable wire spelling used by the launcher contract ([`crate::args`]).
    #[must_use]
    pub fn to_wire(self) -> String {
        match self {
            Self::Denied => "denied".to_owned(),
            Self::Allowed => "allowed".to_owned(),
            Self::ConnectTo(port) => format!("{CONNECT}{port}"),
        }
    }

    /// Parses the wire spelling produced by [`NetworkAccess::to_wire`].
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "denied" => Some(Self::Denied),
            "allowed" => Some(Self::Allowed),
            other => {
                // One spelling each, so no sign and no leading zeros.
                let port: u16 = other.strip_prefix(CONNECT)?.parse().ok()?;
                let access = Self::ConnectTo(port);
                (port > 0 && access.to_wire() == other).then_some(access)
            }
        }
    }
}

/// Filesystem and network grants for one sandboxed helper.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SandboxPolicy {
    /// Paths the helper may read and execute from (system binaries and libraries).
    pub read_exec: Vec<PathBuf>,
    /// Paths the helper may read but not execute or modify.
    pub read_only: Vec<PathBuf>,
    /// Paths the helper may read and modify, but not execute from (W^X).
    pub read_write: Vec<PathBuf>,
    /// Whether IPv4/IPv6 sockets are allowed.
    pub network: NetworkAccess,
}

/// System locations every helper needs to start a dynamically linked program.
///
/// Missing entries (for example `/lib64` on some distributions) are skipped when the
/// policy is enforced, but each one that exists is granted exactly as listed here.
pub const SYSTEM_READ_EXEC: &[&str] = &["/usr", "/bin", "/sbin", "/lib", "/lib64"];

/// System locations granted read-only: configuration (`/etc`, needed for name resolution,
/// locales, certificates) and procfs.
///
/// `/proc` is needed by most runtimes (`/proc/self/...`). Landlock already denies ptrace-mode
/// access, so `/proc/<pid>/environ`, `mem` and `maps` of processes outside the sandbox stay
/// unreadable; the world-readable `/proc/<pid>/cmdline` and `stat` of other processes remain
/// visible, as they are to every unprivileged process.
pub const SYSTEM_READ_ONLY: &[&str] = &["/etc", "/proc"];

/// Device nodes a helper may read and write. Notably absent: `/dev/tty`, `/dev/dri`, `/dev/input`.
pub const SYSTEM_DEVICES: &[&str] = &[
    "/dev/null",
    "/dev/zero",
    "/dev/full",
    "/dev/random",
    "/dev/urandom",
];

impl SandboxPolicy {
    /// The baseline policy: system binaries, libraries, `/etc` and `/proc` read-only, the
    /// harmless device nodes, `scratch` read-write, and no network.
    #[must_use]
    pub fn baseline(scratch: impl Into<PathBuf>) -> Self {
        let mut read_write: Vec<PathBuf> = SYSTEM_DEVICES.iter().map(PathBuf::from).collect();
        read_write.push(scratch.into());
        Self {
            read_exec: SYSTEM_READ_EXEC.iter().map(PathBuf::from).collect(),
            read_only: SYSTEM_READ_ONLY.iter().map(PathBuf::from).collect(),
            read_write,
            network: NetworkAccess::Denied,
        }
    }

    /// Canonicalizes every existing path and checks the grants against `host`.
    ///
    /// Paths in the built-in [`SYSTEM_READ_EXEC`], [`SYSTEM_READ_ONLY`] and
    /// [`SYSTEM_DEVICES`] lists that do not exist on this machine are dropped; any other path
    /// that does not exist is an error, since silently skipping it would hide a typo.
    ///
    /// # Errors
    /// Returns [`SandboxError::PathUnavailable`] for a missing or unreadable non-system path
    /// and [`SandboxError::PolicyRejected`] for a grant listed in the [module docs](self).
    pub fn validate(&self, host: &HostLayout) -> Result<Self, SandboxError> {
        let host = host.canonical()?;
        let read_exec = canonical_grants(&self.read_exec)?;
        let read_only = canonical_grants(&self.read_only)?;
        let read_write = canonical_grants(&self.read_write)?;
        for path in read_exec.iter().chain(&read_only).chain(&read_write) {
            check_grant(path, &host)?;
        }
        for path in &read_write {
            check_writable(path, &host)?;
        }
        Ok(Self {
            read_exec,
            read_only,
            read_write,
            network: self.network,
        })
    }
}

/// The host locations a policy is checked against.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostLayout {
    /// The user's home directory.
    pub home: PathBuf,
    /// The private runtime directory holding desktop sockets.
    pub runtime_dir: PathBuf,
    /// Root under which per-helper scratch directories live; the only writable place in
    /// `$HOME`.
    pub sandbox_root: PathBuf,
}

impl HostLayout {
    /// Builds the layout from the calling process's environment: `$HOME`, the private runtime
    /// directory (`$XDG_RUNTIME_DIR`, or `/tmp/trellis-<uid>` without one), and
    /// `$XDG_STATE_HOME/trellis/sandboxes` (default `~/.local/state/trellis/sandboxes`).
    ///
    /// This is what `trellis-sandbox-exec` checks grants against. A program that applies the
    /// sandbox itself may fill in the fields with places of its own.
    ///
    /// # Errors
    /// Returns [`SandboxError::HostLayout`] if `$HOME` is unset or relative, or the runtime
    /// directory cannot be determined.
    pub fn from_env() -> Result<Self, SandboxError> {
        Self::from_lookup(|name| std::env::var_os(name))
    }

    /// [`HostLayout::from_env`] with the environment as a function.
    ///
    /// The two rules here are those of `trellis-proto` (`runtime_paths`, `xdg`), written out so
    /// that the sandbox can be read without another crate; a test compares them.
    ///
    /// # Errors
    /// See [`HostLayout::from_env`].
    pub fn from_lookup(lookup: impl Fn(&str) -> Option<OsString>) -> Result<Self, SandboxError> {
        let absolute = |name| lookup(name).map(PathBuf::from).filter(|p| p.is_absolute());
        let home = absolute("HOME")
            .ok_or_else(|| SandboxError::HostLayout("HOME is unset or not absolute".to_owned()))?;
        let runtime_dir = lookup("XDG_RUNTIME_DIR")
            .and_then(|dir| dir.into_string().ok())
            .filter(|dir| !dir.trim().is_empty())
            .map_or_else(fallback_runtime_dir, |dir| Ok(PathBuf::from(dir)))?;
        let state_home = absolute("XDG_STATE_HOME").unwrap_or_else(|| home.join(".local/state"));
        Ok(Self {
            home,
            runtime_dir,
            sandbox_root: state_home.join("trellis/sandboxes"),
        })
    }

    /// Canonicalizes the three locations. The runtime directory and sandbox root may not
    /// exist yet (for example in tests or before the first helper runs); missing ones are
    /// kept as given, which is safe because a path that does not exist cannot be granted.
    fn canonical(&self) -> Result<Self, SandboxError> {
        let home = canonicalize(&self.home)?;
        Ok(Self {
            home,
            runtime_dir: std::fs::canonicalize(&self.runtime_dir)
                .unwrap_or_else(|_| self.runtime_dir.clone()),
            sandbox_root: std::fs::canonicalize(&self.sandbox_root)
                .unwrap_or_else(|_| self.sandbox_root.clone()),
        })
    }
}

/// `/tmp/trellis-<uid>`, where Trellis keeps its sockets when there is no `$XDG_RUNTIME_DIR`.
fn fallback_runtime_dir() -> Result<PathBuf, SandboxError> {
    let uid = std::fs::metadata("/proc/self")
        .map_err(|err| SandboxError::HostLayout(format!("runtime directory: {err}")))?
        .uid();
    Ok(PathBuf::from(format!("/tmp/trellis-{uid}")))
}

fn is_system_default(path: &Path) -> bool {
    SYSTEM_READ_EXEC
        .iter()
        .chain(SYSTEM_READ_ONLY)
        .chain(SYSTEM_DEVICES)
        .any(|p| Path::new(p) == path)
}

fn canonicalize(path: &Path) -> Result<PathBuf, SandboxError> {
    std::fs::canonicalize(path).map_err(|err| SandboxError::PathUnavailable {
        path: path.to_path_buf(),
        error: err.to_string(),
    })
}

fn canonical_grants(paths: &[PathBuf]) -> Result<Vec<PathBuf>, SandboxError> {
    let mut out = Vec::with_capacity(paths.len());
    for path in paths {
        if !path.is_absolute() {
            return Err(SandboxError::PolicyRejected {
                path: path.clone(),
                reason: "grants must be absolute paths",
            });
        }
        if is_system_default(path) && !path.exists() {
            continue;
        }
        let canonical = canonicalize(path)?;
        if !out.contains(&canonical) {
            out.push(canonical);
        }
    }
    Ok(out)
}

/// `true` if `a` and `b` are the same path or one contains the other.
fn overlaps(a: &Path, b: &Path) -> bool {
    a.starts_with(b) || b.starts_with(a)
}

fn check_grant(path: &Path, host: &HostLayout) -> Result<(), SandboxError> {
    let reject = |reason| {
        Err(SandboxError::PolicyRejected {
            path: path.to_path_buf(),
            reason,
        })
    };
    if path.parent().is_none() {
        return reject("granting `/` would cover the whole filesystem");
    }
    if host.home.starts_with(path) {
        return reject("grant covers the whole home directory");
    }
    if overlaps(path, &host.runtime_dir) {
        return reject("grant overlaps the runtime directory holding desktop sockets");
    }
    Ok(())
}

fn check_writable(path: &Path, host: &HostLayout) -> Result<(), SandboxError> {
    if !path.starts_with(&host.home) {
        return Ok(());
    }
    if path.starts_with(&host.sandbox_root) && path != host.sandbox_root {
        return Ok(());
    }
    Err(SandboxError::PolicyRejected {
        path: path.to_path_buf(),
        reason: "writable paths in the home directory must be inside a helper's scratch directory",
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixture {
        root: PathBuf,
        host: HostLayout,
    }

    impl Fixture {
        fn new(tag: &str) -> Result<Self, Box<dyn std::error::Error>> {
            let root = std::env::temp_dir().join(format!(
                "trellis-sandbox-policy-{tag}-{}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&root);
            let home = root.join("home/user");
            let runtime_dir = root.join("run/user/1000");
            let sandbox_root = home.join(".local/state/trellis/sandboxes");
            for dir in [
                &runtime_dir,
                &sandbox_root.join("tool-a"),
                &home.join(".config/trellis"),
                &home.join("projects"),
            ] {
                std::fs::create_dir_all(dir)?;
            }
            Ok(Self {
                root,
                host: HostLayout {
                    home,
                    runtime_dir,
                    sandbox_root,
                },
            })
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    fn empty() -> SandboxPolicy {
        SandboxPolicy {
            read_exec: Vec::new(),
            read_only: Vec::new(),
            read_write: Vec::new(),
            network: NetworkAccess::Denied,
        }
    }

    fn rejection(policy: &SandboxPolicy, host: &HostLayout) -> Option<&'static str> {
        match policy.validate(host) {
            Err(SandboxError::PolicyRejected { reason, .. }) => Some(reason),
            _ => None,
        }
    }

    #[test]
    fn baseline_with_scratch_inside_sandbox_root_is_accepted()
    -> Result<(), Box<dyn std::error::Error>> {
        let fx = Fixture::new("baseline")?;
        let scratch = fx.host.sandbox_root.join("tool-a");
        let validated = SandboxPolicy::baseline(&scratch).validate(&fx.host)?;
        assert!(
            validated
                .read_write
                .contains(&std::fs::canonicalize(&scratch)?)
        );
        assert!(validated.read_exec.contains(&PathBuf::from("/usr")));
        assert_eq!(validated.network, NetworkAccess::Denied);
        Ok(())
    }

    #[test]
    fn root_home_ancestors_and_runtime_dir_are_rejected_in_every_tier()
    -> Result<(), Box<dyn std::error::Error>> {
        let fx = Fixture::new("broad")?;
        let home_parent = fx
            .host
            .home
            .parent()
            .ok_or("home has a parent")?
            .to_path_buf();
        let runtime_parent = fx
            .host
            .runtime_dir
            .parent()
            .ok_or("runtime has a parent")?
            .to_path_buf();
        for bad in [
            PathBuf::from("/"),
            fx.host.home.clone(),
            home_parent,
            fx.host.runtime_dir.clone(),
            runtime_parent,
        ] {
            for tier in 0..3 {
                let mut policy = empty();
                match tier {
                    0 => policy.read_exec.push(bad.clone()),
                    1 => policy.read_only.push(bad.clone()),
                    _ => policy.read_write.push(bad.clone()),
                }
                assert!(
                    rejection(&policy, &fx.host).is_some(),
                    "{} must be rejected in tier {tier}",
                    bad.display()
                );
            }
        }
        Ok(())
    }

    #[test]
    fn path_inside_runtime_dir_is_rejected() -> Result<(), Box<dyn std::error::Error>> {
        let fx = Fixture::new("inside-run")?;
        let sock_dir = fx.host.runtime_dir.join("trellis");
        std::fs::create_dir_all(&sock_dir)?;
        let mut policy = empty();
        policy.read_only.push(sock_dir);
        assert_eq!(
            rejection(&policy, &fx.host),
            Some("grant overlaps the runtime directory holding desktop sockets")
        );
        Ok(())
    }

    #[test]
    fn writable_home_paths_must_be_strictly_inside_sandbox_root()
    -> Result<(), Box<dyn std::error::Error>> {
        let fx = Fixture::new("writable")?;
        let writable_reason =
            "writable paths in the home directory must be inside a helper's scratch directory";
        for bad in [
            fx.host.home.join(".config/trellis"),
            fx.host.home.join("projects"),
            fx.host.sandbox_root.clone(),
        ] {
            let mut policy = empty();
            policy.read_write.push(bad.clone());
            assert_eq!(
                rejection(&policy, &fx.host),
                Some(writable_reason),
                "{}",
                bad.display()
            );
        }
        // The same paths are fine read-only: sharing a project with a tool is legitimate.
        let mut policy = empty();
        policy.read_only.push(fx.host.home.join("projects"));
        policy.read_only.push(fx.host.home.join(".config/trellis"));
        assert!(policy.validate(&fx.host).is_ok());
        Ok(())
    }

    #[test]
    fn symlinks_are_resolved_before_checking() -> Result<(), Box<dyn std::error::Error>> {
        let fx = Fixture::new("symlink")?;
        // A harmless-looking scratch path that actually points at the config directory.
        let sneaky = fx.host.sandbox_root.join("tool-b");
        std::os::unix::fs::symlink(fx.host.home.join(".config/trellis"), &sneaky)?;
        let mut policy = empty();
        policy.read_write.push(sneaky);
        assert!(rejection(&policy, &fx.host).is_some());
        // And a link to the home directory itself is caught as covering home.
        let to_home = fx.root.join("to-home");
        std::os::unix::fs::symlink(&fx.host.home, &to_home)?;
        let mut policy = empty();
        policy.read_only.push(to_home);
        assert_eq!(
            rejection(&policy, &fx.host),
            Some("grant covers the whole home directory")
        );
        Ok(())
    }

    #[test]
    fn relative_and_missing_paths_are_errors_but_missing_system_defaults_are_skipped()
    -> Result<(), Box<dyn std::error::Error>> {
        let fx = Fixture::new("missing")?;
        let mut policy = empty();
        policy.read_only.push(PathBuf::from("relative/path"));
        assert_eq!(
            rejection(&policy, &fx.host),
            Some("grants must be absolute paths")
        );

        let mut policy = empty();
        policy.read_only.push(fx.root.join("does-not-exist"));
        assert!(matches!(
            policy.validate(&fx.host),
            Err(SandboxError::PathUnavailable { .. })
        ));

        // Every system default that is missing here is dropped, never an error.
        let validated =
            SandboxPolicy::baseline(fx.host.sandbox_root.join("tool-a")).validate(&fx.host)?;
        for dir in SYSTEM_READ_EXEC {
            let exists = Path::new(dir).exists();
            let canonical = std::fs::canonicalize(dir).ok();
            assert_eq!(
                exists,
                canonical.is_some_and(|c| validated.read_exec.contains(&c)),
                "{dir}"
            );
        }
        Ok(())
    }

    #[test]
    fn duplicate_grants_collapse_and_network_wire_format_round_trips()
    -> Result<(), Box<dyn std::error::Error>> {
        let fx = Fixture::new("dupes")?;
        let mut policy = empty();
        policy.read_only.push(PathBuf::from("/etc"));
        policy.read_only.push(PathBuf::from("/etc/"));
        assert_eq!(policy.validate(&fx.host)?.read_only.len(), 1);

        for access in [
            NetworkAccess::Denied,
            NetworkAccess::Allowed,
            NetworkAccess::ConnectTo(443),
        ] {
            assert_eq!(NetworkAccess::parse(&access.to_wire()), Some(access));
        }
        for wrong in [
            "Allowed",
            "",
            "connect",
            "connect:",
            "connect:0",
            "connect:0443",
            "connect:+443",
            "connect:65536",
            "connect:443,80",
        ] {
            assert_eq!(NetworkAccess::parse(wrong), None, "{wrong}");
        }
        Ok(())
    }

    #[test]
    fn only_the_built_in_system_paths_count_as_defaults() {
        for path in SYSTEM_READ_EXEC
            .iter()
            .chain(SYSTEM_READ_ONLY)
            .chain(SYSTEM_DEVICES)
        {
            assert!(is_system_default(Path::new(path)), "{path}");
        }
        for path in ["/opt", "/usr/lib", "/home", "/dev/tty", "/lib64/"] {
            // `/lib64/` compares equal to `/lib64` as a Path, so only the first four differ.
            assert_eq!(
                is_system_default(Path::new(path)),
                path == "/lib64/",
                "{path}"
            );
        }
    }

    #[test]
    fn overlap_is_symmetric_and_exact() {
        assert!(overlaps(Path::new("/a/b"), Path::new("/a")));
        assert!(overlaps(Path::new("/a"), Path::new("/a/b")));
        assert!(overlaps(Path::new("/a"), Path::new("/a")));
        // Component-wise, not string-prefix: `/ab` is not inside `/a`.
        assert!(!overlaps(Path::new("/ab"), Path::new("/a")));
        assert!(!overlaps(Path::new("/x"), Path::new("/y")));
    }
}
