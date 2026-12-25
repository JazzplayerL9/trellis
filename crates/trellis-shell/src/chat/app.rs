//! The resident chat panel process: one event loop over Wayland, the compositor's signals, the
//! running `trellis-ai` and pasted text.
//!
//! The process outlives its window. Closing the panel destroys the layer surface (so the
//! compositor hands the keyboard back to the previous window) and keeps the conversation, the
//! draft and a running reply; opening it again only has to draw. The Wayland protocol handlers
//! are in `handlers.rs`.

use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use smithay_client_toolkit::compositor::CompositorState;
use smithay_client_toolkit::data_device_manager::DataDeviceManagerState;
use smithay_client_toolkit::data_device_manager::data_device::DataDevice;
use smithay_client_toolkit::data_device_manager::data_source::CopyPasteSource;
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
use trellis_proto::ai_voice_config::AiVoiceConfig;
use trellis_proto::chat_signal::{CHAT_PANEL_NAMESPACE, ChatAction, ChatSignal};

use super::control::{Claim, Heard, Instance};
use super::editor::MAX_INPUT_BYTES;
use super::keyboard::Keyboard;
use super::keys::Command;
use super::layout::Fonts;
use super::listen::publish::Listening;
use super::listen::{Event, Listener};
use super::listening::{Talk, Undumpable, listener};
use super::model::{ChatModel, Phase};
use super::offer::Clock;
use super::render::{Hit, HitArea, View, render};
use super::resident::SPEAK_COMMAND_ENV;
use super::runner::{Run, RunMessage, ai_program, own_program};
use super::voice::Speaker;
use crate::layer_shell::MAX_BUFFER_SCALE;
use crate::lock_screen::load_user_config_or_default;
use crate::text::{TextRenderer, font_px};
use crate::theme::LiveTheme;

/// Width of the panel in logical pixels; the compositor narrows it on a smaller output.
pub const PANEL_WIDTH: u32 = 440;

/// Largest surface side drawn, in logical pixels.
const MAX_SURFACE_DIM: u32 = 8192;

/// Longest wait for the compositor's "draw now" before drawing anyway.
const FRAME_TIMEOUT: Duration = Duration::from_millis(50);

/// Shortest time between two frames that only show more of a reply: about 15 a second, plenty
/// for reading along. What the user does is shown at once.
const STREAM_FRAME: Duration = Duration::from_millis(66);

/// Text formats offered and accepted on the clipboard, best first.
pub(crate) const TEXT_MIMES: [&str; 4] = [
    "text/plain;charset=utf-8",
    "text/plain",
    "UTF8_STRING",
    "TEXT",
];

