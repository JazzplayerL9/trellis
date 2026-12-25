//! The drawer's process: one event loop over Wayland, the supervisor's state, the widget
//! process's answers and the AI's run.
//!
//! One drawer per display: a second start tells the first to toggle ([`crate::chat::control`]),
//! and ends. Closing the drawer ends the process, unless the AI is still at work on a wish; then
//! it stays without a surface until that is done.

use std::io::{self, Read as _};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use smithay_client_toolkit::compositor::CompositorState;
use smithay_client_toolkit::data_device_manager::DataDeviceManagerState;
use smithay_client_toolkit::data_device_manager::data_device::DataDevice;
use smithay_client_toolkit::output::OutputState;
use smithay_client_toolkit::reexports::calloop::channel::{self, Sender};
use smithay_client_toolkit::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay_client_toolkit::reexports::calloop::{EventLoop, LoopHandle};
use smithay_client_toolkit::reexports::calloop_wayland_source::WaylandSource;
use smithay_client_toolkit::reexports::client::QueueHandle;
use smithay_client_toolkit::reexports::client::globals::registry_queue_init;
use smithay_client_toolkit::reexports::client::protocol::{wl_keyboard, wl_pointer, wl_shm};
use smithay_client_toolkit::registry::RegistryState;
use smithay_client_toolkit::seat::SeatState;
use smithay_client_toolkit::shell::WaylandSurface;
use smithay_client_toolkit::shell::wlr_layer::{
    Anchor, KeyboardInteractivity, Layer, LayerShell, LayerSurface,
};
use smithay_client_toolkit::shm::Shm;
use smithay_client_toolkit::shm::slot::SlotPool;
use thiserror::Error;
use trellis_proto::chat_signal::{ChatAction, ChatSignal};
use trellis_proto::conjure::wish_prompt;
use xkbcommon::xkb::keysyms as k;

use super::model::{Effect, Gate, Model, Silence, Target, Touch};
use super::view::{View, render};
use super::wire::{Reply, Request, ask, socket_path};
use crate::chat::app::TEXT_MIMES;
use crate::chat::control::{Claim, Instance};
use crate::chat::editor::{MAX_INPUT_BYTES, Motion};
use crate::chat::keyboard::Keyboard;
use crate::chat::keys::{Command, Mods};
use crate::chat::model::Ask;
use crate::chat::runner::{Run, RunMessage, ai_program};
use crate::ipc_client::{LiveShellState, spawn_ipc_thread};
use crate::layer_shell::MAX_BUFFER_SCALE;
use crate::lock_screen::load_user_config_or_default;
use crate::text::TextRenderer;
use crate::theme::LiveTheme;
use crate::widgets::app::SUPERVISOR_GRACE;
use crate::widgets::scene::Look;

/// How long a click may wait for the widget process to be free. One that has waited longer is not
/// carried out: the user has moved on, and the lists may have too.
const FRESH: Duration = Duration::from_secs(1);

/// Namespace of the drawer's layer surface; the compositor gives it the keyboard when it
/// appears.
pub const DRAWER_NAMESPACE: &str = trellis_proto::chat_signal::DRAWER_NAMESPACE;

/// Width in logical pixels; the compositor narrows it on a smaller output.
pub const DRAWER_WIDTH: u32 = 440;

/// Time between two looks at the widgets.
const LOOK_EVERY: Duration = Duration::from_secs(1);

/// How long after its script is due the open widget is looked at.
const AFTER_RUN: Duration = Duration::from_millis(15);

/// Shortest time between two looks at the open widget.
const SHORTEST_LOOK: Duration = Duration::from_millis(100);

/// Longest wait for the compositor's "draw now" before drawing anyway.
const FRAME_TIMEOUT: Duration = Duration::from_millis(50);

/// Largest surface side drawn, in logical pixels.
const MAX_SURFACE_DIM: u32 = 8192;

/// Logical pixels scrolled per line of the wheel.
const SCROLL_LINE: f64 = 20.0;

