//! What the background worker may reach: the flags, settings and environment of its Claude Code
//! run.
//!
//! The worker is a coding agent. It needs a shell to build and test, and it reads text the user
//! did not write (the project's files, and pictures of the screen where the user allows them).
//! So it is assumed that something it reads will one day talk it into doing harm, and the
//! limits below do not depend on the model behaving. All of them come from flags and
//! `--settings`, which a repository's own `.claude` files cannot override.
//!
//! | what | limit | held by |
//! | :-- | :-- | :-- |
//! | shell commands | no network, not even to this machine; no Unix sockets (Wayland, D-Bus, systemd); write only the clone and a private temporary folder; the home folder, other users' data, `/tmp` and `/run/user` are hidden, except the clone and the toolchain | the kernel, through `bwrap` and seccomp (Claude Code's Bash sandbox) |
//! | Read, Glob, Grep, Edit, Write | the clone only, links resolved; never `.git` configuration | Claude Code's own checks (`--restricted`, `blockReadsOutsideWorkingDirectories`, `blockWritesOutsideWorkingDirectories`) |
//! | other tools | none: no web, no MCP servers, no hooks, no agents; a run that has one all the same is stopped | `--tools`, `--strict-mcp-config`, `disableAllHooks`; [`check`] |
//! | leaving the sandbox | impossible to ask for; a run that cannot sandbox does not start | `allowUnsandboxedCommands: false`, `failIfUnavailable: true` |
//!
//! The Claude Code process itself is outside the sandbox: it needs the network for the model
//! and the user's sign-in.
//!
//! # Why not `trellis-sandbox`
//! It was the first choice and does not fit an agent that compiles code:
//! * its writable folders are never executable (W^X), so the worker could not run a test it
//!   just built;
//! * its network switch covers the whole process tree. Claude Code needs the network, so every
//!   command it runs would have it too, and the sign-in file next to it;
//! * Claude Code's own, finer sandbox cannot start inside it: `bwrap` fails to set up its
//!   user namespace there, and Landlock forbids the mounts it would make next.
//!
//! The first and last were tried with the installed launcher on 2026-12-24.
//!
//! # What remains
//! * **The model provider sees what the worker reads**, as in any Claude Code session.
//! * **The file tools' limit is Claude Code's promise, not the kernel's.** Anthropic says its
//!   sandbox "isn't a security boundary" where a repository picks the settings; here it
//!   doesn't, but a bug in Claude Code's own path checks would not be caught by anything else.
//! * **The commits.** What the worker writes runs with the user's rights once the user builds or
//!   merges it. That is why it stays on a branch.
//! * **System files** (`/usr`, `/etc`) and the list of running processes' names can be read.
//!
//! # Research
//! `code.claude.com/docs/en/`: `sandboxing`, `sandbox-reference`, `settings-reference`
//! (`sandbox.*`, `permissions.block*`), `cli-reference` (`--restricted`). Probed on 2026-12-24
//! with the installed Claude Code 2.1.357, a scripted API standing in for the model, and marked
//! files: the table above is what those runs showed, links and `dangerouslyDisableSandbox`
//! included. They also showed two inconveniences: a chain of commands that names a path outside
//! the clone or uses `cd ..` is refused as a whole, and `git add -A` trips over the files the
//! sandbox covers ([`crate::checkout`] excludes those).

use std::ffi::OsString;
use std::path::PathBuf;

use serde_json::json;
use trellis_proto::claude_cli::{ISOLATION_ENV, ToolCheck, config_dir};

use crate::config::WorkerConfig;
use crate::store::Session;
use crate::worker::SYSTEM_PROMPT;

/// Every tool the worker can have: read and edit the clone, and run commands in the sandbox.
/// `workshop.toml` can narrow this, never widen it.
pub const TOOLS: &[&str] = &["Read", "Edit", "Write", "Glob", "Grep", "Bash"];

/// Variables passed on to the worker. Everything else is dropped, so keys and tokens in the
/// user's environment, and the addresses of the desktop's sockets, never reach a command.
const PASSED_ENV: &[&str] = &[
    "PATH",
    "HOME",
    "USER",
    "LOGNAME",
    "SHELL",
    "LANG",
    "LC_ALL",
    "LC_CTYPE",
    "TZ",
    "TERM",
    "XDG_CONFIG_HOME",
    "XDG_STATE_HOME",
    "XDG_DATA_HOME",
    "XDG_CACHE_HOME",
    "CARGO_HOME",
    "RUSTUP_HOME",
    "CLAUDE_CONFIG_DIR",
    "GIT_CONFIG_GLOBAL",
    "GIT_CONFIG_NOSYSTEM",
    "GIT_AUTHOR_NAME",
    "GIT_AUTHOR_EMAIL",
    "GIT_COMMITTER_NAME",
    "GIT_COMMITTER_EMAIL",
];