/// Why the panel could not run.
#[derive(Debug, Error)]
pub enum ChatError {
    /// The lock, socket or runtime directory.
    #[error("the chat panel's control socket: {0}")]
    Control(#[from] std::io::Error),
    /// Connecting to the compositor.
    #[error("connecting to Wayland: {0}")]
    Connect(String),
    /// The compositor lacks something the panel needs.
    #[error("the compositor lacks {0}")]
    MissingGlobal(String),
    /// The event loop or the connection broke.
    #[error("the chat panel's event loop: {0}")]
    Loop(String),
}

/// What reaches the event loop from other threads.
#[derive(Debug)]
pub(super) enum Incoming {
    /// The compositor's (or another program's) message.
    Signal(Heard),
    /// Something from run number `.0`.
    Run(u64, RunMessage),
    /// Clipboard text.
    Pasted(String),
    /// Something from the microphone or the recogniser, for recording number `.0`.
    Spoken(u64, Event),
    /// Whether unmuting the microphone worked.
    Unmuted(bool),
    /// What a memory command (undo) said.
    Memory(String),
    /// Why the built-in voice cannot speak.
    VoiceProblem(String),
}

/// The open panel's surface.
pub(super) struct Panel {
    pub(super) layer: LayerSurface,
    /// Configured logical size.
    pub(super) size: Option<(u32, u32)>,
    pool: Option<SlotPool>,
    /// When the last frame was committed, until the compositor asks for the next.
    pub(super) waiting_since: Option<Instant>,
}

/// When to draw next: `None` when nothing is owed, zero when it is time now.
///
/// `dirty` is a change to show at once, `streamed` more reply text. `drawn` is when the last
/// frame was made, `waiting` the same while the compositor has not asked for the next.
fn frame_wait(
    now: Instant,
    (dirty, streamed): (bool, bool),
    drawn: Option<Instant>,
    waiting: Option<Instant>,
) -> Option<Duration> {
    let left = |since: Option<Instant>, limit: Duration| {
        since.map_or(Duration::ZERO, |since| {
            limit.saturating_sub(now.saturating_duration_since(since))
        })
    };
    let paced = match (dirty, streamed) {
        (true, _) => Duration::ZERO,
        (false, true) => left(drawn, STREAM_FRAME),
        (false, false) => return None,
    };
    Some(paced.max(left(waiting, FRAME_TIMEOUT)))
}

/// Everything the panel is.
pub(super) struct App {
    pub(super) registry_state: RegistryState,
    pub(super) output_state: OutputState,
    pub(super) seat_state: SeatState,
    pub(super) shm: Shm,
    compositor: CompositorState,
    layer_shell: LayerShell,
    pub(super) data_devices: Option<DataDeviceManagerState>,
    pub(super) qh: QueueHandle<Self>,
    pub(super) handle: LoopHandle<'static, Self>,
    pub(super) sender: Sender<Incoming>,
    pub(super) keyboard_device: Option<wl_keyboard::WlKeyboard>,
    pub(super) pointer: Option<wl_pointer::WlPointer>,
    pub(super) data_device: Option<DataDevice>,
    pub(super) keyboard: Keyboard,
    /// Serial of the last key or button press, which setting the clipboard needs.
    pub(super) serial: u32,
    /// The clipboard while it is ours, and its text.
    pub(super) copied: Option<(CopyPasteSource, Arc<str>)>,
    pub(super) panel: Option<Panel>,
    pub(super) scale: u32,
    pub(super) dirty: bool,
    /// More of a reply arrived since the last frame.
    streamed: bool,
    /// When the last frame was drawn.
    drawn: Option<Instant>,
    areas: Vec<HitArea>,
    pub(super) model: ChatModel,
    view: View,
    theme: LiveTheme,
    pub(super) voice_config: AiVoiceConfig,
    body: Arc<TextRenderer>,
    /// Loaded after the first frame, so looking the font up never delays opening.
    mono: Option<Arc<TextRenderer>>,
    fonts: Fonts,
    ai: PathBuf,
    run: Option<Run>,
    runs: u64,
    pub(super) speaker: Speaker,
    pub(super) listener: Listener,
    /// Held while the microphone is open.
    pub(super) published: Option<Listening>,
    /// Held while this process has what the user said.
    pub(super) undumpable: Option<Undumpable>,
    /// The key that is held to talk.
    talk_key: Option<u32>,
    /// The panel's own button is held to talk.
    talk_button: bool,
}

impl App {
    /// Reads the user's config again: theme, font and voice may have changed since last time.
    fn load_look(&mut self) {
        let config = load_user_config_or_default();
        self.theme = LiveTheme::new(config.theme.clone());
        self.voice_config = config.ai.voice;
        self.configure_listening();
        self.body = TextRenderer::system(&config.theme.font_family);
        self.renew_fonts();
    }

    /// Makes the fonts again if the font, the size or the scale changed.
    fn renew_fonts(&mut self) {
        let mono = self.mono.as_ref().unwrap_or(&self.body);
        let size = font_px(self.theme.colors().font_size_pt(), self.scale);
        if self.fonts.are(&self.body, mono, size, self.scale) {
            return;
        }
        self.fonts = Fonts::new(Arc::clone(&self.body), Arc::clone(mono), size, self.scale);
        self.view.fonts_changed();
        self.dirty = true;
    }

    /// Takes the output's integer scale.
    pub(super) fn set_scale(&mut self, factor: i32) {
        let scale = u32::try_from(factor)
            .unwrap_or(1)
            .clamp(1, MAX_BUFFER_SCALE);
        if scale != self.scale {
            self.scale = scale;
            self.renew_fonts();
        }
    }

