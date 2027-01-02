//! The whole path of an AI action with nothing faked in between: the real
//! `trellis-desktop-mcp` over stdio → a real supervisor socket → the compositor's bridge → a
//! real (headless) compositor with a real Wayland client in it.
//!
//! Isolation: everything lives in one temporary directory. The compositor runs no `wpctl` or
//! `brightnessctl` (recording scripts stand in), the only installed application is a script,
//! and the supervisor is in-process with no D-Bus or `PipeWire`.

use std::io::{BufRead as _, BufReader, Write as _};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Output, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use trellis_comp::ai_actions::ActionServer;
use trellis_comp::open_document::handler::Handlers;
use trellis_comp::scenes::SceneServer;
use trellis_comp::supervisor_bridge::SupervisorBridge;
use trellis_comp::{HeadlessWaylandServer, KeyModifiers, KeySymbol};
use trellis_proto::{ActionGroup, ClientRole, TrellisConfig, WmState};
use trellis_supervisor::SupervisorBroker;
use trellis_supervisor::actions::{ActionDesk, ActionLog};
use trellis_supervisor::consent::Consent;
use trellis_supervisor::role_verify::{RoleVerifier, exe_matches_role};
use trellis_supervisor::server::{bind_socket, serve_with_verifier};
use wayland_client::protocol::{wl_compositor, wl_registry, wl_surface};
use wayland_client::{Connection, Dispatch, EventQueue, QueueHandle};
use wayland_protocols::ext::session_lock::v1::client::{
    ext_session_lock_manager_v1::ExtSessionLockManagerV1, ext_session_lock_v1::ExtSessionLockV1,
};
use wayland_protocols::xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base};

type AnyError = Box<dyn std::error::Error>;
type TestResult = Result<(), AnyError>;

const ALL_BUT_CLOSE: &str = "focus,move,tags,arrange,launch,open,volume,brightness";

/// Supervisor, compositor and bridge, running.
struct Desktop {
    dir: PathBuf,
    socket: PathBuf,
    srv: Arc<Mutex<HeadlessWaylandServer>>,
    stop: Arc<AtomicBool>,
    pump: Option<std::thread::JoinHandle<()>>,
    _runtime: tokio::runtime::Runtime,
}

