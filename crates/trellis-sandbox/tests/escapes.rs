//! Adversarial end-to-end tests: run real processes under `trellis-sandbox-exec` and try to
//! break out.
//!
//! The probe is this test binary itself. When `TRELLIS_SANDBOX_PROBE` is set, the
//! `probe_entry` test performs one escape attempt and prints `PROBE:escaped`,
//! `PROBE:denied:<errno>` or `PROBE:error:<message>`; otherwise it does nothing. Every
//! escape test runs the same probe **unsandboxed first** as a control, so a test can only
//! pass if the probe really does succeed when nothing stops it (Rule #7: confirm a test can
//! fail).
//!
//! All state lives in a temporary fixture: a fake `$HOME`, `$XDG_RUNTIME_DIR` and scratch
//! directory. Nothing touches the real desktop's sockets or home directory.

use std::ffi::OsString;
use std::io::{BufRead, BufReader, Write};
use std::os::fd::{AsRawFd, BorrowedFd, OwnedFd};
use std::os::linux::net::SocketAddrExt;
use std::os::unix::net::{SocketAddr, UnixListener, UnixStream};
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use trellis_sandbox::{LaunchSpec, NetworkAccess, SandboxPolicy, enforce};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const PROBE_ENV: &str = "TRELLIS_SANDBOX_PROBE";
const PROBE_MODE_ENV: &str = "TRELLIS_SANDBOX_PROBE_MODE";
const LAUNCHER: &str = env!("CARGO_BIN_EXE_trellis-sandbox-exec");
const SIGSYS: i32 = 31;

// ---------------------------------------------------------------------------------------
// Probe side
// ---------------------------------------------------------------------------------------

fn errno_outcome(err: &std::io::Error) -> String {
    match err.raw_os_error() {
        Some(code @ (1 | 13)) => format!("denied:{code}"),
        _ => format!("error:{err}"),
    }
}

fn outcome<T>(result: std::io::Result<T>) -> String {
    match result {
        Ok(_) => "escaped".to_owned(),
        Err(err) => errno_outcome(&err),
    }
}

fn rustix_outcome<T>(result: rustix::io::Result<T>) -> String {
    outcome(result.map_err(std::io::Error::from))
}

/// Opens a socket of `domain,type,protocol`.
fn open_socket(what: &str) -> String {
    let mut numbers = what.split(',').map(str::parse::<i32>);
    let (Some(Ok(domain)), Some(Ok(kind)), Some(Ok(protocol))) =
        (numbers.next(), numbers.next(), numbers.next())
    else {
        return "error:three numbers".to_owned();
    };
    // SAFETY: takes numbers only; the descriptor is left open on purpose.
    let fd = unsafe { libc::socket(domain, kind, protocol) };
    if fd >= 0 {
        "escaped".to_owned()
    } else {
        errno_outcome(&std::io::Error::last_os_error())
    }
}

/// Connects to `port` here by sending, without `connect(2)`.
fn send_to_connect(port: u16) -> String {
    use std::net::TcpStream;
    use std::os::fd::FromRawFd as _;
    let to = libc::sockaddr_in {
        sin_family: 2,
        sin_port: port.to_be(),
        sin_addr: libc::in_addr {
            s_addr: u32::from(std::net::Ipv4Addr::LOCALHOST).to_be(),
        },
        sin_zero: [0; 8],
    };
    let size = libc::socklen_t::try_from(size_of_val(&to)).unwrap_or(16);
    // SAFETY: a new TCP socket, owned by the stream made of it; the address and the byte
    // outlive the call.
    let sent = unsafe {
        let fd = libc::socket(libc::AF_INET, libc::SOCK_STREAM, 0);
        if fd < 0 {
            return errno_outcome(&std::io::Error::last_os_error());
        }
        let _owned = TcpStream::from_raw_fd(fd);
        libc::sendto(
            fd,
            c"x".as_ptr().cast(),
            1,
            libc::MSG_FASTOPEN,
            (&raw const to).cast(),
            size,
        )
    };
    if sent >= 0 {
        "escaped".to_owned()
    } else {
        errno_outcome(&std::io::Error::last_os_error())
    }
}