/// Claude Code's own sign-in variables: passed to it, hidden from the commands it runs.
const SECRET_ENV: &[&str] = &[
    "ANTHROPIC_API_KEY",
    "ANTHROPIC_AUTH_TOKEN",
    "CLAUDE_CODE_OAUTH_TOKEN",
];

/// What one batch may read besides its clone.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Reach {
    /// The project's pictures, when this batch has any. Readable by the file tools too, and
    /// never writable.
    pub pictures: Option<PathBuf>,
    /// Folders commands may read (toolchains and `read_paths`).
    pub commands: Vec<PathBuf>,
}

/// The Rust toolchain and the crates already downloaded, as far as they exist. Without them no
/// Rust project could be built; `~/.cargo` itself stays hidden, since it can hold a registry
/// token.
#[must_use]
pub fn toolchain_dirs(lookup: impl Fn(&str) -> Option<OsString>) -> Vec<PathBuf> {
    let home = lookup("HOME").map(PathBuf::from);
    let dir = |name: &str, default: &str| {
        lookup(name)
            .map(PathBuf::from)
            .or_else(|| home.as_deref().map(|home| home.join(default)))
    };
    let cargo = dir("CARGO_HOME", ".cargo");
    [
        dir("RUSTUP_HOME", ".rustup"),
        cargo.as_deref().map(|cargo| cargo.join("registry")),
        cargo.as_deref().map(|cargo| cargo.join("git")),
    ]
    .into_iter()
    .flatten()
    .filter(|path| path.is_dir())
    .collect()
}

/// The `--settings` JSON.
#[must_use]
pub fn settings(reach: &Reach) -> String {
    let secrets: Vec<_> = SECRET_ENV
        .iter()
        .map(|name| json!({ "name": name, "mode": "deny" }))
        .collect();
    json!({
        "disableAllHooks": true,
        "enableArtifact": false,
        "permissions": {
            "blockReadsOutsideWorkingDirectories": true,
            "blockWritesOutsideWorkingDirectories": true,
        },
        "sandbox": {
            "enabled": true,
            "failIfUnavailable": true,
            // Else every sandboxed command would run, whatever `allowed_tools` was narrowed to.
            "autoAllowBashIfSandboxed": false,
            "allowUnsandboxedCommands": false,
            "excludedCommands": [],
            "network": {
                "allowedDomains": [],
                "strictAllowlist": true,
                "allowAllUnixSockets": false,
            },
            "filesystem": {
                "allowRead": reach.commands,
                "denyRead": ["/tmp", "/run/user"],
                "denyWrite": reach.pictures.iter().collect::<Vec<_>>(),
            },
            "credentials": { "preset": "standard", "envVars": secrets },
        },
    })
    .to_string()
}

/// A tool's name without a rule's pattern: `Bash` for `Bash(cargo test:*)`.
#[must_use]
pub fn tool_name(rule: &str) -> &str {
    rule.split_once('(').map_or(rule, |(name, _)| name).trim()
}

/// The tools `config` leaves the worker, by name.
fn tools(config: &WorkerConfig) -> impl Iterator<Item = &'static str> {
    TOOLS.iter().copied().filter(|tool| {
        config
            .allowed_tools
            .iter()
            .any(|rule| tool_name(rule) == *tool)
    })
}

/// What to compare a run's tools with. `env` is the run's environment.
#[must_use]
pub fn check(config: &WorkerConfig, env: &[(OsString, OsString)]) -> ToolCheck {
    let allowed = tools(config)
        .map(str::to_owned)
        .chain(config.accept_tools.iter().cloned())
        .collect();
    ToolCheck::new(
        allowed,
        config_dir(|name| {
            env.iter()
                .find(|(known, _)| known == name)
                .map(|(_, value)| value.clone())
        }),
    )
}