impl Desktop {
    fn start(name: &str, config: &TrellisConfig) -> Result<Self, AnyError> {
        let dir = std::env::temp_dir().join(format!("trellis-aiact-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("data/applications"))?;
        let socket = dir.join("sup/supervisor.sock");

        let consent = Consent::new(dir.join("state/trellis/consent"));
        let broker = SupervisorBroker::new(config.clone()).with_actions(
            ActionDesk::with_log(ActionLog::new(dir.join("state/trellis/audit")))
                .with_confirm(|desk| desk.with_consent(consent)),
        );
        // The compositor runs inside this test; the AI's programs pass the production check.
        let me = std::env::current_exe()?;
        let verifier = RoleVerifier::with_exe_policy(move |role, exe| {
            if role == ClientRole::Compositor {
                exe == me
            } else {
                exe_matches_role(role, exe)
            }
        });
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()?;
        let guard = runtime.enter();
        let serving = serve_with_verifier(bind_socket(&socket)?, socket.clone(), broker, verifier);
        runtime.spawn(async move {
            let _ = serving.await;
        });
        drop(guard);

        let server = HeadlessWaylandServer::bind_in_dir(
            &dir.join("wl"),
            "wayland-aiact-0",
            config.clone(),
            1280,
            720,
        )?;
        let levels = dir.join("levels");
        trellis_test_support::install_executable(
            &levels,
            format!("#!/bin/sh\necho \"$@\" >> '{}/levels.log'\n", dir.display()).as_bytes(),
        )?;
        let mut actions = ActionServer::isolated()
            .with_app_dirs(vec![dir.join("data/applications")])
            .with_documents(
                dir.join("home"),
                Handlers::new(&[], vec![dir.join("data/applications")]),
            )
            .with_scenes(SceneServer::isolated(
                dir.join("scenes"),
                vec![dir.join("data/applications")],
                dir.join("home"),
            ))
            .with_level_tools(levels.clone(), levels);
        let mut bridge = SupervisorBridge::spawn(socket.clone());
        let srv = Arc::new(Mutex::new(server));
        let stop = Arc::new(AtomicBool::new(false));
        let (srv_bg, stop_bg) = (Arc::clone(&srv), Arc::clone(&stop));
        // The same per-frame order as the `--drm` backend: pump, publish, act.
        let pump = std::thread::spawn(move || {
            while !stop_bg.load(Ordering::Relaxed) {
                if let Ok(mut s) = srv_bg.lock() {
                    let _ = s.pump_once();
                    let privacy = s.state().core.privacy_gate().state();
                    bridge.publish_if_changed(&s.bar_state(), &privacy);
                    actions.tick(&mut s, &mut bridge);
                }
                std::thread::sleep(Duration::from_millis(2));
            }
        });
        Ok(Self {
            dir,
            socket,
            srv,
            stop,
            pump: Some(pump),
            _runtime: runtime,
        })
    }

    fn wm(&self) -> Result<WmState, AnyError> {
        Ok(self.srv.lock().map_err(|_| "poisoned")?.wm_state())
    }

    fn window(&self, app_id: &str) -> Result<trellis_proto::state::WindowSummary, AnyError> {
        Ok(self
            .wm()?
            .windows
            .into_iter()
            .find(|w| w.app_id == app_id)
            .ok_or("no such window")?)
    }

    fn selected_tags(&self) -> Result<u16, AnyError> {
        let wm = self.wm()?;
        Ok(wm.outputs.first().ok_or("no output")?.selected_tags)
    }

    fn toggle_blackout(&self) -> TestResult {
        let mut s = self.srv.lock().map_err(|_| "poisoned")?;
        let _ = s.simulate_key(KeyModifiers::SUPER_SHIFT, KeySymbol::Letter('p'))?;
        drop(s);
        Ok(())
    }

    /// `trellis-ai ARGS` with this desktop's state folder.
    fn trellis_ai(&self, args: &[&str]) -> std::io::Result<Output> {
        Command::new(env!("CARGO_BIN_EXE_trellis-ai"))
            .args(args)
            .env("HOME", &self.dir)
            .env("XDG_STATE_HOME", self.dir.join("state"))
            .env("XDG_CONFIG_HOME", self.dir.join("config"))
            .env("XDG_RUNTIME_DIR", self.dir.join("sup"))
            .env_remove("WAYLAND_DISPLAY")
            .stdin(Stdio::null())
            .output()
    }

    /// The user has said yes to a first document, some time ago.
    fn agree(&self) -> std::io::Result<()> {
        Consent::new(self.dir.join("state/trellis/consent")).give()
    }

    /// What tells the scene `id` as it is now from any other.
    fn scene_stamp(&self, config: &TrellisConfig, id: &str) -> Result<String, AnyError> {
        let apps = vec![self.dir.join("data/applications")];
        let scenes = SceneServer::isolated(self.dir.join("scenes"), apps, self.dir.join("home"));
        Ok(scenes.plan_for_ai(&config.ai.actions, id)?.stamp)
    }

    /// The user has said yes to the scene `id` as it is now.
    fn agree_to_scene(&self, config: &TrellisConfig, id: &str) -> TestResult {
        let stamp = self.scene_stamp(config, id)?;
        Consent::new(self.dir.join("state/trellis/consent")).allow_scene(&stamp)?;
        Ok(())
    }

    fn undo(&self) -> std::io::Result<Output> {
        let socket = self.socket.display().to_string();
        self.trellis_ai(&["undo", "--supervisor-socket", &socket])
    }
}

impl Drop for Desktop {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(pump) = self.pump.take() {
            let _ = pump.join();
        }
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// The MCP server process, spoken to as a model's client would.
struct Mcp {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    next_id: i64,
}

impl Mcp {
    fn start(desktop: &Desktop, allow: Option<&str>) -> Result<Self, AnyError> {
        let mut command = Command::new(env!("CARGO_BIN_EXE_trellis-desktop-mcp"));
        command.arg("--supervisor-socket").arg(&desktop.socket);
        command
            .arg("--capture-socket")
            .arg(desktop.dir.join("none"))
            .arg("--widget-program")
            .arg(desktop.dir.join("shell"));
        if let Some(groups) = allow {
            command.args(["--allow-actions", groups]);
        }
        let mut child = command
            .env("HOME", &desktop.dir)
            .env("XDG_DATA_HOME", desktop.dir.join("data"))
            .env("XDG_DATA_DIRS", desktop.dir.join("no-system-apps"))
            .env_remove("WAYLAND_DISPLAY")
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

    fn request(&mut self, method: &str, params: &Value) -> Result<Value, AnyError> {
        let id = self.next_id;
        self.next_id += 1;
        let line = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        writeln!(self.stdin, "{line}")?;
        let mut reply = String::new();
        self.stdout.read_line(&mut reply)?;
        let reply: Value = serde_json::from_str(&reply)?;
        assert_eq!(reply.get("id"), Some(&json!(id)));
        Ok(reply)
    }

    fn tool_names(&mut self) -> Result<Vec<String>, AnyError> {
        let reply = self.request("tools/list", &json!({}))?;
        let tools = reply
            .pointer("/result/tools")
            .and_then(Value::as_array)
            .ok_or("no tools")?;
        Ok(tools
            .iter()
            .filter_map(|t| t.get("name").and_then(Value::as_str))
            .map(str::to_owned)
            .collect())
    }

    /// Calls a tool: its text, as `Err` if the tool reported an error.
    fn call(&mut self, tool: &str, args: &Value) -> Result<Result<String, String>, AnyError> {
        let reply = self.request("tools/call", &json!({ "name": tool, "arguments": args }))?;
        let text = reply
            .pointer("/result/content/0/text")
            .and_then(Value::as_str)
            .ok_or_else(|| format!("no text in {reply}"))?
            .to_owned();
        Ok(if reply.pointer("/result/isError") == Some(&json!(true)) {
            Err(text)
        } else {
            Ok(text)
        })
    }

    fn refusal(&mut self, tool: &str, args: &Value) -> Result<String, AnyError> {
        self.call(tool, args)?
            .err()
            .ok_or_else(|| format!("{tool} {args} was not refused").into())
    }
}

impl Drop for Mcp {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// A Wayland client with some windows.
#[derive(Default)]
struct Client {
    compositor: Option<wl_compositor::WlCompositor>,
    wm_base: Option<xdg_wm_base::XdgWmBase>,
    lock_manager: Option<ExtSessionLockManagerV1>,
    close_requested: Vec<String>,
}

impl Dispatch<wl_registry::WlRegistry, ()> for Client {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        (): &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name, interface, ..
        } = event
        {
            match interface.as_str() {
                "wl_compositor" => state.compositor = Some(registry.bind(name, 4, qh, ())),
                "xdg_wm_base" => state.wm_base = Some(registry.bind(name, 2, qh, ())),
                "ext_session_lock_manager_v1" => {
                    state.lock_manager = Some(registry.bind(name, 1, qh, ()));
                }
                _ => {}
            }
        }
    }
}

macro_rules! ignore_events {
    ($($ty:ty),* $(,)?) => {$(
        impl Dispatch<$ty, ()> for Client {
            fn event(_: &mut Self, _: &$ty, _: <$ty as wayland_client::Proxy>::Event, (): &(),
                     _: &Connection, _: &QueueHandle<Self>) {}
        }
    )*};
}
ignore_events!(
    wl_compositor::WlCompositor,
    wl_surface::WlSurface,
    ExtSessionLockManagerV1,
    ExtSessionLockV1,
);

impl Dispatch<xdg_wm_base::XdgWmBase, ()> for Client {
    fn event(
        _: &mut Self,
        base: &xdg_wm_base::XdgWmBase,
        event: xdg_wm_base::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            base.pong(serial);
        }
    }
}

impl Dispatch<xdg_surface::XdgSurface, ()> for Client {
    fn event(
        _: &mut Self,
        surface: &xdg_surface::XdgSurface,
        event: xdg_surface::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            surface.ack_configure(serial);
        }
    }
}

impl Dispatch<xdg_toplevel::XdgToplevel, String> for Client {
    fn event(
        state: &mut Self,
        _: &xdg_toplevel::XdgToplevel,
        event: xdg_toplevel::Event,
        app_id: &String,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if matches!(event, xdg_toplevel::Event::Close) {
            state.close_requested.push(app_id.clone());
        }
    }
}

struct Windows {
    _conn: Connection,
    queue: EventQueue<Client>,
    client: Client,
}

impl Windows {
    fn open(desktop: &Desktop, app_ids: &[&str]) -> Result<Self, AnyError> {
        let path = {
            let s = desktop.srv.lock().map_err(|_| "poisoned")?;
            s.socket_path().to_path_buf()
        };
        let conn = Connection::from_socket(UnixStream::connect(path)?)?;
        let mut queue = conn.new_event_queue();
        let mut client = Client::default();
        let qh = queue.handle();
        let _registry = conn.display().get_registry(&qh, ());
        queue.roundtrip(&mut client)?;
        let compositor = client.compositor.clone().ok_or("no wl_compositor")?;
        let wm_base = client.wm_base.clone().ok_or("no xdg_wm_base")?;
        for app_id in app_ids {
            let surface = compositor.create_surface(&qh, ());
            let xdg = wm_base.get_xdg_surface(&surface, &qh, ());
            let toplevel = xdg.get_toplevel(&qh, (*app_id).to_owned());
            toplevel.set_app_id((*app_id).to_owned());
            toplevel.set_title(format!("Private title of {app_id}"));
            surface.commit();
            queue.roundtrip(&mut client)?;
        }
        queue.roundtrip(&mut client)?;
        Ok(Self {
            _conn: conn,
            queue,
            client,
        })
    }

