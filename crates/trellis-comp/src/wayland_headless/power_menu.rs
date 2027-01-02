//! The compositor's side of the power menu (`trellis-shell --power-menu`).
//!
//! The menu is a process of its own, started for each use and spoken to over its stdin and
//! stdout ([`trellis_proto::power_menu`]). It shows; this module decides:
//! - It opens only from the power button ([`crate::power_button`]), `Super+Escape` and
//!   `Super+Shift+E`. There is no
//!   socket, file or command for it, so nothing the AI can do reaches it, and only the process
//!   started here can choose.
//! - It never opens on the lock screen or a dark screen, and closes when the session locks.
//! - An action that closes programs is carried out only after the menu was told what they are
//!   and answered yes to that very action. Without anything to close there is no question.
//! - One menu at a time. A press while it is open runs nothing; it only asks the menu for a sign
//!   of life, so a hung one is ended after [`ANSWER_LIMIT`] instead of keeping the keyboard.
//!
//! The menu may open during Privacy Blackout. It names programs, but only on the screen; screen
//! capture is refused then, and the names are never logged.
//!
//! # Carrying it out
//! - **Lock** is `Super+Shift+L`.
//! - **Sleep** locks first and asks logind only once the lock screen is drawn. If it does not
//!   come up within [`LOCK_LIMIT`], the machine stays awake and the user is told.
//! - **Restart** and **Shut down** go through logind, which may refuse ([`crate::logind`]).
//! - **Log out** is left to the backend ([`HeadlessWaylandServer::take_log_out_request`]).
//!
//! # `Super+Shift+E`
//! It asks the same question as Log out in the menu, without the list before it, and logs out at
//! once if there is nothing to close. The same keys again say yes. They do so too if no question
//! has come up by then, so they still end a session in which the menu does not work. (sway's
//! default configuration binds the same keys to a question with one button, `swaynag`. That it
//! names what would close, and the second press, are Trellis's own.)
//!
//! Everything that asks logind or reads `/proc` runs on a worker thread.

use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant};

use smithay::reexports::wayland_server::Resource as _;
use tracing::{info, warn};
use trellis_proto::power_menu::{
    MAX_LINE_BYTES, MenuReply, MenuRequest, POWER_MENU_NAMESPACE, PowerAction, decode, encode,
};

use super::terminal_apps::is_own_window;
use super::{CapturedShmBuffer, HeadlessWaylandServer, layer_shell};
use crate::logind::LogindBus;
use crate::power_losses::{Losses, OpenWindow, System, losses};

/// How long a menu may take to answer a ping.
const ANSWER_LIMIT: Duration = Duration::from_secs(1);
/// How long a new menu may take to appear.
const APPEAR_LIMIT: Duration = Duration::from_secs(5);
/// How long the lock screen may take before a requested sleep is given up.
const LOCK_LIMIT: Duration = Duration::from_secs(10);

/// `Super+Shift+E` again this soon is one press that bounced, and says nothing.
const SAME_PRESS: Duration = Duration::from_millis(700);
/// How long the keys wait for their second press while no question is on screen.
const SECOND_PRESS: Duration = Duration::from_secs(10);

/// What a worker found out.
#[derive(Debug)]
enum Finding {
    /// logind would refuse, or did, for this reason.
    Refused(String),
    /// Nothing is in the way. The programs that would close, if any.
    Clear(Losses),
    /// logind accepted.
    Done,
}

/// A running worker and the action it is for.
#[derive(Debug)]
struct Job {
    action: PowerAction,
    result: Receiver<Finding>,
}

/// The running menu.
#[derive(Debug)]
struct RunningMenu {
    child: Child,
    input: ChildStdin,
    requests: Receiver<MenuRequest>,
    started: Instant,
    /// Its surface was seen on screen.
    appeared: bool,
    /// When the oldest unanswered ping was sent.
    pinged: Option<Instant>,
    /// The action it was asked to confirm.
    asked: Option<PowerAction>,
}

