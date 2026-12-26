//! The versioned command-line contract between the supervisor and `trellis-sandbox-exec`.
//!
//! The supervisor builds a [`LaunchSpec`] and turns it into arguments with
//! [`LaunchSpec::to_args`]; the launcher parses them back with [`LaunchSpec::parse`]. The
//! first two arguments are always `--contract <SANDBOX_CONTRACT_VERSION>`, and the launcher
//! refuses any other version (Rule #6: never silently accept an incompatible peer). Parsing
//! is strict: unknown flags, missing values, and a missing `--` before the program are errors.
//!
//! ```text
//! trellis-sandbox-exec --contract 1 [--rx PATH].. [--ro PATH].. [--rw PATH]..
//!     [--net denied|allowed|connect:PORT] [--scratch PATH] [--env NAME].. [--ipc-stdin] [--report]
//!     -- PROGRAM [ARG]..
//! ```

use std::ffi::{OsStr, OsString};
use std::path::PathBuf;

use crate::SandboxError;
use crate::policy::{NetworkAccess, SandboxPolicy};

/// Version of this argument contract. Bump on any incompatible change.
pub const SANDBOX_CONTRACT_VERSION: u32 = 1;

/// Environment variables the launcher passes through without being asked: locale, time zone
/// and terminal type. Everything else is dropped unless named with `--env`.
pub const DEFAULT_ENV_PASSTHROUGH: &[&str] = &["LANG", "LC_ALL", "LC_CTYPE", "TZ", "TERM"];

/// Variables a caller may never pass through: the loader ones would let a helper inject code
/// into the launcher's target, and the rest are set by the launcher itself.
pub const RESERVED_ENV: &[&str] = &["PATH", "HOME", "TMPDIR", crate::handoff::IPC_FD_ENV];

/// Everything the launcher needs to start one sandboxed helper.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchSpec {
    /// Filesystem and network grants.
    pub policy: SandboxPolicy,
    /// Directory used as the helper's `HOME` and `TMPDIR`. Must also be a `read_write` grant.
    pub scratch: Option<PathBuf>,
    /// Extra environment variable names to pass through from the launcher's environment.
    pub env_passthrough: Vec<String>,
    /// Whether the launcher's stdin is the pre-connected supervisor socket to hand over.
    pub ipc_stdin: bool,
    /// Print one line describing what the kernel enforced to stderr before `exec`.
    pub report: bool,
    /// The program to execute (looked up in the sandbox's fixed `PATH` if not absolute).
    pub program: OsString,
    /// Arguments for `program`.
    pub args: Vec<OsString>,
}

/// `true` if `name` may be passed through with `--env`.
#[must_use]
pub fn env_name_allowed(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
        && !name.starts_with("LD_")
        && !RESERVED_ENV.contains(&name)
}

fn usage(message: impl Into<String>) -> SandboxError {
    SandboxError::Usage(message.into())
}

impl LaunchSpec {
    /// Encodes the spec as launcher arguments (not including the launcher's own path).
    #[must_use]
    pub fn to_args(&self) -> Vec<OsString> {
        let mut out: Vec<OsString> = vec![
            "--contract".into(),
            SANDBOX_CONTRACT_VERSION.to_string().into(),
        ];
        for (flag, paths) in [
            ("--rx", &self.policy.read_exec),
            ("--ro", &self.policy.read_only),
            ("--rw", &self.policy.read_write),
        ] {
            for path in paths {
                out.push(flag.into());
                out.push(path.clone().into_os_string());
            }
        }
        out.push("--net".into());
        out.push(self.policy.network.to_wire().into());
        if let Some(scratch) = &self.scratch {
            out.push("--scratch".into());
            out.push(scratch.clone().into_os_string());
        }
        for name in &self.env_passthrough {
            out.push("--env".into());
            out.push(name.into());
        }
        if self.ipc_stdin {
            out.push("--ipc-stdin".into());
        }
        if self.report {
            out.push("--report".into());
        }
        out.push("--".into());
        out.push(self.program.clone());
        out.extend(self.args.iter().cloned());
        out
    }