    fn open(&mut self) {
        if self.panel.is_some() {
            return;
        }
        self.load_look();
        if let Err(why) = self.speaker.prepare(&self.voice_config) {
            self.model.set_notice(&why);
        }
        let surface = self.compositor.create_surface(&self.qh);
        let layer = self.layer_shell.create_layer_surface(
            &self.qh,
            surface,
            Layer::Top,
            Some(CHAT_PANEL_NAMESPACE),
            None,
        );
        layer.set_anchor(Anchor::TOP | Anchor::BOTTOM | Anchor::RIGHT);
        layer.set_size(PANEL_WIDTH, 0);
        layer.set_keyboard_interactivity(KeyboardInteractivity::OnDemand);
        layer.commit();
        // The compositor gives it the keyboard as soon as it appears.
        self.view.set_focused(true);
        self.panel = Some(Panel {
            layer,
            size: None,
            pool: None,
            waiting_since: None,
        });
        self.dirty = true;
    }

    /// The panel got or lost the keyboard. Nothing but its look changes.
    pub(super) fn set_focused(&mut self, focused: bool) {
        if !focused {
            self.keyboard.release_all();
            // The release of a key held here goes elsewhere, and with the button held something
            // else took over, such as the power menu. `Super+Ctrl+Space` is watched by the
            // compositor and does not need the focus.
            let key = self.talk_key.take().is_some();
            if std::mem::take(&mut self.talk_button) || key {
                self.keep_talk();
            }
            // The user turned to something else: a share does not stay one press away.
            if self.model.disarm() {
                self.dirty = true;
            }
        }
        if self.view.set_focused(focused) {
            self.dirty = true;
        }
    }

    /// Closes the panel. A running reply goes on; speech stops.
    pub(super) fn close(&mut self) {
        self.panel = None;
        self.areas.clear();
        self.keyboard.release_all();
        self.speaker.stop();
        self.cancel_talk();
        self.model.clear_notice();
        // What Ctrl+Enter was offered for is out of sight: the offer goes with it.
        self.model.end_offer();
    }

    fn on_incoming(&mut self, incoming: Incoming) {
        match incoming {
            Incoming::Signal(heard) => self.on_signal(heard),
            Incoming::Run(id, message) => self.on_run(id, message),
            Incoming::Pasted(text) => {
                if self.panel.is_some() && self.model.paste(&text) {
                    self.dirty = true;
                }
            }
            Incoming::Spoken(number, event) => self.on_spoken(number, event),
            Incoming::Unmuted(done) => self.on_unmuted(done),
            Incoming::Memory(said) => {
                if !self.model.blackout() {
                    self.model.set_notice(&said);
                    self.dirty = true;
                }
            }
            Incoming::VoiceProblem(why) => {
                self.model.set_notice(&why);
                self.dirty = true;
            }
        }
    }

    fn on_signal(&mut self, Heard { signal, sure }: Heard) {
        if let Some(on) = signal.blackout {
            self.set_blackout(on, sure);
        }
        if signal.locked == Some(true) {
            self.stop_run();
            self.close();
            return;
        }
        match signal.action {
            ChatAction::Toggle if self.panel.is_some() => self.close(),
            ChatAction::Toggle => self.open(),
            ChatAction::Hide => self.close(),
            ChatAction::Talk => {
                self.open();
                self.talk(Talk::Chord);
            }
            ChatAction::TalkEnd => self.talk(Talk::Release),
            ChatAction::TalkKeep => self.keep_talk(),
            ChatAction::TalkDrop => {
                self.cancel_talk();
            }
            ChatAction::Status => {}
        }
    }

    /// Privacy Blackout is on or off; `sure` is whether the compositor says so.
    fn set_blackout(&mut self, on: bool, sure: bool) {
        if on {
            self.stop_run();
            self.speaker.stop();
            self.cancel_talk();
        }
        if on && !sure {
            self.model.claim_blackout();
        } else {
            self.model.set_blackout(on);
        }
        self.dirty = true;
    }

    /// The user pressed Escape: the panel closes, and what others than the compositor said of
    /// Privacy Blackout and the lock is forgotten with it.
    fn close_in_person(&mut self) {
        self.close();
        self.listener.switch().forgive();
        if self.model.is_claimed() {
            self.model.set_blackout(false);
        }
    }

