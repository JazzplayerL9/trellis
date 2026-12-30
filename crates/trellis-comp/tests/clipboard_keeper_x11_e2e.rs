//! The clipboard keeper with X11 programs, through a private `Xwayland`.
//!
//! What must hold: what an X11 program copied can be pasted by X11 and Wayland programs after
//! it closed, and what a Wayland program copied can be pasted by an X11 program after it
//! closed. Uses `xclip`, `wl-copy` and `wl-paste`; without them, `Xwayland` or `xmessage`
//! the test passes without checking anything, like the other X11 tests.

use std::error::Error;
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use trellis_comp::{HeadlessWaylandServer, XWaylandRuntime};
use trellis_proto::TrellisConfig;

type TestResult = Result<(), Box<dyn Error>>;

const DISPLAY: &str = "wl-cx";

fn binary_available(name: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|paths| {
        std::env::split_paths(&paths).any(|dir| Path::new(&dir).join(name).is_file())
    })
}

struct Fixture {
    dir: PathBuf,
    server: HeadlessWaylandServer,
    xwl: XWaylandRuntime,
    x_display: String,
    probe: Child,
    stop: Arc<AtomicBool>,
    keeper: Option<std::thread::JoinHandle<()>>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(keeper) = self.keeper.take() {
            let _ = keeper.join();
        }
        let _ = self.probe.kill();
        let _ = self.probe.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl Fixture {
    fn start() -> Result<Self, Box<dyn Error>> {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let dir =
            std::env::temp_dir().join(format!("trellis-wl-cx-{}-{nanos}", std::process::id()));
        let mut server =
            HeadlessWaylandServer::bind_in_dir(&dir, DISPLAY, TrellisConfig::default(), 1280, 720)?;
        let (compositors_end, keepers_end) = trellis_comp::clipboard_process::keeper_channel()?;
        server.enable_clipboard_keeper(compositors_end);
        let mut xwl = server.enable_xwayland(false).ok_or("no Xwayland")?;
        let x_display = server
            .wait_xwayland_ready(&mut xwl, Duration::from_secs(10))
            .ok_or("Xwayland never became ready")?;
        // An X11 window with the keyboard: X11 programs may paste only then.
        let probe = Command::new("xmessage")
            .args(["-name", "trellis-clip-probe", "clipboard keeper e2e"])
            .env("DISPLAY", &x_display)
            .env_remove("WAYLAND_DISPLAY")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        let stop = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&stop);
        let keeper = std::thread::spawn(move || {
            let channel = trellis_clip::channel::Channel::new(keepers_end);
            let _ = trellis_clip::run_handed_over(&channel, &flag);
        });
        let mut fixture = Self {
            dir,
            server,
            xwl,
            x_display,
            probe,
            stop,
            keeper: Some(keeper),
        };
        let ready = fixture.pump(Duration::from_secs(10), |server| {
            server.clipboard_keeper_connected() && !server.wm_state().windows.is_empty()
        })?;
        if !ready {
            return Err("the keeper or the X11 window never came".into());
        }
        Ok(fixture)
    }

    fn pump(
        &mut self,
        at_most: Duration,
        done: impl Fn(&HeadlessWaylandServer) -> bool,
    ) -> Result<bool, Box<dyn Error>> {
        let deadline = Instant::now() + at_most;
        while Instant::now() < deadline {
            self.server.pump_once()?;
            self.server.pump_xwayland(&mut self.xwl)?;
            self.server.send_frame_callbacks()?;
            if done(&self.server) {
                return Ok(true);
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        Ok(false)
    }

    fn wait(&mut self, time: Duration) -> TestResult {
        let _ = self.pump(time, |_| false)?;
        Ok(())
    }

    /// Runs `command` to its end while the desktop works, and returns what it printed.
    fn output(&mut self, command: &mut Command) -> Result<String, Box<dyn Error>> {
        let mut child = command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(status) = child.try_wait()? {
                let (mut out, mut err) = (String::new(), String::new());
                if let Some(mut stdout) = child.stdout.take() {
                    let _ = stdout.read_to_string(&mut out);
                }
                if let Some(mut stderr) = child.stderr.take() {
                    let _ = stderr.read_to_string(&mut err);
                }
                return if status.success() {
                    Ok(out)
                } else {
                    Err(format!("paste failed ({status}): {err}").into())
                };
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                return Err("a paste never ended".into());
            }
            self.wait(Duration::from_millis(5))?;
        }
    }

    fn x11_paste(&mut self) -> Result<String, Box<dyn Error>> {
        let mut command = Command::new("xclip");
        command
            .args(["-selection", "clipboard", "-out"])
            .env("DISPLAY", &self.x_display)
            .env_remove("WAYLAND_DISPLAY");
        self.output(&mut command)
    }

    fn wayland_paste(&mut self) -> Result<String, Box<dyn Error>> {
        let mut command = Command::new("wl-paste");
        command
            .arg("--no-newline")
            .env("XDG_RUNTIME_DIR", &self.dir)
            .env("WAYLAND_DISPLAY", DISPLAY)
            .env_remove("DISPLAY");
        self.output(&mut command)
    }

    /// Lets `copier` copy `text`, gives the keeper time to read it, and ends the program.
    fn copy_then_close(&mut self, copier: &mut Command, text: &str) -> TestResult {
        let mut child = copier
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        if let Some(mut stdin) = child.stdin.take() {
            stdin.write_all(text.as_bytes())?;
        }
        self.wait(Duration::from_millis(1500))?;
        child.kill()?;
        let _ = child.wait();
        // The clipboard goes empty and the keeper takes over.
        self.wait(Duration::from_millis(1000))
    }
}

#[test]
fn copies_stay_when_their_program_closes_from_and_to_x11() -> TestResult {
    if !["Xwayland", "xmessage", "xclip", "wl-copy", "wl-paste"]
        .into_iter()
        .all(binary_available)
    {
        return Ok(());
    }
    let mut fx = Fixture::start()?;

    // An X11 program copies and closes.
    let mut xclip = Command::new("xclip");
    xclip
        .args(["-selection", "clipboard", "-in", "-quiet"])
        .env("DISPLAY", &fx.x_display)
        .env_remove("WAYLAND_DISPLAY");
    fx.copy_then_close(&mut xclip, "from-x11")?;
    assert_eq!(
        fx.x11_paste()?,
        "from-x11",
        "X11 to X11, after the program closed"
    );
    assert_eq!(
        fx.wayland_paste()?,
        "from-x11",
        "X11 to Wayland, after the program closed"
    );

    // A Wayland program copies and closes.
    let mut wl_copy = Command::new("wl-copy");
    wl_copy
        .args(["--foreground", "--type", "text/plain;charset=utf-8"])
        .env("XDG_RUNTIME_DIR", &fx.dir)
        .env("WAYLAND_DISPLAY", DISPLAY)
        .env_remove("DISPLAY");
    fx.copy_then_close(&mut wl_copy, "from-wayland")?;
    assert_eq!(
        fx.x11_paste()?,
        "from-wayland",
        "Wayland to X11, after the program closed"
    );
    assert_eq!(
        fx.wayland_paste()?,
        "from-wayland",
        "Wayland to Wayland, after it closed"
    );
    Ok(())
}
