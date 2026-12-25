//! A remark carries a picture of what the user was looking at, end to end (Rule #7).
//!
//! Each test runs a private headless compositor with its trusted capture socket in a private
//! runtime directory, maps a real `wl_shm` window into it, and serves that window through a
//! fake supervisor. The real `trellis-workshop` binary files notes against a throwaway git
//! repository, with a temporary home, so nothing touches the user's desktop, session, store or
//! Claude Code. The tests show that:
//! - a note gets a PNG with the window's exact size, `status` marks it, and the worker's brief
//!   names it by absolute path while `--add-dir` lets Claude read it;
//! - without a capture socket the note is still filed, with no picture;
//! - Privacy Blackout means no picture: at the supervisor (no note at all), at the compositor
//!   (the note is filed without one), and when blackout begins during the capture;
//! - `assign` moves an unsorted note's picture into its project;
//! - no picture is taken, or sent, for a project the user did not list in `picture_projects`.

use std::io::Write as _;
use std::os::fd::AsFd as _;
use std::os::unix::fs::PermissionsExt as _;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use trellis_comp::{HeadlessWaylandServer, KeyModifiers, KeySymbol};
use trellis_proto::state::WindowSummary;
use trellis_proto::{IpcResponse, StateSnapshot, SupervisorEvent, TrellisConfig};
use wayland_client::protocol::{
    wl_buffer, wl_compositor, wl_registry, wl_shm, wl_shm_pool, wl_surface,
};
use wayland_client::{Connection, Dispatch, EventQueue, QueueHandle};
use wayland_protocols::xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base};

type TestResult = Result<(), Box<dyn std::error::Error>>;
type BoxError = Box<dyn std::error::Error>;

/// The private Wayland display name. The capture socket is derived from it.
const DISPLAY: &str = "wayland-tww-0";

fn unique() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos())
}

// ---------------------------------------------------------------------------------------
// A minimal Wayland client: one floating window showing a solid colour.
// ---------------------------------------------------------------------------------------