    fn roundtrip(&mut self) -> TestResult {
        self.queue.roundtrip(&mut self.client)?;
        self.queue.roundtrip(&mut self.client)?;
        Ok(())
    }
}

/// Waits for `ready`; the state and the supervisor's copy of it are a few frames apart.
fn eventually(what: &str, mut ready: impl FnMut() -> Result<bool, AnyError>) -> TestResult {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !ready()? {
        if Instant::now() > deadline {
            return Err(format!("never happened: {what}").into());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    Ok(())
}

/// Waits until the compositor's connection to the supervisor carries actions.
fn connected(mcp: &mut Mcp) -> TestResult {
    eventually("the desktop answers", || {
        let state = mcp.call("desktop_state", &json!({}))?;
        Ok(state.is_ok_and(|s| s.contains("\"browser\"")))
    })
}

fn install_app(dir: &Path, id: &str) -> Result<PathBuf, AnyError> {
    let out = dir.join(format!("{id}.out"));
    let program = dir.join(format!("{id}-program"));
    trellis_test_support::install_executable(
        &program,
        format!(
            "#!/bin/sh\necho \"$# $WAYLAND_DISPLAY\" > '{}'\n",
            out.display()
        )
        .as_bytes(),
    )?;
    std::fs::write(
        dir.join(format!("data/applications/{id}.desktop")),
        format!(
            "[Desktop Entry]\nType=Application\nName=Test Terminal\nExec={} %U\n",
            program.display()
        ),
    )?;
    Ok(out)
}

#[test]
fn put_the_browser_on_tag_3_and_open_a_terminal_next_to_it() -> TestResult {
    let desktop = Desktop::start("story", &TrellisConfig::default())?;
    let launched = install_app(&desktop.dir, "term")?;
    let _windows = Windows::open(&desktop, &["browser", "editor"])?;
    let mut mcp = Mcp::start(&desktop, Some(ALL_BUT_CLOSE))?;
    connected(&mut mcp)?;
    let browser = desktop.window("browser")?.id;

    let moved = mcp.call("move_window", &json!({ "window_id": browser, "tag": 3 }))??;
    assert!(moved.contains("on tag 3"), "{moved}");
    assert_eq!(desktop.window("browser")?.tag_mask, 0b100);
    assert_eq!(desktop.window("editor")?.tag_mask, 0b1);
    // The very next snapshot already shows it.
    let state = mcp.call("desktop_state", &json!({}))??;
    let state: Value = serde_json::from_str(&state)?;
    let seen = state
        .get("windows")
        .and_then(Value::as_array)
        .and_then(|all| all.iter().find(|w| w.get("id") == Some(&json!(browser))))
        .and_then(|w| w.get("workspaces"));
    assert_eq!(seen, Some(&json!([3])));

    mcp.call("switch_tag", &json!({ "tag": 3 }))??;
    assert_eq!(desktop.selected_tags()?, 0b100);
    assert_eq!(desktop.wm()?.focused_window_id, Some(browser));

    let apps = mcp.call("list_apps", &json!({ "query": "terminal" }))??;
    assert!(apps.contains("\"term\""), "{apps}");
    mcp.call("launch_app", &json!({ "app_id": "term" }))??;
    eventually("the app runs", || {
        Ok(std::fs::read_to_string(&launched).is_ok_and(|t| t == "0 wayland-aiact-0\n"))
    })?;

    mcp.call("set_volume", &json!({ "percent": 30 }))??;
    mcp.call("set_brightness", &json!({ "percent": 60 }))??;
    assert_eq!(
        std::fs::read_to_string(desktop.dir.join("levels.log"))?,
        "set-volume -l 1.0 @DEFAULT_AUDIO_SINK@ 30%\n\
         -q set 60%\n"
    );

    // Launch and levels have no way back here (no sink is known), so undo takes the tag
    // switch, then the move.
    assert!(desktop.undo()?.status.success());
    assert_eq!(desktop.selected_tags()?, 0b1);
    assert!(desktop.undo()?.status.success());
    assert_eq!(desktop.window("browser")?.tag_mask, 0b1);
    let nothing = desktop.undo()?;
    assert!(!nothing.status.success());
    assert!(String::from_utf8(nothing.stderr)?.contains("no AI action left"));

    let log = String::from_utf8(desktop.trellis_ai(&["log"])?.stdout)?;
    let tools: Vec<&str> = log
        .lines()
        .filter_map(|l| l.split_whitespace().nth(2))
        .collect();
    assert_eq!(
        tools,
        [
            "move_window",
            "switch_tag",
            "launch_app",
            "set_volume",
            "set_brightness",
            "undo:",
            "undo:"
        ],
        "{log}"
    );
    assert!(!log.contains("Private title"), "{log}");
    Ok(())
}

#[test]
fn focus_float_order_and_layout_really_change() -> TestResult {
    let desktop = Desktop::start("windows", &TrellisConfig::default())?;
    let _windows = Windows::open(&desktop, &["browser", "editor", "chat"])?;
    let mut mcp = Mcp::start(&desktop, Some(ALL_BUT_CLOSE))?;
    connected(&mut mcp)?;
    let browser = desktop.window("browser")?.id;
    let chat = desktop.window("chat")?.id;

    mcp.call("focus_window", &json!({ "window_id": browser }))??;
    assert_eq!(desktop.wm()?.focused_window_id, Some(browser));

    let editor_x = desktop.window("editor")?.geometry.x;
    mcp.call("move_window", &json!({ "window_id": chat, "position": 1 }))??;
    let master = desktop.window("chat")?.geometry;
    assert!(master.x < editor_x, "{master:?}");

    mcp.call("arrange", &json!({ "master_percent": 80 }))??;
    assert!(desktop.window("chat")?.geometry.width > master.width);

    mcp.call(
        "move_window",
        &json!({ "window_id": browser, "floating": true }),
    )??;
    assert!(desktop.window("browser")?.floating);
    Ok(())
}

/// From the model's call to the application, and what the audit log keeps of it.
#[test]
fn a_document_opens_and_only_what_was_opened_is_logged() -> TestResult {
    use std::os::unix::fs::PermissionsExt as _;
    let desktop = Desktop::start("open", &TrellisConfig::default())?;
    let launched = install_app(&desktop.dir, "viewer")?;
    std::fs::write(
        desktop.dir.join("data/applications/mimeinfo.cache"),
        "[MIME Cache]\ntext/markdown=viewer.desktop;\n",
    )?;
    let folder = desktop.dir.join("home/Projects");
    std::fs::create_dir_all(&folder)?;
    std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o700))?;
    std::fs::write(folder.join("plan.md"), "# Plan")?;
    std::fs::write(folder.join("salary.sh"), "id")?;
    let _windows = Windows::open(&desktop, &["browser"])?;
    let mut mcp = Mcp::start(&desktop, Some(ALL_BUT_CLOSE))?;
    connected(&mut mcp)?;
    let reason = mcp.refusal("open_document", &json!({ "path": "~/Projects/salary.sh" }))?;
    assert!(reason.contains("source code"), "{reason}");
    // Nobody has agreed yet, and there is no panel to ask in.
    let plan = json!({ "path": "~/Projects/plan.md" });
    let reason = mcp.refusal("open_document", &plan)?;
    assert!(reason.contains("chat panel"), "{reason}");
    assert!(!launched.exists());
    desktop.agree()?;
    let told = mcp.call("open_document", &plan)??;
    assert!(told.contains("plan.md in viewer"), "{told}");
    eventually("it opens", || {
        Ok(std::fs::read_to_string(&launched).is_ok_and(|t| t == "1 wayland-aiact-0\n"))
    })?;
    let mut logs = String::new();
    for file in ["actions.jsonl", "refused.jsonl"] {
        logs += &std::fs::read_to_string(desktop.dir.join("state/trellis/audit").join(file))?;
    }
    assert!(
        logs.contains("plan.md") && !logs.contains("salary"),
        "{logs}"
    );
    Ok(())
}

/// An application that is running already opens the document itself, in a process the AI did not
/// start: a new window of it does not take the focus, by whichever name it goes, and while the
/// user is in one of its windows nothing is opened.
#[test]
fn a_running_application_does_not_take_the_focus_with_a_document() -> TestResult {
    use std::os::unix::fs::PermissionsExt as _;
    let desktop = Desktop::start("running", &TrellisConfig::default())?;
    let launched = install_app(&desktop.dir, "viewer")?;
    let apps = desktop.dir.join("data/applications");
    let entry = std::fs::read_to_string(apps.join("viewer.desktop"))?;
    std::fs::write(
        apps.join("viewer.desktop"),
        format!("{entry}StartupWMClass=View-Class\n"),
    )?;
    std::fs::write(
        apps.join("mimeinfo.cache"),
        "[MIME Cache]\ntext/plain=viewer.desktop;\n",
    )?;
    let folder = desktop.dir.join("home/Projects");
    std::fs::create_dir_all(&folder)?;
    std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o700))?;
    std::fs::write(folder.join("a.txt"), "hi")?;
    let _running = Windows::open(&desktop, &["browser", "Viewer"])?;
    let mut mcp = Mcp::start(&desktop, Some(ALL_BUT_CLOSE))?;
    connected(&mut mcp)?;
    let (browser, viewer) = (desktop.window("browser")?.id, desktop.window("Viewer")?.id);

    desktop.agree()?;

    // The user is in it.
    assert_eq!(desktop.wm()?.focused_window_id, Some(viewer));
    let open = json!({ "path": "~/Projects/a.txt" });
    let reason = mcp.refusal("open_document", &open)?;
    assert!(reason.contains("working in the application"), "{reason}");
    assert!(!launched.exists());

    mcp.call("focus_window", &json!({ "window_id": browser }))??;
    mcp.call("open_document", &open)??;
    for name in ["viewer", "view-class", "viewer-program"] {
        let _new = Windows::open(&desktop, &[name])?;
        assert!(desktop.window(name).is_ok(), "{name}");
        assert_eq!(desktop.wm()?.focused_window_id, Some(browser), "{name}");
    }
    // The user's own new window still does.
    let _own = Windows::open(&desktop, &["other"])?;
    let other = desktop.window("other")?.id;
    assert_eq!(desktop.wm()?.focused_window_id, Some(other));
    Ok(())
}

