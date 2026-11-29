//! End-to-end `XWayland` integration tests.
//!
//! Each test boots an isolated [`HeadlessWaylandServer`] in a throwaway `/tmp/trellis-wl-*`
//! directory, spawns a rootless `Xwayland` through
//! [`HeadlessWaylandServer::enable_xwayland`] (with the `systemd --user` `DISPLAY` export
//! **disabled**, so the host session is never touched), and launches a real X11 client
//! (`xmessage`). Together they verify:
//! 1. `XWayland` reports a ready `DISPLAY` and a second `enable_xwayland` call is rejected.
//! 2. The X11 toplevel is mapped into `CompositorCore` as a tiled window with a real slot.
//! 3. Killing the X11 client removes its window from the layout.
//! 4. Dropping the runtime releases the `/tmp/.X<n>-lock` display lock (no leaked `Rc` cycle).
//! 5. If `Xwayland` itself dies, the compositor survives (no `xwm_state` panic), removes the
//!    dead X11 tiles, and clears its advertised `DISPLAY`.
//!
//! Both tests skip (pass trivially) when `Xwayland`, `xmessage`, or `kill` is not installed.

use std::error::Error;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use trellis_comp::{HeadlessWaylandServer, XWaylandRuntime};
use trellis_proto::TrellisConfig;

type TestResult = Result<(), Box<dyn Error>>;

fn isolated_runtime_dir(label: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    std::env::temp_dir().join(format!("trellis-wl-{label}-{}-{nanos}", std::process::id()))
}

fn binary_available(name: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|paths| {
        std::env::split_paths(&paths).any(|dir| Path::new(&dir).join(name).is_file())
    })
}

fn x11_tools_available() -> bool {
    binary_available("Xwayland") && binary_available("xmessage") && binary_available("kill")
}

/// Pumps Wayland + `XWayland` until `done` holds (returns `Ok(true)`) or `timeout` elapses.
fn pump_until(
    server: &mut HeadlessWaylandServer,
    xwl: &mut XWaylandRuntime,
    timeout: Duration,
    done: impl Fn(&HeadlessWaylandServer) -> bool,
) -> Result<bool, Box<dyn Error>> {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        server.pump_once()?;
        server.pump_xwayland(xwl)?;
        if done(server) {
            return Ok(true);
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    Ok(false)
}

/// Finds the `Xwayland` process that *this* test process spawned for `display`.
///
/// Note: `/tmp/.X<n>-lock` is useless here because Smithay writes the compositor's own PID
/// into it, not `Xwayland`'s. We require `parent pid == our pid`, `comm == "Xwayland"`, and
/// `argv[1] == display` so the host session's `Xwayland` can never be matched.
fn find_child_xwayland_pid(display: &str) -> Result<u32, Box<dyn Error>> {
    let me = std::process::id();
    for entry in std::fs::read_dir("/proc")? {
        let Ok(entry) = entry else { continue };
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|n| n.parse::<u32>().ok())
        else {
            continue;
        };
        let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
            continue;
        };
        // `pid (comm) state ppid ...` — `comm` may contain spaces, so split after the last ')'.
        let Some((head, tail)) = stat.rsplit_once(')') else {
            continue;
        };
        let comm = head.split_once('(').map_or("", |(_, c)| c);
        let parent_pid = tail
            .split_whitespace()
            .nth(1)
            .and_then(|p| p.parse::<u32>().ok());
        if comm != "Xwayland" || parent_pid != Some(me) {
            continue;
        }
        let Ok(cmdline) = std::fs::read(format!("/proc/{pid}/cmdline")) else {
            continue;
        };
        if cmdline.split(|b| *b == 0).nth(1) == Some(display.as_bytes()) {
            return Ok(pid);
        }
    }
    Err(format!("no child Xwayland process found for DISPLAY {display}").into())
}

fn is_probe(app_id: &str) -> bool {
    app_id.eq_ignore_ascii_case("xmessage") || app_id.contains("trellis-xwl-probe")
}

fn probe_mapped(server: &HeadlessWaylandServer) -> bool {
    server
        .wm_state()
        .windows
        .iter()
        .any(|w| is_probe(&w.app_id))
}

/// Isolated server + ready `XWayland` + a mapped `xmessage` probe window.
struct Fixture {
    runtime_dir: PathBuf,
    server: Option<HeadlessWaylandServer>,
    xwl: Option<XWaylandRuntime>,
    display: String,
    probe: Child,
}