/// Why the drawer could not run.
#[derive(Debug, Error)]
pub enum DrawerError {
    /// The lock, a socket or the runtime directory.
    #[error("the drawer's sockets: {0}")]
    Control(#[from] io::Error),
    /// Connecting to the compositor.
    #[error("connecting to Wayland: {0}")]
    Connect(String),
    /// The compositor lacks something the drawer needs.
    #[error("the compositor lacks {0}")]
    MissingGlobal(String),
    /// The event loop or the connection broke.
    #[error("the drawer's event loop: {0}")]
    Loop(String),
}

/// What reaches the event loop from other threads.
enum Incoming {
    /// A second start.
    Signal(ChatSignal),
    /// The supervisor's state changed.
    State,
    /// The widget process answered a change (`true`) or a look, or could not be reached.
    Reply(bool, Result<Reply, Silence>),
    /// Something from run number `.0`.
    Run(u64, RunMessage),
    /// Clipboard text.
    Pasted(String),
}

/// The open drawer's surface.
pub(super) struct Panel {
    pub(super) layer: LayerSurface,
    /// Configured logical size.
    pub(super) size: Option<(u32, u32)>,
    pool: Option<SlotPool>,
    /// When the last frame was committed, until the compositor asks for the next.
    pub(super) waiting_since: Option<Instant>,
}

/// Everything the drawer is.
pub(super) struct App {
    pub(super) registry_state: RegistryState,
    pub(super) output_state: OutputState,
    pub(super) seat_state: SeatState,
    pub(super) shm: Shm,
    compositor: CompositorState,
    layer_shell: LayerShell,
    pub(super) data_devices: Option<DataDeviceManagerState>,
    qh: QueueHandle<Self>,
    handle: LoopHandle<'static, Self>,
    sender: Sender<Incoming>,
    pub(super) keyboard_device: Option<wl_keyboard::WlKeyboard>,
    pub(super) pointer: Option<wl_pointer::WlPointer>,
    pub(super) data_device: Option<DataDevice>,
    pub(super) keyboard: Keyboard,
    pub(super) panel: Option<Panel>,
    pub(super) dirty: bool,
    model: Model,
    view: View,
    /// What a button went down on.
    pressed: Option<Target>,
    /// Or where on the open widget.
    touched: Option<Touch>,
    look: Look,
    colors: LiveTheme,
    font_family: String,
    shared: Arc<Mutex<LiveShellState>>,
    /// When the supervisor was last there, or when this process began.
    supervisor_seen: Instant,
    /// Asks the widget process, in order, on a thread of its own.
    requests: mpsc::Sender<(Request, Instant)>,
    /// A change has been asked for and not answered. Only an undo is taken meanwhile.
    changing: bool,
    /// A look has been asked for and not answered.
    looking: bool,
    next_look: Instant,
    ai: PathBuf,
    run: Option<Run>,
    runs: u64,
}

impl App {
    /// Takes the output's integer scale.
    pub(super) fn set_scale(&mut self, factor: i32) {
        let scale = u32::try_from(factor)
            .unwrap_or(1)
            .clamp(1, MAX_BUFFER_SCALE);
        if scale != self.look.scale {
            self.look.scale = scale;
            // They are for the other scale, and may not fit.
            self.model.pictures.clear();
            self.model.large = None;
            self.look_soon();
        }
    }

    fn open(&mut self) {
        let layer = self.layer_shell.create_layer_surface(
            &self.qh,
            self.compositor.create_surface(&self.qh),
            Layer::Top,
            Some(DRAWER_NAMESPACE),
            None,
        );
        layer.set_anchor(Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT);
        layer.set_size(DRAWER_WIDTH, 0);
        layer.set_keyboard_interactivity(KeyboardInteractivity::OnDemand);
        layer.commit();
        self.view.focused = true;
        self.panel = Some(Panel {
            layer,
            size: None,
            pool: None,
            waiting_since: None,
        });
        self.look_soon();
    }

    pub(super) fn close(&mut self) {
        self.panel = None;
        self.pressed = None;
        self.touched = None;
        self.model.hover = None;
        self.keyboard.release_all();
    }

    /// Nothing is on the screen and nothing is under way.
    const fn is_done(&self) -> bool {
        self.panel.is_none() && self.run.is_none()
    }