#[test]
fn hostile_calls_change_nothing() -> TestResult {
    let desktop = Desktop::start("hostile", &TrellisConfig::default())?;
    let launched = install_app(&desktop.dir, "term")?;
    let _windows = Windows::open(&desktop, &["browser"])?;
    // Offering a tool the user's config refuses does not make it allowed.
    let mut mcp = Mcp::start(&desktop, Some("focus,move,tags,launch,close"))?;
    connected(&mut mcp)?;
    let before = desktop.wm()?;
    let browser = desktop.window("browser")?.id;
    let program = desktop.dir.join("term-program");
    for (tool, args) in [
        ("launch_app", json!({ "app_id": program })),
        ("launch_app", json!({ "app_id": "../term" })),
        ("launch_app", json!({ "app_id": "term; touch x" })),
        ("launch_app", json!({ "app_id": "unknown" })),
        ("launch_app", json!({ "app_id": "term", "args": ["x"] })),
        ("start_scene", json!({ "scene": "../scenes/work" })),
        ("start_scene", json!({ "scene": "work", "apps": ["term"] })),
        ("focus_window", json!({ "window_id": 4242 })),
        ("focus_window", json!({ "window_id": "1 OR 1" })),
        ("move_window", json!({ "window_id": browser, "tag": 99 })),
        ("switch_tag", json!({ "tag": 1, "output": "HDMI-9" })),
        ("set_volume", json!({ "percent": 50 })),
        ("close_window", json!({ "window_id": browser })),
    ] {
        let reason = mcp.refusal(tool, &args)?;
        assert_ne!(reason, "", "{tool}");
    }
    let reason = mcp.refusal("close_window", &json!({ "window_id": browser }))?;
    assert!(reason.contains("[ai.actions]"), "{reason}");
    assert_eq!(desktop.wm()?, before);
    assert!(!launched.exists());
    Ok(())
}

