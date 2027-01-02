//! Integration tests for sandboxed helpers and role-by-connection.
//!
//! The helper is this test binary: its `helper_probe` test does nothing unless it finds
//! itself running as a helper, and then performs the action named by its scratch
//! directory (`$HOME`), for example `probe-claim-compositor`, writing what it observed to
//! `$HOME/probe.out`. Naming the action through the scratch directory works identically
//! under the fake launcher (logic tests) and the real `trellis-sandbox-exec` (end-to-end),
//! and needs no `std::env::set_var`.
//!
//! Everything runs in temporary directories; the real desktop's sockets and home directory
//! are never touched.

use std::io::{BufRead, BufReader, Write};
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::net::UnixStream as StdUnixStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

use trellis_proto::{
    CURRENT_PROTOCOL_VERSION, ClientRole, IpcRequest, IpcResponse, PrivacyState, PrivacyTrigger,
    SupervisorEvent, TrellisConfig,
    ipc::{decode_frame, encode_frame},
};
use trellis_sandbox::NetworkAccess;
use trellis_supervisor::broker::SupervisorBroker;
use trellis_supervisor::helpers::{HelperError, HelperLauncher, HelperSpec};
use trellis_supervisor::server::{
    AssignedRole, ConnectionBinding, bind_socket, check_role_claim, serve,
};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const PROBE_PREFIX: &str = "probe-";

// ---------------------------------------------------------------------------------------
// Probe side (runs inside the helper process)
// ---------------------------------------------------------------------------------------

/// The helper's socket: `TRELLIS_SUPERVISOR_FD` under the real launcher, stdin under the
/// fake one.
fn helper_socket() -> std::io::Result<StdUnixStream> {
    if let Some(fd) = trellis_sandbox::take_inherited_ipc_fd()
        .map_err(|e| std::io::Error::other(e.to_string()))?
    {
        return Ok(StdUnixStream::from(fd));
    }
    let fd: OwnedFd = std::io::stdin().as_fd().try_clone_to_owned()?;
    Ok(StdUnixStream::from(fd))
}

fn send(stream: &mut StdUnixStream, req: &IpcRequest) -> std::io::Result<()> {
    let frame = encode_frame(req).map_err(|e| std::io::Error::other(e.to_string()))?;
    stream.write_all(frame.as_bytes())
}

/// Reads events until EOF (or a 5 s timeout), describing each one compactly.
fn drain(stream: &StdUnixStream) -> std::io::Result<Vec<String>> {
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    let mut out = Vec::new();
    let mut reader = BufReader::new(stream);
    loop {
        let mut line = String::new();
        match reader.read_line(&mut line) {
            Ok(0) => {
                out.push("eof".to_owned());
                return Ok(out);
            }
            Ok(_) => out.push(match decode_frame::<SupervisorEvent>(&line) {
                Ok(SupervisorEvent::Response(IpcResponse::Ok)) => "ok".to_owned(),
                Ok(SupervisorEvent::Response(IpcResponse::Error { code, .. })) => {
                    format!("error:{code}")
                }
                Ok(SupervisorEvent::PrivacyBlackoutDisconnect) => "blackout".to_owned(),
                Ok(SupervisorEvent::Response(_)) => "response".to_owned(),
                Ok(SupervisorEvent::Delta(_)) => "delta".to_owned(),
                Ok(SupervisorEvent::Action(_)) => "action".to_owned(),
                Ok(
                    SupervisorEvent::RunCommand(_)
                    | SupervisorEvent::Document(_)
                    | SupervisorEvent::Scene(_)
                    | SupervisorEvent::Offer(_)
                    | SupervisorEvent::OfferGone(_)
                    | SupervisorEvent::DocumentOpened { .. }
                    | SupervisorEvent::Web(_),
                ) => "command".to_owned(),
                Err(err) => format!("bad-frame:{err}"),
            }),
            Err(err) => {
                out.push(format!("read-error:{err}"));
                return Ok(out);
            }
        }
    }
}

const fn hello(role: ClientRole) -> IpcRequest {
    IpcRequest::Hello {
        role,
        protocol_version: CURRENT_PROTOCOL_VERSION,
    }
}

