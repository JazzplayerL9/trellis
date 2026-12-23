//! Shared fixture for `trellis-mcp`'s integration tests: a throwaway `$HOME` with a secret
//! file, a fake runtime directory with a listening socket standing in for the desktop's
//! sockets, a fake supervisor, and helpers to find the fake MCP server and launchers.
//!
//! Not every test file uses every helper.
#![allow(dead_code)]

use std::ffi::OsString;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use trellis_proto::{IpcResponse, StateSnapshot, SupervisorEvent};

/// `value` as a quoted TOML string.
pub fn toml_str(value: impl AsRef<std::ffi::OsStr>) -> String {
    toml::Value::String(value.as_ref().to_string_lossy().into_owned()).to_string()
}

/// Result type for tests.
pub type TestResult = Result<(), Box<dyn std::error::Error>>;

pub fn ancestor_file(rel: &str) -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    exe.ancestors()
        .skip(1)
        .map(|dir| dir.join(rel))
        .find(|path| path.is_file())
}

pub fn fake_server() -> Result<PathBuf, Box<dyn std::error::Error>> {
    ancestor_file("examples/fake_mcp_server")
        .ok_or_else(|| "fake_mcp_server example not built".into())
}

/// The real launcher, built by any workspace `cargo test`/`cargo build`. Missing only when this
/// crate's tests run alone in a fresh target directory; the sandbox itself is covered by
/// `trellis-sandbox`'s escape tests either way.
pub fn real_launcher() -> Option<PathBuf> {
    let found = ancestor_file(trellis_sandbox::LAUNCHER_BINARY);
    if found.is_none() {
        let _ = writeln!(
            std::io::stderr(),
            "skipping: trellis-sandbox-exec not built in this target directory"
        );
    }
    found
}

pub struct Fixture {
    pub root: PathBuf,
    pub home: PathBuf,
    pub runtime: PathBuf,
    pub secret: PathBuf,
    pub desktop_socket: PathBuf,
    _listener: std::os::unix::net::UnixListener,
}

impl Fixture {
    pub fn new(tag: &str) -> Result<Self, Box<dyn std::error::Error>> {
        let root = std::env::temp_dir().join(format!(
            "trellis-mcp-test-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)?
                .as_nanos()
        ));
        let home = root.join("home");
        let runtime = root.join("run");
        std::fs::create_dir_all(home.join(".config/trellis"))?;
        std::fs::create_dir_all(&runtime)?;
        let secret = home.join(".config/trellis/secret.txt");
        std::fs::write(&secret, "do not leak\n")?;
        let desktop_socket = runtime.join("desktop.sock");
        let listener = std::os::unix::net::UnixListener::bind(&desktop_socket)?;
        Ok(Self {
            root,
            home,
            runtime,
            secret,
            desktop_socket,
            _listener: listener,
        })
    }

    pub fn env(&self) -> Vec<(OsString, OsString)> {
        vec![
            ("HOME".into(), self.home.clone().into()),
            ("XDG_RUNTIME_DIR".into(), self.runtime.clone().into()),
            (
                "XDG_STATE_HOME".into(),
                self.home.join(".local/state").into(),
            ),
            ("XDG_CONFIG_HOME".into(), self.home.join(".config").into()),
        ]
    }

    pub fn sandbox_root(&self) -> PathBuf {
        self.home.join(".local/state/trellis/sandboxes")
    }

    /// `mcp.toml` with one server running the fake in `mode`, readable where it is built.
    pub fn config_text(
        &self,
        mode: &str,
        extra: &str,
    ) -> Result<String, Box<dyn std::error::Error>> {
        let server = fake_server()?;
        let dir = server.parent().ok_or("no parent")?;
        Ok(format!(
            "[servers.fake]\ncommand = {}\nargs = [{}, {}, {}]\nread_exec = [{}]\n{extra}",
            toml_str(&server),
            toml_str(mode),
            toml_str(&self.secret),
            toml_str(&self.desktop_socket),
            toml_str(dir),
        ))
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// A one-shot fake supervisor: answers `GetSnapshot` with the given privacy state.
pub fn fake_supervisor(
    path: &Path,
    blackout: bool,
) -> Result<tokio::task::JoinHandle<()>, Box<dyn std::error::Error>> {
    let listener = tokio::net::UnixListener::bind(path)?;
    Ok(tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let (read_half, mut write_half) = stream.into_split();
            let mut lines = BufReader::new(read_half).lines();
            if let Ok(Some(_request)) = lines.next_line().await {
                let mut snapshot = StateSnapshot::default();
                snapshot.privacy.active = blackout;
                let event = SupervisorEvent::Response(IpcResponse::Snapshot(Box::new(snapshot)));
                if let Ok(frame) = trellis_proto::ipc::encode_frame(&event) {
                    let _ = write_half.write_all(frame.as_bytes()).await;
                }
            }
        }
    }))
}

pub struct CliRun {
    pub success: bool,
    pub stdout: String,
    pub stderr: String,
}

pub async fn cli(
    fx: &Fixture,
    launcher: &Path,
    supervisor: &Path,
    args: &[&str],
) -> Result<CliRun, Box<dyn std::error::Error>> {
    let out = tokio::time::timeout(
        Duration::from_secs(30),
        tokio::process::Command::new(env!("CARGO_BIN_EXE_trellis-mcp"))
            .arg("--launcher")
            .arg(launcher)
            .arg("--supervisor-socket")
            .arg(supervisor)
            .args(args)
            .envs(fx.env())
            .stdin(Stdio::null())
            .output(),
    )
    .await??;
    Ok(CliRun {
        success: out.status.success(),
        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
    })
}

/// A stand-in for `trellis-sandbox-exec` that honours the launcher contract's shape (skips
/// every option up to `--`) and then runs the server **unsandboxed**. CLI and lifecycle tests
/// use it so they never depend on the real launcher being built; confinement itself is
/// tested with the real launcher in `sandboxed.rs` and in `trellis-sandbox`.
pub fn passthrough_launcher(fx: &Fixture) -> Result<PathBuf, Box<dyn std::error::Error>> {
    use std::os::unix::fs::PermissionsExt as _;
    let path = fx.root.join("passthrough-launcher");
    std::fs::write(
        &path,
        "#!/bin/sh\nwhile [ \"$#\" -gt 0 ]; do\n  if [ \"$1\" = \"--\" ]; then shift; exec \"$@\"; fi\n  shift\ndone\nexit 125\n",
    )?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))?;
    Ok(path)
}