#[test]
fn a_scene_starts_by_its_name() -> TestResult {
    let desktop = Desktop::start("scene", &TrellisConfig::default())?;
    let launched = install_app(&desktop.dir, "term")?;
    let _windows = Windows::open(&desktop, &["browser", "term"])?;
    let mut mcp = Mcp::start(&desktop, Some("launch"))?;
    connected(&mut mcp)?;
    let none = mcp.refusal("start_scene", &json!({ "scene": "work" }))?;
    assert!(none.contains("not made any scenes"), "{none}");

    std::fs::create_dir_all(desktop.dir.join("scenes"))?;
    let scene = "name = \"Work\"\nshow = 3\n[[workspace]]\nnumber = 3\napps = [\"term\"]\n";
    std::fs::write(desktop.dir.join("scenes/work.toml"), scene)?;
    // Nobody can be asked here.
    mcp.refusal("start_scene", &json!({ "scene": "work" }))?;
    assert_eq!(desktop.window("term")?.tag_mask, 0b1);
    desktop.agree_to_scene(&TrellisConfig::default(), "work")?;
    let told = mcp.call("start_scene", &json!({ "scene": "work" }))??;
    assert!(told.contains("Already there"), "{told}");
    assert_eq!(desktop.window("term")?.tag_mask, 0b100);
    assert_eq!(desktop.window("browser")?.tag_mask, 0b1);
    assert_eq!(desktop.selected_tags()?, 0b100);
    assert!(!launched.exists(), "it was open already");
    // The yes was to what the program was then.
    let entry = desktop.dir.join("data/applications/term.desktop");
    let other = std::fs::read_to_string(&entry)?.replace(" %U", " --other %U");
    let config = TrellisConfig::default();
    let before = desktop.scene_stamp(&config, "work")?;
    std::fs::write(&entry, other)?;
    assert_ne!(desktop.scene_stamp(&config, "work")?, before);

    let log = String::from_utf8(desktop.trellis_ai(&["log"])?.stdout)?;
    assert!(log.contains("start_scene"), "{log}");
    Ok(())
}