    fn on_run(&mut self, id: u64, message: RunMessage) {
        if self.run.as_ref().is_none_or(|run| run.id != id) {
            return;
        }
        match message {
            RunMessage::Event(event) => {
                // Not while the user talks: the microphone would hear it.
                let open = self.panel.is_some() && !self.listener.is_active();
                // A stopped reply may still have events under way.
                let mut spoken = if self.model.phase() == Phase::Running {
                    self.speaker.hear(&self.voice_config, &event, open)
                } else {
                    Ok(())
                };
                self.streamed = true;
                if let Some(reply) = self.model.apply(event)
                    && open
                    && spoken.is_ok()
                {
                    spoken = self.speaker.say(&self.voice_config, &reply);
                }
                if let Err(why) = spoken {
                    self.model.set_notice(&why);
                }
                if !open {
                    // Nobody saw the note appear; Ctrl+Enter is not offered for it.
                    self.model.end_offer();
                }
            }
            RunMessage::Ended(why) => {
                self.dirty = true;
                self.run = None;
                self.model.run_ended(&why);
            }
        }
    }

    pub(super) fn send(&mut self) {
        let Some(ask) = self.model.submit() else {
            return;
        };
        self.speaker.new_reply();
        self.view.scroll_to_end();
        self.runs += 1;
        let sender = self.sender.clone();
        let started = Run::start(&self.ai, self.runs, &ask, move |id, message| {
            let _ = sender.send(Incoming::Run(id, message));
        });
        match started {
            Ok(run) => self.run = Some(run),
            Err(why) => self.model.run_ended(&why),
        }
    }

    /// Ctrl+Enter: the one place where a key in the panel accepts or shares a memory
    /// entry. The model decides ([`ChatModel::confirm`]); it is asked only about a note
    /// that is on screen in an open panel.
    fn confirm(&mut self) {
        // Words that are still to come are a draft, too.
        if self.listener.is_active() {
            self.model.disarm();
            self.model
                .set_notice("Ctrl+Enter changes no memory while you talk");
            return;
        }
        let visible = self.panel.is_some()
            && self
                .model
                .offer_message()
                .is_some_and(|id| self.view.shows(id));
        if let Some(review) = self.model.confirm(Clock::now(), visible) {
            let command = if review.share { "share" } else { "accept" };
            let args = vec![command.to_owned(), review.id.to_string()];
            self.memory(args, Some(review.text));
        }
    }

    /// Lets the offer's time pass, and says when to look again.
    fn offer_wait(&mut self) -> Option<Duration> {
        let now = Clock::now();
        if self.model.tick(now) {
            self.dirty = true;
        }
        let left = self
            .model
            .offer_deadline()?
            .saturating_duration_since(now.steady);
        // The wall clock is looked at again at least this often, for a jump after sleep.
        Some((left + Duration::from_millis(5)).min(Duration::from_secs(5)))
    }

    /// Runs `trellis-ai memory ARGS` on a thread; what it says becomes the notice. `shown`
    /// is the entry text on show when the user confirmed it.
    fn memory(&self, args: Vec<String>, shown: Option<String>) {
        let sender = self.sender.clone();
        let program = self.ai.clone();
        std::thread::spawn(move || {
            let said = super::runner::memory_command(&program, &args, shown.as_deref());
            let _ = sender.send(Incoming::Memory(said));
        });
    }

    fn stop_run(&mut self) {
        if self.model.stop()
            && let Some(run) = &self.run
        {
            run.stop();
        }
    }

    /// A key went down (`code` is its evdev code).
    pub(super) fn key_pressed(&mut self, code: u32) {
        let Some(command) = self.keyboard.command(code) else {
            return;
        };
        if let Some((press, delay, interval)) = self.keyboard.pressed(code, &command) {
            let timer = Timer::from_duration(delay);
            let repeat = move |_, (): &mut (), app: &mut Self| {
                let Some(code) = app.keyboard.repeating(press) else {
                    return TimeoutAction::Drop;
                };
                if let Some(command) = app.keyboard.command(code) {
                    app.perform(command);
                }
                TimeoutAction::ToDuration(interval)
            };
            if let Err(err) = self.handle.insert_source(timer, repeat) {
                tracing::warn!(error = %err.error, "key repeat is unavailable");
            }
        }
        if command == Command::Talk {
            self.talk_key = Some(code);
        }
        self.perform(command);
    }

    /// The key with evdev code `code` went up.
    pub(super) fn key_released(&mut self, code: u32) {
        self.keyboard.released(code);
        if self.talk_key == Some(code) {
            self.talk_key = None;
            self.talk(Talk::Release);
        }
    }