impl RunningMenu {
    fn send(&mut self, reply: &MenuReply) {
        let sent = encode(reply)
            .map_err(std::io::Error::other)
            .and_then(|line| self.input.write_all(line.as_bytes()));
        if let Err(err) = sent {
            // A menu that has gone is noticed by its closed stdout.
            warn!(error = %err, "could not write to the power menu");
        }
    }
}

/// Everything the compositor remembers about the menu.
#[derive(Debug, Default)]
pub(super) struct PowerMenuLink {
    /// Overrides `trellis-shell` (tests).
    program: Option<PathBuf>,
    /// Where actions go. `None`: this backend must not touch the host's logind.
    logind: Option<LogindBus>,
    /// Whether `shpool` sessions would outlive a logout if the config wants them to.
    user_lingers: bool,
    menu: Option<RunningMenu>,
    job: Option<Job>,
    /// Sleep was chosen and waits for the lock screen, since then.
    sleep_after_lock: Option<Instant>,
    log_out: bool,
    /// When `Super+Shift+E` was pressed, until the question was answered with no.
    log_out_keys: Option<Instant>,
    /// What the user was last told outside the menu.
    notice: Option<String>,
}

/// Reads the menu's requests until it closes its stdout.
fn read_requests(output: std::process::ChildStdout) -> std::io::Result<Receiver<MenuRequest>> {
    let (sender, requests) = mpsc::channel();
    std::thread::Builder::new()
        .name("trellis-power-menu".to_owned())
        .spawn(move || {
            let mut output = BufReader::new(output);
            let limit = u64::try_from(MAX_LINE_BYTES).unwrap_or(u64::MAX);
            loop {
                let mut line = String::new();
                match output.by_ref().take(limit).read_line(&mut line) {
                    Ok(0) | Err(_) => return,
                    Ok(_) => {}
                }
                if let Some(request) = decode(&line)
                    && sender.send(request).is_err()
                {
                    return;
                }
            }
        })?;
    Ok(requests)
}

impl HeadlessWaylandServer {
    /// Overrides the program started for the power menu (default: `trellis-shell` from `PATH`).
    /// Tests use it to run the binary under test.
    pub fn set_power_menu_program(&mut self, program: impl Into<PathBuf>) {
        self.power_menu.program = Some(program.into());
    }

    /// Overrides the program that locks the session (default: `trellis-shell` from `PATH`).
    pub fn set_locker_program(&mut self, program: impl Into<PathBuf>) {
        self.locker_program = program.into();
    }

    /// Lets the menu's actions reach the logind on `bus`. `user_lingers` is whether the user's
    /// services outlive a logout (`loginctl enable-linger`).
    pub fn enable_power_actions(&mut self, bus: LogindBus, user_lingers: bool) {
        self.power_menu.logind = Some(bus);
        self.power_menu.user_lingers = user_lingers;
    }

    /// The logind that actions go to, if this backend has one.
    pub(super) fn power_menu_logind(&self) -> Option<LogindBus> {
        self.power_menu.logind.clone()
    }

    /// Whether the menu is open or opening.
    #[must_use]
    pub const fn power_menu_open(&self) -> bool {
        self.power_menu.menu.is_some()
    }

    /// The action the menu was told to ask about and has not answered for.
    #[must_use]
    pub fn power_menu_asks(&self) -> Option<PowerAction> {
        self.power_menu.menu.as_ref()?.asked
    }

    /// What the open menu last drew; `None` while there is nothing on screen.
    #[must_use]
    pub fn power_menu_buffer(&self) -> Option<&CapturedShmBuffer> {
        self.state
            .layer_surfaces
            .iter()
            .filter(|surface| layer_shell::has_namespace(surface, POWER_MENU_NAMESPACE))
            .find_map(|surface| self.state.shm_buffers.get(&surface.wl_surface().id()))
    }

    /// Why the last choice came to nothing, if the menu was closed by then (it is also shown as
    /// a notification).
    #[must_use]
    pub fn power_menu_notice(&self) -> Option<&str> {
        self.power_menu.notice.as_deref()
    }

