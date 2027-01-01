//! `trellis-comp --session`: keeps the Wayland socket alive across compositor reloads.
//!
//! # Why
//! When a compositor process exits, its listening socket normally disappears with it, so even
//! clients that *can* reconnect (Qt6 with `QT_WAYLAND_RECONNECT=1`) have nothing to reconnect
//! to. This wrapper binds `$XDG_RUNTIME_DIR/<display>` (plus the conventional `<display>.lock`)
//! exactly once and hands the open listener to each `trellis-comp --drm` child via
//! `--wayland-fd`. A live reload (child exit code `42`) starts a fresh child on the *same*
//! socket: connections queued during the gap are accepted by the new compositor, and
//! reconnect-capable clients survive the reload outright.
//!
//! # Research (Rule #5)
//! Same idea as `KWin`'s `kwin_wayland_wrapper` and the standalone `wl-restart`; both are GPL,
//! so this is an independent MIT implementation from their documented behavior only.
//!
//! The wrapper also starts the clipboard keeper and holds the channel to it
//! ([`crate::clipboard_process`]), handed to each child via `--clip-fd`, so that what was copied
//! survives a reload too.
//!
//! # Invariants
//! - The child marks the inherited fd close-on-exec immediately ([`adopt_inherited_listener`],
//!   [`adopt_inherited_socket`]) so apps it launches never hold the compositor socket or the
//!   keeper's channel.
//! - Only the wrapper deletes the socket file (children never do).
//! - After a crash (any exit code other than `0`/`42`) of a compositor that had been ready,
//!   another one is started, locked if the screen was locked; see [`crate::crash_recovery`] for
//!   the rules and the limit. Rapid repeated reloads are capped so a broken upgrade cannot
//!   spin forever. One that hangs is ended, which is a crash too ([`crate::hang_watch`]).
//!
//! # Autostart
//! Being the one process that outlives every reload, the wrapper also owns session autostart
//! ([`crate::autostart`]): once per login it plans XDG autostart, `[[autostart]]` and the
//! polkit agent, starts them when the first compositor is ready, and after each reload
//! restarts only the apps that died with the old compositor. "Ready" is the
//! [`ReadyMarker`] the `--drm` child writes once its event loop is about to run (with the
//! `XWayland` `DISPLAY`, if up); after [`READY_TIMEOUT`] without one the wrapper starts apps
//! anyway. On a cold login `XWayland` is often still starting at that point: the marker then
//! says so, and the wrapper gives it up to [`X11_GRACE`] more, because an X11-only app
//! started without `DISPLAY` just exits. The child rewrites the marker when `DISPLAY` is
//! known.
//!
//! When the session ends (a logout, too many reloads or crashes, or `SIGTERM`,
//! `SIGINT` or `SIGHUP` to the wrapper) the apps it started are stopped.

use std::fs::File;
use std::io::Write as _;
use std::os::fd::{AsFd as _, AsRawFd as _, BorrowedFd, FromRawFd as _, OwnedFd};
use std::os::unix::fs::OpenOptionsExt as _;
use std::os::unix::net::UnixListener;
use std::os::unix::process::ExitStatusExt as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use smithay::reexports::rustix;
use tracing::{info, warn};

use crate::autostart::live::LiveAutostart;
use crate::clipboard_process::{KEEPER_BINARY, KeeperProcess};
use crate::crash_recovery::{Crashes, GuardWatch, Reason, TakeOver, guard_channel};
use crate::hang_watch::HangWatch;
use crate::reload::EXIT_CODE_RELOAD;

/// At most this many reloads within [`RELOAD_BURST_WINDOW`] before the wrapper gives up.
pub const MAX_RELOADS_PER_WINDOW: usize = 5;
/// Window for [`MAX_RELOADS_PER_WINDOW`].
pub const RELOAD_BURST_WINDOW: Duration = Duration::from_secs(30);

/// How long the wrapper waits for a new compositor's [`ReadyMarker`] before starting
/// autostart apps anyway.
pub const READY_TIMEOUT: Duration = Duration::from_secs(20);

/// How long autostart waits, after the compositor is ready, for an `XWayland` that is still
/// starting.
pub const X11_GRACE: Duration = Duration::from_secs(15);

/// How often the wrapper checks on the compositor child and reaps autostart apps.
const POLL_INTERVAL: Duration = Duration::from_millis(200);

/// Written by `trellis-comp --drm` to `<runtime>/trellis/compositor-ready.json` once it is
/// about to serve clients; read by the wrapper to start (or reconcile) autostart apps.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ReadyMarker {
    /// PID of the compositor that wrote it (a stale marker from an older child never counts).
    pub pid: u32,
    /// The `XWayland` `DISPLAY` (e.g. `":0"`), if `XWayland` was ready.
    pub x11_display: Option<String>,
    /// Whether `XWayland` is still starting; the marker is then written again once its
    /// `DISPLAY` is known. (Absent in markers from older versions.)
    #[serde(default)]
    pub x11_pending: bool,
    /// Whether it promises signs of life ([`crate::hang_watch`]). (Absent in markers from older
    /// versions, which send none.)
    #[serde(default)]
    pub signs: bool,
}

/// Where the [`ReadyMarker`] lives.
#[must_use]
pub fn ready_marker_path(runtime_dir: &Path) -> PathBuf {
    runtime_dir.join("trellis").join("compositor-ready.json")
}

/// Writes this process's [`ReadyMarker`] (atomically, mode `0600`, in the private
/// `<runtime>/trellis` directory). Only the live `--drm` compositor calls this.
///
/// # Errors
/// Returns the I/O error if the directory is not private or the file cannot be written.
pub fn write_ready_marker(
    runtime_dir: &Path,
    x11_display: Option<&str>,
    x11_pending: bool,
) -> std::io::Result<()> {
    let path = ready_marker_path(runtime_dir);
    if let Some(parent) = path.parent() {
        trellis_proto::runtime_paths::ensure_private_dir(parent)?;
    }
    let marker = ReadyMarker {
        pid: std::process::id(),
        x11_display: x11_display.map(ToOwned::to_owned),
        x11_pending,
        signs: true,
    };
    let json = serde_json::to_vec(&marker).map_err(std::io::Error::other)?;
    let tmp = path.with_extension(format!("tmp.{}", marker.pid));
    {
        let mut file = File::options()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp)?;
        file.write_all(&json)?;
    }
    std::fs::rename(&tmp, &path)
}