    fn perform(&mut self, command: Command) {
        self.dirty = true;
        if command == Command::Close {
            // Escape takes back what is being said before it closes the panel.
            if !self.cancel_talk() {
                self.close_in_person();
            }
            return;
        }
        if self.model.blackout() {
            return;
        }
        self.model.clear_notice();
        if command != Command::Confirm {
            // Any other key calls off a share that waits for its second press.
            self.model.disarm();
        }
        match command {
            // The words still to come belong to the same message.
            Command::Send if self.listener.is_active() => {}
            Command::Send => self.send(),
            Command::Talk => self.talk(Talk::Press),
            Command::Stop => self.click(Hit::Stop),
            Command::New => self.click(Hit::New),
            Command::Copy => self.copy(None),
            Command::Paste => self.paste(),
            Command::MemoryUndo => self.memory(vec!["undo".to_owned()], None),
            Command::Confirm => self.confirm(),
            Command::Insert(text) => {
                self.model.editor.insert(&text);
            }
            Command::Move(motion) => {
                self.model.editor.move_by(motion);
            }
            Command::Delete(motion) => {
                self.model.editor.delete(motion);
            }
            Command::Up => {
                self.model.editor.up();
            }
            Command::Down => {
                self.model.editor.down();
            }
            Command::Page(up) => self.view.scroll_page(up),
            Command::Edge(true) => self.view.scroll_to_start(),
            Command::Edge(false) => self.view.scroll_to_end(),
            Command::Close => {}
        }
    }

    fn click(&mut self, hit: Hit) {
        self.dirty = true;
        match hit {
            Hit::Stop => {
                self.stop_run();
                self.speaker.stop();
            }
            Hit::New => {
                self.stop_run();
                self.speaker.stop();
                self.model.new_conversation();
            }
            Hit::Talk => {
                self.talk_button = true;
                self.talk(Talk::Press);
            }
            Hit::Unmute => self.unmute(),
            Hit::Copy(id) => self.copy(Some(id)),
        }
    }

    /// A pointer button went down at surface position `(x, y)`.
    pub(super) fn pointer_pressed(&mut self, (x, y): (f64, f64)) {
        let scale = f64::from(self.scale);
        // Any click in the panel calls off a share that waits for its second press.
        if self.model.disarm() {
            self.dirty = true;
        }
        if let Some(hit) = super::render::hit_test(&self.areas, x * scale, y * scale) {
            self.model.clear_notice();
            self.click(hit);
        }
    }

    /// The pointer button went up, wherever it is by now.
    pub(super) fn pointer_released(&mut self) {
        if std::mem::take(&mut self.talk_button) {
            self.talk(Talk::Release);
        }
    }

    /// The pointer left while its button was down, or there is no pointer any more.
    pub(super) fn pointer_lost(&mut self) {
        if std::mem::take(&mut self.talk_button) {
            self.keep_talk();
        }
    }

    /// The wheel moved by `lines` text lines; positive is towards newer messages.
    pub(super) fn scrolled(&mut self, lines: f64) {
        if lines != 0.0 && !self.model.blackout() {
            self.view.scroll_lines(-lines, &self.fonts);
            self.dirty = true;
        }
    }

    fn copy(&mut self, id: Option<u64>) {
        let Some(text) = self.model.reply_text(id) else {
            return;
        };
        let (Some(manager), Some(device)) = (&self.data_devices, &self.data_device) else {
            self.model.set_notice("The clipboard is not available");
            return;
        };
        let source = manager.create_copy_paste_source(&self.qh, TEXT_MIMES);
        source.set_selection(device, self.serial);
        self.copied = Some((source, text.into()));
        self.model.set_notice("Copied the reply");
    }

    fn paste(&self) {
        let Some(offer) = self
            .data_device
            .as_ref()
            .and_then(|device| device.data().selection_offer())
        else {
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
        // The other side may be slow, or this very process: read on a thread.
        let sender = self.sender.clone();
        let mut file = std::fs::File::from(std::os::fd::OwnedFd::from(pipe));
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            let limit = u64::try_from(MAX_INPUT_BYTES).unwrap_or(u64::MAX);
            if file.by_ref().take(limit).read_to_end(&mut bytes).is_ok() && !bytes.is_empty() {
                let text = String::from_utf8_lossy(&bytes).into_owned();
                let _ = sender.send(Incoming::Pasted(text));
            }
        });
    }