    pub(super) fn set_focused(&mut self, focused: bool) {
        if !focused {
            self.keyboard.release_all();
        }
        self.view.focused = focused;
        self.dirty = true;
    }

    fn look_soon(&mut self) {
        self.next_look = Instant::now();
        self.dirty = true;
    }

    fn on_incoming(&mut self, incoming: Incoming) {
        match incoming {
            Incoming::Signal(signal) => self.on_signal(signal),
            Incoming::State => self.take_state(Instant::now()),
            Incoming::Reply(change, reply) => self.on_reply(change, reply),
            Incoming::Run(id, message) => self.on_run(id, message),
            Incoming::Pasted(text) => {
                if self.panel.is_some() && self.model.takes_text() {
                    self.model.focus_on(Target::Ask);
                    self.model.editor.insert(&text);
                    self.dirty = true;
                }
            }
        }
    }

    fn on_signal(&mut self, signal: ChatSignal) {
        match signal.action {
            ChatAction::Toggle if self.panel.is_some() && self.view.focused => self.close(),
            // Open but without the keyboard: a new surface gets it.
            ChatAction::Toggle => {
                self.close();
                self.open();
            }
            ChatAction::Hide => self.close(),
            ChatAction::Status => {}
        }
    }

    /// Takes the supervisor's newest state: the look, and whether anything may be shown.
    fn take_state(&mut self, now: Instant) {
        let (snapshot, connected) = self.shared.lock().map_or((None, false), |s| {
            (s.synced.then(|| s.snapshot.clone()), s.connected)
        });
        if connected {
            self.supervisor_seen = now;
        }
        let alone =
            !connected && now.saturating_duration_since(self.supervisor_seen) >= SUPERVISOR_GRACE;
        let gate = match &snapshot {
            _ if alone => Gate::Alone,
            None => Gate::Waiting,
            Some(snapshot) if snapshot.privacy.active => Gate::Blackout,
            Some(snapshot) if snapshot.privacy.hides_content() => Gate::Locked,
            Some(_) => Gate::Open,
        };
        if let Some(snapshot) = snapshot {
            let theme = &snapshot.config.theme;
            if theme.font_family != self.font_family {
                self.font_family.clone_from(&theme.font_family);
                self.look.text = TextRenderer::system(&theme.font_family);
                self.dirty = true;
            }
            self.colors.set_config(theme);
        }
        if self.model.set_gate(gate) {
            self.look_soon();
        }
        if matches!(gate, Gate::Blackout | Gate::Locked)
            && let Some(run) = &self.run
        {
            run.stop();
        }
    }

    fn on_reply(&mut self, change: bool, reply: Result<Reply, Silence>) {
        if change {
            self.changing = false;
        } else {
            self.looking = false;
        }
        if self.model.gate != Gate::Open {
            // It was under way when the gate closed.
            return;
        }
        match reply {
            Ok(reply) => {
                let now = Instant::now();
                self.dirty |= self.model.take(reply, now);
                // Right after its script runs, so its seconds are not late.
                if self.model.open.is_some()
                    && let Some(ms) = self.model.next_ms
                {
                    let wait = Duration::from_millis(u64::from(ms)) + AFTER_RUN;
                    self.next_look = self.next_look.min(now + wait.max(SHORTEST_LOOK));
                }
            }
            Err(why) if change => {
                self.model.change_failed(why);
                self.look_soon();
            }
            Err(why) => self.dirty |= self.model.lost(why),
        }
    }

    fn on_run(&mut self, id: u64, message: RunMessage) {
        if self.run.as_ref().is_none_or(|run| run.id != id) {
            return;
        }
        self.dirty = true;
        match message {
            RunMessage::Event(event) => self.model.hear(event),
            RunMessage::Ended(why) => {
                self.run = None;
                self.model.run_ended(&why);
                self.look_soon();
            }
        }
    }

