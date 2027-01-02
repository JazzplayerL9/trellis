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
use trellis_proto::chat_signal::{CHAT_PANEL_NAMESPACE, ChatAction, ChatSignal};

use trellis_proto::confirm::{Decision, Offer, random_question_token};

use super::confirm::{Asked, Card, ConfirmMessage, Link, is_late};
use super::control::{Claim, Heard, Instance};
use super::editor::MAX_INPUT_BYTES;
use super::hold::{Hold, why_no_click};
use super::keyboard::Keyboard;
use super::keys::Command;
use super::layout::Fonts;
use super::listen::publish::Listening;
use super::listen::{Event, Listener};
use super::listening::{Held, Talk, Undumpable, listener};
use super::model::{Ask, ChatModel, Phase};
use super::offer::Clock;
use super::presence::Presence;
use super::quiet::Quiet;
use super::render::{Hit, HitArea, View, render};
use super::resident::{SPEAK_COMMAND_ENV, VoiceNews};
use super::runner::{Run, RunMessage, ai_program, own_program};
use super::selection::Clicks;
use super::settings::Settings;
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

/// The format by which password managers mark a copy (`KeePassXC`, `KWallet`).
const PASSWORD_HINT: &str = "x-kde-passwordManagerHint";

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
    /// Something about the commands proposed in run number `.0`.
    Confirm(u64, ConfirmMessage),
    /// Clipboard text.
    Pasted(String),
    /// Something from the microphone or the recogniser, for recording number `.0`.
    Spoken(u64, Event),
    /// Whether unmuting the microphone worked.
    Unmuted(bool),
    /// What a memory command (undo) said.
    Memory(String),
    /// From the built-in voice.
    Voice(VoiceNews),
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
    /// The button went down on text and is still held.
    selecting: bool,
    clicks: Clicks,
    pub(super) model: ChatModel,
    view: View,
    theme: LiveTheme,
    pub(super) settings: Settings,
    /// When [`Self::look_at_thread`] last looked.
    pub(super) thread_seen: Option<Clock>,
    body: Arc<TextRenderer>,
    /// Loaded after the first frame, so looking the font up never delays opening.
    mono: Option<Arc<TextRenderer>>,
    fonts: Fonts,
    ai: PathBuf,
    run: Option<Run>,
    runs: u64,
    /// The supervisor's line for the current question, number [`Self::runs`].
    link: Option<Link>,
    /// The number and the token of the conversation, for what is allowed "for this chat".
    chat: (u64, Option<String>),
    /// What waits for the user's decision, always from question number [`Self::runs`].
    card: Option<Card>,
    /// When the last one went away.
    card_gone: Option<Instant>,
    /// When a key was last used (Control alone does not count: the chord that approves starts
    /// with it), or the keyboard came to the panel.
    pub(super) last_key: Option<Instant>,
    /// Since when the panel has had the keyboard, if the compositor gave it.
    focused_since: Option<Instant>,
    pub(super) speaker: Speaker,
    pub(super) listener: Listener,
    /// Held while the microphone is open.
    pub(super) published: Option<Listening>,
    /// Held while this process has what the user said.
    pub(super) undumpable: Option<Undumpable>,
    /// What in the panel is held to talk.
    held: Held,
    /// Nothing is approved while the user talks.
    pub(super) hold: Hold,
    /// When the spoken message under way, or the last one, began.
    pub(super) talk_since: Option<Instant>,
    /// Talking without the window.
    pub(super) quiet: Quiet,
}