    /// Draws if something changed and the compositor is ready for a frame. Returns how long to
    /// wait at most before trying again, if a frame is still owed.
    fn draw_if_due(&mut self) -> Option<Duration> {
        let Some(panel) = &self.panel else {
            (self.dirty, self.streamed) = (false, false);
            return None;
        };
        panel.size?;
        let now = Instant::now();
        self.dirty |= self.theme.poll(now);
        let changes = (self.dirty, self.streamed);
        let wait = frame_wait(now, changes, self.drawn, panel.waiting_since)?;
        if !wait.is_zero() {
            return Some(wait);
        }
        (self.dirty, self.streamed) = (false, false);
        self.drawn = Some(now);
        if let Err(why) = self.draw() {
            tracing::warn!(why, "drawing the chat panel failed");
        }
        if self.mono.is_none() {
            self.mono = Some(TextRenderer::system("monospace"));
            self.renew_fonts();
            return Some(FRAME_TIMEOUT);
        }
        None
    }

    /// How long to wait at most when nothing is owed: an open panel looks now and then whether
    /// the night's colors are due.
    const fn idle_wait(&self) -> Option<Duration> {
        if self.panel.is_some() {
            self.theme.longest_sleep()
        } else {
            None
        }
    }

    fn draw(&mut self) -> Result<(), String> {
        let Some(panel) = &mut self.panel else {
            return Ok(());
        };
        let (w, h) = panel.size.unwrap_or((PANEL_WIDTH, 1));
        let (w, h) = (
            w.clamp(1, MAX_SURFACE_DIM).saturating_mul(self.scale),
            h.clamp(1, MAX_SURFACE_DIM).saturating_mul(self.scale),
        );
        let int = |v: u32| i32::try_from(v).map_err(|e| e.to_string());
        let (wi, hi, stride, scale) = (int(w)?, int(h)?, int(w * 4)?, int(self.scale)?);
        let needed = usize::try_from(u64::from(w) * u64::from(h) * 4).map_err(|e| e.to_string())?;
        if panel.pool.is_none() {
            panel.pool = Some(SlotPool::new(needed, &self.shm).map_err(|e| e.to_string())?);
        }
        let Some(pool) = &mut panel.pool else {
            return Ok(());
        };
        let (buffer, pixels) = pool
            .create_buffer(wi, hi, stride, wl_shm::Format::Argb8888)
            .map_err(|e| e.to_string())?;
        self.areas = render(
            pixels,
            (w, h),
            self.theme.colors(),
            &self.fonts,
            &self.model,
            &mut self.view,
        );
        let surface = panel.layer.wl_surface();
        surface.set_buffer_scale(scale);
        surface.damage_buffer(0, 0, wi, hi);
        surface.frame(&self.qh, surface.clone());
        buffer.attach_to(surface).map_err(|e| e.to_string())?;
        panel.layer.commit();
        let now = Instant::now();
        panel.waiting_since = Some(now);
        // From here the offer's note, as it reads now, is on its way to the screen.
        self.model.offer_painted(now);
        Ok(())
    }
}