/// Reads the [`ReadyMarker`] at `path` if it was written by `expected_pid` (bounded read;
/// anything malformed, oversized or from another PID is `None`).
#[must_use]
pub fn read_ready_marker(path: &Path, expected_pid: u32) -> Option<ReadyMarker> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > 4096 {
        return None;
    }
    let marker: ReadyMarker = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
    (marker.pid == expected_pid).then_some(marker)
}

/// Errors from the session wrapper.
#[derive(Debug, thiserror::Error)]
pub enum SessionWrapperError {
    /// Socket, lock-file, or process I/O failed.
    #[error("{context}: {source}")]
    Io {
        /// What was being attempted.
        context: String,
        /// Underlying error.
        source: std::io::Error,
    },
    /// Another compositor already owns `<display>.lock`.
    #[error("Wayland display {0} is already in use (lock held)")]
    DisplayInUse(String),
    /// The inherited `--wayland-fd` or `--clip-fd` is not a socket.
    #[error("the inherited descriptor {0} is not a socket")]
    NotASocket(i32),
}

fn io_err(context: impl Into<String>) -> impl FnOnce(std::io::Error) -> SessionWrapperError {
    let context = context.into();
    move |source| SessionWrapperError::Io { context, source }
}

/// Takes ownership of the socket passed by the wrapper as `fd`, marking it close-on-exec so it
/// is never leaked into applications this compositor spawns.
///
/// # Errors
/// Returns [`SessionWrapperError::NotASocket`] if `fd` is not an open socket.
pub fn adopt_inherited_socket(fd: i32) -> Result<OwnedFd, SessionWrapperError> {
    if fd < 3 {
        // Never adopt stdin/stdout/stderr.
        return Err(SessionWrapperError::NotASocket(fd));
    }
    // SAFETY: `--wayland-fd` and `--clip-fd` are only passed by `trellis-comp --session` (our
    // parent), which cleared CLOEXEC on exactly these descriptors for us to own. This is called
    // once for each at startup, before any other code could open or close descriptors, so
    // nothing else in this process owns `fd`. If the number is bogus, `fstat` below fails and
    // dropping the `OwnedFd` just closes a descriptor no one is using.
    let owned = unsafe { OwnedFd::from_raw_fd(fd) };
    let stat = rustix::fs::fstat(&owned).map_err(|_| SessionWrapperError::NotASocket(fd))?;
    if rustix::fs::FileType::from_raw_mode(stat.st_mode) != rustix::fs::FileType::Socket {
        return Err(SessionWrapperError::NotASocket(fd));
    }
    rustix::io::fcntl_setfd(&owned, rustix::io::FdFlags::CLOEXEC)
        .map_err(|e| io_err("set CLOEXEC on inherited socket")(e.into()))?;
    Ok(owned)
}

/// [`adopt_inherited_socket`] for the listening Wayland socket.
///
/// # Errors
/// As [`adopt_inherited_socket`], or if the socket cannot be made non-blocking.
pub fn adopt_inherited_listener(fd: i32) -> Result<UnixListener, SessionWrapperError> {
    let listener = UnixListener::from(adopt_inherited_socket(fd)?);
    listener
        .set_nonblocking(true)
        .map_err(io_err("set inherited socket non-blocking"))?;
    Ok(listener)
}

/// Owns the bound socket + lock for the lifetime of the session and removes both on drop.
struct BoundDisplay {
    listener: UnixListener,
    socket_path: PathBuf,
    lock_path: PathBuf,
    _lock: File,
}

impl Drop for BoundDisplay {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.socket_path);
        let _ = std::fs::remove_file(&self.lock_path);
    }
}

fn bind_display(runtime_dir: &Path, display: &str) -> Result<BoundDisplay, SessionWrapperError> {
    if display.is_empty() || display.contains('/') {
        return Err(SessionWrapperError::Io {
            context: format!("invalid Wayland display name {display:?}"),
            source: std::io::Error::from(std::io::ErrorKind::InvalidInput),
        });
    }
    trellis_proto::runtime_paths::ensure_private_dir(runtime_dir)
        .map_err(io_err(format!("runtime dir {}", runtime_dir.display())))?;
    let socket_path = runtime_dir.join(display);
    let lock_path = runtime_dir.join(format!("{display}.lock"));
    let lock = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&lock_path)
        .map_err(io_err(format!("open {}", lock_path.display())))?;
    if lock.try_lock().is_err() {
        return Err(SessionWrapperError::DisplayInUse(display.to_owned()));
    }
    // We hold the lock, so any existing socket file is stale.
    let _ = std::fs::remove_file(&socket_path);
    // Bound close-on-exec (Rust's default): only [`spawn_compositor`] lets it through, so the
    // autostart apps the wrapper starts never inherit the compositor socket.
    let listener = UnixListener::bind(&socket_path)
        .map_err(io_err(format!("bind {}", socket_path.display())))?;
    Ok(BoundDisplay {
        listener,
        socket_path,
        lock_path,
        _lock: lock,
    })
}

/// Restarts the shell-side user services after a live reload (best effort, non-blocking).
fn restart_user_services() {
    let _ = Command::new("systemctl")
        .args(["--user", "daemon-reload"])
        .status();
    let _ = Command::new("systemctl")
        .args([
            "--user",
            "restart",
            "--no-block",
            "trellis-supervisor.service",
            "trellis-shell.service",
        ])
        .status();
}

/// Path of the `trellis-comp` binary to run for each child.
///
/// After a package upgrade replaces the binary, Linux reports our own executable as
/// `/usr/bin/trellis-comp (deleted)`; strip that so a reload launches the *new* binary at the
/// same path (the point of reloading).
fn child_executable() -> Result<PathBuf, SessionWrapperError> {
    let exe = std::env::current_exe().map_err(io_err("locate trellis-comp executable"))?;
    Ok(strip_deleted_suffix(&exe))
}