    fn start_run(&mut self, wish: &str) {
        self.runs += 1;
        let sender = self.sender.clone();
        let ask = Ask {
            prompt: wish_prompt(wish),
            new: false,
            // The prompt around the wish is not the user's words, so memory takes none of it.
            typed: false,
            workshop: None,
        };
        let started = Run::start(&self.ai, self.runs, &ask, None, move |id, message| {
            let _ = sender.send(Incoming::Run(id, message));
        });
        match started {
            Ok(run) => self.run = Some(run),
            Err(why) => self.model.run_ended(&why),
        }
    }

    fn carry_out(&mut self, effect: Option<Effect>) {
        self.dirty = true;
        match effect {
            None => {}
            Some(Effect::Close) => self.close(),
            Some(Effect::Look) => self.look_soon(),
            Some(Effect::Ask(wish)) => self.start_run(&wish),
            Some(Effect::Stop) => {
                if let Some(run) = &self.run {
                    run.stop();
                }
                self.model.stopped();
            }
            // The one before has not been answered, so the lists may be about to change. Undo
            // means whatever came last.
            Some(Effect::Tell(request)) if self.changing && request != Request::Undo => {
                let why = "Not yet: the last change is still under way.";
                self.model.say_not_yet(why, Instant::now());
            }
            Some(Effect::Tell(request)) => {
                let now = Instant::now();
                self.changing = self.requests.send((request, now)).is_ok();
                self.next_look = now;
            }
        }
    }

    /// A key went down (`code` is its evdev code).
    pub(super) fn key_pressed(&mut self, code: u32) {
        if let Some((sym, mods)) = self.keyboard.sym(code)
            && self.special(sym, mods)
        {
            self.dirty = true;
            return;
        }
        let Some(command) = self.keyboard.command(code) else {
            return;
        };
        if let Some((press, delay, interval)) = self.keyboard.pressed(code, &command) {
            let repeat = move |_, (): &mut (), app: &mut Self| {
                let Some(code) = app.keyboard.repeating(press) else {
                    return TimeoutAction::Drop;
                };
                if let Some(command) = app.keyboard.command(code) {
                    app.perform(command);
                }
                TimeoutAction::ToDuration(interval)
            };
            let timer = Timer::from_duration(delay);
            if let Err(err) = self.handle.insert_source(timer, repeat) {
                tracing::warn!(error = %err.error, "key repeat is unavailable");
            }
        }
        self.perform(command);
    }

    /// Keys that mean something else here than in a text box.
    fn special(&mut self, sym: u32, mods: Mods) -> bool {
        if mods.logo || mods.alt {
            return false;
        }
        match sym {
            k::KEY_Tab | k::KEY_ISO_Left_Tab if !mods.ctrl => {
                self.model
                    .move_next(!mods.shift && sym != k::KEY_ISO_Left_Tab);
            }
            k::KEY_z | k::KEY_Z if mods.ctrl => {
                let undo = self.model.activate(Target::Undo, Instant::now());
                self.carry_out(undo);
            }
            k::KEY_space if !mods.ctrl && self.model.focus() != Target::Ask => {
                let effect = self.model.activate(self.model.focus(), Instant::now());
                self.carry_out(effect);
            }
            _ => return false,
        }
        true
    }

    fn perform(&mut self, command: Command) {
        self.dirty = true;
        if command == Command::Close {
            let effect = self.model.escape(Instant::now());
            self.carry_out(effect);
            return;
        }
        if !self.model.may_ask() {
            return;
        }
        let typing = self.model.focus() == Target::Ask;
        match command {
            Command::Send if typing => {
                let effect = self.model.send();
                self.carry_out(effect);
            }
            Command::Send => {
                let effect = self.model.activate(self.model.focus(), Instant::now());
                self.carry_out(effect);
            }
            Command::Stop => self.carry_out(Some(Effect::Stop)),
            Command::Paste => self.paste(),
            Command::Insert(_) if !self.model.takes_text() => {}
            Command::Insert(text) => {
                self.model.focus_on(Target::Ask);
                self.model.editor.insert(&text);
            }
            Command::Page(up) => self.view.scroll_page(up),
            Command::Edge(up) => {
                self.view.scroll_by(if up { f64::MIN } else { f64::MAX });
            }
            Command::Up if typing => {
                self.model.editor.up();
            }
            Command::Down if typing => {
                if !self.model.editor.down() {
                    self.model.move_row(true);
                }
            }
            Command::Up => self.model.move_row(false),
            Command::Down => self.model.move_row(true),
            Command::Move(motion) if typing => {
                self.model.editor.move_by(motion);
            }
            Command::Move(motion) => match motion {
                Motion::Left => self.model.move_column(false),
                Motion::Right => self.model.move_column(true),
                _ => {}
            },
            Command::Delete(motion) if typing => {
                self.model.editor.delete(motion);
            }
            _ => {}
        }
    }