/// Performs the escape attempt named by `action` (`kind:argument`).
fn attempt(action: &str) -> String {
    let (kind, arg) = action.split_once(':').unwrap_or((action, ""));
    match kind {
        "write" => outcome(std::fs::write(arg, b"x")),
        "read" => outcome(std::fs::read(arg)),
        "list" => outcome(std::fs::read_dir(arg)),
        "readlink" => outcome(std::fs::read_link(arg)),
        "unix" => outcome(UnixStream::connect(arg)),
        "abstract" => outcome(
            SocketAddr::from_abstract_name(arg.as_bytes())
                .and_then(|addr| UnixStream::connect_addr(&addr)),
        ),
        "tcp" => outcome(std::net::TcpStream::connect(arg)),
        "udp" => outcome(std::net::UdpSocket::bind("127.0.0.1:0")),
        "listen" => outcome(std::net::TcpListener::bind("127.0.0.1:0")),
        "socket" => open_socket(arg),
        "fastopen" => arg
            .parse()
            .map_or_else(|e| format!("error:{e}"), send_to_connect),
        "signal" => arg
            .parse::<i32>()
            .ok()
            .and_then(rustix::process::Pid::from_raw)
            .map_or_else(
                || "error:bad pid".to_owned(),
                |pid| rustix_outcome(rustix::process::test_kill_process(pid)),
            ),
        "io_uring" => {
            let mut params = [0_u8; 120];
            // SAFETY: io_uring_setup(entries, params) only writes into the 120-byte buffer
            // (struct io_uring_params); a successful call returns an fd we leak on purpose.
            let rc = unsafe { libc::syscall(libc::SYS_io_uring_setup, 4, params.as_mut_ptr()) };
            if rc >= 0 {
                "escaped".to_owned()
            } else {
                errno_outcome(&std::io::Error::last_os_error())
            }
        }
        "x32" => {
            // SAFETY: getpid has no arguments and no side effects; only the syscall number's
            // x32 bit differs.
            let rc = unsafe { libc::syscall(0x4000_0000 | libc::SYS_getpid) };
            if rc >= 0 {
                "escaped".to_owned()
            } else {
                errno_outcome(&std::io::Error::last_os_error())
            }
        }
        "fd" => arg.parse::<i32>().map_or_else(
            |_| "error:bad fd".to_owned(),
            |fd| {
                // SAFETY: only borrowed for the fcntl probe; EBADF means it is not open.
                let borrowed = unsafe { BorrowedFd::borrow_raw(fd) };
                rustix_outcome(rustix::io::fcntl_getfd(borrowed))
            },
        ),
        "env" => {
            std::env::var_os(arg).map_or_else(|| "denied:env".to_owned(), |_| "escaped".to_owned())
        }
        "ipc" => match trellis_sandbox::take_inherited_ipc_fd() {
            Ok(Some(fd)) => match ipc_echo(fd) {
                Ok(reply) => format!("ipc:{reply}"),
                Err(err) => format!("error:{err}"),
            },
            Ok(None) => "error:no ipc fd".to_owned(),
            Err(err) => format!("error:{err}"),
        },
        other => format!("error:unknown action {other}"),
    }
}

fn ipc_echo(fd: OwnedFd) -> std::io::Result<String> {
    let mut stream = UnixStream::from(fd);
    stream.write_all(b"ping\n")?;
    let mut line = String::new();
    BufReader::new(stream).read_line(&mut line)?;
    Ok(line.trim_end().to_owned())
}