/// The Claude Code arguments for a batch (the brief goes on stdin). `refused` are tools to deny
/// besides the user's `disallowed_tools`.
#[must_use]
pub fn args(
    config: &WorkerConfig,
    session: &Session,
    reach: &Reach,
    refused: &[String],
) -> Vec<OsString> {
    let allowed: Vec<&str> = config
        .allowed_tools
        .iter()
        .map(|rule| match rule.trim() {
            // Edit rules also decide where commands may write, so name the clone.
            "Edit" => "Edit(./**)",
            "Write" => "Write(./**)",
            other => other,
        })
        .collect();
    let mut denied = config.disallowed_tools.clone();
    denied.extend(refused.iter().cloned());
    if let Some(pictures) = &reach.pictures {
        denied.push(format!("Edit(/{}/**)", pictures.display()));
    }
    let mut args: Vec<OsString> = vec![
        "--print".into(),
        "--output-format".into(),
        "stream-json".into(),
        "--verbose".into(),
        "--restricted".into(),
        "--strict-mcp-config".into(),
        "--setting-sources".into(),
        "".into(),
        "--settings".into(),
        settings(reach).into(),
        "--tools".into(),
        tools(config).collect::<Vec<_>>().join(",").into(),
        "--permission-mode".into(),
        "dontAsk".into(),
        "--allowedTools".into(),
        allowed.join(",").into(),
        "--disallowedTools".into(),
        denied.join(",").into(),
        "--disable-slash-commands".into(),
        "--append-system-prompt".into(),
        SYSTEM_PROMPT.into(),
    ];
    if session.started {
        args.extend(["--resume".into(), session.session_id.clone().into()]);
    } else {
        args.extend(["--session-id".into(), session.session_id.clone().into()]);
    }
    if let Some(model) = &config.model {
        args.extend(["--model".into(), model.into()]);
    }
    if let Some(pictures) = &reach.pictures {
        args.extend(["--add-dir".into(), pictures.into()]);
    }
    args
}