fn strip_deleted_suffix(exe: &Path) -> PathBuf {
    exe.to_str()
        .and_then(|s| s.strip_suffix(" (deleted)"))
        .map_or_else(|| exe.to_path_buf(), PathBuf::from)
}

/// The session's apps and the clipboard keeper, which runs from before the first compositor to
/// the end of the session.
struct LiveSession {
    autostart: LiveAutostart,
    keeper: Option<KeeperProcess>,
}

impl SessionApps for LiveSession {
    fn compositor_ready(&mut self, x11_display: Option<&str>) {
        self.autostart.compositor_ready(x11_display);
    }
    fn display_ready(&mut self, x11_display: &str) {
        self.autostart.display_ready(x11_display);
    }
    fn tick(&mut self) {
        if let Some(keeper) = &mut self.keeper {
            keeper.poll(Instant::now());
        }
    }
    fn poll(&mut self) {
        self.autostart.poll();
    }
    fn compositor_exited(&mut self, took: Duration) {
        self.autostart.compositor_exited(took);
    }
    fn session_ended(&mut self) {
        self.keeper = None;
        self.autostart.session_ended();
    }
}

/// Runs the bare-metal session: binds the display socket once, then runs
/// `trellis-comp --drm --wayland-fd <fd> --clip-fd <fd> --guard-fd <fd>` children, restarting on
/// exit code `42` and after a crash.
///
/// `extra_child_args` are appended to each child invocation (e.g. `--scale 2`). Returns the
/// final child exit code (`0` for a clean logout).
///
/// # Errors
/// Returns [`SessionWrapperError`] if the socket cannot be bound or a child cannot be spawned.
pub fn run_session(
    runtime_dir: &Path,
    display: &str,
    extra_child_args: &[String],
) -> Result<i32, SessionWrapperError> {
    let bound = bind_display(runtime_dir, display)?;
    let exe = child_executable()?;
    info!(socket = %bound.socket_path.display(), "trellis session wrapper holding Wayland socket");

    let config = crate::runtime_config::load_config_or_default(
        crate::runtime_config::default_user_config_path().as_deref(),
    );
    // Without a keeper the clipboard works as on any desktop, so this never stops a session.
    let keeper = KeeperProcess::new(exe.with_file_name(KEEPER_BINARY))
        .map_err(|err| warn!(error = %err, "no clipboard keeper"))
        .ok();
    let (keeper, channel) = with_channel(keeper, |keeper| {
        keeper.compositors_end().try_clone_to_owned()
    });
    let mut session = LiveSession {
        autostart: LiveAutostart::new(runtime_dir, display, &config),
        keeper,
    };
    let marker = ready_marker_path(runtime_dir);

    let mut spawn = |extras: Extras| {
        let channel = channel.as_ref();
        spawn_drm(
            &exe,
            display,
            &bound.listener,
            channel,
            extras,
            extra_child_args,
        )
    };
    drive_session(
        &mut spawn,
        &marker,
        &mut session,
        &mut restart_user_services,
        &termination_flag(),
    )
}

/// Pairs `keeper` with the end of its channel for the compositors. Without that end the keeper
/// is of no use, so both are given up, with a warning; the session goes on.
fn with_channel<K>(
    keeper: Option<K>,
    channel: impl FnOnce(&K) -> std::io::Result<OwnedFd>,
) -> (Option<K>, Option<OwnedFd>) {
    let Some(keeper) = keeper else {
        return (None, None);
    };
    match channel(&keeper) {
        Ok(channel) => (Some(keeper), Some(channel)),
        Err(err) => {
            warn!(error = %err, "no channel to the clipboard keeper; going on without it");
            (None, None)
        }
    }
}

/// What a compositor is given besides the Wayland socket.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Extras {
    /// The channels, and what to take over.
    Offered(Option<TakeOver>),
    /// Nothing: it did not understand the arguments.
    Withheld,
}

/// A compositor that was started.
struct Started {
    child: Child,
    /// Whether it was given more than the Wayland socket.
    has_extras: bool,
    /// Tells what guards the user. Without it a crash ends the session.
    guards: Option<GuardWatch>,
    /// Ends it if it hangs.
    hang: HangWatch,
}

/// Exit code of a program that does not understand its arguments (`clap`'s).
const EXIT_USAGE: i32 = 2;

/// Starts `exe` as the compositor on `listener`, with the `keeper`'s channel if there is one.
/// What is not handed over stays close-on-exec.
fn spawn_drm(
    exe: &Path,
    display: &str,
    listener: &UnixListener,
    keeper: Option<&OwnedFd>,
    extras: Extras,
    extra_args: &[String],
) -> Result<Started, SessionWrapperError> {
    let mut command = Command::new(exe);
    command
        .args(["--drm", "--wayland-display", display, "--wayland-fd"])
        .arg(listener.as_raw_fd().to_string())
        .args(extra_args);
    let mut sockets = vec![listener.as_fd()];
    let (keeper, guards) = match extras {
        Extras::Offered(_) => (
            keeper,
            guard_channel()
                .map_err(|err| warn!(error = %err, "a crash will end this session"))
                .ok(),
        ),
        Extras::Withheld => (None, None),
    };
    if let Some(channel) = keeper {
        command.args(["--clip-fd", &channel.as_raw_fd().to_string()]);
        sockets.push(channel.as_fd());
    }
    if let Some((channel, _)) = &guards {
        command.args(["--guard-fd", &channel.as_raw_fd().to_string()]);
        sockets.push(channel.as_fd());
    }
    if let Extras::Offered(Some(over)) = extras {
        command.arg(format!("--take-over={over}"));
    }
    let child = spawn_compositor(&mut command, &sockets)?;
    drop(sockets);
    Ok(Started {
        child,
        has_extras: extras != Extras::Withheld,
        // The compositor's end is closed here, or its death would not show.
        guards: guards.map(|(_, watch)| watch),
        hang: HangWatch::default(),
    })
}