fn run_probe(action: &str, home: &Path) -> std::io::Result<Vec<String>> {
    let mut sock = helper_socket()?;
    match action {
        "claim-compositor" => send(&mut sock, &hello(ClientRole::Compositor))?,
        "claim-shell" => send(&mut sock, &hello(ClientRole::Shell))?,
        "spoof-privacy" => {
            send(
                &mut sock,
                &IpcRequest::SetPrivacyState(PrivacyState {
                    active: false,
                    trigger: None,
                    clipboard_masked: false,
                    session_locked: false,
                }),
            )?;
            // The connection rightly stays open after a refusal: read the one reply only.
            let mut line = String::new();
            BufReader::new(&sock).read_line(&mut line)?;
            let reply = match decode_frame::<SupervisorEvent>(&line) {
                Ok(SupervisorEvent::Response(IpcResponse::Error { code, .. })) => {
                    format!("error:{code}")
                }
                other => format!("unexpected:{other:?}"),
            };
            return Ok(vec![reply]);
        }
        "subscribe" => {
            send(&mut sock, &hello(ClientRole::AiAgent))?;
            send(&mut sock, &IpcRequest::Subscribe)?;
            // Tell the test we are subscribed by creating a marker, then wait for the cut.
            std::fs::write(home.join("subscribed"), b"")?;
        }
        "escape" => {
            // Under the real sandbox: try every way back to the public socket.
            let public = std::fs::read_to_string(home.join("public-socket"))?;
            let verdict = match StdUnixStream::connect(public.trim()) {
                Ok(_) => "public-socket:CONNECTED".to_owned(),
                Err(err) => format!("public-socket:denied:{}", err.raw_os_error().unwrap_or(0)),
            };
            send(&mut sock, &hello(ClientRole::Compositor))?;
            let mut out = vec![verdict];
            out.extend(drain(&sock)?);
            return Ok(out);
        }
        other => return Ok(vec![format!("unknown-action:{other}")]),
    }
    drain(&sock)
}

#[test]
fn helper_probe() {
    let Some(home) = std::env::var_os("HOME").map(PathBuf::from) else {
        return;
    };
    let Some(action) = home
        .file_name()
        .and_then(|n| n.to_str())
        .and_then(|n| n.strip_prefix(PROBE_PREFIX))
        .map(str::to_owned)
    else {
        return;
    };
    let lines = run_probe(&action, &home).unwrap_or_else(|err| vec![format!("probe-error:{err}")]);
    let _ = std::fs::write(home.join("probe.out"), lines.join("\n"));
}

// ---------------------------------------------------------------------------------------
// Test side
// ---------------------------------------------------------------------------------------

struct Fixture {
    root: PathBuf,
    sandbox_root: PathBuf,
}