/// The worker's whole environment, taken from `lookup`.
#[must_use]
pub fn environment(lookup: impl Fn(&str) -> Option<OsString>) -> Vec<(OsString, OsString)> {
    PASSED_ENV
        .iter()
        .chain(SECRET_ENV)
        .filter_map(|name| lookup(name).map(|value| (OsString::from(name), value)))
        .chain(
            ISOLATION_ENV
                .iter()
                // There is no network: say so, so cargo uses what is downloaded.
                .chain(&[("CARGO_NET_OFFLINE", "true")])
                .map(|(name, value)| (OsString::from(name), OsString::from(value))),
        )
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn session(started: bool) -> Session {
        Session {
            session_id: "1234".into(),
            started,
            branch: "workshop/x".into(),
        }
    }

    fn args_of(config: &WorkerConfig, started: bool, reach: &Reach) -> Vec<String> {
        args(config, &session(started), reach, &[])
            .into_iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect()
    }

    fn after<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
        let at = args.iter().position(|a| a == flag)?;
        args.get(at + 1).map(String::as_str)
    }

    #[test]
    fn the_worker_has_six_tools_and_none_of_the_users_settings() {
        let args = args_of(&WorkerConfig::default(), false, &Reach::default());
        assert_eq!(
            after(&args, "--tools"),
            Some("Read,Edit,Write,Glob,Grep,Bash")
        );
        assert_eq!(
            after(&args, "--allowedTools"),
            Some("Read,Edit(./**),Write(./**),Glob,Grep,Bash")
        );
        assert_eq!(after(&args, "--setting-sources"), Some(""));
        assert_eq!(after(&args, "--permission-mode"), Some("dontAsk"));
        for flag in ["--print", "--restricted", "--strict-mcp-config"] {
            assert!(args.iter().any(|a| a == flag), "{flag}");
        }
        assert!(
            !args
                .iter()
                .any(|a| a == "--add-dir" || a.contains("dangerously"))
        );
        assert!(after(&args, "--disallowedTools").is_some_and(|d| d.contains("Bash(git push:*)")));

        let narrowed = WorkerConfig {
            allowed_tools: vec!["Read".into(), "Bash(cargo test:*)".into()],
            ..WorkerConfig::default()
        };
        let args = args_of(&narrowed, false, &Reach::default());
        assert_eq!(after(&args, "--tools"), Some("Read,Bash"));
        assert_eq!(
            after(&args, "--allowedTools"),
            Some("Read,Bash(cargo test:*)")
        );
    }

    #[test]
    fn the_session_is_resumed_after_the_first_batch() {
        let config = WorkerConfig {
            model: Some("opus".into()),
            ..WorkerConfig::default()
        };
        let first = args_of(&config, false, &Reach::default());
        assert_eq!(after(&first, "--session-id"), Some("1234"));
        assert_eq!(after(&first, "--resume"), None);
        assert_eq!(after(&first, "--model"), Some("opus"));
        let later = args_of(&WorkerConfig::default(), true, &Reach::default());
        assert_eq!(after(&later, "--resume"), Some("1234"));
        assert_eq!(after(&later, "--session-id"), None);
        assert_eq!(after(&later, "--model"), None);
    }

    #[test]
    fn commands_are_sandboxed_without_network_or_a_way_out() -> TestResult {
        let pictures = PathBuf::from("/state/images");
        let reach = Reach {
            pictures: Some(pictures.clone()),
            commands: vec!["/sdk".into()],
        };
        let args = args_of(&WorkerConfig::default(), false, &reach);
        let settings: Value = serde_json::from_str(after(&args, "--settings").ok_or("none")?)?;
        for (at, want) in [
            ("/sandbox/enabled", json!(true)),
            ("/sandbox/failIfUnavailable", json!(true)),
            ("/sandbox/allowUnsandboxedCommands", json!(false)),
            ("/sandbox/autoAllowBashIfSandboxed", json!(false)),
            ("/sandbox/excludedCommands", json!([])),
            ("/sandbox/network/allowedDomains", json!([])),
            ("/sandbox/network/strictAllowlist", json!(true)),
            ("/sandbox/network/allowAllUnixSockets", json!(false)),
            ("/sandbox/filesystem/allowRead", json!(["/sdk"])),
            ("/sandbox/filesystem/denyRead", json!(["/tmp", "/run/user"])),
            ("/sandbox/filesystem/denyWrite", json!([pictures])),
            (
                "/permissions/blockReadsOutsideWorkingDirectories",
                json!(true),
            ),
            (
                "/permissions/blockWritesOutsideWorkingDirectories",
                json!(true),
            ),
            ("/disableAllHooks", json!(true)),
        ] {
            assert_eq!(settings.pointer(at), Some(&want), "{at}");
        }
        assert!(
            settings
                .pointer("/sandbox/credentials/envVars")
                .is_some_and(|v| v.to_string().contains("ANTHROPIC_API_KEY"))
        );
        assert_eq!(after(&args, "--add-dir"), Some("/state/images"));
        assert!(
            after(&args, "--disallowedTools")
                .is_some_and(|d| d.ends_with(",Edit(//state/images/**)"))
        );
        Ok(())
    }

    #[test]
    fn the_environment_is_a_short_list() {
        let env = environment(|name| Some(format!("{name}-value").into()));
        let has = |name: &str| env.iter().any(|(k, _)| k == name);
        for name in [
            "HOME",
            "PATH",
            "CLAUDE_CONFIG_DIR",
            "CLAUDE_CODE_OAUTH_TOKEN",
        ] {
            assert!(has(name), "{name}");
        }
        for name in [
            "WAYLAND_DISPLAY",
            "XDG_RUNTIME_DIR",
            "DBUS_SESSION_BUS_ADDRESS",
            "SSH_AUTH_SOCK",
            "GITHUB_TOKEN",
        ] {
            assert!(!has(name), "{name}");
        }
        let value = |name: &str| {
            env.iter()
                .find(|(k, _)| k == name)
                .map(|(_, v)| v.to_string_lossy().into_owned())
        };
        assert_eq!(
            value("CLAUDE_CODE_DISABLE_AUTO_MEMORY").as_deref(),
            Some("1")
        );
        assert_eq!(value("CARGO_NET_OFFLINE").as_deref(), Some("true"));
        assert_eq!(environment(|_| None).len(), ISOLATION_ENV.len() + 1);
    }

    #[test]
    fn only_the_toolchains_public_parts_are_readable() -> TestResult {
        let home = std::env::temp_dir().join(format!("trellis-cage-{}", std::process::id()));
        for dir in [".cargo/registry", ".cargo/bin", ".rustup"] {
            std::fs::create_dir_all(home.join(dir))?;
        }
        let dirs = toolchain_dirs(|name| (name == "HOME").then(|| home.clone().into()));
        assert_eq!(
            dirs,
            [home.join(".rustup"), home.join(".cargo/registry")],
            "never ~/.cargo itself, and nothing that is missing"
        );
        let moved = toolchain_dirs(|name| match name {
            "HOME" => Some("/nonexistent".into()),
            "CARGO_HOME" => Some(home.join(".cargo").into()),
            _ => None,
        });
        assert_eq!(moved, [home.join(".cargo/registry")]);
        std::fs::remove_dir_all(&home)?;
        Ok(())
    }
}
