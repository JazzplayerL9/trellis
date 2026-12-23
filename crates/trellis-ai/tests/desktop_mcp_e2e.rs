//! `trellis-desktop-mcp` against a real (headless, in-process) compositor: the binary is
//! spoken to over stdio exactly as Claude Code speaks to it.
//!
//! No supervisor runs here, which is the "no session" case: state is refused with a sentence,
//! while screenshots still work because the compositor enforces blackout on its own.

use std::io::{BufRead as _, BufReader, Write as _};
use std::os::unix::fs::PermissionsExt as _;
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine as _;
use serde_json::{Value, json};
use trellis_comp::{HeadlessWaylandServer, KeyModifiers, KeySymbol};
use trellis_proto::TrellisConfig;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// A headless compositor at scale 2 (2560x1600 physical), pumped on a thread.
struct Compositor {
    dir: PathBuf,
    srv: Arc<Mutex<HeadlessWaylandServer>>,
    capture_socket: PathBuf,
    stop: Arc<AtomicBool>,
    pump: Option<std::thread::JoinHandle<()>>,
}

impl Compositor {
    fn start(name: &str) -> Result<Self, Box<dyn std::error::Error>> {
        let dir = std::env::temp_dir().join(format!("trellis-ai-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir)?;
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
        let mut server = HeadlessWaylandServer::bind_in_dir_scaled(
            &dir,
            "wayland-ai-0",
            TrellisConfig::default(),
            2560,
            1600,
            2,
        )?;
        let capture_socket = server.enable_capture_socket()?;
        let srv = Arc::new(Mutex::new(server));
        let stop = Arc::new(AtomicBool::new(false));
        let (srv_bg, stop_bg) = (Arc::clone(&srv), Arc::clone(&stop));
        let pump = std::thread::spawn(move || {
            while !stop_bg.load(Ordering::Relaxed) {
                if let Ok(mut s) = srv_bg.lock() {
                    let _ = s.pump_once();
                }
                std::thread::sleep(Duration::from_millis(2));
            }
        });
        Ok(Self {
            dir,
            srv,
            capture_socket,
            stop,
            pump: Some(pump),
        })
    }

    fn toggle_blackout(&self) -> TestResult {
        let mut s = self.srv.lock().map_err(|_| "server mutex poisoned")?;
        let _ = s.simulate_key(KeyModifiers::SUPER_SHIFT, KeySymbol::Letter('p'))?;
        drop(s);
        Ok(())
    }
}

impl Drop for Compositor {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(pump) = self.pump.take() {
            let _ = pump.join();
        }
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// The MCP server process and its pipes.
struct Mcp {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    next_id: i64,
}

impl Mcp {
    fn start(comp: &Compositor) -> Result<Self, Box<dyn std::error::Error>> {
        let mut child = Command::new(env!("CARGO_BIN_EXE_trellis-desktop-mcp"))
            .arg("--supervisor-socket")
            .arg(comp.dir.join("no-supervisor.sock"))
            .arg("--capture-socket")
            .arg(&comp.capture_socket)
            // The CPU compositor under a full parallel test run (or a release `makepkg` check)
            // can need more than the interactive 3 s default.
            .arg("--capture-timeout-ms")
            .arg("30000")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let stdin = child.stdin.take().ok_or("no stdin")?;
        let stdout = BufReader::new(child.stdout.take().ok_or("no stdout")?);
        Ok(Self {
            child,
            stdin,
            stdout,
            next_id: 1,
        })
    }

    fn request(
        &mut self,
        method: &str,
        params: &Value,
    ) -> Result<Value, Box<dyn std::error::Error>> {
        let id = self.next_id;
        self.next_id += 1;
        let line = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        writeln!(self.stdin, "{line}")?;
        self.stdin.flush()?;
        let mut reply = String::new();
        self.stdout.read_line(&mut reply)?;
        let reply: Value = serde_json::from_str(&reply)?;
        assert_eq!(reply.get("id"), Some(&json!(id)));
        Ok(reply)
    }

    fn call(&mut self, tool: &str, args: &Value) -> Result<Value, Box<dyn std::error::Error>> {
        let reply = self.request("tools/call", &json!({ "name": tool, "arguments": args }))?;
        Ok(reply.get("result").cloned().ok_or("no result")?)
    }
}

impl Drop for Mcp {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn text(result: &Value) -> &str {
    result
        .pointer("/content/0/text")
        .and_then(Value::as_str)
        .unwrap_or_default()
}

fn png_size(result: &Value) -> Result<(u32, u32), Box<dyn std::error::Error>> {
    let data = result
        .pointer("/content/1/data")
        .and_then(Value::as_str)
        .ok_or("no image")?;
    let bytes = base64::engine::general_purpose::STANDARD.decode(data)?;
    let decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    let reader = decoder.read_info()?;
    let info = reader.info();
    Ok((info.width, info.height))
}

#[test]
fn a_client_sees_the_screen_through_the_desktop_server() -> TestResult {
    let comp = Compositor::start("screen")?;
    let mut mcp = Mcp::start(&comp)?;

    let init = mcp.request("initialize", &json!({ "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "test", "version": "0" } }))?;
    assert_eq!(
        init.pointer("/result/serverInfo/name"),
        Some(&json!("trellis"))
    );
    let tools = mcp.request("tools/list", &json!({}))?;
    assert_eq!(
        tools.pointer("/result/tools/1/name"),
        Some(&json!("screenshot"))
    );

    // The whole screen, scaled from 2560x1600 to fit 1568 pixels.
    let shot = mcp.call("screenshot", &json!({}))?;
    assert_eq!(shot.get("isError"), None, "{shot}");
    assert_eq!(
        text(&shot),
        "Screenshot of the screen, 1568x980 (scaled from 2560x1600)."
    );
    assert_eq!(png_size(&shot)?, (1568, 980));

    // A window that doesn't exist is a readable refusal.
    let missing = mcp.call("screenshot", &json!({ "window_id": 4242 }))?;
    assert_eq!(missing.get("isError"), Some(&json!(true)));
    assert_eq!(
        text(&missing),
        "There is no window 4242; call desktop_state for current ids."
    );

    // No supervisor: state is refused with a sentence.
    let state = mcp.call("desktop_state", &json!({}))?;
    assert_eq!(state.get("isError"), Some(&json!(true)));
    assert_eq!(text(&state), "No Trellis session is running.");
    Ok(())
}

#[test]
fn blackout_hides_the_screen_even_without_a_supervisor() -> TestResult {
    let comp = Compositor::start("blackout")?;
    let mut mcp = Mcp::start(&comp)?;
    comp.toggle_blackout()?;
    let shot = mcp.call("screenshot", &json!({}))?;
    assert_eq!(shot.get("isError"), Some(&json!(true)), "{shot}");
    assert_eq!(shot.pointer("/content/1"), None, "no image during blackout");
    comp.toggle_blackout()?;
    let shot = mcp.call("screenshot", &json!({}))?;
    assert_eq!(
        shot.get("isError"),
        None,
        "capture works again after blackout: {shot}"
    );
    Ok(())
}