    fn to_buffer(&self, (x, y): (f64, f64)) -> (f64, f64) {
        let scale = f64::from(self.look.scale);
        (x * scale, y * scale)
    }

    fn target_at(&self, at: (f64, f64)) -> Option<Target> {
        self.view.target_at(self.to_buffer(at))
    }

    /// The pointer is at `at` on the surface, or has left it.
    pub(super) fn pointer_at(&mut self, at: Option<(f64, f64)>) {
        let hover = at.and_then(|at| self.target_at(at));
        if hover != self.model.hover {
            self.model.hover = hover;
            self.dirty = true;
        }
    }

    pub(super) fn button_down(&mut self, at: (f64, f64)) {
        self.pressed = self.target_at(at);
        self.touched = None;
        if let Some(pixel) = self.view.picture_at(self.to_buffer(at)) {
            self.touched = self.model.touch(pixel, Instant::now());
            self.dirty = true;
        }
    }

    /// A click counts if the button comes up over what it went down on: the lists may have
    /// moved in between.
    pub(super) fn button_up(&mut self, at: (f64, f64)) {
        let pressed = self.pressed.take();
        if let Some(touch) = self.touched.take()
            && let Some(pixel) = self.view.picture_at(self.to_buffer(at))
        {
            let scale = self.look.scale;
            let effect = self.model.click(touch, pixel, scale, Instant::now());
            self.carry_out(effect);
        }
        if let Some(target) = pressed
            && self.target_at(at) == pressed
        {
            self.model.focus_on(target);
            let effect = self.model.activate(target, Instant::now());
            self.carry_out(effect);
        }
    }

    /// The wheel moved by `lines` text lines.
    pub(super) fn scrolled(&mut self, lines: f64) {
        if lines != 0.0 {
            let pixels = lines * SCROLL_LINE * f64::from(self.look.scale);
            self.view.scroll_by(pixels);
            self.look_soon();
        }
    }