impl Fixture {
    fn new(tag: &str) -> Result<Self, Box<dyn std::error::Error>> {
        let root =
            std::env::temp_dir().join(format!("trellis-helpers-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let sandbox_root = root.join("sandboxes");
        std::fs::create_dir_all(&sandbox_root)?;
        Ok(Self { root, sandbox_root })
    }

    /// A stand-in for `trellis-sandbox-exec` that ignores its arguments and runs the probe
    /// with `HOME` set to the helper's scratch directory and the socket still on stdin.
    fn fake_launcher(&self, action: &str) -> Result<HelperLauncher, Box<dyn std::error::Error>> {
        let exe = std::env::current_exe()?;
        let scratch = self.sandbox_root.join(format!("{PROBE_PREFIX}{action}"));
        let script = self.root.join(format!("launcher-{action}.sh"));
        let text = format!(
            "#!/bin/sh\nHOME='{}' exec '{}' helper_probe --exact --nocapture -q --test-threads=1\n",
            scratch.display(),
            exe.display()
        );
        trellis_test_support::install_executable(&script, text.as_bytes())?;
        Ok(HelperLauncher::new(script, &self.sandbox_root))
    }

    fn probe_output(&self, action: &str) -> Result<Vec<String>, Box<dyn std::error::Error>> {
        let path = self
            .sandbox_root
            .join(format!("{PROBE_PREFIX}{action}"))
            .join("probe.out");
        Ok(std::fs::read_to_string(path)?
            .lines()
            .map(str::to_owned)
            .collect())
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn spec(action: &str, program: PathBuf) -> HelperSpec {
    HelperSpec {
        name: format!("{PROBE_PREFIX}{action}"),
        role: AssignedRole::AiAgent,
        program,
        args: vec![
            "helper_probe".into(),
            "--exact".into(),
            "--nocapture".into(),
            "-q".into(),
            "--test-threads=1".into(),
        ],
        network: NetworkAccess::Denied,
        read_exec: Vec::new(),
        read_only: Vec::new(),
        env_passthrough: Vec::new(),
    }
}

async fn run_to_exit(
    launcher: &HelperLauncher,
    broker: &SupervisorBroker,
    spec: &HelperSpec,
) -> Result<std::process::ExitStatus, Box<dyn std::error::Error>> {
    let mut helper = launcher.spawn(broker, spec).await?;
    Ok(tokio::time::timeout(Duration::from_secs(15), helper.child.wait()).await??)
}

async fn engage_blackout(broker: &SupervisorBroker) {
    let _ = broker
        .handle_request(
            ClientRole::Compositor,
            IpcRequest::SetPrivacyState(PrivacyState {
                active: true,
                trigger: Some(PrivacyTrigger::UserHotkey),
                clipboard_masked: true,
                session_locked: false,
            }),
        )
        .await;
}

#[test]
fn role_claims_on_assigned_connections_must_match_and_skip_the_verifier() {
    let assigned = ConnectionBinding::Assigned(AssignedRole::AiAgent);
    assert_eq!(
        check_role_claim(&assigned, ClientRole::AiAgent, None),
        Ok(())
    );
    for privileged in [
        ClientRole::Compositor,
        ClientRole::Shell,
        ClientRole::SystemDaemon,
        ClientRole::ExternalMcp,
        ClientRole::Cli,
    ] {
        assert!(matches!(
            check_role_claim(&assigned, privileged, None),
            Err(("role_mismatch", _))
        ));
    }
    // The public socket still uses the verifier; with no PID a privileged claim fails.
    let public =
        ConnectionBinding::Public(trellis_supervisor::role_verify::RoleVerifier::default());
    assert!(matches!(
        check_role_claim(&public, ClientRole::Compositor, None),
        Err(("role_unverified", _))
    ));
    assert_eq!(check_role_claim(&public, ClientRole::AiAgent, None), Ok(()));
}

#[tokio::test]
async fn helper_cannot_claim_privileged_roles_on_its_assigned_socket() -> TestResult {
    let fx = Fixture::new("claims")?;
    let broker = SupervisorBroker::new(TrellisConfig::default());
    for action in ["claim-compositor", "claim-shell"] {
        let launcher = fx.fake_launcher(action)?;
        let status = run_to_exit(&launcher, &broker, &spec(action, PathBuf::new())).await?;
        assert!(status.success(), "{action}: {status:?}");
        assert_eq!(
            fx.probe_output(action)?,
            vec!["error:role_mismatch".to_owned(), "eof".to_owned()],
            "{action}"
        );
    }
    let health = broker.snapshot().await.recent_health;
    assert!(
        health.iter().any(|e| e.message.contains("role_mismatch")),
        "refused claims must be recorded in health"
    );
    Ok(())
}

#[tokio::test]
async fn helper_role_is_in_force_before_hello() -> TestResult {
    let fx = Fixture::new("prehello")?;
    let broker = SupervisorBroker::new(TrellisConfig::default());
    let launcher = fx.fake_launcher("spoof-privacy")?;
    run_to_exit(&launcher, &broker, &spec("spoof-privacy", PathBuf::new())).await?;
    let out = fx.probe_output("spoof-privacy")?;
    assert_eq!(
        out.first().map(String::as_str),
        Some("error:permission_denied")
    );
    assert!(!broker.is_privacy_active().await);
    Ok(())
}

#[tokio::test]
async fn blackout_severs_running_helpers_and_blocks_new_ones() -> TestResult {
    let fx = Fixture::new("blackout")?;
    let broker = SupervisorBroker::new(TrellisConfig::default());
    let launcher = fx.fake_launcher("subscribe")?;
    let mut helper = launcher
        .spawn(&broker, &spec("subscribe", PathBuf::new()))
        .await?;
    let marker = fx.sandbox_root.join("probe-subscribe/subscribed");
    for _ in 0..100 {
        if marker.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(marker.exists(), "helper never subscribed");
    // Give the supervisor a moment to process Hello + Subscribe.
    tokio::time::sleep(Duration::from_millis(200)).await;
    engage_blackout(&broker).await;
    tokio::time::timeout(Duration::from_secs(10), helper.child.wait()).await??;
    let out = fx.probe_output("subscribe")?;
    assert!(out.contains(&"blackout".to_owned()), "{out:?}");
    assert_eq!(out.last().map(String::as_str), Some("eof"));

    // While the blackout lasts, nothing new starts.
    let refused = launcher
        .spawn(&broker, &spec("subscribe", PathBuf::new()))
        .await;
    assert!(matches!(refused, Err(HelperError::PrivacyBlackout)));
    Ok(())
}

#[tokio::test]
async fn invalid_names_and_missing_launchers_start_nothing() -> TestResult {
    let fx = Fixture::new("invalid")?;
    let broker = SupervisorBroker::new(TrellisConfig::default());
    let launcher = HelperLauncher::new(fx.root.join("does-not-exist"), &fx.sandbox_root);
    let mut bad = spec("x", PathBuf::new());
    bad.name = "../escape".to_owned();
    assert!(matches!(
        launcher.spawn(&broker, &bad).await,
        Err(HelperError::InvalidName(_))
    ));
    assert!(!fx.root.join("escape").exists());
    assert!(matches!(
        launcher.spawn(&broker, &spec("x", PathBuf::new())).await,
        Err(HelperError::Spawn { .. })
    ));
    Ok(())
}

/// The real launcher, built by `cargo test --workspace` into the same target directory.
///
/// Test binaries live in `target/<profile>/deps/` or, with Cargo's newer build-directory
/// layout, deeper under `target/<profile>/build/…`; binaries are in `target/<profile>/`.
/// Searching the test binary's ancestors finds it in either layout.
fn real_launcher() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    exe.ancestors()
        .skip(1)
        .map(|dir| dir.join(trellis_sandbox::LAUNCHER_BINARY))
        .find(|path| path.is_file())
}

#[tokio::test]
async fn end_to_end_sandboxed_helper_cannot_reach_the_public_socket_or_escalate() -> TestResult {
    let Some(launcher_bin) = real_launcher() else {
        // Run `cargo build -p trellis-sandbox` (or `cargo test --workspace`) first; the
        // sandbox itself is covered by `trellis-sandbox`'s own escape tests.
        let _ = writeln!(
            std::io::stderr(),
            "skipping: trellis-sandbox-exec not built in this target directory"
        );
        return Ok(());
    };
    let fx = Fixture::new("e2e")?;
    let broker = SupervisorBroker::new(TrellisConfig::default());

    // A real public supervisor socket the helper will try to reach.
    let sock = fx.root.join("run/trellis/supervisor.sock");
    let listener = bind_socket(&sock)?;
    let server = tokio::spawn(serve(listener, sock.clone(), broker.clone()));

    let exe = std::env::current_exe()?;
    let mut helper_spec = spec("escape", exe.clone());
    helper_spec
        .read_exec
        .push(exe.parent().ok_or("exe has a parent")?.to_path_buf());
    let launcher = HelperLauncher::new(launcher_bin, &fx.sandbox_root);
    let scratch = launcher.scratch_dir(&helper_spec);
    std::fs::create_dir_all(&scratch)?;
    std::fs::write(scratch.join("public-socket"), sock.display().to_string())?;

    let status = run_to_exit(&launcher, &broker, &helper_spec).await?;
    assert!(status.success(), "helper exited with {status:?}");
    let out = fx.probe_output("escape")?;
    assert!(
        out.first()
            .is_some_and(|l| l.starts_with("public-socket:denied")),
        "the public socket must be unreachable from the sandbox: {out:?}"
    );
    assert_eq!(
        out.get(1..),
        Some(["error:role_mismatch".to_owned(), "eof".to_owned()].as_slice()),
        "{out:?}"
    );
    server.abort();
    Ok(())
}
