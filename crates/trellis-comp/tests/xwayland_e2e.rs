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
//! 6. Layout transactions cover X11 tiles: a closed X11 window's last frame stays in its tile
//!    until its neighbour has redrawn at its new size (X11 windows have no configure serials,
//!    so a growing one is ready when it commits a buffer of the tile's size; a shrinking one
//!    is never waited for, because X11 clients need not redraw after a shrink).
//! 7. X11 windows can be fullscreen, asked for before or after they map.
//! 8. A floating X11 window is moved and resized with the mouse when it asks to be.
//! 9. Typed keys reach the X11 window that has the focus, and no other.
//! 10. Of X11 menus that overlap, the newest or last raised is seen, and gets the pointer.
//!
//! Both tests skip (pass trivially) when `Xwayland`, `xmessage`, or `kill` is not installed.

use std::error::Error;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use smithay::backend::input::ButtonState;
use smithay::reexports::x11rb::connection::Connection as _;
use smithay::reexports::x11rb::protocol::Event;
use smithay::reexports::x11rb::protocol::xproto::{
    AtomEnum, ChangeWindowAttributesAux, ClientMessageEvent, ConfigureWindowAux,
    ConnectionExt as _, CreateWindowAux, EventMask, PropMode, StackMode, WindowClass,
};
use smithay::reexports::x11rb::rust_connection::RustConnection;
use smithay::reexports::x11rb::wrapper::ConnectionExt as _;
use smithay::reexports::x11rb::{COPY_DEPTH_FROM_PARENT, COPY_FROM_PARENT};
use trellis_comp::headless_render::Framebuffer;
use trellis_comp::{
    CaptureTarget, HeadlessWaylandServer, KeyModifiers, KeySymbol, XWaylandRuntime,
};
use trellis_proto::TrellisConfig;
use trellis_proto::config::{RgbaColor, WindowRuleConfig};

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
///
/// Every pump also "presents a frame" (fires frame callbacks) like a real backend does;
/// `Xwayland` only commits a window's next buffer after its frame callback.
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
        server.send_frame_callbacks()?;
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
        // These checks read whole pixels right after a change.
        let mut config = TrellisConfig::default();
        config.theme.animations = false;
        config.theme.corner_radius_px = 0;
        config.rules.push(WindowRuleConfig {
            name: "float the sized window".to_owned(),
            title_regex: Some("trellis-sized".to_owned()),
            floating: Some(true),
            ..WindowRuleConfig::default()
        });
        let mut server = HeadlessWaylandServer::bind_in_dir(
            &runtime_dir,
            "wayland-trellis-xwl-0",
            config,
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

/// A child process killed when dropped, so a failing test never leaks it.
struct KillOnDrop(Child);

impl Drop for KillOnDrop {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Pixels inside `rect`'s 2 px border that still show the empty-framebuffer sentinel.
fn empty_pixels_in(
    server: &HeadlessWaylandServer,
    rect: trellis_proto::Rect,
) -> Result<u32, Box<dyn Error>> {
    use trellis_proto::config::RgbaColor;

    const SENTINEL: RgbaColor = RgbaColor {
        r: 255,
        g: 0,
        b: 255,
        a: 255,
    };
    let (w, h) = server.state().output_size();
    let mut fb = Framebuffer::new(w, h, SENTINEL);
    server.state().composite_shm_windows_only(&mut fb);
    let mut empty = 0_u32;
    for y in rect.y + 2..rect.y + i32::try_from(rect.height)? - 2 {
        for x in rect.x + 2..rect.x + i32::try_from(rect.width)? - 2 {
            if fb.get_pixel(u32::try_from(x)?, u32::try_from(y)?) == Some(SENTINEL) {
                empty += 1;
            }
        }
    }
    Ok(empty)
}

fn probe_count(server: &HeadlessWaylandServer) -> usize {
    server
        .wm_state()
        .windows
        .iter()
        .filter(|w| is_probe(&w.app_id))
        .count()
}

#[test]
fn closing_an_x11_tile_waits_for_the_neighbour_to_redraw() -> TestResult {
    if !x11_tools_available() {
        return Ok(());
    }
    let mut fx = Fixture::start("xwl-txn")?;
    // Hold transactions open: only the neighbour's redraw may end them.
    fx.server
        .as_mut()
        .ok_or("fixture torn down")?
        .set_layout_transaction_timeout(Duration::from_secs(30));
    let first_id = fx
        .server()?
        .wm_state()
        .windows
        .iter()
        .find(|w| is_probe(&w.app_id))
        .map(|w| w.id)
        .ok_or("first probe missing")?;
    let _second = KillOnDrop(
        Command::new("xmessage")
            .args(["-name", "trellis-xwl-probe-2", "second tile"])
            .env("DISPLAY", &fx.display)
            .env_remove("WAYLAND_DISPLAY")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?,
    );
    let settled = fx.pump_until(Duration::from_secs(10), |s| {
        probe_count(s) == 2 && !s.state().layout_transaction_pending()
    })?;
    assert!(
        settled,
        "the new X11 tile must answer its size; windows = {}",
        fx.windows_debug()
    );
    // The first window shrank (its larger old buffer, clipped, still fills its tile); close
    // it so the second has to grow and redraw.
    let first_rect = fx
        .server()?
        .wm_state()
        .windows
        .iter()
        .find(|w| w.id == first_id)
        .map(|w| w.geometry)
        .ok_or("first probe missing")?;
    fx.probe.kill()?;
    fx.probe.wait()?;
    let gone = fx.pump_until(Duration::from_secs(10), |s| probe_count(s) == 1)?;
    assert!(gone, "the first X11 window must unmap");
    assert!(
        fx.server()?.state().layout_transaction_pending(),
        "closing an X11 tile must start a transaction"
    );
    assert_eq!(
        empty_pixels_in(fx.server()?, first_rect)?,
        0,
        "the closed X11 tile must show its last frame while the transaction is pending"
    );
    let committed = fx.pump_until(Duration::from_secs(10), |s| {
        !s.state().layout_transaction_pending()
    })?;
    assert!(
        committed,
        "the neighbour's redraw at its new size must commit the transaction"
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

fn wait_child_stdout_while_pumping(
    fx: &mut Fixture,
    child: &mut Child,
    timeout: Duration,
) -> Result<String, Box<dyn Error>> {
    use std::io::Read as _;

    let deadline = Instant::now() + timeout;
    loop {
        if let Some(status) = child.try_wait()? {
            let mut out = String::new();
            if let Some(mut stdout) = child.stdout.take() {
                let _ = stdout.read_to_string(&mut out);
            }
            if !status.success() {
                let mut err = String::new();
                if let Some(mut stderr) = child.stderr.take() {
                    let _ = stderr.read_to_string(&mut err);
                }
                return Err(format!("clipboard child failed ({status}): {err}").into());
            }
            return Ok(out);
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err("timed out waiting for clipboard transfer child".into());
        }
        let (Some(server), Some(xwl)) = (fx.server.as_mut(), fx.xwl.as_mut()) else {
            return Err("fixture already torn down".into());
        };
        server.pump_once()?;
        server.pump_xwayland(xwl)?;
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn x11_and_wayland_clipboard_sync_bidirectionally() -> TestResult {
    selection_goes_both_ways("xwl-clip", "clipboard", &[])
}

#[test]
fn x11_and_wayland_share_the_primary_selection() -> TestResult {
    selection_goes_both_ways("xwl-primary", "primary", &["--primary"])
}

/// `x11` is what `xclip` calls the selection, `wayland` the option of `wl-copy` and `wl-paste`.
fn selection_goes_both_ways(label: &str, x11: &str, wayland: &[&str]) -> TestResult {
    use std::io::Write as _;

    if !x11_tools_available()
        || !binary_available("xclip")
        || !binary_available("wl-copy")
        || !binary_available("wl-paste")
    {
        return Ok(());
    }
    let mut fx = Fixture::start(label)?;
    let wayland_display = "wayland-trellis-xwl-0";

    // 1. X11 -> Wayland: `xclip` owns X11 CLIPBOARD; native `wl-paste` reads it.
    let mut x11_copy = Command::new("xclip")
        .args(["-selection", x11, "-t", "UTF8_STRING", "-in", "-loops", "2"])
        .env("DISPLAY", &fx.display)
        .env_remove("WAYLAND_DISPLAY")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    if let Some(mut stdin) = x11_copy.stdin.take() {
        stdin.write_all(b"trellis-x11-to-wayland")?;
    }
    let _ = fx.pump_until(Duration::from_millis(400), |_| false)?;

    let mut wl_paste = Command::new("wl-paste")
        .args(["--no-newline"])
        .args(wayland)
        .env("XDG_RUNTIME_DIR", &fx.runtime_dir)
        .env("WAYLAND_DISPLAY", wayland_display)
        .env_remove("DISPLAY")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let pasted_on_wayland =
        wait_child_stdout_while_pumping(&mut fx, &mut wl_paste, Duration::from_secs(5))?;
    let _ = x11_copy.kill();
    let _ = x11_copy.wait();
    assert_eq!(
        pasted_on_wayland, "trellis-x11-to-wayland",
        "native Wayland client must read X11 clipboard verbatim"
    );

    // 2. Wayland -> X11: `wl-copy` owns Wayland clipboard; focused X11 `xmessage` allows `xclip -o`.
    let mut wl_copy = Command::new("wl-copy")
        .args(["--foreground", "--type", "text/plain;charset=utf-8"])
        .args(wayland)
        .env("XDG_RUNTIME_DIR", &fx.runtime_dir)
        .env("WAYLAND_DISPLAY", wayland_display)
        .env_remove("DISPLAY")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    if let Some(mut stdin) = wl_copy.stdin.take() {
        stdin.write_all(b"trellis-wayland-to-x11")?;
    }
    let _ = fx.pump_until(Duration::from_millis(500), |_| false)?;

    let mut x11_paste = Command::new("xclip")
        .args(["-selection", x11, "-out"])
        .env("DISPLAY", &fx.display)
        .env_remove("WAYLAND_DISPLAY")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let pasted_on_x11 =
        wait_child_stdout_while_pumping(&mut fx, &mut x11_paste, Duration::from_secs(5))?;
    let _ = wl_copy.kill();
    let _ = wl_copy.wait();
    assert_eq!(
        pasted_on_x11, "trellis-wayland-to-x11",
        "focused X11 client must read native Wayland clipboard verbatim"
    );
    Ok(())
}

/// X11 windows follow the same rule as Wayland ones: one that an AI-started application opens
/// does not take the focus, and the user's own does. The scope lookup is replaced; whose
/// window it is comes from the X server, as `xmessage` sets no `_NET_WM_PID`.
#[test]
fn an_x11_window_the_ai_opened_does_not_take_the_focus() -> TestResult {
    if !x11_tools_available() {
        return Ok(());
    }
    let mut fx = Fixture::start("xwl-ai")?;
    let focused = |fx: &Fixture| -> Result<Option<u64>, Box<dyn Error>> {
        Ok(fx.server()?.wm_state().focused_window_id)
    };
    let users_own = focused(&fx)?;
    assert!(users_own.is_some(), "the first window has the focus");
    let mut windows: Vec<KillOnDrop> = Vec::new();
    for scope in [Some("app-trellisai-x-1.scope"), None] {
        fx.server
            .as_mut()
            .ok_or("fixture torn down")?
            .state_mut()
            .set_ai_scope_lookup(Box::new(move |_| scope.map(str::to_owned)));
        windows.push(KillOnDrop(
            Command::new("xmessage")
                .args(["-name", "trellis-xwl-probe-ai", "another window"])
                .env("DISPLAY", &fx.display)
                .env_remove("WAYLAND_DISPLAY")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()?,
        ));
        let count = 1 + windows.len();
        let mapped = fx.pump_until(Duration::from_secs(10), |s| probe_count(s) == count)?;
        assert!(mapped, "windows = {}", fx.windows_debug());
        assert_eq!(focused(&fx)? == users_own, scope.is_some(), "{scope:?}");
        // Whose window it is, for a note about it and for a reload.
        let pid = windows.last().map(|child| child.0.id());
        let known = fx.server()?.wm_state().windows;
        assert!(known.iter().any(|win| win.pid == pid), "{pid:?}: {known:?}");
    }
    Ok(())
}

/// A floating X11 window gets the size it asks for, inside its border, and a tiled one the
/// size of its tile without the border.
#[test]
fn x11_windows_are_sized_to_the_inside_of_their_border() -> TestResult {
    if !x11_tools_available() {
        return Ok(());
    }
    let mut fx = Fixture::start("xwl-content")?;
    let _sized = KillOnDrop(
        Command::new("xmessage")
            .args(["-geometry", "500x200", "-title", "trellis-sized", "sized"])
            .env("DISPLAY", &fx.display)
            .env_remove("WAYLAND_DISPLAY")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?,
    );
    let drawn = fx.pump_until(Duration::from_secs(10), |s| {
        let wm = s.wm_state();
        wm.windows.iter().any(|w| {
            w.floating
                && (w.geometry.width, w.geometry.height) == (504, 204)
                && empty_pixels_in(s, w.geometry).is_ok_and(|n| n == 0)
        }) && wm.windows.iter().any(|w| {
            !w.floating
                && s.state()
                    .capture_target_size(CaptureTarget::Window(w.id))
                    .is_some_and(|size| size == (w.geometry.width - 4, w.geometry.height - 4))
                && empty_pixels_in(s, w.geometry).is_ok_and(|n| n == 0)
        })
    })?;
    assert!(drawn, "windows = {}", fx.windows_debug());
    Ok(())
}

/// An X11 client of our own, for what `xmessage` cannot ask.
struct X11Client {
    connection: RustConnection,
    root: u32,
    state: u32,
    fullscreen: u32,
}

impl X11Client {
    fn connect(display: &str) -> Result<Self, Box<dyn Error>> {
        let (connection, screen) = RustConnection::connect(Some(display))?;
        let root = connection
            .setup()
            .roots
            .get(screen)
            .ok_or("no X11 screen")?
            .root;
        let state = connection.intern_atom(false, b"_NET_WM_STATE")?;
        let state = state.reply()?.atom;
        let fullscreen = connection.intern_atom(false, b"_NET_WM_STATE_FULLSCREEN")?;
        let fullscreen = fullscreen.reply()?.atom;
        Ok(Self {
            connection,
            root,
            state,
            fullscreen,
        })
    }

    /// Maps a window, with the fullscreen state already set if `fullscreen`.
    fn open(&self, class: &str, fullscreen: bool) -> Result<u32, Box<dyn Error>> {
        let id = self.connection.generate_id()?;
        let look = CreateWindowAux::new().background_pixel(0x0030_b050);
        self.connection.create_window(
            COPY_DEPTH_FROM_PARENT,
            id,
            self.root,
            0,
            0,
            400,
            300,
            0,
            WindowClass::INPUT_OUTPUT,
            COPY_FROM_PARENT,
            &look,
        )?;
        // The fixture's rule floats a window with this title.
        let title = if class == "trellis-floats" {
            "trellis-sized"
        } else {
            class
        };
        self.connection.change_property8(
            PropMode::REPLACE,
            id,
            AtomEnum::WM_NAME,
            AtomEnum::STRING,
            title.as_bytes(),
        )?;
        let class = format!("{class}\0{class}\0");
        self.connection.change_property8(
            PropMode::REPLACE,
            id,
            AtomEnum::WM_CLASS,
            AtomEnum::STRING,
            class.as_bytes(),
        )?;
        if fullscreen {
            self.connection.change_property32(
                PropMode::REPLACE,
                id,
                self.state,
                AtomEnum::ATOM,
                &[self.fullscreen],
            )?;
        }
        self.connection.map_window(id)?;
        self.connection.flush()?;
        Ok(id)
    }

    /// Asks the window manager to add or remove the fullscreen state.
    fn ask(&self, window: u32, on: bool) -> Result<(), Box<dyn Error>> {
        let data = [u32::from(on), self.fullscreen, 0, 1, 0];
        let event = ClientMessageEvent::new(32, window, self.state, data);
        let mask = EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY;
        self.connection.send_event(false, self.root, mask, event)?;
        self.connection.flush()?;
        Ok(())
    }

    fn says_fullscreen(&self, window: u32) -> Result<bool, Box<dyn Error>> {
        let cookie =
            self.connection
                .get_property(false, window, self.state, AtomEnum::ATOM, 0, 64)?;
        let reply = cookie.reply()?;
        Ok(reply
            .value32()
            .is_some_and(|mut atoms| atoms.any(|atom| atom == self.fullscreen)))
    }
}

fn x11_window(server: &HeadlessWaylandServer, class: &str) -> Option<trellis_proto::WindowSummary> {
    let windows = server.wm_state().windows;
    windows.into_iter().find(|w| w.app_id == class)
}

/// X11 windows are fullscreen from the property they map with, or from a client message; the
/// client sees the state, cannot resize itself meanwhile, and goes back to its tile.
#[test]
#[allow(clippy::too_many_lines)]
fn x11_windows_go_fullscreen_before_and_after_mapping() -> TestResult {
    if !x11_tools_available() {
        return Ok(());
    }
    let mut fx = Fixture::start("xwl-fullscreen")?;
    let client = X11Client::connect(&fx.display)?;
    let wait = Duration::from_secs(10);
    let screen = trellis_proto::Rect {
        x: 0,
        y: 0,
        width: 1920,
        height: 1080,
    };
    let is = |class: &'static str, full: bool| {
        move |s: &HeadlessWaylandServer| {
            x11_window(s, class)
                .is_some_and(|w| w.fullscreen == full && (w.geometry == screen) == full)
        }
    };

    let game = client.open("trellis-game", true)?;
    if !fx.pump_until(wait, is("trellis-game", true))? {
        return Err(format!("not fullscreen from the start: {}", fx.windows_debug()).into());
    }
    let id = x11_window(fx.server()?, "trellis-game").map(|w| w.id);
    let shown = fx.pump_until(wait, |s| {
        let size = id
            .and_then(|id| s.state().window_shm_buffer(id))
            .map(|b| (b.width, b.height));
        size == Some((1920, 1080)) && !s.state().layout_transaction_pending()
    })?;
    assert!(shown, "never drew at the size of the screen");
    let black = RgbaColor {
        r: 0,
        g: 0,
        b: 0,
        a: 255,
    };
    let green = Some(RgbaColor {
        r: 0x30,
        g: 0xb0,
        b: 0x50,
        a: 255,
    });
    let corners = [(0, 0), (1919, 0), (960, 5), (0, 1079), (1919, 1079)];
    let drawn = |s: &HeadlessWaylandServer| {
        let mut fb = Framebuffer::new(1920, 1080, black);
        s.state().composite_shm_windows_only(&mut fb);
        corners.map(|(x, y)| fb.get_pixel(x, y))
    };
    // Xwayland may send the first frame of the new size before the new part is painted.
    fx.pump_until(wait, |s| drawn(s) == [green; 5])?;
    assert_eq!(drawn(fx.server()?), [green; 5], "at {corners:?}");

    let small = ConfigureWindowAux::new().x(50).y(50).width(300).height(200);
    client.connection.configure_window(game, &small)?;
    client.connection.flush()?;
    let _ = fx.pump_until(Duration::from_millis(300), |_| false)?;
    assert!(is("trellis-game", true)(fx.server()?), "resized itself");

    client.ask(game, false)?;
    assert!(fx.pump_until(wait, is("trellis-game", false))?, "stuck");
    let _ = fx.pump_until(Duration::from_millis(100), |_| false)?;
    assert!(!client.says_fullscreen(game)?, "the client was not told");
    client.ask(game, true)?;
    assert!(fx.pump_until(wait, is("trellis-game", true))?, "ignored");
    let _ = fx.pump_until(Duration::from_millis(100), |_| false)?;
    assert!(client.says_fullscreen(game)?, "the client was not told");

    // The window is gone: so is its hold on the screen.
    client.connection.destroy_window(game)?;
    client.connection.flush()?;
    let gone =
        |s: &HeadlessWaylandServer| s.wm_state().fullscreen_window_on("HEADLESS-0").is_none();
    assert!(fx.pump_until(wait, gone)?, "covers after it closed");

    // What a floating one asks for meanwhile does not change where it goes back to.
    let floats = client.open("trellis-floats", false)?;
    assert!(fx.pump_until(wait, is("trellis-floats", false))?);
    let _ = fx.pump_until(Duration::from_millis(100), |_| false)?;
    let place = x11_window(fx.server()?, "trellis-floats").map(|w| (w.floating, w.geometry));
    client.ask(floats, true)?;
    assert!(fx.pump_until(wait, is("trellis-floats", true))?);
    client.connection.configure_window(floats, &small)?;
    client.connection.flush()?;
    let _ = fx.pump_until(Duration::from_millis(300), |_| false)?;
    client.ask(floats, false)?;
    assert!(fx.pump_until(wait, is("trellis-floats", false))?);
    let restored = x11_window(fx.server()?, "trellis-floats").map(|w| (w.floating, w.geometry));
    assert!(place.is_some_and(|(floating, _)| floating), "{place:?}");
    assert_eq!(restored, place);
    Ok(())
}

/// `_NET_WM_MOVERESIZE` moves and resizes a floating X11 window for as long as the press it was
/// sent for is held, and the client hears where it ended up. Without a press it does nothing.
#[test]
fn x11_windows_are_moved_and_resized_with_the_mouse() -> TestResult {
    const LEFT_BUTTON: u32 = 0x110;
    if !x11_tools_available() {
        return Ok(());
    }
    let mut fx = Fixture::start("xwl-drag")?;
    let client = X11Client::connect(&fx.display)?;
    let message = client
        .connection
        .intern_atom(false, b"_NET_WM_MOVERESIZE")?
        .reply()?
        .atom;
    let window = client.open("trellis-floats", false)?;
    let ask = |direction: u32| -> TestResult {
        let event = ClientMessageEvent::new(32, window, message, [0, 0, direction, 1, 1]);
        let mask = EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY;
        client
            .connection
            .send_event(false, client.root, mask, event)?;
        client.connection.flush()?;
        // Answered only once the server has the message.
        client.connection.get_input_focus()?.reply()?;
        Ok(())
    };
    let frame = |s: &HeadlessWaylandServer| x11_window(s, "trellis-floats").map(|w| w.geometry);
    let drawn = fx.pump_until(Duration::from_secs(10), |s| {
        frame(s).is_some_and(|rect| empty_pixels_in(s, rect).is_ok_and(|n| n == 0))
    })?;
    assert!(drawn, "windows = {}", fx.windows_debug());
    let start = frame(fx.server()?).ok_or("no window")?;
    let (x, y) = (f64::from(start.x + 50), f64::from(start.y + 60));

    // No button is down: a program cannot take the mouse by itself.
    ask(8)?;
    fx.pump_until(Duration::from_millis(100), |_| false)?;
    assert!(!fx.server()?.state().is_dragging());

    for (direction, by, want) in [
        (8, (30.0, 40.0), (30, 40, 0, 0)),
        // The top-left corner: the opposite one stays.
        (0, (-20.0, -10.0), (-20, -10, 20, 10)),
        (4, (20.0, 10.0), (0, 0, 20, 10)),
    ] {
        let before = frame(fx.server()?).ok_or("no window")?;
        let server = fx.server.as_mut().ok_or("fixture torn down")?;
        server.handle_pointer_absolute(x, y)?;
        server.handle_pointer_button(LEFT_BUTTON, ButtonState::Pressed)?;
        ask(direction)?;
        let begun = fx.pump_until(Duration::from_secs(5), |s| s.state().is_dragging())?;
        assert!(begun, "direction {direction} did not start");
        let server = fx.server.as_mut().ok_or("fixture torn down")?;
        server.handle_pointer_absolute(x + by.0, y + by.1)?;
        server.handle_pointer_button(LEFT_BUTTON, ButtonState::Released)?;
        assert!(!server.state().is_dragging());
        let after = frame(fx.server()?).ok_or("no window")?;
        let moved = (
            after.x - before.x,
            after.y - before.y,
            i64::from(after.width) - i64::from(before.width),
            i64::from(after.height) - i64::from(before.height),
        );
        assert_eq!(moved, want, "direction {direction}");
        // X11 agrees, inside the border.
        let told = Instant::now() + Duration::from_secs(5);
        loop {
            fx.pump_until(Duration::from_millis(10), |_| false)?;
            let size = client.connection.get_geometry(window)?.reply()?;
            let at = client
                .connection
                .translate_coordinates(window, client.root, 0, 0)?
                .reply()?;
            let got = (
                i32::from(at.dst_x),
                i32::from(at.dst_y),
                u32::from(size.width),
                u32::from(size.height),
            );
            let want = (after.x + 2, after.y + 2, after.width - 4, after.height - 4);
            if got == want {
                break;
            }
            assert!(Instant::now() < told, "X11 says {got:?}, not {want:?}");
        }
    }
    Ok(())
}

/// An X11 program that grabs the pointer and confines it to its window gets that: `Xwayland`
/// asks for it with the Wayland protocol. Super frees the pointer all the same.
#[test]
fn an_x11_program_keeps_the_pointer_in_its_window() -> TestResult {
    use smithay::reexports::x11rb::protocol::xproto::{GrabMode, GrabStatus};
    if !x11_tools_available() {
        return Ok(());
    }
    let mut fx = Fixture::start("xwl-confine")?;
    let client = X11Client::connect(&fx.display)?;
    let window = client.open("trellis-floats", false)?;
    let frame = |s: &HeadlessWaylandServer| x11_window(s, "trellis-floats").map(|w| w.geometry);
    let drawn = fx.pump_until(Duration::from_secs(10), |s| {
        frame(s).is_some_and(|rect| empty_pixels_in(s, rect).is_ok_and(|n| n == 0))
    })?;
    assert!(drawn, "windows = {}", fx.windows_debug());
    let rect = frame(fx.server()?).ok_or("no window")?;
    let server = fx.server.as_mut().ok_or("fixture torn down")?;
    server.handle_pointer_absolute(f64::from(rect.x + 60), f64::from(rect.y + 60))?;
    let deadline = Instant::now() + Duration::from_secs(10);
    // Refused until the X server has seen the pointer enter.
    while !fx.server()?.state().pointer_is_held() {
        assert!(Instant::now() < deadline, "the pointer is never confined");
        let grab = client.connection.grab_pointer(
            false,
            window,
            EventMask::POINTER_MOTION,
            GrabMode::ASYNC,
            GrabMode::ASYNC,
            window,
            smithay::reexports::x11rb::NONE,
            smithay::reexports::x11rb::CURRENT_TIME,
        )?;
        let granted = grab.reply()?.status == GrabStatus::SUCCESS;
        fx.pump_until(Duration::from_millis(200), |s| {
            granted && s.state().pointer_is_held()
        })?;
    }
    let server = fx.server.as_mut().ok_or("fixture torn down")?;
    server.handle_pointer_delta(3000.0, 0.0)?;
    let (x, _) = server.state().pointer_position();
    let right = f64::from(rect.x) + f64::from(rect.width) - 2.0;
    assert!(x < right && x >= right - 1.0, "{x} is not at {right}");
    server.inject_evdev_key(125, true)?;
    server.inject_evdev_key(125, false)?;
    server.handle_pointer_delta(100.0, 0.0)?;
    let (x, _) = server.state().pointer_position();
    assert!(x > right, "Super did not free the pointer: {x}");
    Ok(())
}

/// evdev code of the letter A, and the X11 keycode it arrives as.
const KEY_A: (u32, u8) = (30, 38);

/// Gives window `class` the keyboard, types an A, and returns which windows of `client` got it
/// and which were told to take the focus themselves (`WM_TAKE_FOCUS`).
fn type_into(
    fx: &mut Fixture,
    client: &X11Client,
    class: &str,
) -> Result<(Vec<u32>, Vec<u32>), Box<dyn Error>> {
    let id = x11_window(fx.server()?, class).ok_or("no such window")?.id;
    let state = fx.server.as_mut().ok_or("torn down")?.state_mut();
    state.core.focus_window(Some(id));
    state.sync_keyboard_focus();
    let _ = fx.pump_until(Duration::from_millis(200), |_| false)?;
    for pressed in [true, false] {
        let server = fx.server.as_mut().ok_or("torn down")?;
        server.inject_evdev_key(KEY_A.0, pressed)?;
        let _ = fx.pump_until(Duration::from_millis(100), |_| false)?;
    }
    let (mut typed, mut told) = (Vec::new(), Vec::new());
    while let Some(event) = client.connection.poll_for_event()? {
        match event {
            Event::KeyPress(key) if key.detail == KEY_A.1 => typed.push(key.event),
            Event::ClientMessage(message) => told.push(message.window),
            _ => {}
        }
    }
    Ok((typed, told))
}

/// `Xwayland` has the keys as soon as its surface has the keyboard, but gives them only to the
/// window with the X11 input focus: a browser and a game could not be typed into.
#[test]
fn keys_reach_the_x11_window_with_the_focus() -> TestResult {
    if !x11_tools_available() {
        return Ok(());
    }
    let mut fx = Fixture::start("xwl-keys")?;
    let client = X11Client::connect(&fx.display)?;
    let mut ids = Vec::new();
    for class in ["trellis-one", "trellis-two", "trellis-asks"] {
        let id = client.open(class, false)?;
        let keys = ChangeWindowAttributesAux::new().event_mask(EventMask::KEY_PRESS);
        client.connection.change_window_attributes(id, &keys)?;
        client.connection.flush()?;
        let mapped = fx.pump_until(Duration::from_secs(10), |s| {
            x11_window(s, class).is_some_and(|w| s.state().window_shm_buffer(w.id).is_some())
        })?;
        assert!(mapped, "{class}: {}", fx.windows_debug());
        ids.push(id);
    }
    let [one, two, asks] = ids[..] else {
        return Err("three windows".into());
    };
    // This one takes the focus itself when told (as Wine's windows do): no input hint, but
    // the protocol.
    let atom = |name: &[u8]| -> Result<u32, Box<dyn Error>> {
        Ok(client.connection.intern_atom(false, name)?.reply()?.atom)
    };
    let (protocols, take) = (atom(b"WM_PROTOCOLS")?, atom(b"WM_TAKE_FOCUS")?);
    let set = |property: u32, kind: AtomEnum, data: &[u32]| {
        client
            .connection
            .change_property32(PropMode::REPLACE, asks, property, kind, data)
            .map(|_| ())
    };
    set(protocols, AtomEnum::ATOM, &[take])?;
    let input_hint = 1;
    set(
        AtomEnum::WM_HINTS.into(),
        AtomEnum::WM_HINTS,
        &[input_hint, 0, 0, 0, 0, 0, 0, 0, 0],
    )?;
    client.connection.flush()?;

    assert_eq!(
        type_into(&mut fx, &client, "trellis-one")?,
        (vec![one], vec![])
    );
    assert_eq!(
        type_into(&mut fx, &client, "trellis-two")?,
        (vec![two], vec![])
    );
    assert_eq!(
        type_into(&mut fx, &client, "trellis-asks")?,
        (vec![], vec![asks])
    );
    assert_eq!(
        type_into(&mut fx, &client, "trellis-one")?,
        (vec![one], vec![])
    );
    Ok(())
}

/// A menu of an X11 program is a window of its own that no window manager places
/// (override-redirect). When its program's windows go out of view for the desktop
/// (`Super+Ctrl+D`), it must not be left hanging there: not drawn, not under the pointer; and
/// it is there again when they come back.
#[test]
fn an_x11_menu_goes_out_of_view_with_the_windows_when_the_desktop_is_shown() -> TestResult {
    const ORANGE: u32 = 0x00ff_8800;
    if !x11_tools_available() {
        return Ok(());
    }
    let mut fx = Fixture::start("xwl-desktop")?;
    let client = X11Client::connect(&fx.display)?;
    let menu = client.connection.generate_id()?;
    let look = CreateWindowAux::new()
        .background_pixel(ORANGE)
        .override_redirect(1)
        .event_mask(EventMask::ENTER_WINDOW);
    client.connection.create_window(
        COPY_DEPTH_FROM_PARENT,
        menu,
        client.root,
        300,
        400,
        200,
        100,
        0,
        WindowClass::INPUT_OUTPUT,
        COPY_FROM_PARENT,
        &look,
    )?;
    client.connection.map_window(menu)?;
    client.connection.flush()?;

    let orange_at = |s: &HeadlessWaylandServer| {
        let (w, h) = s.state().output_size();
        let mut fb = Framebuffer::new(
            w,
            h,
            RgbaColor {
                r: 0,
                g: 0,
                b: 0,
                a: 255,
            },
        );
        s.state().composite_shm_windows_only(&mut fb);
        fb.get_pixel(400, 450)
            .is_some_and(|c| (c.r, c.g, c.b) == (0xff, 0x88, 0x00))
    };
    // Moves the pointer off the menu and onto it; `true` if the menu was told it came.
    let enters = |fx: &mut Fixture| -> Result<bool, Box<dyn Error>> {
        for at in [(1500.0, 900.0), (400.0, 450.0)] {
            let server = fx.server.as_mut().ok_or("torn down")?;
            server.handle_pointer_absolute(at.0, at.1)?;
            let _ = fx.pump_until(Duration::from_millis(200), |_| false)?;
        }
        let mut entered = false;
        while let Some(event) = client.connection.poll_for_event()? {
            entered |= matches!(event, Event::EnterNotify(enter) if enter.event == menu);
        }
        Ok(entered)
    };
    let press = |fx: &mut Fixture| -> TestResult {
        let server = fx.server.as_mut().ok_or("torn down")?;
        let _ = server.simulate_key(KeyModifiers::SUPER_CTRL, KeySymbol::Letter('d'))?;
        // The keys go up again: the next press is a new one.
        for code in [32, 29, 125] {
            server.inject_evdev_key(code, false)?;
        }
        Ok(())
    };

    let drawn = fx.pump_until(Duration::from_secs(10), orange_at)?;
    assert!(drawn, "the menu is not drawn; {}", fx.windows_debug());
    // Xwayland may take longer than one try on a busy machine.
    let mut entered = false;
    for _ in 0..10 {
        entered = entered || enters(&mut fx)?;
    }
    assert!(entered, "the menu does not get the pointer");

    press(&mut fx)?;
    assert!(fx.server()?.state().shown_desktop().hides_windows());
    let gone = fx.pump_until(Duration::from_secs(5), |s| !orange_at(s))?;
    assert!(gone, "the menu hangs over the desktop");
    assert!(!enters(&mut fx)?, "a menu out of view got the pointer");

    press(&mut fx)?;
    assert!(!fx.server()?.state().shown_desktop().hides_windows());
    let back = fx.pump_until(Duration::from_secs(5), orange_at)?;
    assert!(back, "the menu did not come back");
    assert!(enters(&mut fx)?, "the menu does not get the pointer again");
    Ok(())
}

/// Every submenu lies over the menu it belongs to. The one in front must be the newest, both to
/// the eye and to the pointer; or else the one its program raised last.
#[test]
fn a_submenu_of_an_x11_program_is_in_front_of_its_menu() -> TestResult {
    if !x11_tools_available() {
        return Ok(());
    }
    let mut fx = Fixture::start("xwl-submenu")?;
    let client = X11Client::connect(&fx.display)?;
    let mut menus = Vec::new();
    for step in 0..6_u8 {
        let id = client.connection.generate_id()?;
        let look = CreateWindowAux::new()
            .background_pixel(u32::from(step) * 40 + 20)
            .override_redirect(1)
            .event_mask(EventMask::ENTER_WINDOW);
        client.connection.create_window(
            COPY_DEPTH_FROM_PARENT,
            id,
            client.root,
            300 + i16::from(step) * 10,
            400,
            200,
            100,
            0,
            WindowClass::INPUT_OUTPUT,
            COPY_FROM_PARENT,
            &look,
        )?;
        menus.push((id, step * 40 + 20));
    }
    // Not in the order they were made in, as in a program that keeps its menus.
    menus.reverse();
    let shown = |s: &HeadlessWaylandServer| {
        let (w, h) = s.state().output_size();
        let black = RgbaColor {
            r: 0,
            g: 0,
            b: 0,
            a: 255,
        };
        let mut fb = Framebuffer::new(w, h, black);
        s.state().composite_shm_windows_only(&mut fb);
        fb.get_pixel(400, 450).map(|c| c.b)
    };
    let check = |fx: &mut Fixture, (id, blue): (u32, u8), when: &str| -> TestResult {
        client.connection.flush()?;
        let seen = fx.pump_until(Duration::from_secs(10), |s| shown(s) == Some(blue))?;
        assert!(
            seen,
            "{when}: {:?} is in front, not {blue}",
            shown(fx.server()?)
        );
        for at in [(1500.0, 900.0), (400.0, 450.0)] {
            let server = fx.server.as_mut().ok_or("torn down")?;
            server.handle_pointer_absolute(at.0, at.1)?;
            let _ = fx.pump_until(Duration::from_millis(200), |_| false)?;
        }
        let mut entered = Vec::new();
        while let Some(event) = client.connection.poll_for_event()? {
            if let Event::EnterNotify(enter) = event {
                entered.push(enter.event);
            }
        }
        assert_eq!(entered.last(), Some(&id), "{when}: the pointer");
        Ok(())
    };
    let raise = ConfigureWindowAux::new().stack_mode(StackMode::ABOVE);
    for &(id, blue) in &menus {
        client.connection.configure_window(id, &raise)?;
        client.connection.map_window(id)?;
        check(&mut fx, (id, blue), "opened")?;
    }
    let [first, .., before, last] = *menus else {
        return Err("six menus".into());
    };
    client.connection.unmap_window(last.0)?;
    check(&mut fx, before, "the last one closed")?;
    client.connection.configure_window(first.0, &raise)?;
    check(&mut fx, first, "the first one raised")
}