#[test]
fn a_wrong_name_of_a_scene_lists_them() -> TestResult {
    let desktop = Desktop::start("scenename", &TrellisConfig::default())?;
    let _windows = Windows::open(&desktop, &["browser", "term"])?;
    let mut mcp = Mcp::start(&desktop, Some("launch"))?;
    connected(&mut mcp)?;
    std::fs::create_dir_all(desktop.dir.join("scenes"))?;
    std::fs::write(
        desktop.dir.join("scenes/work.toml"),
        "name = \"Work\"\nshow = 3\n",
    )?;
    let wrong = mcp.refusal("start_scene", &json!({ "scene": "job" }))?;
    assert!(wrong.contains("There are: work."), "{wrong}");
    let log = String::from_utf8(desktop.trellis_ai(&["log"])?.stdout)?;
    assert!(log.contains("start_scene") && !log.contains("job"), "{log}");
    Ok(())
}

#[test]
fn a_scene_goes_only_as_far_as_the_user_allows() -> TestResult {
    let mut config = TrellisConfig::default();
    config.ai.actions.allow = vec![ActionGroup::Launch];
    let desktop = Desktop::start("scenemay", &config)?;
    install_app(&desktop.dir, "term")?;
    let _windows = Windows::open(&desktop, &["browser", "term"])?;
    let mut mcp = Mcp::start(&desktop, Some("launch"))?;
    connected(&mut mcp)?;
    std::fs::create_dir_all(desktop.dir.join("scenes"))?;
    let scene = "name = \"Work\"\nshow = 3\n[[workspace]]\nnumber = 3\napps = [\"term\"]\n";
    std::fs::write(desktop.dir.join("scenes/work.toml"), scene)?;
    std::fs::write(desktop.dir.join("scenes/broken.toml"), "secret line")?;
    desktop.agree_to_scene(&config, "work")?;
    let told = mcp.call("start_scene", &json!({ "scene": "work" }))??;
    assert!(told.contains("not moved"), "{told}");
    assert_eq!(desktop.window("term")?.tag_mask, 0b1);
    assert_eq!(desktop.selected_tags()?, 0b1);
    let broken = mcp.refusal("start_scene", &json!({ "scene": "broken" }))?;
    assert!(broken.contains("a mistake in the file"), "{broken}");
    assert!(!broken.contains("secret"), "{broken}");
    Ok(())
}