    /// Parses launcher arguments (excluding `argv[0]`).
    ///
    /// # Errors
    /// Returns [`SandboxError::Usage`] for a missing or mismatched contract version, unknown
    /// or duplicated flags, missing values, invalid `--env` names, a `--scratch` that is not
    /// also a `--rw` grant, or a missing program.
    pub fn parse<I>(args: I) -> Result<Self, SandboxError>
    where
        I: IntoIterator<Item = OsString>,
    {
        let mut args = args.into_iter();
        match (args.next(), args.next()) {
            (Some(flag), Some(version)) if flag == "--contract" => {
                let expected = SANDBOX_CONTRACT_VERSION.to_string();
                if version != OsStr::new(&expected) {
                    return Err(usage(format!(
                        "incompatible contract version {}; this launcher speaks {expected}",
                        version.to_string_lossy()
                    )));
                }
            }
            _ => return Err(usage("arguments must start with --contract <version>")),
        }

        let mut policy = SandboxPolicy {
            read_exec: Vec::new(),
            read_only: Vec::new(),
            read_write: Vec::new(),
            network: NetworkAccess::Denied,
        };
        let mut network_set = false;
        let mut scratch = None;
        let mut env_passthrough = Vec::new();
        let mut ipc_stdin = false;
        let mut report = false;

        loop {
            let Some(flag) = args.next() else {
                return Err(usage("missing `--` before the program"));
            };
            let flag = flag
                .to_str()
                .ok_or_else(|| usage("flags must be UTF-8"))?
                .to_owned();
            let mut value = || {
                args.next()
                    .ok_or_else(|| usage(format!("`{flag}` needs a value")))
            };
            match flag.as_str() {
                "--" => break,
                "--rx" => policy.read_exec.push(value()?.into()),
                "--ro" => policy.read_only.push(value()?.into()),
                "--rw" => policy.read_write.push(value()?.into()),
                "--net" => {
                    if network_set {
                        return Err(usage("`--net` given twice"));
                    }
                    let raw = value()?;
                    policy.network =
                        raw.to_str().and_then(NetworkAccess::parse).ok_or_else(|| {
                            usage("`--net` must be `denied`, `allowed` or `connect:PORT`")
                        })?;
                    network_set = true;
                }
                "--scratch" => {
                    if scratch.is_some() {
                        return Err(usage("`--scratch` given twice"));
                    }
                    scratch = Some(PathBuf::from(value()?));
                }
                "--env" => {
                    let name = value()?
                        .into_string()
                        .map_err(|_| usage("`--env` names must be UTF-8"))?;
                    if !env_name_allowed(&name) {
                        return Err(usage(format!("`--env {name}` is not allowed")));
                    }
                    if !env_passthrough.contains(&name) {
                        env_passthrough.push(name);
                    }
                }
                "--ipc-stdin" => ipc_stdin = true,
                "--report" => report = true,
                other => return Err(usage(format!("unknown flag `{other}`"))),
            }
        }

        let program = args
            .next()
            .ok_or_else(|| usage("missing program after `--`"))?;
        if program.is_empty() {
            return Err(usage("program must not be empty"));
        }
        if let Some(dir) = &scratch
            && !policy.read_write.contains(dir)
        {
            return Err(usage("`--scratch` must also be granted with `--rw`"));
        }
        Ok(Self {
            policy,
            scratch,
            env_passthrough,
            ipc_stdin,
            report,
            program,
            args: args.collect(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn os(args: &[&str]) -> Vec<OsString> {
        args.iter().map(OsString::from).collect()
    }

    fn sample() -> LaunchSpec {
        let mut policy = SandboxPolicy::baseline("/tmp/scratch");
        policy.network = NetworkAccess::Allowed;
        LaunchSpec {
            policy,
            scratch: Some(PathBuf::from("/tmp/scratch")),
            env_passthrough: vec!["ANTHROPIC_API_KEY".to_owned()],
            ipc_stdin: true,
            report: true,
            program: "/usr/bin/env".into(),
            // Arguments after `--` that look like flags belong to the program.
            args: os(&["--rw", "/", "--", "x"]),
        }
    }

    #[test]
    fn round_trip_preserves_every_field() -> Result<(), SandboxError> {
        let spec = sample();
        assert_eq!(LaunchSpec::parse(spec.to_args())?, spec);
        let minimal = LaunchSpec {
            policy: SandboxPolicy {
                read_exec: Vec::new(),
                read_only: Vec::new(),
                read_write: Vec::new(),
                network: NetworkAccess::Denied,
            },
            scratch: None,
            env_passthrough: Vec::new(),
            ipc_stdin: false,
            report: false,
            program: "true".into(),
            args: Vec::new(),
        };
        assert_eq!(LaunchSpec::parse(minimal.to_args())?, minimal);
        Ok(())
    }

    #[test]
    fn contract_version_is_required_first_and_must_match() {
        for bad in [
            os(&[]),
            os(&["--contract"]),
            os(&["--contract", "2", "--", "true"]),
            os(&["--contract", "01", "--", "true"]),
            os(&["--net", "denied", "--contract", "1", "--", "true"]),
            // The version must follow the literal `--contract` flag, not any flag.
            os(&["--bogus", "1", "--", "true"]),
            os(&["--rw", "1", "--", "true"]),
        ] {
            assert!(
                matches!(LaunchSpec::parse(bad.clone()), Err(SandboxError::Usage(_))),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn malformed_arguments_are_rejected() {
        for bad in [
            os(&["--contract", "1", "true"]),
            os(&["--contract", "1", "--rw"]),
            os(&["--contract", "1", "--bogus", "--", "true"]),
            os(&["--contract", "1", "--net", "maybe", "--", "true"]),
            os(&[
                "--contract",
                "1",
                "--net",
                "denied",
                "--net",
                "allowed",
                "--",
                "true",
            ]),
            os(&["--contract", "1", "--"]),
            os(&["--contract", "1", "--", ""]),
            os(&["--contract", "1", "--scratch", "/s", "--", "true"]),
            os(&[
                "--contract",
                "1",
                "--rw",
                "/s",
                "--scratch",
                "/s",
                "--scratch",
                "/s",
                "--",
                "true",
            ]),
            os(&["--contract", "1", "--env", "LD_PRELOAD", "--", "true"]),
            os(&["--contract", "1", "--env", "PATH", "--", "true"]),
            os(&[
                "--contract",
                "1",
                "--env",
                "TRELLIS_SUPERVISOR_FD",
                "--",
                "true",
            ]),
            os(&["--contract", "1", "--env", "lower", "--", "true"]),
            os(&["--contract", "1", "--env", "A=B", "--", "true"]),
        ] {
            assert!(
                matches!(LaunchSpec::parse(bad.clone()), Err(SandboxError::Usage(_))),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn env_names_are_deduplicated_and_validated() -> Result<(), SandboxError> {
        let spec = LaunchSpec::parse(os(&[
            "--contract",
            "1",
            "--env",
            "FOO_1",
            "--env",
            "FOO_1",
            "--",
            "true",
        ]))?;
        assert_eq!(spec.env_passthrough, vec!["FOO_1".to_owned()]);
        assert!(env_name_allowed("ANTHROPIC_API_KEY"));
        assert!(!env_name_allowed(""));
        assert!(!env_name_allowed("LD_AUDIT"));
        assert!(!env_name_allowed("HOME"));
        assert!(!env_name_allowed("TMPDIR"));
        Ok(())
    }
}