    fn paste(&self) {
        let offer = self.data_device.as_ref();
        let Some(offer) = offer.and_then(|device| device.data().selection_offer()) else {
            return;
        };
        let mime = offer.with_mime_types(|offered| {
            TEXT_MIMES
                .into_iter()
                .find(|mime| offered.iter().any(|o| o == mime))
        });
        let Some(Ok(pipe)) = mime.map(|mime| offer.receive(mime.to_owned())) else {
            return;
        };
        // The other side may be slow: read on a thread.
        let sender = self.sender.clone();
        let file = std::fs::File::from(std::os::fd::OwnedFd::from(pipe));
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            let limit = u64::try_from(MAX_INPUT_BYTES).unwrap_or(u64::MAX);
            if file.take(limit).read_to_end(&mut bytes).is_ok() && !bytes.is_empty() {
                let text = String::from_utf8_lossy(&bytes).into_owned();
                let _ = sender.send(Incoming::Pasted(text));
            }
        });
    }

    /// Asks for the lists and the pictures on view, if it is time.
    fn look_if_due(&mut self, now: Instant) {
        if self.panel.is_none()
            || self.model.gate != Gate::Open
            || self.looking
            || now < self.next_look
        {
            return;
        }
        // Those out of view are not kept: they could add up. An open widget only covers them.
        let wells = self.view.wells();
        let open = self.model.open;
        self.model
            .pictures
            .retain(|id, _| open.is_some() || wells.iter().any(|(_, seen)| seen == id));
        let version = |id| self.model.pictures.get(id).map_or(0, |p| p.version);
        let want = self.view.wells().iter();
        let want = want.map(|(_, id)| (*id, version(id))).collect();
        self.looking = true;
        self.next_look = now + LOOK_EVERY;
        let have = self.model.large.as_ref().map_or(0, |p| p.version);
        let look = Request::Look {
            want,
            open: open.map(|id| (id, have)),
            scale: self.look.scale,
        };
        let _ = self.requests.send((look, now));
    }

    /// One turn: ask and draw what is due. Returns how long the loop may sleep.
    fn step(&mut self) -> Option<Duration> {
        let now = Instant::now();
        self.panel.as_ref()?;
        self.take_state(now);
        self.look_if_due(now);
        if self.colors.poll(now) || self.look.theme != *self.colors.colors() {
            self.look.theme = *self.colors.colors();
            self.dirty = true;
        }
        let (over, not_yet) = self.model.forget_not_yet(now);
        self.dirty |= over;
        let frame = self.draw_if_due(now);
        let until = |at: Instant| at.saturating_duration_since(now);
        let look = (self.model.gate == Gate::Open && !self.looking).then(|| until(self.next_look));
        let alone = until(self.supervisor_seen + SUPERVISOR_GRACE);
        let alone = (!alone.is_zero() && self.model.gate != Gate::Alone).then_some(alone);
        [frame, look, alone, not_yet, self.colors.longest_sleep()]
            .into_iter()
            .flatten()
            .min()
    }

    fn draw_if_due(&mut self, now: Instant) -> Option<Duration> {
        let panel = self.panel.as_ref()?;
        panel.size?;
        if !self.dirty {
            return None;
        }
        if let Some(since) = panel.waiting_since {
            let left = (since + FRAME_TIMEOUT).saturating_duration_since(now);
            if !left.is_zero() {
                return Some(left);
            }
        }
        self.dirty = false;
        let before: Vec<i64> = self.view.wells().iter().map(|(_, id)| *id).collect();
        if let Err(why) = self.draw() {
            tracing::warn!(why, "drawing the drawer failed");
        }
        // What the AI says may take more or fewer lines, and the lists are below.
        if self.view.has_moved() {
            self.model.hold(now);
        }
        // Widgets that have just come into view have no picture yet.
        if self
            .view
            .wells()
            .iter()
            .any(|(_, id)| !before.contains(id) && !self.model.pictures.contains_key(id))
        {
            self.next_look = now;
            return Some(Duration::ZERO);
        }
        None
    }

    fn draw(&mut self) -> Result<(), String> {
        let Some(panel) = &mut self.panel else {
            return Ok(());
        };
        let scale = self.look.scale;
        let (w, h) = panel.size.unwrap_or((DRAWER_WIDTH, 1));
        let (w, h) = (
            w.clamp(1, MAX_SURFACE_DIM).saturating_mul(scale),
            h.clamp(1, MAX_SURFACE_DIM).saturating_mul(scale),
        );
        let int = |v: u32| i32::try_from(v).map_err(|e| e.to_string());
        let (wi, hi, stride, scale) = (int(w)?, int(h)?, int(w * 4)?, int(scale)?);
        if panel.pool.is_none() {
            let needed =
                usize::try_from(u64::from(w) * u64::from(h) * 4).map_err(|e| e.to_string())?;
            panel.pool = Some(SlotPool::new(needed, &self.shm).map_err(|e| e.to_string())?);
        }
        let Some(pool) = &mut panel.pool else {
            return Ok(());
        };
        let (buffer, pixels) = pool
            .create_buffer(wi, hi, stride, wl_shm::Format::Argb8888)
            .map_err(|e| e.to_string())?;
        let reveal = self.model.reveal.take();
        render(
            pixels,
            (w, h),
            &self.look,
            &self.model,
            &mut self.view,
            reveal,
        );
        let surface = panel.layer.wl_surface();
        surface.set_buffer_scale(scale);
        surface.damage_buffer(0, 0, wi, hi);
        surface.frame(&self.qh, surface.clone());
        buffer.attach_to(surface).map_err(|e| e.to_string())?;
        panel.layer.commit();
        panel.waiting_since = Some(Instant::now());
        Ok(())
    }
}