    /// Whether [`Self::pump_once`] must keep running promptly for the menu's sake.
    #[must_use]
    pub const fn power_menu_needs_ticks(&self) -> bool {
        self.power_menu.menu.is_some()
            || self.power_menu.job.is_some()
            || self.power_menu.sleep_after_lock.is_some()
    }

    /// Whether the user chose Log out in the menu; asking takes the request.
    #[must_use]
    pub const fn take_log_out_request(&mut self) -> bool {
        std::mem::replace(&mut self.power_menu.log_out, false)
    }

    /// What `Super+Shift+E` does; see the module docs.
    pub(super) fn ask_to_log_out(&mut self) {
        if self.spawns_frozen {
            return;
        }
        let asked = self.power_menu_asks() == Some(PowerAction::LogOut);
        match self.power_menu.log_out_keys.map(|since| since.elapsed()) {
            Some(passed) if passed < SAME_PRESS => return,
            Some(passed) if asked || passed < SECOND_PRESS => {
                return self.carry_out(PowerAction::LogOut);
            }
            _ => {}
        }
        self.power_menu.log_out_keys = Some(Instant::now());
        // Asked about by the menu itself, which was opened by other keys.
        if !asked {
            self.look_before(PowerAction::LogOut);
        }
    }

    /// Opens the menu, unless the session is locked or the screen dark. With one open already,
    /// nothing happens but a check that it still answers.
    pub fn open_power_menu(&mut self) {
        if self.state.is_session_locked() || self.state.screens_dark() || self.spawns_frozen {
            return;
        }
        if let Some(menu) = &mut self.power_menu.menu {
            if menu.pinged.is_none() {
                menu.pinged = Some(Instant::now());
                menu.send(&MenuReply::Ping);
            }
            return;
        }
        // It takes the keyboard, and nobody dictates to the AI while choosing in it.
        self.talk_meets_power_menu();
        match self.start_power_menu() {
            Ok(menu) => {
                info!(pid = menu.child.id(), "opened the power menu");
                self.power_menu.menu = Some(menu);
            }
            Err(err) => {
                warn!(error = %err, "could not start the power menu");
                self.tell("The power menu did not start", &err.to_string());
            }
        }
    }

    fn start_power_menu(&self) -> std::io::Result<RunningMenu> {
        let program = self.power_menu.program.as_deref();
        let runtime_dir = self.socket_path.parent();
        let mut child = Command::new(program.unwrap_or_else(|| Path::new("trellis-shell")))
            .arg("--power-menu")
            .env("WAYLAND_DISPLAY", &self.socket_name)
            .env(
                "XDG_RUNTIME_DIR",
                runtime_dir.unwrap_or_else(|| Path::new("/tmp")),
            )
            .env("XDG_SESSION_TYPE", "wayland")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let pipes = child.stdin.take().zip(child.stdout.take());
        let started = pipes
            .ok_or_else(|| std::io::Error::other("no pipes to the menu"))
            .and_then(|(input, output)| Ok((input, read_requests(output)?)));
        match started {
            Ok((input, requests)) => Ok(RunningMenu {
                child,
                input,
                requests,
                started: Instant::now(),
                appeared: false,
                pinged: None,
                asked: None,
            }),
            Err(err) => {
                let _ = child.kill();
                let _ = child.wait();
                Err(err)
            }
        }
    }

    /// Ends the menu. Whatever it asked for and is not done yet is forgotten with it.
    fn close_power_menu(&mut self) {
        self.power_menu.job = None;
        if let Some(mut menu) = self.power_menu.menu.take() {
            // One that never came up was not answered.
            if menu.appeared {
                self.power_menu.log_out_keys = None;
            }
            let _ = menu.child.kill();
            self.spawned_children.push(menu.child);
        }
    }