#[test]
fn closing_is_a_polite_request_once_the_user_allows_it() -> TestResult {
    let mut config = TrellisConfig::default();
    config.ai.actions.allow = vec![ActionGroup::Close, ActionGroup::Tags];
    let desktop = Desktop::start("close", &config)?;
    let mut windows = Windows::open(&desktop, &["browser", "editor"])?;
    let mut mcp = Mcp::start(&desktop, Some("close,tags"))?;
    connected(&mut mcp)?;
    let browser = desktop.window("browser")?.id;
    // Out of sight, nothing is closed.
    mcp.call("switch_tag", &json!({ "tag": 2 }))??;
    let reason = mcp.refusal("close_window", &json!({ "window_id": browser }))?;
    assert!(reason.contains("not on screen"), "{reason}");
    windows.roundtrip()?;
    assert_eq!(windows.client.close_requested, Vec::<String>::new());
    mcp.call("switch_tag", &json!({ "tag": 1 }))??;
    mcp.call("close_window", &json!({ "window_id": browser }))??;
    windows.roundtrip()?;
    assert_eq!(windows.client.close_requested, ["browser"]);
    assert_eq!(desktop.wm()?.windows.len(), 2, "the app decides");
    Ok(())
}

#[test]
fn blackout_and_the_lock_refuse_everything() -> TestResult {
    let desktop = Desktop::start("dark", &TrellisConfig::default())?;
    let launched = install_app(&desktop.dir, "term")?;
    let mut windows = Windows::open(&desktop, &["browser", "editor"])?;
    let mut mcp = Mcp::start(&desktop, Some(ALL_BUT_CLOSE))?;
    connected(&mut mcp)?;
    let browser = desktop.window("browser")?.id;
    // Something to undo, so a refused undo is refused for the right reason.
    mcp.call("focus_window", &json!({ "window_id": browser }))??;
    let calls = [
        ("switch_tag", json!({ "tag": 2 })),
        ("move_window", json!({ "window_id": browser, "tag": 2 })),
        ("launch_app", json!({ "app_id": "term" })),
        ("start_scene", json!({ "scene": "work" })),
        ("open_document", json!({ "path": "~/Projects/a.md" })),
        ("set_volume", json!({ "percent": 5 })),
    ];

    desktop.toggle_blackout()?;
    let before = desktop.wm()?;
    for (tool, args) in &calls {
        let reason = mcp.refusal(tool, args)?;
        assert!(reason.contains("Privacy Blackout"), "{tool}: {reason}");
    }
    assert_eq!(desktop.undo()?.status.code(), Some(3));
    assert_eq!(desktop.wm()?, before);

    desktop.toggle_blackout()?;
    eventually("blackout ends", || {
        Ok(mcp.call("desktop_state", &json!({}))?.is_ok())
    })?;
    let qh = windows.queue.handle();
    let manager = windows.client.lock_manager.clone().ok_or("no lock")?;
    let _lock = manager.lock(&qh, ());
    windows.roundtrip()?;
    assert!(
        desktop
            .srv
            .lock()
            .map_err(|_| "poisoned")?
            .state()
            .session_locked()
    );
    let before = desktop.wm()?;
    for (tool, args) in &calls {
        let reason = mcp.refusal(tool, args)?;
        assert!(
            reason.contains("locked") || reason.contains("Privacy Blackout"),
            "{tool}: {reason}"
        );
    }
    assert!(!desktop.undo()?.status.success());
    assert_eq!(desktop.wm()?, before);
    assert!(!launched.exists() && !desktop.dir.join("levels.log").exists());
    Ok(())
}