/// The apps that belong to the session, as the wrapper sees them (live:
/// [`LiveAutostart`]; tests: a recorder).
pub trait SessionApps {
    /// A compositor is ready (`x11_display` once `XWayland` is up): start or reconcile apps.
    fn compositor_ready(&mut self, x11_display: Option<&str>);
    /// `XWayland` came up only after [`Self::compositor_ready`]: later starts get `DISPLAY`.
    fn display_ready(&mut self, x11_display: &str);
    /// Called periodically while the compositor runs, from its start on.
    fn tick(&mut self) {}
    /// Called periodically while the compositor runs, once it is ready.
    fn poll(&mut self);
    /// The compositor exited for a reload, `took` after it had agreed to it.
    fn compositor_exited(&mut self, took: Duration);
    /// The session is over: stop the apps.
    fn session_ended(&mut self);
}

/// Exit code reported when a signal ended the session (128 + `SIGTERM`).
const EXIT_TERMINATED: i32 = 143;

/// A flag that `SIGTERM`, `SIGINT` or `SIGHUP` to this process sets from now on, instead of
/// killing it outright, so the session can still be ended properly. Outside a Tokio runtime
/// the signals keep their default effect.
fn termination_flag() -> Arc<AtomicBool> {
    use tokio::signal::unix::{SignalKind, signal};
    let flag = Arc::new(AtomicBool::new(false));
    let Ok(runtime) = tokio::runtime::Handle::try_current() else {
        return flag;
    };
    for kind in [
        SignalKind::terminate(),
        SignalKind::interrupt(),
        SignalKind::hangup(),
    ] {
        match signal(kind) {
            Ok(mut stream) => {
                let flag = Arc::clone(&flag);
                runtime.spawn(async move {
                    let _ = stream.recv().await;
                    flag.store(true, Ordering::Release);
                });
            }
            Err(err) => warn!(?kind, error = %err, "cannot watch for a termination signal"),
        }
    }
    flag
}

/// Runs compositors from `spawn` until the session ends, then stops `apps` (however it ends).
fn drive_session(
    spawn: &mut dyn FnMut(Extras) -> Result<Started, SessionWrapperError>,
    marker: &Path,
    apps: &mut dyn SessionApps,
    on_reload: &mut dyn FnMut(),
    terminate: &AtomicBool,
) -> Result<i32, SessionWrapperError> {
    let outcome = run_compositors(spawn, marker, apps, on_reload, terminate);
    apps.session_ended();
    outcome
}

/// The loop over reloads and crashes; returns the session's exit code.
fn run_compositors(
    spawn: &mut dyn FnMut(Extras) -> Result<Started, SessionWrapperError>,
    marker: &Path,
    apps: &mut dyn SessionApps,
    on_reload: &mut dyn FnMut(),
    terminate: &AtomicBool,
) -> Result<i32, SessionWrapperError> {
    let mut reloads: Vec<Instant> = Vec::new();
    let mut crashes = Crashes::default();
    let mut next = None;
    loop {
        let _ = std::fs::remove_file(marker);
        let over: Option<TakeOver> = next.take();
        let mut started = spawn(Extras::Offered(over))?;
        let mut ended = supervise_child(&mut started, marker, apps, terminate)?;
        // One that does not understand what it must take over could start unlocked, so the
        // session ends. A blackout is in the checkpoint of a reload too.
        let may_ignore =
            over.is_none_or(|over| over.reason == Reason::Reload && !over.guards.locked);
        if ended.code == EXIT_USAGE && started.has_extras && !ended.was_ready && may_ignore {
            // An older trellis-comp, after going back to an older package.
            warn!("trellis-comp does not know all arguments; starting it with the socket only");
            started = spawn(Extras::Withheld)?;
            ended = supervise_child(&mut started, marker, apps, terminate)?;
        }
        let code = ended.code;
        let guards = started.guards.as_mut().map(GuardWatch::latest);
        if code != i32::from(EXIT_CODE_RELOAD) {
            next = guards
                .filter(|_| code != 0 && !ended.asked && ended.was_ready)
                .and_then(|guards| {
                    let reason = crashes.note(Instant::now())?;
                    Some(TakeOver { reason, guards })
                });
            let Some(over) = next else {
                info!(code, "trellis-comp exited; ending session");
                return Ok(code);
            };
            warn!(code, %over, "trellis-comp crashed; starting it again");
            apps.compositor_exited(Duration::ZERO);
            on_reload();
            continue;
        }
        // Also if nothing guards the user: a lock may have been asked for since.
        next = guards.map(|guards| TakeOver {
            reason: Reason::Reload,
            guards,
        });
        // The marker is in the same folder as the answer to `trellis-reload`.
        let folder = marker.parent().unwrap_or(marker);
        apps.compositor_exited(crate::reload_guard::reloading_for(folder));
        let now = Instant::now();
        reloads.retain(|t| now.duration_since(*t) < RELOAD_BURST_WINDOW);
        reloads.push(now);
        if reloads.len() > MAX_RELOADS_PER_WINDOW {
            warn!("too many reloads in a short time; ending session to avoid a restart loop");
            return Ok(1);
        }
        info!("live reload: restarting trellis-comp on the same Wayland socket");
        on_reload();
    }
}