impl App {
    /// Reads the user's config again: it may have changed since last time.
    fn load_look(&mut self) {
        let config = load_user_config_or_default();
        self.theme = LiveTheme::new(config.theme.clone());
        self.read_settings();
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

    pub(super) fn open(&mut self) {
        if self.panel.is_some() {
            return;
        }
        self.load_look();
        if self.settings.workflow.panel_speaks()
            && let Err(why) = self.speaker.prepare(&self.settings.voice)
        {
            self.model.set_notice(&why);
        }
        // Looked at before the first frame, which then says where a question goes.
        self.thread_seen = None;
        self.forget_old_threads();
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
        if focused {
            // What was typed until now was for another window.
            self.last_key = Some(Instant::now());
            self.focused_since = self.last_key;
        } else {
            self.focused_since = None;
            self.keyboard.release_all();
            self.keyboard.forget_modifiers();
            // The release of a key held here goes elsewhere, and with the button held something
            // else took over, such as the power menu. `Super+Ctrl+Space` is watched by the
            // compositor and does not need the focus.
            let key = self.held.key.take().is_some();
            if self.held.button.take().is_some() || key {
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

    /// Closes the panel. A running reply goes on, without proposing commands; speech stops.
    pub(super) fn close(&mut self) {
        self.end_question();
        self.panel = None;
        self.focused_since = None;
        self.areas.clear();
        self.keyboard.release_all();
        self.speaker.stop();
        self.quiet.end();
        self.hold.lift();
        self.cancel_talk();
        self.model.clear_notice();
        // What Ctrl+Enter was offered for is out of sight: the offer goes with it.
        self.model.end_offer();
    }

    fn on_incoming(&mut self, incoming: Incoming) {
        match incoming {
            Incoming::Signal(heard) => self.on_signal(heard),
            Incoming::Run(id, message) => self.on_run(id, message),
            Incoming::Confirm(id, message) => self.on_confirm(id, message),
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
            Incoming::Voice(VoiceNews::Problem(why)) => self.voice_failed(&why),
            Incoming::Voice(VoiceNews::Silent) => self.speaker.silent(),
        }
    }

    fn on_signal(&mut self, Heard { signal, sure }: Heard) {
        if let Some(on) = signal.blackout {
            self.set_blackout(on, sure);
        }
        self.quiet.locked = signal.locked.unwrap_or(self.quiet.locked);
        if signal.locked == Some(true) {
            self.quiet.hush();
            self.stop_run();
            self.close();
            return;
        }
        match signal.action {
            ChatAction::Toggle if self.panel.is_some() => self.close(),
            ChatAction::Toggle => self.open(),
            // Without a window there is nothing in the way.
            ChatAction::Hide if self.panel.is_none() => {}
            ChatAction::Hide => self.close(),
            ChatAction::Talk => self.chord_down(),
            ChatAction::TalkEnd => {
                let held = signal.held_ms.map(u64::from);
                self.chord_up(held.map(Duration::from_millis));
            }
            ChatAction::TalkKeep => self.keep_talk(),
            ChatAction::TalkDrop => {
                self.hold.lift();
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
            self.quiet.hush();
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
                let free = !self.listener.is_active();
                let audible = free && self.speaks();
                self.note_failure(&event);
                // A stopped reply may still have events under way.
                let mut spoken = if self.model.phase() == Phase::Running {
                    self.speaker.hear(&self.settings.voice, &event, audible)
                } else {
                    Ok(())
                };
                self.streamed = true;
                let reply = self.model.apply(event);
                self.follow_conversation();
                if let Some(reply) = reply
                    && audible
                    && spoken.is_ok()
                {
                    spoken = self.speaker.say(&self.settings.voice, &reply);
                }
                if let Err(why) = spoken {
                    self.voice_failed(&why);
                }
                let shown = self.panel.is_some() || self.is_quiet();
                if !(free && shown) || self.card.is_some() {
                    // The panel was closed meanwhile, or Ctrl+Enter belongs to the proposal.
                    self.model.end_offer();
                }
            }
            RunMessage::Ended(why) => {
                self.dirty = true;
                self.run = None;
                self.model.run_ended(&why);
                self.answer_ended();
                self.end_question_if_done();
                self.recheck_thread();
            }
        }
    }

    /// Nothing more can be proposed for the current question, and what was is withdrawn.
    fn end_question(&mut self) {
        self.link = None;
        self.drop_card();
    }

    /// Ends the question once its run is over and no card waits: whatever still has its token
    /// can then propose nothing.
    fn end_question_if_done(&mut self) {
        if self.run.is_none() && self.card.is_none() {
            self.end_question();
        }
    }

    /// Takes the card away and shows the reply's text again.
    fn drop_card(&mut self) -> Option<Card> {
        let card = self.card.take()?;
        self.card_gone = Some(Instant::now());
        self.model.set_reply_hidden(false);
        self.dirty = true;
        Some(card)
    }

    fn show_offer(&mut self, offer: Offer) {
        let Some(link) = &self.link else {
            return;
        };
        let question = self.model.question().unwrap_or_default();
        let (id, what) = (offer.id, offer.what.clone());
        // Ctrl+Enter was asked for something else until now: a press meant for that is no yes.
        let click_only = self.model.offer_message().is_some();
        // Not from this reply if that has ended.
        self.card = self
            .run
            .as_ref()
            .and_then(|_| Card::new(offer, (link.token(), question), Clock::now()))
            .map(|card| card.with_click_only(click_only));
        if self.card.is_none() {
            let _ = link.answer(id, what, Decision::No);
            return;
        }
        self.model.set_reply_hidden(true);
        if let Some(card) = &self.card {
            self.model.saw_card(&card.what().card_text());
        }
        // From now on Ctrl+Enter is for the proposal alone, also after it went away again.
        self.model.end_offer();
        // What it goes on to say could talk the user into it.
        self.speaker.mute_reply();
        self.call_for_approval();
    }

    fn on_confirm(&mut self, id: u64, message: ConfirmMessage) {
        // What an earlier question's connection still had to say.
        if id != self.runs || self.link.is_none() {
            return;
        }
        self.dirty = true;
        match message {
            ConfirmMessage::Offer(offer) => self.show_offer(offer),
            ConfirmMessage::Gone(id) => {
                if self.card.as_ref().is_some_and(|card| card.id() == id)
                    && let Some(card) = self.drop_card()
                {
                    // It may be the settings that took it away.
                    self.read_settings();
                    let expired = card.expired(Clock::now());
                    if expired {
                        self.model.note_expired();
                    }
                    let why = self.settings.why_gone(card.what().group(), expired);
                    self.model.set_notice(why);
                }
                self.end_question_if_done();
            }
            ConfirmMessage::Opened(name) => self.model.note_opened(&name),
            ConfirmMessage::Web(event) => self.model.note_web(&event),
            ConfirmMessage::Answered(result) => {
                match result {
                    Ok(report) => self.model.set_notice(&report.summary),
                    Err(error) => self.model.set_notice(&error.message),
                }
                self.end_question_if_done();
            }
            ConfirmMessage::Closed => self.end_question(),
        }
    }

    /// The user decided about the command on screen. Called for real input only.
    fn decide(&mut self, decision: Decision) {
        let (Some(card), Some(link)) = (self.drop_card(), &self.link) else {
            return;
        };
        self.dirty = true;
        if link
            .answer(card.id(), card.what().clone(), decision)
            .is_err()
        {
            self.model
                .set_notice("The supervisor is gone; nothing was done");
        }
    }

    /// Takes the keys that decide while a proposal waits. Returns whether the key was for it.
    /// Ctrl+Enter always is, whether it approves or not, and also just after the proposal went
    /// away: one press never answers for anything else as well.
    fn decide_by_key(&mut self, command: &Command, before: Option<Instant>) -> bool {
        // The chord to talk is held with Control: an Enter that slips in decides nothing.
        if *command == Command::Confirm && self.is_talking() {
            self.model.disarm();
            self.say("Ctrl+Enter decides nothing while you talk; let go and press it again");
            return true;
        }
        let Some(card) = &self.card else {
            let late = *command == Command::Confirm && is_late(self.card_gone, Instant::now());
            if late {
                self.say("The proposal is gone; press again if you mean something else");
            }
            return late;
        };
        let box_empty = self.model.editor.text().is_empty();
        match command {
            // First it takes back what is being said.
            Command::Close if self.listener.is_active() => return false,
            Command::Close => self.decide(Decision::No),
            Command::Confirm => {
                let on_screen = self.areas.iter().any(|a| a.hit == Hit::Run(card.id()));
                let used = (before, self.focused_since);
                if on_screen && card.takes_chord(Clock::now(), used, box_empty) {
                    self.decide(Decision::Yes);
                } else if card.is_click_only() {
                    self.say("Ctrl+Enter was offered for a note, so this takes a click");
                } else if box_empty {
                    self.not_yet();
                } else {
                    self.say("There is a message in the box: click the button to approve");
                }
            }
            Command::Send if box_empty => {
                self.say(if card.is_click_only() {
                    "Enter only sends messages: click the button"
                } else {
                    "Enter only sends messages: click the button or press Ctrl+Enter"
                });
            }
            _ => return false,
        }
        true
    }

    /// Whether nothing may be approved because the user talks, or did a moment ago.
    fn is_talking(&self) -> bool {
        self.listener.is_active() || self.hold.blocks(Instant::now())
    }

    /// What to say to a click on Run that came while [`Self::is_talking`].
    fn why_no_click(&self) -> &'static str {
        let talking = self.listener.is_active() || self.hold.is_down();
        // A click brings the keyboard, just before it is heard itself.
        let focused = self.focused_since.is_some() && !is_late(self.focused_since, Instant::now());
        why_no_click(talking, focused)
    }

    /// Looks whether the keys to talk are all up again.
    pub(super) fn settle_hold(&mut self) {
        let quiet = self.keyboard.modifiers_up() && !self.listener.is_active();
        self.hold.settle(quiet, Instant::now());
    }

    /// Whether a proposal waits.
    pub(super) const fn has_card(&self) -> bool {
        self.card.is_some()
    }

    /// Whether a proposal waits, or did at some time since the user began to talk.
    pub(super) fn card_met_talk(&self) -> bool {
        self.card.is_some() || (self.card_gone.is_some() && self.card_gone >= self.talk_since)
    }

    /// Says why a decision did not count.
    fn not_yet(&mut self) {
        let expired = self.card.as_ref().is_some_and(|c| c.expired(Clock::now()));
        self.say(if expired {
            "The proposal has expired"
        } else {
            "Read the proposal first, then decide again"
        });
    }

    pub(super) fn say(&mut self, notice: &str) {
        self.dirty = true;
        self.model.set_notice(notice);
    }

    pub(super) fn send(&mut self) {
        let home = std::env::var_os("HOME").map(PathBuf::from);
        let current = || {
            let runtime = trellis_proto::runtime_paths::runtime_base_dir().ok()?;
            trellis_proto::current_project::get(&runtime)
        };
        let text = self.model.editor.text();
        if let Some(switch) = super::workshop::parse(text, home.as_deref(), current) {
            if self.model.switch(switch) {
                self.end_question();
            }
            return;
        }
        // Before the new question is there: the card belongs to the old one.
        if self.model.phase() == Phase::Idle && !self.model.editor.text().trim().is_empty() {
            if !self.thread_is_told() {
                return;
            }
            self.end_question();
        }
        let Some(ask) = self.model.submit() else {
            return;
        };
        self.read_settings();
        self.quiet.sent(self.is_quiet());
        self.speaker.new_reply();
        if self.speaks()
            && let Err(why) = self.speaker.prepare(&self.settings.voice)
        {
            self.model.set_notice(&why);
        }
        self.view.scroll_to_end();
        self.runs += 1;
        self.follow_conversation();
        self.link = self.open_link(&ask);
        let sender = self.sender.clone();
        let question = self.link.as_ref().map(Link::token);
        let started = Run::start(&self.ai, self.runs, &ask, question, move |id, message| {
            let _ = sender.send(Incoming::Run(id, message));
        });
        match started {
            Ok(run) => self.run = Some(run),
            Err(why) => self.model.run_ended(&why),
        }
    }

    /// Gives a new conversation a new token, and ends what was allowed for the old one.
    fn follow_conversation(&mut self) {
        let now = self.model.conversation();
        if self.chat.0 == now {
            return;
        }
        self.chat = (now, random_question_token().ok());
        if let Some(link) = &self.link {
            let _ = link.end_chat();
        }
    }

    /// The line for what the AI asks the user, and the documents it opens, in the run that starts
    /// now: if the user allows commands, documents or web lookups, and always in a workshop chat, whose steps
    /// need approval.
    fn open_link(&self, ask: &Ask) -> Option<Link> {
        let in_workshop = ask.workshop.is_some();
        if !self.settings.asks() && !in_workshop {
            return None;
        }
        let socket = trellis_proto::runtime_paths::default_supervisor_socket_path().ok()?;
        let (sender, id) = (self.sender.clone(), self.runs);
        let asked = Asked {
            chat: self.chat.1.clone(),
            typed: if self.settings.web && !in_workshop {
                ask.lookup.clone()
            } else {
                Vec::new()
            },
        };
        Link::open(socket, asked, move |message| {
            let _ = sender.send(Incoming::Confirm(id, message));
        })
    }

    /// Ctrl+Enter: the one place where a key in the panel accepts or shares a memory
    /// entry. The model decides ([`ChatModel::confirm`]); it is asked only about a note
    /// that is on screen in an open panel.
    fn confirm(&mut self) {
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

    pub(super) fn stop_run(&mut self) {
        self.end_question();
        if self.model.stop()
            && let Some(run) = &self.run
        {
            run.stop();
        }
    }

    /// A key went down (`code` is its evdev code) at `time`, in event time.
    pub(super) fn key_pressed(&mut self, code: u32, time: u32) {
        self.settle_hold();
        let before = self.last_key;
        if !self.keyboard.is_control(code) {
            self.last_key = Some(Instant::now());
        }
        let Some(command) = self.keyboard.command(code) else {
            return;
        };
        if let Some((press, delay, interval)) = self.keyboard.pressed(code, &command) {
            let timer = Timer::from_duration(delay);
            let repeat = move |_, (): &mut (), app: &mut Self| {
                let Some(code) = app.keyboard.repeating(press) else {
                    return TimeoutAction::Drop;
                };
                // The modifiers may have changed since: Shift+Enter repeats, Ctrl+Enter never.
                if let Some(command) = app.keyboard.command(code).filter(Command::repeats) {
                    app.last_key = Some(Instant::now());
                    app.perform(command);
                }
                TimeoutAction::ToDuration(interval)
            };
            if let Err(err) = self.handle.insert_source(timer, repeat) {
                tracing::warn!(error = %err.error, "key repeat is unavailable");
            }
        }
        if command == Command::Talk {
            self.held.key = Some((code, time));
        }
        if !self.decide_by_key(&command, before) {
            self.perform(command);
        }
    }

    /// The key with evdev code `code` went up at `time`.
    pub(super) fn key_released(&mut self, code: u32, time: u32) {
        self.settle_hold();
        self.keyboard.released(code);
        if let Some((_, down)) = self.held.key.take_if(|(key, _)| *key == code) {
            self.talk(Talk::release(down, time));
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
            Command::Switch => self.switch_thread(),
            Command::Copy => match self.view.selected_text() {
                Some(text) => self.copy_text(text, "Copied"),
                None => self.copy(None),
            },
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
            // Handled above.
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
                self.held.button = Some(self.held.clicked);
                self.talk(Talk::Press);
            }
            Hit::Unmute => self.unmute(),
            Hit::Switch => self.switch_thread(),
            Hit::Copy(id) => self.copy(Some(id)),
            // Only for the command that is on screen now.
            Hit::Run(id) | Hit::ForChat(id) | Hit::Cancel(id) => {
                let decision = match hit {
                    Hit::Run(_) => Decision::Yes,
                    Hit::ForChat(_) => Decision::ForChat,
                    _ => Decision::No,
                };
                let run = decision != Decision::No;
                match &self.card {
                    Some(card) if card.id() != id => {}
                    Some(_) if run && self.is_talking() => {
                        self.say(self.why_no_click());
                    }
                    Some(card) if run && !card.takes_click(Clock::now(), self.focused_since) => {
                        self.not_yet();
                    }
                    _ => self.decide(decision),
                }
            }
        }
    }

    /// A pointer button went down at surface position `(x, y)`, at `time` in event time.
    pub(super) fn pointer_pressed(&mut self, (x, y): (f64, f64), time: u32) {
        self.held.clicked = time;
        let scale = f64::from(self.scale);
        // Any click in the panel calls off a share that waits for its second press.
        if self.model.disarm() {
            self.dirty = true;
        }
        if let Some(hit) = super::render::hit_test(&self.areas, x * scale, y * scale) {
            self.model.clear_notice();
            self.click(hit);
            return;
        }
        let at = (x * scale, y * scale);
        if self.model.blackout() || !self.view.is_text_row(at.1) {
            return;
        }
        let clicks = self.clicks.press(at, time, scale);
        self.view.select_from(at, clicks, &self.fonts);
        self.selecting = true;
        self.dirty = true;
    }

    /// The pointer is at surface position `(x, y)`.
    pub(super) fn pointer_moved(&mut self, (x, y): (f64, f64)) {
        let scale = f64::from(self.scale);
        if self.selecting && self.view.select_to((x * scale, y * scale), &self.fonts) {
            self.dirty = true;
        }
    }

    /// The pointer button went up, wherever it is by now.
    pub(super) fn pointer_released(&mut self, time: u32) {
        self.selecting = false;
        if let Some(down) = self.held.button.take() {
            self.talk(Talk::release(down, time));
        }
    }

    /// The pointer left while its button was down, or there is no pointer any more.
    pub(super) fn pointer_lost(&mut self) {
        self.selecting = false;
        if self.held.button.take().is_some() {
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
        if let Some(text) = self.model.reply_text(id) {
            self.copy_text(text, "Copied the reply");
        }
    }

    fn copy_text(&mut self, text: String, notice: &str) {
        let (Some(manager), Some(device)) = (&self.data_devices, &self.data_device) else {
            self.model.set_notice("The clipboard is not available");
            return;
        };
        let source = manager.create_copy_paste_source(&self.qh, TEXT_MIMES);
        source.set_selection(device, self.serial);
        self.copied = Some((source, text.into()));
        self.model.set_notice(notice);
    }

    fn paste(&mut self) {
        let Some(offer) = self
            .data_device
            .as_ref()
            .and_then(|device| device.data().selection_offer())
        else {
            return;
        };
        if offer.with_mime_types(|offered| offered.iter().any(|o| o == PASSWORD_HINT)) {
            // What is sent to an online provider cannot be taken back.
            self.model
                .set_notice("Not pasted: your password manager marked it as secret");
            return;
        }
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
            (&self.model, self.card.as_ref()),
            &mut self.view,
        );
        // With the frame that shows the card, so that nothing is above it from the start.
        panel.layer.set_layer(if self.card.is_some() {
            Layer::Overlay
        } else {
            Layer::Top
        });
        let surface = panel.layer.wl_surface();
        surface.set_buffer_scale(scale);
        surface.damage_buffer(0, 0, wi, hi);
        surface.frame(&self.qh, surface.clone());
        buffer.attach_to(surface).map_err(|e| e.to_string())?;
        panel.layer.commit();
        let now = Instant::now();
        panel.waiting_since = Some(now);
        if let Some(card) = &mut self.card {
            let run = Hit::Run(card.id());
            card.drawn(now, self.areas.iter().any(|a| a.hit == run));
        }
        if !self.model.blackout() {
            self.quiet.seen();
        }
        if self.card.is_none() && !self.model.blackout() {
            self.model.thread.shown();
        }
        // From here the offer's note, as it reads now, is on its way to the screen.
        self.model.offer_painted(now);
        Ok(())
    }
}

/// `trellis-shell --chat`: becomes the display's chat panel and opens it, or toggles the one
/// already running and returns.
///
/// `talk`: it was started for `Super+Ctrl+Space`, and what to do comes from the compositor.
/// `blackout` says whether Privacy Blackout is on, if the caller knows.
///
/// # Errors
/// [`ChatError`] if the panel cannot start or loses the compositor. Whatever it was running has
/// been stopped by then.
pub fn run_chat_panel(
    wayland_socket: Option<&Path>,
    blackout: Option<bool>,
    talk: bool,
) -> Result<(), ChatError> {
    let request = ChatSignal {
        action: if talk {
            ChatAction::Status
        } else {
            ChatAction::Toggle
        },
        blackout,
        locked: None,
        held_ms: None,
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
    // With a window, it comes even if the keys are up again before there was anybody to tell.
    if talk {
        app.read_settings();
        if app.settings.workflow.chord().window {
            app.open();
        }
    }
    app.forget_threads_hourly();

    let result = loop {
        let (offer, thread, quiet) = (app.offer_wait(), app.thread_wait(), app.show_presence());
        let wait = app.draw_if_due().or_else(|| app.idle_wait());
        let wait = [wait, offer, thread, quiet].into_iter().flatten().min();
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
        Arc::new(move |news| {
            let _ = problems.send(Incoming::Voice(news));
        }),
    );
    let listener = listener(&sender);
    let supervisor = trellis_proto::runtime_paths::default_supervisor_socket_path()?;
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
        selecting: false,
        clicks: Clicks::default(),
        model: ChatModel::default(),
        view: View::default(),
        theme: LiveTheme::new(trellis_proto::config::ThemeConfig::default()),
        settings: Settings::default(),
        thread_seen: None,
        fonts: Fonts::new(Arc::clone(&body), Arc::clone(&body), 16.0, 1),
        body,
        mono: None,
        ai: ai_program(),
        run: None,
        runs: 0,
        link: None,
        chat: (0, random_question_token().ok()),
        card: None,
        card_gone: None,
        last_key: None,
        focused_since: None,
        speaker,
        listener,
        published: None,
        undumpable: None,
        held: Held::default(),
        hold: Hold::default(),
        talk_since: None,
        quiet: Quiet::new(Presence::new(supervisor)),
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