#[test]
fn without_allowed_actions_the_server_only_looks() -> TestResult {
    let desktop = Desktop::start("readonly", &TrellisConfig::default())?;
    let _windows = Windows::open(&desktop, &["browser"])?;
    let mut mcp = Mcp::start(&desktop, None)?;
    connected(&mut mcp)?;
    assert_eq!(mcp.tool_names()?, ["desktop_state", "screenshot"]);
    let reason = mcp.refusal("switch_tag", &json!({ "tag": 2 }))?;
    assert!(reason.contains("not allowed"), "{reason}");
    assert_eq!(desktop.selected_tags()?, 0b1);
    Ok(())
}

/// The widget tools over real stdio, with a stand-in for `trellis-shell` (whose own tests run
/// the real one behind the same server).
#[test]
fn widget_tools_reach_the_shell_only_when_conjure_is_allowed() -> TestResult {
    let desktop = Desktop::start("conjure", &TrellisConfig::default())?;
    trellis_test_support::install_executable(
        &desktop.dir.join("shell"),
        b"#!/bin/sh\ncase \"$1 $(cat)\" in *--widget-tool*list_widgets*) echo '{\"text\":\"none yet\"}';; esac\n",
    )?;
    let mut mcp = Mcp::start(&desktop, Some("conjure"))?;
    assert!(mcp.tool_names()?.contains(&"create_widget".to_owned()));
    assert_eq!(
        mcp.call("list_widgets", &json!({}))?,
        Ok("none yet".to_owned())
    );
    // What stays or covers windows is the user's: the shell never hears of it.
    for args in [
        json!({ "name": "a", "keep": true }),
        json!({ "name": "a", "on_top": true }),
    ] {
        let why = mcp.refusal("update_widget", &args)?;
        assert!(why.contains("Only the user"), "{why}");
    }
    // Every change is logged with the widget's name and nothing else the model wrote, and too
    // many are refused.
    let args = json!({ "name": "Tea <Timer>!", "script": "\"secret\"", "description": "secret" });
    let mut refused = None;
    for _ in 0..30 {
        if let Err(why) = mcp.call("create_widget", &args)?
            && why.starts_with("Too many")
        {
            refused = Some(why);
            break;
        }
    }
    assert!(refused.is_some(), "never told to slow down");
    let log = String::from_utf8(desktop.trellis_ai(&["log", "-n", "50"])?.stdout)?;
    assert!(log.contains("\"step\":\"create\""), "{log}");
    assert!(log.contains("\"widget\":\"tea-timer\""), "{log}");
    assert!(!log.contains("secret"), "{log}");
    let mut without = Mcp::start(&desktop, Some(ALL_BUT_CLOSE))?;
    assert!(!without.tool_names()?.contains(&"create_widget".to_owned()));
    assert!(
        without
            .refusal("list_widgets", &json!({}))?
            .contains("conjure")
    );
    Ok(())
}