/// Spawns `command` with `sockets` inheritable for exactly that spawn: close-on-exec is
/// cleared just before and set again right after, so no other child (autostart apps, the
/// clipboard keeper) gets them. The wrapper spawns from one thread only, so nothing else can
/// spawn in between.
fn spawn_compositor(
    command: &mut Command,
    sockets: &[BorrowedFd<'_>],
) -> Result<Child, SessionWrapperError> {
    let set_all = |flags: rustix::io::FdFlags, context: &str| {
        // Every one is tried, whatever becomes of the others.
        sockets
            .iter()
            .map(|socket| rustix::io::fcntl_setfd(socket, flags))
            .fold(Ok(()), Result::and)
            .map_err(|e| io_err(context)(e.into()))
    };
    let spawned = set_all(
        rustix::io::FdFlags::empty(),
        "clear CLOEXEC on the inherited sockets",
    )
    .and_then(|()| command.spawn().map_err(io_err("run trellis-comp --drm")));
    set_all(
        rustix::io::FdFlags::CLOEXEC,
        "restore CLOEXEC on the inherited sockets",
    )?;
    spawned
}

/// Decides when autostart begins for one compositor, from its [`ReadyMarker`].
struct ReadyWatch {
    /// When to stop waiting for a marker.
    deadline: Instant,
    /// When to stop waiting for `DISPLAY` (set by the first marker without one).
    x11_deadline: Option<Instant>,
    /// Whether apps have been told the compositor is ready.
    started: bool,
    /// Whether the marker has nothing more to say.
    settled: bool,
    /// Whether the compositor promises signs of life.
    signs: bool,
}

impl ReadyWatch {
    fn new(now: Instant) -> Self {
        Self {
            deadline: now + READY_TIMEOUT,
            x11_deadline: None,
            started: false,
            settled: false,
            signs: false,
        }
    }

    /// Looks at the marker (`read` is not called once it is settled) and informs `apps`.
    fn check(
        &mut self,
        read: &dyn Fn() -> Option<ReadyMarker>,
        apps: &mut dyn SessionApps,
        now: Instant,
    ) {
        let found = if self.settled { None } else { read() };
        self.signs |= found.as_ref().is_some_and(|marker| marker.signs);
        match found {
            Some(ReadyMarker {
                x11_display: Some(display),
                ..
            }) => {
                self.settled = true;
                if self.started {
                    apps.display_ready(&display);
                } else {
                    self.start(apps, Some(&display));
                }
            }
            Some(marker) => {
                self.settled = !marker.x11_pending;
                let x11_deadline = *self.x11_deadline.get_or_insert(now + X11_GRACE);
                if !self.started && (self.settled || now >= x11_deadline) {
                    if !self.settled {
                        warn!("XWayland is not up yet; starting autostart apps without DISPLAY");
                    }
                    self.start(apps, None);
                }
            }
            None if !self.started && now >= self.deadline => {
                warn!("compositor did not report ready in time; starting autostart apps anyway");
                self.start(apps, None);
            }
            None => {}
        }
    }

    fn start(&mut self, apps: &mut dyn SessionApps, display: Option<&str>) {
        self.started = true;
        apps.compositor_ready(display);
    }
}

/// How a compositor ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Ended {
    /// Its exit code; 1 if a signal ended it.
    code: i32,
    /// Whether it, or the session, was asked to end.
    asked: bool,
    /// Whether it had been ready.
    was_ready: bool,
}

impl Ended {
    fn new(status: ExitStatus, was_ready: bool) -> Self {
        const HANGUP: i32 = 1;
        const INTERRUPT: i32 = 2;
        const TERMINATE: i32 = 15;
        Self {
            code: status.code().unwrap_or(1),
            asked: matches!(status.signal(), Some(HANGUP | INTERRUPT | TERMINATE)),
            was_ready,
        }
    }
}