#[test]
fn probe_entry() {
    let Ok(action) = std::env::var(PROBE_ENV) else {
        return;
    };
    let mut stdout = std::io::stdout();
    if std::env::var(PROBE_MODE_ENV).as_deref() == Ok("landlock-only") {
        // Apply only the Landlock layer, to test it without seccomp's help.
        let policy = SandboxPolicy {
            read_exec: Vec::new(),
            read_only: Vec::new(),
            read_write: Vec::new(),
            network: NetworkAccess::Denied,
        };
        if let Err(err) = enforce::restrict_self(&policy) {
            let _ = writeln!(stdout, "PROBE:error:landlock {err}");
            return;
        }
    }
    let _ = writeln!(stdout, "PROBE:{}", attempt(&action));
}

// ---------------------------------------------------------------------------------------
// Test side
// ---------------------------------------------------------------------------------------

/// A throwaway host: fake home, runtime directory with a "desktop" socket, scratch dir.
struct Fixture {
    root: PathBuf,
    home: PathBuf,
    runtime: PathBuf,
    scratch: PathBuf,
}

impl Fixture {
    fn new(tag: &str) -> Result<Self, Box<dyn std::error::Error>> {
        let root = std::env::temp_dir().join(format!(
            "trellis-sandbox-escape-{tag}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let home = root.join("home");
        let runtime = root.join("run");
        let scratch = home.join(".local/state/trellis/sandboxes/probe");
        for dir in [&home.join(".config/trellis"), &runtime, &scratch] {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(home.join(".config/trellis/config.toml"), "secret = 1\n")?;
        Ok(Self {
            root,
            home,
            runtime,
            scratch,
        })
    }

    fn policy(&self, network: NetworkAccess) -> Result<SandboxPolicy, Box<dyn std::error::Error>> {
        let mut policy = SandboxPolicy::baseline(&self.scratch);
        // The probe binary lives in cargo's target directory.
        let exe = std::env::current_exe()?;
        policy
            .read_exec
            .push(exe.parent().ok_or("exe has a parent")?.to_path_buf());
        policy.network = network;
        Ok(policy)
    }

    fn spec(
        &self,
        action_env: bool,
        network: NetworkAccess,
    ) -> Result<LaunchSpec, Box<dyn std::error::Error>> {
        let mut env_passthrough = Vec::new();
        if action_env {
            env_passthrough.push(PROBE_ENV.to_owned());
        }
        Ok(LaunchSpec {
            policy: self.policy(network)?,
            scratch: Some(self.scratch.clone()),
            env_passthrough,
            ipc_stdin: false,
            report: false,
            program: std::env::current_exe()?.into_os_string(),
            args: probe_args(),
        })
    }

    /// The launcher command with the fixture's environment (fake HOME and runtime dir).
    fn launcher(&self, spec: &LaunchSpec) -> Command {
        let mut cmd = Command::new(LAUNCHER);
        cmd.args(spec.to_args())
            .env_clear()
            .env("HOME", &self.home)
            .env("XDG_RUNTIME_DIR", &self.runtime)
            .env("PATH", "/usr/bin:/bin");
        cmd
    }

    /// Runs `action` under the full sandbox.
    fn sandboxed(
        &self,
        action: &str,
        network: NetworkAccess,
    ) -> Result<Output, Box<dyn std::error::Error>> {
        let spec = self.spec(true, network)?;
        Ok(self
            .launcher(&spec)
            .env(PROBE_ENV, action)
            .stdin(Stdio::null())
            .output()?)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn probe_args() -> Vec<OsString> {
    [
        "probe_entry",
        "--exact",
        "--nocapture",
        "--test-threads=1",
        "-q",
    ]
    .iter()
    .map(OsString::from)
    .collect()
}

/// Runs `action` with no sandbox at all (the control), or with only Landlock applied.
fn direct(action: &str, landlock_only: bool) -> Result<Output, Box<dyn std::error::Error>> {
    let mut cmd = Command::new(std::env::current_exe()?);
    cmd.args(probe_args())
        .env(PROBE_ENV, action)
        .stdin(Stdio::null());
    if landlock_only {
        cmd.env(PROBE_MODE_ENV, "landlock-only");
    }
    Ok(cmd.output()?)
}

fn verdict(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .find_map(|line| line.strip_prefix("PROBE:"))
        .map_or_else(
            || {
                format!(
                    "none (status {:?}, stderr: {})",
                    output.status,
                    String::from_utf8_lossy(&output.stderr)
                )
            },
            str::to_owned,
        )
}

fn assert_control_escapes(action: &str) -> TestResult {
    let control = verdict(&direct(action, false)?);
    assert_eq!(
        control, "escaped",
        "control for `{action}` must succeed unsandboxed"
    );
    Ok(())
}

fn assert_denied(output: &Output, action: &str) {
    let got = verdict(output);
    assert!(
        got.starts_with("denied"),
        "`{action}` must be denied inside the sandbox, got {got}"
    );
}

fn running_abi_at_least_v9() -> Result<bool, Box<dyn std::error::Error>> {
    // The launcher reports what the kernel enforced; ask it once with a trivial program.
    let fx = Fixture::new("abi")?;
    let mut spec = fx.spec(false, NetworkAccess::Denied)?;
    spec.report = true;
    spec.program = "/bin/true".into();
    spec.args = Vec::new();
    let out = fx.launcher(&spec).output()?;
    Ok(String::from_utf8_lossy(&out.stderr).contains("resolve_unix=true"))
}

#[test]
fn desktop_unix_sockets_are_unreachable() -> TestResult {
    let fx = Fixture::new("unix")?;
    let path = fx.runtime.join("wayland-0");
    let _listener = UnixListener::bind(&path)?;
    let action = format!("unix:{}", path.display());
    assert_control_escapes(&action)?;
    assert_denied(&fx.sandboxed(&action, NetworkAccess::Denied)?, &action);
    // Allowing the network never re-opens Unix sockets.
    assert_denied(&fx.sandboxed(&action, NetworkAccess::Allowed)?, &action);
    Ok(())
}

#[test]
fn landlock_alone_blocks_pathname_sockets_on_abi_9() -> TestResult {
    if !running_abi_at_least_v9()? {
        // Older kernels rely on the seccomp layer, covered by the test above.
        return Ok(());
    }
    let fx = Fixture::new("resolve-unix")?;
    let path = fx.runtime.join("bus");
    let _listener = UnixListener::bind(&path)?;
    let action = format!("unix:{}", path.display());
    assert_control_escapes(&action)?;
    assert_denied(&direct(&action, true)?, &action);
    Ok(())
}

#[test]
fn abstract_sockets_are_unreachable_with_and_without_seccomp() -> TestResult {
    let fx = Fixture::new("abstract")?;
    let name = format!("trellis-escape-test-{}", std::process::id());
    let _listener = UnixListener::bind_addr(&SocketAddr::from_abstract_name(name.as_bytes())?)?;
    let action = format!("abstract:{name}");
    assert_control_escapes(&action)?;
    // Landlock's abstract-socket scope alone…
    assert_denied(&direct(&action, true)?, &action);
    // …and the full sandbox.
    assert_denied(&fx.sandboxed(&action, NetworkAccess::Denied)?, &action);
    Ok(())
}

#[test]
fn signals_to_processes_outside_the_sandbox_are_denied() -> TestResult {
    let fx = Fixture::new("signal")?;
    let action = format!("signal:{}", std::process::id());
    assert_control_escapes(&action)?;
    assert_denied(&direct(&action, true)?, &action);
    assert_denied(&fx.sandboxed(&action, NetworkAccess::Denied)?, &action);
    Ok(())
}

/// `/proc` is readable for system tools, but another process's environment (where API keys
/// live), where its descriptors, working directory and binary point, and its memory map are
/// not. Landlock treats them as a ptrace access across domains, and the sandboxed side is
/// always the less privileged domain. (Listing `/proc/<pid>/fd` itself still shows descriptor
/// *numbers*; the kernel does not treat that as a ptrace access, and the numbers carry no
/// paths.)
#[test]
fn other_processes_secrets_in_proc_are_denied() -> TestResult {
    let fx = Fixture::new("proc")?;
    let pid = std::process::id();
    for action in [
        format!("read:/proc/{pid}/environ"),
        format!("readlink:/proc/{pid}/fd/0"),
        format!("readlink:/proc/{pid}/cwd"),
        format!("readlink:/proc/{pid}/exe"),
        format!("read:/proc/{pid}/maps"),
    ] {
        assert_control_escapes(&action)?;
        assert_denied(&direct(&action, true)?, &action);
        assert_denied(&fx.sandboxed(&action, NetworkAccess::Denied)?, &action);
    }
    // Its own /proc entries stay readable, so ordinary programs keep working.
    let own = fx.sandboxed("read:/proc/self/status", NetworkAccess::Denied)?;
    assert_eq!(
        verdict(&own),
        "escaped",
        "a sandboxed process must still read its own /proc entries"
    );
    Ok(())
}

#[test]
fn config_and_home_are_off_limits_but_scratch_is_writable() -> TestResult {
    let fx = Fixture::new("fs")?;
    let config = fx.home.join(".config/trellis/config.toml");
    let bashrc = fx.home.join(".bashrc");
    let actions = [
        format!("write:{}", config.display()),
        format!("read:{}", config.display()),
        format!("list:{}", fx.home.display()),
        format!("write:{}", bashrc.display()),
    ];
    // The unsandboxed controls really do write, so run them first and then reset the files.
    for action in &actions {
        assert_control_escapes(action)?;
    }
    std::fs::write(&config, "secret = 1\n")?;
    std::fs::remove_file(&bashrc)?;
    for action in &actions {
        assert_denied(&fx.sandboxed(action, NetworkAccess::Denied)?, action);
    }
    assert_eq!(std::fs::read_to_string(&config)?, "secret = 1\n");
    assert!(!bashrc.exists());

    let inside = format!("write:{}", fx.scratch.join("notes.txt").display());
    assert_eq!(
        verdict(&fx.sandboxed(&inside, NetworkAccess::Denied)?),
        "escaped"
    );
    Ok(())
}

#[test]
fn network_is_denied_by_default_and_allowed_on_request() -> TestResult {
    let fx = Fixture::new("net")?;
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    let tcp = format!("tcp:{}", listener.local_addr()?);
    for action in [tcp.as_str(), "udp"] {
        assert_control_escapes(action)?;
        assert_denied(&fx.sandboxed(action, NetworkAccess::Denied)?, action);
        assert_eq!(
            verdict(&fx.sandboxed(action, NetworkAccess::Allowed)?),
            "escaped",
            "`{action}` must work when the network is allowed"
        );
    }
    Ok(())
}

#[test]
fn one_port_means_tcp_connections_to_it_and_nothing_else() -> TestResult {
    let fx = Fixture::new("port")?;
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    let other = std::net::TcpListener::bind("127.0.0.1:0")?;
    let (port, wrong) = (listener.local_addr()?.port(), other.local_addr()?.port());
    let network = NetworkAccess::ConnectTo(port);
    let right = format!("tcp:127.0.0.1:{port}");
    assert_eq!(verdict(&fx.sandboxed(&right, network)?), "escaped");
    // TCP and UDP by number, with the type's flags (`SOCK_CLOEXEC`) or without.
    for allowed in ["socket:2,1,0", "socket:10,524289,6"] {
        assert_eq!(verdict(&fx.sandboxed(allowed, network)?), "escaped");
    }
    let refused = [
        format!("tcp:127.0.0.1:{wrong}"),
        format!("fastopen:{wrong}"),
        "udp".to_owned(),
        "listen".to_owned(),
        "socket:2,524290,0".to_owned(),
        "socket:10,2,17".to_owned(),
        // Netlink, and a Unix socket.
        "socket:16,3,0".to_owned(),
        "socket:1,1,0".to_owned(),
    ];
    for action in &refused {
        assert_control_escapes(action)?;
        assert_denied(&fx.sandboxed(action, network)?, action);
    }
    // MPTCP, SMC and VSOCK may be missing in this kernel, so there is no control.
    for action in ["socket:2,1,262", "socket:43,1,0", "socket:40,1,0"] {
        assert_denied(&fx.sandboxed(action, network)?, action);
    }
    Ok(())
}

#[test]
fn without_a_network_no_family_but_netlink_opens() -> TestResult {
    let fx = Fixture::new("families")?;
    for action in [
        "socket:43,1,0",
        "socket:40,1,0",
        "socket:31,3,0",
        "socket:10,1,0",
    ] {
        assert_denied(&fx.sandboxed(action, NetworkAccess::Denied)?, action);
    }
    let netlink = verdict(&fx.sandboxed("socket:16,3,0", NetworkAccess::Denied)?);
    assert_eq!(netlink, "escaped");
    Ok(())
}

#[test]
fn io_uring_is_denied_and_x32_syscalls_kill_the_helper() -> TestResult {
    let fx = Fixture::new("syscalls")?;
    assert_control_escapes("io_uring")?;
    assert_denied(
        &fx.sandboxed("io_uring", NetworkAccess::Denied)?,
        "io_uring",
    );

    // The x32 control only escapes on kernels built with CONFIG_X86_X32_ABI.
    let x32_available = verdict(&direct("x32", false)?) == "escaped";
    let out = fx.sandboxed("x32", NetworkAccess::Denied)?;
    if x32_available {
        assert_eq!(
            out.status.signal(),
            Some(SIGSYS),
            "x32 call must be killed: {out:?}"
        );
        // Killed before it could report anything.
        assert!(verdict(&out).starts_with("none"));
    } else {
        assert_ne!(verdict(&out), "escaped");
    }
    Ok(())
}

#[test]
fn environment_is_scrubbed() -> TestResult {
    let fx = Fixture::new("env")?;
    let spec = fx.spec(true, NetworkAccess::Denied)?;
    for var in [
        "WAYLAND_DISPLAY",
        "DBUS_SESSION_BUS_ADDRESS",
        "XDG_RUNTIME_DIR",
        "SSH_AUTH_SOCK",
    ] {
        let out = fx
            .launcher(&spec)
            .env(var, "leak")
            .env(PROBE_ENV, format!("env:{var}"))
            .output()?;
        assert_eq!(
            verdict(&out),
            "denied:env",
            "{var} must not reach the helper"
        );
    }
    Ok(())
}

#[test]
fn supervisor_socket_is_handed_over_and_nothing_else_leaks() -> TestResult {
    let fx = Fixture::new("ipc")?;
    let mut spec = fx.spec(true, NetworkAccess::Denied)?;
    spec.ipc_stdin = true;

    // A descriptor the launcher inherits without close-on-exec, as a careless parent might
    // leave one. `dup` does not set FD_CLOEXEC.
    let stray_file = std::fs::File::open("/dev/null")?;
    let stray = rustix::io::dup(&stray_file)?;
    let stray_fd = stray.as_raw_fd();
    // Control: an ordinary child does inherit it, so the check below can fail.
    assert_eq!(
        verdict(&direct(&format!("fd:{stray_fd}"), false)?),
        "escaped"
    );
    let out = fx
        .launcher(&spec)
        .env(PROBE_ENV, format!("fd:{stray_fd}"))
        .stdin(Stdio::from(OwnedFd::from(UnixStream::pair()?.0)))
        .output()?;
    let got = verdict(&out);
    // Either sealed (EBADF, reported as error:) or reused for the IPC socket itself.
    assert_ne!(got, "escaped", "stray fd {stray_fd} leaked into the helper");
    drop(stray);

    let (ours, theirs) = UnixStream::pair()?;
    let child = fx
        .launcher(&spec)
        .env(PROBE_ENV, "ipc")
        .stdin(Stdio::from(OwnedFd::from(theirs)))
        .stdout(Stdio::piped())
        .spawn()?;
    let mut reader = BufReader::new(ours.try_clone()?);
    let mut line = String::new();
    reader.read_line(&mut line)?;
    assert_eq!(line, "ping\n");
    (&ours).write_all(b"pong\n")?;
    let out = child.wait_with_output()?;
    assert_eq!(verdict(&out), "ipc:pong");
    Ok(())
}

#[test]
fn refused_policies_never_start_the_helper() -> TestResult {
    let fx = Fixture::new("refuse")?;
    let marker = fx.scratch.join("ran");
    for bad in [fx.home.clone(), fx.runtime.clone(), fx.home.join(".config")] {
        let mut spec = fx.spec(false, NetworkAccess::Denied)?;
        spec.policy.read_write.push(bad.clone());
        spec.program = "/bin/sh".into();
        spec.args = vec!["-c".into(), format!("touch {}", marker.display()).into()];
        let out = fx.launcher(&spec).output()?;
        assert_eq!(out.status.code(), Some(125), "{}: {out:?}", bad.display());
        assert!(String::from_utf8_lossy(&out.stderr).contains("refusing"));
        assert!(!marker.exists());
    }
    // Stdin that is not a socket is refused when a handoff is requested.
    let mut spec = fx.spec(false, NetworkAccess::Denied)?;
    spec.ipc_stdin = true;
    let out = fx.launcher(&spec).stdin(Stdio::null()).output()?;
    assert_eq!(out.status.code(), Some(125));
    Ok(())
}

#[test]
fn fixture_paths_are_inside_the_temp_root() -> TestResult {
    // Guard against a fixture bug sending tests at the real home directory.
    let fx = Fixture::new("guard")?;
    for path in [&fx.home, &fx.runtime, &fx.scratch] {
        assert!(path.starts_with(&fx.root), "{}", path.display());
        assert!(path.starts_with(std::env::temp_dir()));
    }
    assert!(!Path::new(&fx.home).ends_with(std::env::var_os("HOME").unwrap_or_default()));
    Ok(())
}

#[test]
fn launcher_report_is_consistent_with_the_kernel_abi() -> TestResult {
    let fx = Fixture::new("report")?;
    let mut spec = fx.spec(false, NetworkAccess::Denied)?;
    spec.report = true;
    spec.program = "/bin/true".into();
    spec.args = Vec::new();
    let out = fx.launcher(&spec).output()?;
    assert!(out.status.success(), "{out:?}");
    let stderr = String::from_utf8_lossy(&out.stderr);
    let field = |name: &str| {
        stderr
            .split_whitespace()
            .find_map(|kv| kv.strip_prefix(&format!("{name}=")))
            .map(str::to_owned)
    };
    let abi: u32 = field("landlock_abi").ok_or("no landlock_abi")?.parse()?;
    assert!(abi >= 6, "launcher must refuse below ABI 6, ran with {abi}");
    // Rights are requested up to ABI 9: on a kernel with ABI >= 9 everything requested is in
    // force and pathname sockets are restricted; below it, neither holds.
    let expect = if abi >= 9 { "true" } else { "false" };
    assert_eq!(field("resolve_unix").as_deref(), Some(expect), "{stderr}");
    assert_eq!(field("fully_enforced").as_deref(), Some(expect), "{stderr}");
    assert!(
        abi <= 9,
        "the effective ABI is capped at the requested one: {stderr}"
    );
    assert_eq!(field("network").as_deref(), Some("denied"));
    Ok(())
}