/// `trellis-shell --chat`: becomes the display's chat panel and opens it, or toggles the one
/// already running and returns.
///
/// `blackout` says whether Privacy Blackout is on, if the caller knows.
///
/// # Errors
/// [`ChatError`] if the panel cannot start or loses the compositor. Whatever it was running has
/// been stopped by then.
pub fn run_chat_panel(
    wayland_socket: Option<&Path>,
    blackout: Option<bool>,
) -> Result<(), ChatError> {
    let request = ChatSignal {
        action: ChatAction::Toggle,
        blackout,
        locked: None,
    };
    // Before anything else: the compositor starts the panel, and a parent that ended is replaced.
    let compositor = rustix::process::getppid();
    let display = wayland_socket.map_or_else(
        || std::env::var("WAYLAND_DISPLAY").unwrap_or_default(),
        |path| path.to_string_lossy().into_owned(),
    );
    let runtime_dir = trellis_proto::runtime_paths::runtime_base_dir()?;
    let instance = match Instance::claim(&runtime_dir, &display, request)? {
        Claim::First(instance) => instance,
        Claim::HandedOver => return Ok(()),
    };

    let mut event_loop: EventLoop<'static, App> =
        EventLoop::try_new().map_err(|e| ChatError::Loop(e.to_string()))?;
    let (sender, incoming) = channel::channel();
    let signals = sender.clone();
    let mut app = connect(wayland_socket, &event_loop, sender)?;
    let switch = app.listener.switch();
    // Whoever started this may not be the compositor. First, so that nothing newer is undone.
    let request = Heard {
        signal: request,
        sure: false,
    };
    switch.hear(request);
    instance.obey(compositor, switch, move |heard| {
        let _ = signals.send(Incoming::Signal(heard));
    })?;
    event_loop
        .handle()
        .insert_source(incoming, |event, &mut (), app| {
            if let channel::Event::Msg(message) = event {
                app.on_incoming(message);
            }
        })
        .map_err(|e| ChatError::Loop(e.to_string()))?;
    app.on_signal(request);

    let result = loop {
        let offer = app.offer_wait();
        let wait = app.draw_if_due().or_else(|| app.idle_wait());
        let wait = match (wait, offer) {
            (Some(wait), Some(offer)) => Some(wait.min(offer)),
            (wait, offer) => wait.or(offer),
        };
        if let Err(err) = event_loop.dispatch(wait, &mut app) {
            break Err(ChatError::Loop(err.to_string()));
        }
    };
    app.speaker.stop();
    app.cancel_talk();
    if app.model.phase() != Phase::Idle
        && let Some(run) = &app.run
    {
        run.stop_now();
    }
    result
}

/// Connects, binds what the panel needs, and adds the connection to the event loop.
fn connect(
    wayland_socket: Option<&Path>,
    event_loop: &EventLoop<'static, App>,
    sender: Sender<Incoming>,
) -> Result<App, ChatError> {
    let conn = crate::wayland_connect::connect(wayland_socket).map_err(ChatError::Connect)?;
    let (globals, mut queue) =
        registry_queue_init::<App>(&conn).map_err(|e| ChatError::Connect(e.to_string()))?;
    let qh = queue.handle();
    let missing = |e: &dyn std::fmt::Display| ChatError::MissingGlobal(e.to_string());
    let body = Arc::new(TextRenderer::pixel_fallback());
    let problems = sender.clone();
    let speaker = Speaker::new(
        own_program("trellis-speak", SPEAK_COMMAND_ENV),
        Arc::new(move |why| {
            let _ = problems.send(Incoming::VoiceProblem(why));
        }),
    );
    let listener = listener(&sender);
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
        serial: 0,
        copied: None,
        panel: None,
        scale: 1,
        dirty: false,
        streamed: false,
        drawn: None,
        areas: Vec::new(),
        model: ChatModel::default(),
        view: View::default(),
        theme: LiveTheme::new(trellis_proto::config::ThemeConfig::default()),
        voice_config: AiVoiceConfig::default(),
        fonts: Fonts::new(Arc::clone(&body), Arc::clone(&body), 16.0, 1),
        body,
        mono: None,
        ai: ai_program(),
        run: None,
        runs: 0,
        speaker,
        listener,
        published: None,
        undumpable: None,
        talk_key: None,
        talk_button: false,
    };
    // Seats, keyboard and output scale first, so the first frame is right and gets the focus.
    for _ in 0..2 {
        queue
            .roundtrip(&mut app)
            .map_err(|e| ChatError::Connect(e.to_string()))?;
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
        .map_err(|e| ChatError::Loop(e.to_string()))?;
    Ok(app)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reply_text_is_paced_and_everything_else_is_not() {
        let start = Instant::now();
        let after = |ms| start + Duration::from_millis(ms);
        let wait = |ms, changes, waiting| {
            frame_wait(after(ms), changes, Some(start), waiting).map(|d| d.as_millis())
        };
        assert_eq!(wait(10, (false, false), None), None);
        assert_eq!(
            wait(10, (true, true), None),
            Some(0),
            "typing shows at once"
        );
        assert_eq!(wait(10, (false, true), None), Some(56));
        assert_eq!(wait(70, (false, true), None), Some(0));
        // The compositor has not asked for a frame yet; that is waited for only so long.
        assert_eq!(wait(10, (true, false), Some(start)), Some(40));
        assert_eq!(wait(60, (true, false), Some(start)), Some(0));
        assert_eq!(
            frame_wait(start, (false, true), None, None),
            Some(Duration::ZERO),
            "the first frame never waits"
        );
    }
}