/// Waits for the compositor `started` to exit, returning how it ended, while starting or
/// reconciling autostart once it reports ready (see [`ReadyWatch`]) and polling the apps in
/// between. If `terminate` becomes set, ends the child and returns [`EXIT_TERMINATED`].
fn supervise_child(
    started: &mut Started,
    marker: &Path,
    apps: &mut dyn SessionApps,
    terminate: &AtomicBool,
) -> Result<Ended, SessionWrapperError> {
    let mut watch = ReadyWatch::new(Instant::now());
    let mut given_up = false;
    let Started {
        child,
        guards,
        hang,
        ..
    } = started;
    let pid = child.id();
    loop {
        if let Some(guards) = guards {
            let _ = guards.latest();
            let heard = guards.take_heard();
            if watch.signs && hang.look(heard, Instant::now()) && !given_up {
                warn!("trellis-comp hangs; ending it");
                // Its end is then a crash like any other.
                given_up = child.kill().is_ok();
            }
        }
        if terminate.load(Ordering::Acquire) {
            info!("asked to terminate; ending session");
            // The compositor has no `SIGTERM` handler, so nothing is lost by `SIGKILL`.
            let _ = child.kill();
            let _ = child.wait();
            return Ok(Ended {
                code: EXIT_TERMINATED,
                asked: true,
                was_ready: false,
            });
        }
        if let Some(status) = child.try_wait().map_err(io_err("wait for trellis-comp"))? {
            let was_ready = read_ready_marker(marker, pid).is_some();
            return Ok(Ended::new(status, was_ready));
        }
        apps.tick();
        if watch.started {
            apps.poll();
        }
        watch.check(&|| read_ready_marker(marker, pid), apps, Instant::now());
        std::thread::sleep(POLL_INTERVAL);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A folder no other test has, also not one that calls its own the same.
    fn scratch(label: &str) -> PathBuf {
        static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let number = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let name = format!("trellis-sw-{label}-{}-{number}", std::process::id());
        std::env::temp_dir().join(name)
    }

    #[test]
    fn display_lock_is_exclusive_and_files_are_removed_on_drop() -> Result<(), SessionWrapperError>
    {
        let dir = scratch("lock");
        let _ = std::fs::remove_dir_all(&dir);
        let first = bind_display(&dir, "wayland-test-0")?;
        assert!(first.socket_path.exists());
        assert!(matches!(
            bind_display(&dir, "wayland-test-0"),
            Err(SessionWrapperError::DisplayInUse(_))
        ));
        let socket = first.socket_path.clone();
        drop(first);
        assert!(!socket.exists(), "wrapper removes its socket on exit");
        assert!(
            bind_display(&dir, "wayland-test-0").is_ok(),
            "lock released on drop"
        );
        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    }

    #[test]
    fn upgraded_binary_path_drops_deleted_suffix() {
        assert_eq!(
            strip_deleted_suffix(Path::new("/usr/bin/trellis-comp (deleted)")),
            PathBuf::from("/usr/bin/trellis-comp")
        );
        assert_eq!(
            strip_deleted_suffix(Path::new("/usr/bin/trellis-comp")),
            PathBuf::from("/usr/bin/trellis-comp")
        );
    }

    #[test]
    fn invalid_display_names_and_fds_are_rejected() {
        let dir = scratch("names");
        assert!(bind_display(&dir, "../escape").is_err());
        assert!(bind_display(&dir, "").is_err());
        assert!(matches!(
            adopt_inherited_listener(0),
            Err(SessionWrapperError::NotASocket(0))
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn adopted_listener_is_cloexec_and_still_accepts() -> Result<(), Box<dyn std::error::Error>> {
        let dir = scratch("adopt");
        let _ = std::fs::remove_dir_all(&dir);
        let bound = bind_display(&dir, "wayland-test-1")?;
        // Simulate the child: duplicate the fd (the child gets its own copy across exec).
        let dup = rustix::io::dup(&bound.listener)?;
        let raw = std::os::fd::IntoRawFd::into_raw_fd(dup);
        let listener = adopt_inherited_listener(raw)?;
        let flags = rustix::io::fcntl_getfd(&listener)?;
        assert!(flags.contains(rustix::io::FdFlags::CLOEXEC));
        let _client = std::os::unix::net::UnixStream::connect(&bound.socket_path)?;
        let mut accepted = false;
        for _ in 0..100 {
            if listener.accept().is_ok() {
                accepted = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(
            accepted,
            "adopted listener must accept connections on the wrapper's socket"
        );
        drop(listener);
        drop(bound);
        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    }

    #[test]
    fn ready_marker_round_trips_and_ignores_other_pids_and_junk()
    -> Result<(), Box<dyn std::error::Error>> {
        let dir = scratch("ready");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir)?;
        write_ready_marker(&dir, Some(":0"), false)?;
        let path = ready_marker_path(&dir);
        assert_eq!(
            read_ready_marker(&path, std::process::id()),
            Some(ReadyMarker {
                pid: std::process::id(),
                x11_display: Some(":0".to_owned()),
                x11_pending: false,
                signs: true,
            })
        );
        assert_eq!(
            read_ready_marker(&path, std::process::id().wrapping_add(1)),
            None
        );
        std::fs::write(&path, b"{not json")?;
        assert_eq!(read_ready_marker(&path, std::process::id()), None);
        std::fs::write(&path, vec![b' '; 5000])?;
        assert_eq!(
            read_ready_marker(&path, std::process::id()),
            None,
            "oversized"
        );
        std::fs::remove_file(&path)?;
        assert_eq!(read_ready_marker(&path, std::process::id()), None);
        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    }

    /// Records what the wrapper tells the apps.
    #[derive(Default)]
    struct Recorder(Vec<String>);

    impl SessionApps for Recorder {
        fn compositor_ready(&mut self, x11_display: Option<&str>) {
            self.0.push(format!("ready {x11_display:?}"));
        }
        fn display_ready(&mut self, x11_display: &str) {
            self.0.push(format!("display {x11_display}"));
        }
        fn poll(&mut self) {}
        fn compositor_exited(&mut self, _: Duration) {
            self.0.push("reload".to_owned());
        }
        fn session_ended(&mut self) {
            self.0.push("end".to_owned());
        }
    }

    /// Runs [`drive_session`] with children that exit with `codes` in turn (then fail to
    /// spawn); returns the outcome and what the apps were told.
    fn drive(codes: &[i32]) -> (Result<i32, SessionWrapperError>, Vec<String>) {
        let mut left = codes.iter();
        let mut spawn = |_| {
            let code = left
                .next()
                .ok_or(SessionWrapperError::NotASocket(-1))?
                .to_string();
            Command::new("/bin/sh")
                .args(["-c", &format!("exit {code}")])
                .spawn()
                .map(|child| Started {
                    child,
                    has_extras: false,
                    guards: None,
                    hang: HangWatch::default(),
                })
                .map_err(io_err("sh"))
        };
        let mut apps = Recorder::default();
        let outcome = drive_session(
            &mut spawn,
            Path::new("/nonexistent/trellis-marker"),
            &mut apps,
            &mut || {},
            &AtomicBool::new(false),
        );
        (outcome, apps.0)
    }

    #[test]
    fn apps_are_stopped_when_the_session_ends_but_not_at_a_reload() {
        let reload = i32::from(EXIT_CODE_RELOAD);
        let (code, told) = drive(&[reload, reload, 0]);
        assert_eq!(code.ok(), Some(0));
        assert_eq!(told, ["reload", "reload", "end"]);
        // A crash, a reload loop and a failed spawn end the session too.
        let (code, told) = drive(&[3]);
        assert_eq!((code.ok(), told), (Some(3), vec!["end".to_owned()]));
        let (code, told) = drive(&[reload; MAX_RELOADS_PER_WINDOW + 1]);
        assert_eq!(code.ok(), Some(1));
        assert_eq!(told.iter().filter(|t| *t == "end").count(), 1);
        let (code, told) = drive(&[reload]);
        assert!(code.is_err());
        assert_eq!(told, ["reload", "end"]);
    }

    /// Drives a session with the program `script` as compositor, handed a real channel.
    /// Returns its exit code and the lines the program wrote to `DIR/log`.
    fn drive_program(
        name: &str,
        script: &str,
    ) -> Result<(i32, Vec<String>), Box<dyn std::error::Error>> {
        let dir = scratch(name);
        let _ = std::fs::remove_dir_all(&dir);
        let bound = bind_display(&dir, "wayland-test-3")?;
        let (channel, _keepers_end) = crate::clipboard_process::keeper_channel()?;
        let exe = dir.join("old-comp");
        let marker = dir.join("marker");
        let script = script
            .replace("DIR", &dir.display().to_string())
            .replace("CHANNEL", &channel.as_raw_fd().to_string());
        trellis_test_support::install_executable(
            &exe,
            format!("#!/bin/sh\n{script}\n").as_bytes(),
        )?;
        let mut spawn = |extras: Extras| {
            let keeper = Some(&channel);
            let mut started =
                spawn_drm(&exe, "wayland-test-3", &bound.listener, keeper, extras, &[])?;
            started.hang = HangWatch::after(Duration::from_secs(2));
            Ok(started)
        };
        let mut apps = Recorder::default();
        let code = drive_session(
            &mut spawn,
            &marker,
            &mut apps,
            &mut || {},
            &AtomicBool::new(false),
        )?;
        let log = std::fs::read_to_string(dir.join("log"))?;
        drop(bound);
        let _ = std::fs::remove_dir_all(&dir);
        Ok((code, log.lines().map(ToOwned::to_owned).collect()))
    }

    #[test]
    fn an_older_compositor_is_started_again_without_the_keepers_channel()
    -> Result<(), Box<dyn std::error::Error>> {
        const LOG: &str = "test -e /proc/self/fd/CHANNEL && fd=open || fd=closed\n\
                           case \"$*\" in *--clip-fd*) arg=given;; *) arg=none;; esac\n\
                           echo $arg $fd >> DIR/log\n";
        // It rejects the argument, then runs, is reloaded into, and logs out at last.
        let old = format!(
            "{LOG}test $arg = given && exit 2\n\
             test $(wc -l < DIR/log) -lt 4 && exit {EXIT_CODE_RELOAD}\nexit 0"
        );
        let (code, log) = drive_program("old", &old)?;
        assert_eq!(code, 0, "the session ended");
        // After the reload it may be a newer one, so the channel is offered again.
        assert_eq!(
            log,
            ["given open", "none closed", "given open", "none closed"]
        );

        // One that fails without the argument too is not tried for ever.
        let (code, log) = drive_program("broken", &format!("{LOG}exit 2"))?;
        assert_eq!((code, log.len()), (2, 2));
        // Another exit code ends the session. Code 2 from one that had been ready is a crash.
        let (code, log) = drive_program("crash", &format!("{LOG}exit 3"))?;
        assert_eq!((code, log.len()), (3, 1));
        let ready =
            format!("{LOG}echo '{{\"pid\":'$$',\"x11_display\":null}}' > DIR/marker\nexit 2");
        let (code, log) = drive_program("ready", &ready)?;
        assert_eq!((code, log.len()), (2, 3), "crashed three times");
        Ok(())
    }

    /// The start of a compositor that notes how it was started, says it is ready and has `$fd`,
    /// where it says what guards the user.
    const CRASHER: &str = "after=none; for arg; do\n\
         case $arg in --take-over=*) after=${arg#*=};; esac\n\
         test \"$last\" = --guard-fd && fd=$arg; last=$arg; done\n\
         echo $after >> DIR/log\n\
         say() { bash -c \"printf '$1' >&$fd\"; }\n\
         ready() { echo '{\"pid\":'$$',\"x11_display\":null}' > DIR/marker; }\n";

    #[test]
    fn after_a_crash_another_one_starts_guarded_as_before_within_limits()
    -> Result<(), Box<dyn std::error::Error>> {
        // 0xa0: nothing guards the user. 0xa1: locked. 0xa6: blackout and mask.
        let crash = |say: &str| format!("{CRASHER}ready\n{say}\nkill -KILL $$");
        let (code, log) = drive_program("crash-open", &crash("say '\\240'"))?;
        assert_eq!(code, 1);
        assert_eq!(log, ["none", "crash", "safe"]);
        let (_, log) = drive_program("crash-locked", &crash("say '\\240'; say '\\241'"))?;
        assert_eq!(log, ["none", "crash,locked", "safe,locked"]);
        let (_, log) = drive_program("crash-blackout", &crash("say '\\246'"))?;
        assert_eq!(
            log.get(1).map(String::as_str),
            Some("crash,blackout,masked")
        );
        // One that said nothing, or nonsense, may have been locked.
        for (name, say) in [("silent", ":"), ("nonsense", "say '\\240'; say 'x'")] {
            let (_, log) = drive_program(name, &crash(say))?;
            let all = "crash,locked,blackout,masked";
            assert_eq!(log.get(1).map(String::as_str), Some(all), "{name}");
        }
        Ok(())
    }

    #[test]
    fn one_that_hangs_is_ended_and_another_starts_guarded_as_before()
    -> Result<(), Box<dyn std::error::Error>> {
        let promise = "ready() { echo '{\"pid\":'$$',\"x11_display\":null,\"signs\":true}' \
                       > DIR/marker; }\n";
        // It says that the screen is locked, and then nothing any more. The next one logs out.
        let hangs = "ready\nsay '\\241'\ntest $after = none || exit 0\nexec sleep 60";
        let (code, log) = drive_program("hang", &format!("{CRASHER}{promise}{hangs}"))?;
        assert_eq!((code, log), (0, vec!["none".into(), "crash,locked".into()]));
        // With signs it goes on, and without the promise nobody waits for any.
        let signs = "ready\nfor n in 1 2 3 4 5 6 7; do say '\\240'; sleep 0.5; done\nexit 0";
        let (code, log) = drive_program("signs", &format!("{CRASHER}{promise}{signs}"))?;
        assert_eq!((code, log), (0, vec!["none".into()]));
        let old = "ready\nsay '\\240'\nsleep 3\nexit 0";
        let (code, log) = drive_program("no-promise", &format!("{CRASHER}{old}"))?;
        assert_eq!((code, log), (0, vec!["none".into()]));
        Ok(())
    }

    #[test]
    fn what_is_said_last_counts_however_much_was_said_before()
    -> Result<(), Box<dyn std::error::Error>> {
        // More than fits into a channel that nobody reads, then the lock.
        let busy = format!(
            "{CRASHER}ready\nbash -c \"for i in {{1..2000}}; do\n\
             printf '\\\\240' >&$fd || {{ sleep 0.1; printf '\\\\240' >&$fd; }}; done\n\
             sleep 0.5; printf '\\\\241' >&$fd\" 2>/dev/null\nkill -KILL $$"
        );
        let (_, log) = drive_program("busy", &busy)?;
        assert_eq!(log.get(1).map(String::as_str), Some("crash,locked"));
        Ok(())
    }

    #[test]
    fn a_reload_hands_over_what_guards_the_user() -> Result<(), Box<dyn std::error::Error>> {
        let reload = |say: &str| {
            format!(
                "{CRASHER}ready\nsay '{say}'\n\
                 test $(wc -l < DIR/log) -lt 2 && exit {EXIT_CODE_RELOAD}\nexit 0"
            )
        };
        for (name, say, expected) in [
            ("reload-open", "\\240", "reload"),
            ("reload-lock-asked", "\\241", "reload,locked"),
            ("reload-blackout", "\\246", "reload,blackout,masked"),
        ] {
            let (code, log) = drive_program(name, &reload(say))?;
            assert_eq!(
                (code, log),
                (0, vec!["none".to_owned(), expected.to_owned()])
            );
        }
        Ok(())
    }

    #[test]
    fn what_is_no_crash_ends_the_session() -> Result<(), Box<dyn std::error::Error>> {
        for (name, end) in [
            // Asked to end.
            ("term", "ready; say '\\240'; kill -TERM $$"),
            // Logged out.
            ("logout", "ready; say '\\240'; exit 0"),
            // Never ready: starting it again would not help.
            ("unready", "say '\\240'; kill -KILL $$"),
            // The next one does not understand how to start, so it could be open.
            (
                "older",
                "case $after in none) ready; say '\\241'; exit 3;; *) exit 2;; esac",
            ),
        ] {
            let (_, log) = drive_program(name, &format!("{CRASHER}{end}"))?;
            let expected = if name == "older" { 2 } else { 1 };
            assert_eq!(log.len(), expected, "{name}: {log:?}");
        }
        Ok(())
    }

    #[test]
    fn a_session_starts_without_a_keeper_when_its_channel_cannot_be_copied()
    -> Result<(), Box<dyn std::error::Error>> {
        let failed = with_channel(Some(()), |()| Err(std::io::ErrorKind::Other.into()));
        assert!(matches!(failed, (None, None)));
        let (end, _other) = crate::clipboard_process::keeper_channel()?;
        assert!(matches!(
            with_channel(Some(()), |()| Ok(end)),
            (Some(()), Some(_))
        ));
        Ok(())
    }

    #[test]
    fn a_termination_signal_ends_the_compositor_and_the_apps() {
        let mut spawn = |_| {
            Command::new("sleep")
                .arg("30")
                .spawn()
                .map(|child| Started {
                    child,
                    has_extras: false,
                    guards: None,
                    hang: HangWatch::default(),
                })
                .map_err(io_err("sleep"))
        };
        let mut apps = Recorder::default();
        let started = Instant::now();
        let code = drive_session(
            &mut spawn,
            Path::new("/nonexistent/trellis-marker"),
            &mut apps,
            &mut || {},
            &AtomicBool::new(true),
        );
        assert_eq!(code.ok(), Some(EXIT_TERMINATED));
        assert_eq!(apps.0, ["end"]);
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn autostart_waits_for_a_late_xwayland_within_limits() {
        let marker = |display: Option<&str>, x11_pending| {
            Some(ReadyMarker {
                pid: 1,
                x11_display: display.map(ToOwned::to_owned),
                x11_pending,
                signs: false,
            })
        };
        let t0 = Instant::now();
        let secs = |s: u64| t0 + Duration::from_secs(s);

        // XWayland takes three seconds: apps start then, with DISPLAY.
        let (mut watch, mut apps) = (ReadyWatch::new(t0), Recorder::default());
        watch.check(&|| None, &mut apps, t0);
        watch.check(&|| marker(None, true), &mut apps, secs(1));
        watch.check(&|| marker(None, true), &mut apps, secs(3));
        assert!(apps.0.is_empty(), "{:?}", apps.0);
        watch.check(&|| marker(Some(":0"), false), &mut apps, secs(4));
        watch.check(&|| marker(Some(":0"), false), &mut apps, secs(5));
        assert_eq!(apps.0, [r#"ready Some(":0")"#]);

        // It takes longer than the grace period: apps start without it, and later starts
        // still get it.
        let (mut watch, mut apps) = (ReadyWatch::new(t0), Recorder::default());
        watch.check(&|| marker(None, true), &mut apps, t0);
        watch.check(&|| marker(None, true), &mut apps, t0 + X11_GRACE);
        watch.check(&|| marker(Some(":1"), false), &mut apps, secs(60));
        assert_eq!(apps.0, ["ready None", "display :1"]);

        // No XWayland at all: no waiting.
        let (mut watch, mut apps) = (ReadyWatch::new(t0), Recorder::default());
        watch.check(&|| marker(None, false), &mut apps, t0);
        assert_eq!(apps.0, ["ready None"]);

        // No marker at all.
        let (mut watch, mut apps) = (ReadyWatch::new(t0), Recorder::default());
        watch.check(&|| None, &mut apps, t0 + READY_TIMEOUT);
        assert_eq!(apps.0, ["ready None"]);
    }

    #[test]
    fn the_socket_is_inherited_only_by_the_compositor_spawn()
    -> Result<(), Box<dyn std::error::Error>> {
        let dir = scratch("cloexec");
        let _ = std::fs::remove_dir_all(&dir);
        let bound = bind_display(&dir, "wayland-test-2")?;
        let (channel, _keepers_end) = crate::clipboard_process::keeper_channel()?;
        let sockets = [bound.listener.as_fd(), channel.as_fd()];
        let cloexec = |l: BorrowedFd<'_>| {
            rustix::io::fcntl_getfd(l).map(|f| f.contains(rustix::io::FdFlags::CLOEXEC))
        };
        for socket in sockets {
            assert!(cloexec(socket)?, "made close-on-exec");
        }
        // `test -e /proc/self/fd/N` succeeds only if the child inherited the descriptor.
        let sees = |socket: BorrowedFd<'_>, spawn: &mut dyn FnMut(&mut Command) -> _| {
            let mut sh = Command::new("/bin/sh");
            sh.args([
                "-c",
                &format!("test -e /proc/self/fd/{}", socket.as_raw_fd()),
            ]);
            let mut child: Child = spawn(&mut sh)?;
            Ok::<_, Box<dyn std::error::Error>>(child.wait()?.success())
        };
        for socket in sockets {
            let inherited = sees(socket, &mut |sh| spawn_compositor(sh, &sockets))?;
            assert!(inherited, "the compositor child inherits the socket");
            assert!(cloexec(socket)?, "close-on-exec restored after the spawn");
            let failed = spawn_compositor(&mut Command::new("/nonexistent/x"), &sockets);
            assert!(failed.is_err());
            assert!(cloexec(socket)?, "close-on-exec restored after a failure");
            let other = sees(socket, &mut |sh| sh.spawn().map_err(io_err("sh")))?;
            assert!(!other, "any other child does not inherit it");
        }
        drop(bound);
        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    }
}