/// `trellis-shell --drawer`: opens the drawer of the display, or toggles the one that is open
/// and returns.
///
/// # Errors
/// [`DrawerError`] if it cannot start or loses the compositor. The AI's run has been stopped by
/// then.
pub fn run_drawer(
    supervisor_socket: PathBuf,
    wayland_socket: Option<&Path>,
) -> Result<(), DrawerError> {
    let request = ChatSignal {
        action: ChatAction::Toggle,
        blackout: None,
        locked: None,
    };
    let display = wayland_socket.map_or_else(
        || std::env::var("WAYLAND_DISPLAY").unwrap_or_default(),
        |path| path.to_string_lossy().into_owned(),
    );
    let runtime_dir = trellis_proto::runtime_paths::runtime_base_dir()?;
    trellis_proto::runtime_paths::verify_private_dir(&runtime_dir)?;
    let instance = match Instance::claim(&runtime_dir, &format!("{display}-drawer"), request)? {
        Claim::First(instance) => instance,
        Claim::HandedOver => return Ok(()),
    };
    let mut event_loop: EventLoop<'static, App> =
        EventLoop::try_new().map_err(|e| DrawerError::Loop(e.to_string()))?;
    let (sender, incoming) = channel::channel();
    let signals = sender.clone();
    instance.listen(move |signal| {
        let _ = signals.send(Incoming::Signal(signal));
    })?;
    let replies = sender.clone();
    let requests = ask_on_a_thread(socket_path(&runtime_dir, &display), move |change, reply| {
        replies.send(Incoming::Reply(change, reply)).is_ok()
    });
    let shared = Arc::new(Mutex::new(LiveShellState::default()));
    let states = sender.clone();
    spawn_ipc_thread(supervisor_socket, Arc::clone(&shared), move || {
        let _ = states.send(Incoming::State);
    });
    let mut app = connect(wayland_socket, &event_loop, sender, shared, requests)?;
    event_loop
        .handle()
        .insert_source(incoming, |event, &mut (), app| {
            if let channel::Event::Msg(message) = event {
                app.on_incoming(message);
            }
        })
        .map_err(|e| DrawerError::Loop(e.to_string()))?;
    app.open();
    let result = loop {
        let wait = app.step();
        if app.is_done() {
            break Ok(());
        }
        if let Err(err) = event_loop.dispatch(wait, &mut app) {
            break Err(DrawerError::Loop(err.to_string()));
        }
    };
    if let Some(run) = &app.run {
        run.stop_now();
    }
    result
}

/// Sends every request to the widget process at `path`, one after the other, and passes on
/// whether it was a change and what came of it. A change that had to wait too long is not sent.
fn ask_on_a_thread(
    path: PathBuf,
    answer: impl Fn(bool, Result<Reply, Silence>) -> bool + Send + 'static,
) -> mpsc::Sender<(Request, Instant)> {
    let (requests, todo): (_, Receiver<(Request, Instant)>) = mpsc::channel();
    std::thread::spawn(move || {
        for (request, asked) in todo {
            let change = !matches!(request, Request::Look { .. });
            let reply = if change && asked.elapsed() > FRESH {
                Err(Silence::NotSent)
            } else {
                ask(&path, &request).map_err(|err| {
                    tracing::debug!(error = %err, "the widget process does not answer");
                    match err.kind() {
                        io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused => {
                            Silence::NotRunning
                        }
                        _ => Silence::Late,
                    }
                })
            };
            if !answer(change, reply) {
                return;
            }
        }
    });
    requests
}