    /// Moves the menu and its actions along; called once per pump.
    pub(super) fn sync_power_menu(&mut self) {
        self.sleep_once_locked();
        if self.state.is_session_locked() || self.spawns_frozen {
            if self.power_menu.menu.is_some() {
                self.close_power_menu();
            }
            return;
        }
        self.watch_power_menu();
        while let Some(menu) = &self.power_menu.menu {
            match menu.requests.try_recv() {
                Ok(request) => self.on_menu_request(&request),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    self.close_power_menu();
                    break;
                }
            }
        }
        self.finish_power_job();
    }

    /// Ends a menu that hangs, or never showed anything.
    fn watch_power_menu(&mut self) {
        let on_screen = self.power_menu_buffer().is_some();
        let Some(menu) = &mut self.power_menu.menu else {
            return;
        };
        menu.appeared |= on_screen;
        let silent = menu
            .pinged
            .is_some_and(|since| since.elapsed() >= ANSWER_LIMIT);
        let missing = !menu.appeared && menu.started.elapsed() >= APPEAR_LIMIT;
        if silent || missing {
            warn!(silent, missing, "ending a power menu that does not work");
            self.close_power_menu();
        }
    }

    fn on_menu_request(&mut self, request: &MenuRequest) {
        let Some(menu) = &mut self.power_menu.menu else {
            return;
        };
        match *request {
            MenuRequest::Pong => menu.pinged = None,
            MenuRequest::Choose { action } => {
                menu.asked = None;
                match action {
                    PowerAction::Lock => {
                        self.close_power_menu();
                        self.spawn_screen_locker();
                    }
                    PowerAction::Sleep
                    | PowerAction::Restart
                    | PowerAction::ShutDown
                    | PowerAction::LogOut => self.look_before(action),
                }
            }
            MenuRequest::Confirm { action } => {
                if menu.asked.take() == Some(action) {
                    self.carry_out(action);
                } else {
                    warn!(?action, "ignoring a confirmation nobody asked for");
                }
            }
        }
    }

    /// Finds out, on a worker, what stands in the way of `action` and what it would close.
    fn look_before(&mut self, action: PowerAction) {
        let logind = self.power_menu.logind.clone();
        let windows = if action.ends_programs() {
            self.open_windows()
        } else {
            Vec::new()
        };
        let sessions_stay = self.power_menu.user_lingers
            && self.state.core.config().session.keep_terminals_on_logout;
        self.start_power_job(action, move || {
            if let Some(why) = logind.and_then(|bus| bus.refusal(action)) {
                return Finding::Refused(why);
            }
            Finding::Clear(losses(action, &windows, sessions_stay, &System::default()))
        });
    }

    fn start_power_job(
        &mut self,
        action: PowerAction,
        work: impl FnOnce() -> Finding + Send + 'static,
    ) {
        let (sender, result) = mpsc::channel();
        let started = std::thread::Builder::new()
            .name("trellis-power-action".to_owned())
            .spawn(move || {
                let _ = sender.send(work());
            });
        // Without a thread the sender is gone, which reads as a failed job.
        if let Err(err) = started {
            warn!(error = %err, "could not start a thread for the power menu");
        }
        self.power_menu.job = Some(Job { action, result });
    }

    /// Every window with a program behind it, wherever it is; not only those in view.
    fn open_windows(&self) -> Vec<OpenWindow> {
        let ids = self
            .state
            .toplevels
            .values()
            .map(|toplevel| toplevel.window_id)
            .chain(
                self.state
                    .x11_windows
                    .values()
                    .filter_map(|window| window.window_id),
            );
        ids.filter_map(|id| {
            let (app_id, tag_mask) = self.state.core.window_app_and_tags(id)?;
            if is_own_window(&app_id.to_ascii_lowercase()) {
                return None;
            }
            let pid = self.client_pid_for_window(id);
            let session = pid
                .and_then(|pid| u32::try_from(pid).ok())
                .and_then(|pid| self.terminal_session(pid))
                .map(str::to_owned);
            Some(OpenWindow {
                app_id: app_id.to_owned(),
                pid,
                tag_mask,
                session,
            })
        })
        .collect()
    }

    /// Acts on a finished worker.
    fn finish_power_job(&mut self) {
        let Some(job) = &self.power_menu.job else {
            return;
        };
        let action = job.action;
        let finding = match job.result.try_recv() {
            Ok(finding) => finding,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => {
                Finding::Refused("Trellis could not carry this out".to_owned())
            }
        };
        self.power_menu.job = None;
        match finding {
            Finding::Refused(why) => self.report_refusal(action, why),
            Finding::Clear(found) if found == Losses::default() => self.carry_out(action),
            Finding::Clear(found) => {
                // `Super+Shift+E` has no menu yet.
                if self.power_menu.menu.is_none() && action == PowerAction::LogOut {
                    self.open_power_menu();
                }
                if let Some(menu) = &mut self.power_menu.menu {
                    menu.asked = Some(action);
                    menu.send(&MenuReply::Confirm {
                        action,
                        closes: found.closes,
                        keeps: found.keeps,
                    });
                }
            }
            Finding::Done => {
                info!(?action, "logind accepted");
                self.close_power_menu();
            }
        }
    }

    /// Does it. Everything that had to be asked has been.
    fn carry_out(&mut self, action: PowerAction) {
        info!(?action, "carrying out a choice in the power menu");
        match action {
            PowerAction::Lock => self.spawn_screen_locker(),
            PowerAction::LogOut => {
                self.close_power_menu();
                self.power_menu.log_out = true;
                self.power_menu.log_out_keys = None;
            }
            PowerAction::Sleep => {
                self.close_power_menu();
                self.power_menu.sleep_after_lock = Some(Instant::now());
                self.spawn_screen_locker();
            }
            PowerAction::Restart | PowerAction::ShutDown => self.ask_logind(action),
        }
    }

    fn ask_logind(&mut self, action: PowerAction) {
        let logind = self.power_menu.logind.clone();
        self.start_power_job(action, move || {
            let done = logind.map_or_else(
                || Err("This session cannot control the machine".to_owned()),
                |bus| bus.power(action),
            );
            done.map_or_else(Finding::Refused, |()| Finding::Done)
        });
    }

    /// Asks for the sleep once nothing of the desktop can be seen any more.
    fn sleep_once_locked(&mut self) {
        if let Some(since) = self.power_menu.sleep_after_lock {
            if self.state.is_session_locked() && self.state.is_lock_surface_committed() {
                self.power_menu.sleep_after_lock = None;
                self.ask_logind(PowerAction::Sleep);
            } else if since.elapsed() >= LOCK_LIMIT {
                self.power_menu.sleep_after_lock = None;
                self.report_refusal(
                    PowerAction::Sleep,
                    "The screen could not be locked".to_owned(),
                );
            }
        }
        if self.state.is_session_locked()
            && self
                .power_menu
                .job
                .as_ref()
                .is_some_and(|job| job.action == PowerAction::Sleep)
        {
            self.finish_power_job();
        }
    }

    /// Says why `action` did not happen: in the menu if it is open, else as a notification.
    fn report_refusal(&mut self, action: PowerAction, why: String) {
        warn!(?action, "a power action was refused");
        if let Some(menu) = &mut self.power_menu.menu {
            menu.send(&MenuReply::Message { text: why });
        } else {
            self.tell(&format!("{} did not work", action.label()), &why);
        }
    }

    /// Best effort: without a notification service the log has it.
    fn tell(&mut self, summary: &str, body: &str) {
        self.power_menu.notice = Some(body.to_owned());
        if self.power_menu.logind != Some(LogindBus::system()) {
            return; // Not the user's session: do not reach its notification service.
        }
        let body = body.replace('&', "&amp;").replace('<', "&lt;");
        match Command::new("notify-send")
            .args(["--app-name=Trellis", "--", summary, &body])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            Ok(child) => self.spawned_children.push(child),
            Err(err) => warn!(error = %err, "could not show a notification"),
        }
    }
}

impl Drop for PowerMenuLink {
    fn drop(&mut self) {
        // The menu also ends by itself when its stdin closes.
        if let Some(menu) = &mut self.menu {
            let _ = menu.child.kill();
            let _ = menu.child.wait();
        }
    }
}