#[derive(Default)]
struct Client {
    compositor: Option<wl_compositor::WlCompositor>,
    shm: Option<wl_shm::WlShm>,
    wm_base: Option<xdg_wm_base::XdgWmBase>,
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
                "wl_shm" => state.shm = Some(registry.bind(name, 1, qh, ())),
                "xdg_wm_base" => state.wm_base = Some(registry.bind(name, 2, qh, ())),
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
    wl_shm::WlShm,
    wl_shm_pool::WlShmPool,
    wl_buffer::WlBuffer,
    xdg_toplevel::XdgToplevel,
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

/// A connected client with a mapped window. Dropping it unmaps the window.
struct Window {
    _conn: Connection,
    _queue: EventQueue<Client>,
    _surface: wl_surface::WlSurface,
    _toplevel: xdg_toplevel::XdgToplevel,
}

/// Maps a 300x200 window with `app_id` (floating, by the harness's rule).
fn map_window(socket: &Path, dir: &Path, app_id: &str) -> Result<Window, BoxError> {
    let conn = Connection::from_socket(UnixStream::connect(socket)?)?;
    let mut queue = conn.new_event_queue();
    let mut client = Client::default();
    let qh = queue.handle();
    let _registry = conn.display().get_registry(&qh, ());
    queue.roundtrip(&mut client)?;
    let compositor = client.compositor.clone().ok_or("no wl_compositor")?;
    let shm = client.shm.clone().ok_or("no wl_shm")?;
    let wm_base = client.wm_base.clone().ok_or("no xdg_wm_base")?;
    let surface = compositor.create_surface(&qh, ());
    let xdg = wm_base.get_xdg_surface(&surface, &qh, ());
    let toplevel = xdg.get_toplevel(&qh, ());
    toplevel.set_app_id(app_id.to_owned());
    surface.commit();
    queue.roundtrip(&mut client)?;
    let (width, height) = (300_i32, 200_i32);
    let path = dir.join(format!("buf-{}", unique()));
    let mut file = std::fs::File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(true)
        .open(&path)?;
    let pixels = usize::try_from(width * height)?;
    file.write_all(&[0x30, 0x60, 0x90, 0xff].repeat(pixels))?;
    file.flush()?;
    let pool = shm.create_pool(file.as_fd(), width * height * 4, &qh, ());
    let buffer = pool.create_buffer(
        0,
        width,
        height,
        width * 4,
        wl_shm::Format::Argb8888,
        &qh,
        (),
    );
    pool.destroy();
    let _ = std::fs::remove_file(&path);
    surface.attach(Some(&buffer), 0, 0);
    surface.commit();
    queue.roundtrip(&mut client)?;
    Ok(Window {
        _conn: conn,
        _queue: queue,
        _surface: surface,
        _toplevel: toplevel,
    })
}

// ---------------------------------------------------------------------------------------
// Harness: private compositor, fake supervisor, throwaway repository and home.
// ---------------------------------------------------------------------------------------

/// What the fake supervisor reports.
#[derive(Default)]
struct View {
    windows: Vec<WindowSummary>,
    /// Queries with this index or later (counting from 0) are answered with blackout on.
    dark_from: Option<usize>,
}

struct Harness {
    dir: PathBuf,
    home: PathBuf,
    repo: PathBuf,
    socket: PathBuf,
    capture_socket: PathBuf,
    supervisor: PathBuf,
    srv: Arc<Mutex<HeadlessWaylandServer>>,
    view: Arc<Mutex<View>>,
    queries: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
    pump: Option<std::thread::JoinHandle<()>>,
}

impl Harness {
    fn start(label: &str) -> Result<Self, BoxError> {
        // Short names: Unix socket paths are limited to 108 bytes.
        let dir = std::env::temp_dir().join(format!(
            "tww-{label}-{}-{}",
            std::process::id(),
            unique() % 1_000_000_000
        ));
        std::fs::create_dir_all(&dir)?;
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
        let mut config = TrellisConfig::default();
        config.rules.push(trellis_proto::config::WindowRuleConfig {
            name: "float-workshop-probes".to_owned(),
            app_id_regex: Some("^probe-".to_owned()),
            title_regex: None,
            tag: None,
            floating: Some(true),
            sticky: None,
            scratchpad: None,
        });
        let mut server = HeadlessWaylandServer::bind_in_dir(&dir, DISPLAY, config, 1280, 800)?;
        let capture_socket = server.enable_capture_socket()?;
        let socket = server.socket_path().to_path_buf();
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
        let home = dir.join("home");
        let repo = home.join("Projects/game");
        std::fs::create_dir_all(&repo)?;
        std::fs::create_dir_all(home.join(".config/trellis"))?;
        let h = Self {
            supervisor: dir.join("sup.sock"),
            dir,
            home,
            repo,
            socket,
            capture_socket,
            srv,
            view: Arc::new(Mutex::new(View::default())),
            queries: Arc::new(AtomicUsize::new(0)),
            stop,
            pump: Some(pump),
        };
        std::fs::write(h.repo.join("README.md"), "game\n")?;
        h.git(&["init", "-q", "-b", "main"])?;
        h.git(&["add", "."])?;
        h.git(&["commit", "-q", "-m", "init"])?;
        Ok(h)
    }

    fn env(&self) -> Vec<(&'static str, PathBuf)> {
        vec![
            ("HOME", self.home.clone()),
            ("XDG_STATE_HOME", self.home.join(".local/state")),
            ("XDG_CONFIG_HOME", self.home.join(".config")),
            // The private compositor: the default capture socket resolves inside `dir`.
            ("XDG_RUNTIME_DIR", self.dir.clone()),
            ("WAYLAND_DISPLAY", PathBuf::from(DISPLAY)),
            ("GIT_CONFIG_GLOBAL", PathBuf::from("/dev/null")),
            ("GIT_CONFIG_NOSYSTEM", PathBuf::from("1")),
            ("GIT_AUTHOR_NAME", PathBuf::from("Workshop Test")),
            (
                "GIT_AUTHOR_EMAIL",
                PathBuf::from("workshop@example.invalid"),
            ),
            ("GIT_COMMITTER_NAME", PathBuf::from("Workshop Test")),
            (
                "GIT_COMMITTER_EMAIL",
                PathBuf::from("workshop@example.invalid"),
            ),
        ]
    }

    fn git(&self, args: &[&str]) -> Result<String, BoxError> {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(&self.repo)
            .args(args)
            .envs(self.env())
            .output()?;
        if !out.status.success() {
            return Err(format!("git {args:?}: {}", String::from_utf8_lossy(&out.stderr)).into());
        }
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
    }