/// Connects, binds what the drawer needs, and adds the connection to the event loop.
fn connect(
    wayland_socket: Option<&Path>,
    event_loop: &EventLoop<'static, App>,
    sender: Sender<Incoming>,
    shared: Arc<Mutex<LiveShellState>>,
    requests: mpsc::Sender<(Request, Instant)>,
) -> Result<App, DrawerError> {
    let conn = crate::wayland_connect::connect(wayland_socket).map_err(DrawerError::Connect)?;
    let (globals, mut queue) =
        registry_queue_init::<App>(&conn).map_err(|e| DrawerError::Connect(e.to_string()))?;
    let qh = queue.handle();
    let missing = |e: &dyn std::fmt::Display| DrawerError::MissingGlobal(e.to_string());
    // The file, so the first frame has the right colours before the supervisor answers.
    let theme = load_user_config_or_default().theme;
    let colors = LiveTheme::new(theme.clone());
    let now = Instant::now();
    let mut app = App {
        registry_state: RegistryState::new(&globals),
        output_state: OutputState::new(&globals, &qh),
        seat_state: SeatState::new(&globals, &qh),
        shm: Shm::bind(&globals, &qh).map_err(|e| missing(&e))?,
        compositor: CompositorState::bind(&globals, &qh).map_err(|e| missing(&e))?,
        layer_shell: LayerShell::bind(&globals, &qh).map_err(|e| missing(&e))?,
        data_devices: DataDeviceManagerState::bind(&globals, &qh).ok(),
        qh,
        handle: event_loop.handle(),
        sender,
        keyboard_device: None,
        pointer: None,
        data_device: None,
        keyboard: Keyboard::default(),
        panel: None,
        dirty: false,
        model: Model::default(),
        view: View::default(),
        pressed: None,
        touched: None,
        look: Look {
            text: TextRenderer::system(&theme.font_family),
            theme: *colors.colors(),
            scale: 1,
        },
        colors,
        font_family: theme.font_family,
        shared,
        supervisor_seen: now,
        requests,
        changing: false,
        looking: false,
        next_look: now,
        ai: ai_program(),
        run: None,
        runs: 0,
    };
    // Seats, keyboard and output scale first, so the first frame is right and gets the focus.
    for _ in 0..2 {
        queue
            .roundtrip(&mut app)
            .map_err(|e| DrawerError::Connect(e.to_string()))?;
    }
    let scale = app
        .output_state
        .outputs()
        .filter_map(|output| app.output_state.info(&output))
        .map(|info| info.scale_factor)
        .max()
        .unwrap_or(1);
    app.set_scale(scale);
    WaylandSource::new(conn, queue)
        .insert(event_loop.handle())
        .map_err(|e| DrawerError::Loop(e.to_string()))?;
    Ok(app)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gallery::wire::{Act, read_request, write_reply};
    use std::os::unix::net::UnixListener;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn a_click_that_waited_for_a_slow_answer_is_not_carried_out() -> TestResult {
        let path = std::env::temp_dir().join(format!("trellis-late-{}.sock", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let listener = UnixListener::bind(&path)?;
        let (heard, requests_seen) = mpsc::channel();
        std::thread::spawn(move || -> io::Result<()> {
            for stream in listener.incoming() {
                let stream = stream?;
                let request = read_request(&stream)?;
                let slow = matches!(request, Request::Look { scale: 1, .. });
                let _ = heard.send(request);
                if slow {
                    std::thread::sleep(FRESH + Duration::from_millis(500));
                }
                write_reply(&stream, &Reply::default())?;
            }
            Ok(())
        });
        let (answered, answers) = mpsc::channel();
        let requests = ask_on_a_thread(path.clone(), move |change, reply| {
            answered.send((change, reply.is_ok())).is_ok()
        });
        let look = |scale| Request::Look {
            want: Vec::new(),
            open: None,
            scale,
        };
        let delete = Request::Do {
            id: 1,
            act: Act::Delete,
        };
        for request in [look(1), delete.clone(), look(2)] {
            requests.send((request, Instant::now()))?;
        }
        let wait = Duration::from_secs(20);
        let mut got = Vec::new();
        for _ in 0..3 {
            got.push(answers.recv_timeout(wait)?);
        }
        assert_eq!(got, [(false, true), (true, false), (false, true)]);
        assert_eq!(
            requests_seen.try_iter().collect::<Vec<_>>(),
            [look(1), look(2)]
        );
        // A fresh one is.
        requests.send((delete.clone(), Instant::now()))?;
        assert_eq!(answers.recv_timeout(wait)?, (true, true));
        assert_eq!(requests_seen.try_iter().collect::<Vec<_>>(), [delete]);
        std::fs::remove_file(&path)?;
        Ok(())
    }
}