impl Fixture {
    fn start(label: &str) -> Result<Self, Box<dyn Error>> {
        let runtime_dir = isolated_runtime_dir(label);
        let mut server = HeadlessWaylandServer::bind_in_dir(
            &runtime_dir,
            "wayland-trellis-xwl-0",
            TrellisConfig::default(),
            1920,
            1080,
        )?;
        let mut xwl = server
            .enable_xwayland(false)
            .ok_or("Xwayland is installed but enable_xwayland returned None")?;
        if server.enable_xwayland(false).is_some() {
            return Err("second enable_xwayland call must be rejected".into());
        }
        let display = server
            .wait_xwayland_ready(&mut xwl, Duration::from_secs(10))
            .ok_or("XWayland never reported a ready DISPLAY")?;
        if !display.starts_with(':') {
            return Err(format!("unexpected DISPLAY {display}").into());
        }

        let probe = Command::new("xmessage")
            .args(["-name", "trellis-xwl-probe", "trellis xwayland e2e"])
            .env("DISPLAY", &display)
            .env_remove("WAYLAND_DISPLAY")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;

        let mut fixture = Self {
            runtime_dir,
            server: Some(server),
            xwl: Some(xwl),
            display,
            probe,
        };
        if !fixture.pump_until(Duration::from_secs(10), probe_mapped)? {
            return Err(format!(
                "X11 window never mapped; windows = {:?}",
                fixture.windows_debug()
            )
            .into());
        }
        Ok(fixture)
    }

    fn pump_until(
        &mut self,
        timeout: Duration,
        done: impl Fn(&HeadlessWaylandServer) -> bool,
    ) -> Result<bool, Box<dyn Error>> {
        let (Some(server), Some(xwl)) = (self.server.as_mut(), self.xwl.as_mut()) else {
            return Err("fixture already torn down".into());
        };
        pump_until(server, xwl, timeout, done)
    }

    fn server(&self) -> Result<&HeadlessWaylandServer, Box<dyn Error>> {
        self.server
            .as_ref()
            .ok_or_else(|| "fixture already torn down".into())
    }

    fn windows_debug(&self) -> String {
        self.server
            .as_ref()
            .map_or_else(String::new, |s| format!("{:?}", s.wm_state().windows))
    }

    fn lock_path(&self) -> PathBuf {
        PathBuf::from(format!(
            "/tmp/.X{}-lock",
            self.display.trim_start_matches(':')
        ))
    }

    /// Drops the server, then the `XWayland` runtime (the same order `DrmRuntime` uses).
    fn shut_down_compositor(&mut self) {
        drop(self.server.take());
        drop(self.xwl.take());
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = self.probe.kill();
        let _ = self.probe.wait();
        self.shut_down_compositor();
        let _ = std::fs::remove_dir_all(&self.runtime_dir);
    }
}

#[test]
fn x11_client_maps_into_tiling_layout_and_unmaps_on_exit() -> TestResult {
    if !x11_tools_available() {
        return Ok(());
    }
    let mut fx = Fixture::start("xwl-map")?;

    let wm = fx.server()?.wm_state();
    let win = wm
        .windows
        .iter()
        .find(|w| is_probe(&w.app_id))
        .ok_or("probe vanished between pump and inspection")?;
    assert!(!win.floating, "plain X11 toplevel should tile, got {win:?}");
    assert!(
        win.geometry.width > 0 && win.geometry.height > 0,
        "tiled X11 window must have a non-empty slot: {win:?}"
    );

    fx.probe.kill()?;
    fx.probe.wait()?;
    let gone = fx.pump_until(Duration::from_secs(10), |s| !probe_mapped(s))?;
    assert!(gone, "X11 window must be removed after its client exits");

    let lock_path = fx.lock_path();
    assert!(
        lock_path.exists(),
        "XWayland should hold {}",
        lock_path.display()
    );
    fx.shut_down_compositor();
    assert!(
        !lock_path.exists(),
        "dropping XWaylandRuntime must release {} (no leaked Rc cycle)",
        lock_path.display()
    );
    Ok(())
}

#[test]
fn compositor_survives_xwayland_crash_and_drops_dead_x11_tiles() -> TestResult {
    if !x11_tools_available() {
        return Ok(());
    }
    let mut fx = Fixture::start("xwl-crash")?;

    let xwayland_pid = find_child_xwayland_pid(&fx.display)?;
    let killed = Command::new("kill")
        .args(["-KILL", &xwayland_pid.to_string()])
        .status()?;
    assert!(
        killed.success(),
        "failed to SIGKILL Xwayland pid {xwayland_pid}"
    );

    let recovered = fx.pump_until(Duration::from_secs(10), |s| {
        !probe_mapped(s) && s.x11_display().is_none()
    })?;
    assert!(
        recovered,
        "dead X11 tiles must be dropped and DISPLAY cleared; windows = {}",
        fx.windows_debug()
    );

    // Keep pumping: any late X11 event must not panic the compositor.
    let _ = fx.pump_until(Duration::from_millis(300), |_| false)?;
    Ok(())
}