    /// Writes `workshop.toml`: pictures for this project if `pictures`, then `more`.
    fn configure(&self, pictures: bool, more: &str) -> TestResult {
        let projects = if pictures {
            format!(
                "picture_projects = [{:?}]\n",
                self.repo.display().to_string()
            )
        } else {
            String::new()
        };
        std::fs::write(
            self.home.join(".config/trellis/workshop.toml"),
            format!("[worker]\n{projects}{more}"),
        )?;
        Ok(())
    }

    /// Installs a fake `claude` that records its arguments and brief and changes nothing.
    /// Returns the line for [`Self::configure`] and the two files.
    fn recording_claude(&self) -> Result<(String, PathBuf, PathBuf), BoxError> {
        let (argv, brief) = (self.dir.join("argv.log"), self.dir.join("brief.txt"));
        let claude = self.dir.join("claude");
        let script = format!(
            "#!/bin/sh\nfor a in \"$@\"; do printf '%s\\n' \"$a\"; done > '{argv}'\ncat > '{brief}'\nprintf '%s\\n' '{{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"WORKSHOP: no-change - looked\",\"session_id\":\"s\"}}'\n",
            argv = argv.display(),
            brief = brief.display(),
        );
        trellis_test_support::install_executable(&claude, script.as_bytes())?;
        let config = format!(
            "command = {:?}\nnotify = false\ntimeout_minutes = 1\n",
            claude.display().to_string()
        );
        Ok((config, argv, brief))
    }

    fn store(&self) -> PathBuf {
        self.home.join(".local/state/trellis/workshop")
    }

    /// Maps a probe window and makes the fake supervisor report it (without a process id, so
    /// only `--project` places its notes). Returns the window as the compositor sees it.
    fn show_window(&self, app_id: &str) -> Result<(Window, WindowSummary), BoxError> {
        let window = map_window(&self.socket, &self.dir, app_id)?;
        let s = self.srv.lock().map_err(|_| "server mutex poisoned")?;
        let found = s
            .wm_state()
            .windows
            .into_iter()
            .find(|w| w.app_id == app_id);
        drop(s);
        let mut summary = found.ok_or("window not mapped")?;
        summary.pid = None;
        self.view
            .lock()
            .map_err(|_| "view mutex poisoned")?
            .windows
            .push(summary.clone());
        Ok((window, summary))
    }

    fn set_dark_from(&self, from: Option<usize>) -> TestResult {
        self.view
            .lock()
            .map_err(|_| "view mutex poisoned")?
            .dark_from = from;
        Ok(())
    }

    fn toggle_compositor_blackout(&self) -> TestResult {
        let mut s = self.srv.lock().map_err(|_| "server mutex poisoned")?;
        let _ = s.simulate_key(KeyModifiers::SUPER_SHIFT, KeySymbol::Letter('p'))?;
        let active = s.state().core.privacy_gate().is_active();
        drop(s);
        if !active {
            return Err("blackout did not start".into());
        }
        Ok(())
    }

    /// Serves supervisor queries from [`View`], counting them.
    fn serve_supervisor(&self) -> Result<tokio::task::JoinHandle<()>, BoxError> {
        let listener = tokio::net::UnixListener::bind(&self.supervisor)?;
        let view = Arc::clone(&self.view);
        let queries = Arc::clone(&self.queries);
        Ok(tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let view = Arc::clone(&view);
                let queries = Arc::clone(&queries);
                tokio::spawn(async move {
                    let (read_half, mut write_half) = stream.into_split();
                    let mut lines = BufReader::new(read_half).lines();
                    if let Ok(Some(_)) = lines.next_line().await {
                        let index = queries.fetch_add(1, Ordering::SeqCst);
                        let mut snapshot = StateSnapshot::default();
                        if let Ok(view) = view.lock() {
                            snapshot.privacy.active = view.dark_from.is_some_and(|d| index >= d);
                            snapshot.wm.windows.clone_from(&view.windows);
                        }
                        let event =
                            SupervisorEvent::Response(IpcResponse::Snapshot(Box::new(snapshot)));
                        if let Ok(frame) = trellis_proto::ipc::encode_frame(&event) {
                            let _ = write_half.write_all(frame.as_bytes()).await;
                        }
                    }
                });
            }
        }))
    }

    async fn workshop(&self, args: &[&str]) -> Result<std::process::Output, BoxError> {
        Ok(tokio::time::timeout(
            Duration::from_secs(60),
            tokio::process::Command::new(env!("CARGO_BIN_EXE_trellis-workshop"))
                .arg("--supervisor-socket")
                .arg(&self.supervisor)
                .args(args)
                .envs(self.env())
                .env("RUST_LOG", "warn")
                .stdin(Stdio::null())
                .output(),
        )
        .await??)
    }

    /// `note --window-id <id> [--project <repo>] -- <text>`, which must succeed; returns stdout.
    async fn note(&self, id: u64, project: bool, text: &str) -> Result<String, BoxError> {
        let id = id.to_string();
        let repo = self.repo.display().to_string();
        let mut args = vec!["note", "--window-id", &id];
        if project {
            args.extend(["--project", &repo]);
        }
        args.extend(["--", text]);
        let out = self.workshop(&args).await?;
        if !out.status.success() {
            return Err(format!("note failed: {}", String::from_utf8_lossy(&out.stderr)).into());
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }

    /// The only queued note's JSON.
    fn queued_note(&self) -> Result<serde_json::Value, BoxError> {
        only_json(&self.project_dir()?.join("inbox"))
    }

    /// The project's store directory (the only one).
    fn project_dir(&self) -> Result<PathBuf, BoxError> {
        let mut dirs: Vec<PathBuf> = std::fs::read_dir(self.store().join("projects"))?
            .filter_map(Result::ok)
            .map(|e| e.path())
            .collect();
        let dir = dirs.pop().ok_or("no project directory")?;
        if !dirs.is_empty() {
            return Err("more than one project directory".into());
        }
        Ok(dir)
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(pump) = self.pump.take() {
            let _ = pump.join();
        }
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// The single `.json` file in `dir`, parsed.
fn only_json(dir: &Path) -> Result<serde_json::Value, BoxError> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)?
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "json"))
        .collect();
    let file = files.pop().ok_or("no note file")?;
    if !files.is_empty() {
        return Err(format!("more than one note in {}", dir.display()).into());
    }
    Ok(serde_json::from_str(&std::fs::read_to_string(file)?)?)
}

/// A note's `image` field, if any.
fn image_of(note: &serde_json::Value) -> Option<String> {
    note.get("image")
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned)
}

/// Width and height from a PNG's `IHDR` chunk.
fn png_size(bytes: &[u8]) -> Result<(u32, u32), BoxError> {
    if bytes.get(..8) != Some(b"\x89PNG\r\n\x1a\n".as_slice())
        || bytes.get(12..16) != Some(b"IHDR".as_slice())
    {
        return Err("not a PNG".into());
    }
    let word = |at: usize| -> Result<u32, BoxError> {
        let raw = bytes.get(at..at + 4).ok_or("short PNG")?;
        Ok(u32::from_be_bytes(<[u8; 4]>::try_from(raw)?))
    };
    Ok((word(16)?, word(20)?))
}

fn lines(stdout: &str) -> Vec<&str> {
    stdout.lines().collect()
}

// ---------------------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------------------

#[tokio::test]
async fn a_note_carries_a_picture_of_its_window_and_the_brief_names_it() -> TestResult {
    let h = Harness::start("pic")?;
    h.configure(true, "")?;
    let _supervisor = h.serve_supervisor()?;
    let (_window, win) = h.show_window("probe-game")?;
    assert!(win.floating, "the probe must float");
    assert_eq!(
        Some(h.capture_socket.clone()),
        trellis_proto::capture::capture_socket_path(&h.dir, DISPLAY),
        "the default capture socket is the private compositor's"
    );

    // No `--capture-socket`: the default resolves from the (private) environment.
    let said = h.note(win.id, true, "the sky looks washed out").await?;
    let said = lines(&said);
    assert!(
        said.first().is_some_and(|l| l.starts_with("queued for ")),
        "{said:?}"
    );
    assert_eq!(said.get(1), Some(&"picture attached"), "{said:?}");

    let note = h.queued_note()?;
    let rel = image_of(&note).ok_or("the note has no picture")?;
    assert!(rel.starts_with("projects/"), "{rel}");
    let picture = h.store().join(&rel);
    assert_eq!(
        picture.parent(),
        Some(h.project_dir()?.join("images").as_path())
    );
    let png = std::fs::read(&picture)?;
    assert_eq!(
        png_size(&png)?,
        // The default `theme.border_px` is 2.
        (win.geometry.width - 4, win.geometry.height - 4),
        "the picture is the window without its border, at its exact size"
    );

    let status = String::from_utf8_lossy(&h.workshop(&["status"]).await?.stdout).into_owned();
    assert!(
        status.contains("queued  the sky looks washed out  [picture]"),
        "{status}"
    );

    // The worker is told where the picture is, and may read that directory.
    let (config, argv_log, brief_file) = h.recording_claude()?;
    h.configure(true, &config)?;
    let run = h.workshop(&["run", "--once"]).await?;
    assert!(
        run.status.success(),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );
    let brief = std::fs::read_to_string(&brief_file)?;
    assert!(
        brief.contains(&format!(
            "> the sky looks washed out\nPicture of the window when this was said: {}\nLook at it with your Read tool",
            picture.display()
        )),
        "{brief}"
    );
    let argv = std::fs::read_to_string(&argv_log)?;
    let passed: Vec<&str> = argv.lines().collect();
    let images_dir = h.project_dir()?.join("images").display().to_string();
    assert!(
        passed
            .windows(2)
            .any(|w| w.first() == Some(&"--add-dir") && w.get(1) == Some(&images_dir.as_str())),
        "{argv}"
    );

    // The finished note keeps its picture.
    let done = only_json(&h.project_dir()?.join("done"))?;
    let kept = done
        .get("note")
        .and_then(image_of)
        .ok_or("done note lost its picture")?;
    assert_eq!(kept, rel);
    assert!(picture.exists());
    let status = String::from_utf8_lossy(&h.workshop(&["status"]).await?.stdout).into_owned();
    assert!(
        status.contains("(the sky looks washed out)  [picture]"),
        "{status}"
    );
    Ok(())
}

#[tokio::test]
async fn without_a_capture_socket_the_note_is_filed_without_a_picture() -> TestResult {
    let h = Harness::start("nosock")?;
    h.configure(true, "")?;
    let _supervisor = h.serve_supervisor()?;
    let (_window, win) = h.show_window("probe-nosock")?;
    let missing = h.dir.join("no-such-capture.sock");
    let id = win.id.to_string();
    let repo = h.repo.display().to_string();
    let out = h
        .workshop(&[
            "--capture-socket",
            &missing.display().to_string(),
            "note",
            "--window-id",
            &id,
            "--project",
            &repo,
            "--",
            "words",
            "only",
        ])
        .await?;
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let said = String::from_utf8_lossy(&out.stdout).into_owned();
    let said = lines(&said);
    assert!(
        said.first().is_some_and(|l| l.starts_with("queued for ")),
        "{said:?}"
    );
    assert!(
        said.get(1)
            .is_some_and(|l| l.starts_with("no picture: no capture socket")),
        "{said:?}"
    );
    assert_eq!(said.len(), 2, "{said:?}");
    let note = h.queued_note()?;
    assert_eq!(
        note.get("text").and_then(serde_json::Value::as_str),
        Some("words only")
    );
    assert_eq!(image_of(&note), None);
    assert!(!h.project_dir()?.join("images").exists());
    Ok(())
}

#[tokio::test]
async fn privacy_blackout_means_no_picture() -> TestResult {
    let h = Harness::start("dark")?;
    h.configure(true, "")?;
    let _supervisor = h.serve_supervisor()?;
    let (_window, win) = h.show_window("probe-dark")?;
    let id = win.id.to_string();

    // 1. The supervisor says blackout: nothing at all is recorded.
    h.set_dark_from(Some(0))?;
    let refused = h
        .workshop(&["note", "--window-id", &id, "--", "secret"])
        .await?;
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("Privacy Blackout is active"));
    assert!(!h.store().exists(), "nothing was written during blackout");

    // 2. Blackout begins during the capture (the supervisor's second answer): the note is
    //    filed, the picture is not kept.
    let before = h.queries.load(Ordering::SeqCst);
    h.set_dark_from(Some(before + 1))?;
    let said = h.note(win.id, true, "began mid capture").await?;
    let said = lines(&said);
    assert!(
        said.first().is_some_and(|l| l.starts_with("queued for ")),
        "{said:?}"
    );
    assert_eq!(
        said.get(1),
        Some(&"no picture: Privacy Blackout began; the picture was discarded"),
        "{said:?}"
    );
    assert_eq!(image_of(&h.queued_note()?), None);
    assert!(
        !h.project_dir()?.join("images").exists(),
        "no bytes reached the disk"
    );
    std::fs::remove_dir_all(h.project_dir()?.join("inbox"))?;

    // 3. The compositor is in blackout even though the supervisor says it is not: the
    //    compositor refuses, and the note is filed without a picture.
    h.set_dark_from(None)?;
    h.toggle_compositor_blackout()?;
    let said = h.note(win.id, true, "compositor dark").await?;
    let said = lines(&said);
    assert!(
        said.first().is_some_and(|l| l.starts_with("queued for ")),
        "{said:?}"
    );
    assert!(
        said.get(1)
            .is_some_and(|l| l.starts_with("no picture: capture refused")),
        "{said:?}"
    );
    assert_eq!(image_of(&h.queued_note()?), None);
    assert!(!h.project_dir()?.join("images").exists());
    Ok(())
}

#[tokio::test]
async fn assign_moves_an_unsorted_notes_picture_into_its_project() -> TestResult {
    let h = Harness::start("assign")?;
    h.configure(true, "")?;
    let _supervisor = h.serve_supervisor()?;
    let (_window, win) = h.show_window("probe-loose")?;

    // No process id and no `--project`: kept as unsorted, with its picture.
    let said = h.note(win.id, false, "bass is muddy").await?;
    let said = lines(&said);
    assert!(
        said.first()
            .is_some_and(|l| l.starts_with("kept as unsorted")),
        "{said:?}"
    );
    assert_eq!(said.get(2), Some(&"picture attached"), "{said:?}");
    let loose = only_json(&h.store().join("unsorted"))?;
    let loose_rel = image_of(&loose).ok_or("the unsorted note has no picture")?;
    assert!(loose_rel.starts_with("unsorted/images/"), "{loose_rel}");
    let loose_png = std::fs::read(h.store().join(&loose_rel))?;
    let status = String::from_utf8_lossy(&h.workshop(&["status"]).await?.stdout).into_owned();
    assert!(
        status.contains("bass is muddy  [probe-loose]  [picture]"),
        "{status}"
    );

    let repo = h.repo.display().to_string();
    let filed = h.workshop(&["assign", &repo]).await?;
    assert!(
        filed.status.success(),
        "{}",
        String::from_utf8_lossy(&filed.stderr)
    );
    let queued = h.queued_note()?;
    let rel = image_of(&queued).ok_or("assign dropped the picture")?;
    assert_eq!(
        h.store().join(&rel).parent(),
        Some(h.project_dir()?.join("images").as_path())
    );
    assert_eq!(std::fs::read(h.store().join(&rel))?, loose_png);
    assert!(
        !h.store().join(&loose_rel).exists(),
        "the unsorted copy is gone"
    );
    assert_eq!(
        png_size(&loose_png)?,
        (win.geometry.width - 4, win.geometry.height - 4)
    );
    Ok(())
}

#[tokio::test]
async fn pictures_are_off_unless_the_project_is_listed() -> TestResult {
    let h = Harness::start("off")?;
    let _supervisor = h.serve_supervisor()?;
    let (_window, win) = h.show_window("probe-off")?;
    let said = h.note(win.id, true, "words only please").await?;
    assert_eq!(lines(&said).len(), 1, "{said}");
    assert_eq!(image_of(&h.queued_note()?), None);
    assert!(!h.project_dir()?.join("images").exists());

    // A picture taken while the project was listed is not sent once it no longer is.
    std::fs::remove_dir_all(h.project_dir()?.join("inbox"))?;
    let (config, argv_log, brief_file) = h.recording_claude()?;
    h.configure(true, &config)?;
    let said = h.note(win.id, true, "with a picture").await?;
    assert!(said.contains("picture attached"), "{said}");
    h.configure(false, &config)?;
    assert!(h.workshop(&["run", "--once"]).await?.status.success());
    let brief = std::fs::read_to_string(&brief_file)?;
    assert!(brief.contains("> with a picture"), "{brief}");
    assert!(
        !brief.contains("Picture") && !brief.contains(".png"),
        "{brief}"
    );
    assert!(!std::fs::read_to_string(&argv_log)?.contains("--add-dir"));
    std::fs::create_dir_all(h.project_dir()?.join("inbox"))?;

    // An unreadable workshop.toml cannot say pictures are on, so none is taken.
    std::fs::write(h.home.join(".config/trellis/workshop.toml"), "[worker\n")?;
    std::fs::remove_dir_all(h.project_dir()?.join("inbox"))?;
    let said = h.note(win.id, true, "broken config").await?;
    let said = lines(&said);
    assert!(
        said.get(1)
            .is_some_and(|l| l.starts_with("no picture: workshop.toml")),
        "{said:?}"
    );
    assert_eq!(image_of(&h.queued_note()?), None);
    Ok(())
}
