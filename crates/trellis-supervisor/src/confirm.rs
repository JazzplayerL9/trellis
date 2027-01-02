//! The one thing the AI has proposed and the user has not decided about yet.
//!
//! What it is does not matter here ([`Proposal`]).
//!
//! # Who can approve
//! The chat panel opens a connection of its own for each question
//! ([`trellis_proto::IpcRequest::ShowOffers`]) and names it with a random token. Only a
//! proposal that carries the same token is shown there, so an AI started anywhere else
//! (`trellis-ai ask` in a terminal) cannot put one in front of the user, and only that very
//! connection can answer it. Its role is checked like every privileged one
//! ([`crate::role_verify`], including what that check cannot promise: another program of the
//! same user that is not sandboxed can pass for the panel).
//!
//! # What an approval is good for
//! For the exact content that was shown (which may say that it is good for more, see
//! [`crate::consent`]), once, within [`OFFER_LIFETIME`], which goes on while
//! the computer sleeps ([`Clock`]). The answer repeats
//! it; if anything differs, the offer is used up and nothing happens. While one is waiting no
//! other is taken, so it cannot be swapped under the user's finger, and a question gets at
//! most [`MAX_OFFERS`]. After one that nobody decided about in time it gets no other: a press
//! meant for the old one must not find a new one.
//!
//! # "For this chat"
//! The panel names the conversation too, with another random token, and the user may allow
//! opening the same again until it ends ([`Decision::ForChat`],
//! [`trellis_proto::documents::ChatScope`]). That is kept here, in memory only. It counts for
//! questions of the same conversation, while the panel has them open, and is forgotten when the
//! panel names another one or says it is over ([`ConfirmingPanel::end_chat`]), on lock and
//! blackout, and when opening is no longer allowed. A reload keeps the supervisor running; the
//! panel starts anew then, with a new token.
//!
//! # Nothing else moves
//! While one is waiting, every action of the AI is refused ([`ConfirmDesk::admit_action`]), its
//! undo too: it could put a widget with its own text, or a window, next to what the user is
//! deciding about. For the same reason nothing is offered once the AI was let change a widget
//! in answer to the same question. Any AI counts, not only the one that proposed. What cannot
//! be prevented here: a widget made or changed for an earlier question (its script may show
//! something new at any time), an application or web page opened before, and whatever the AI
//! wrote or said until then.
//!
//! # Who hears the decision
//! Whoever asked with [`ConfirmDesk::ask`] waits for it ([`Asking`]) and learns yes or no;
//! "no" also stands for "too late" and "gone". Whoever used [`ConfirmDesk::offer`] is not told.
//!
//! # When it goes away
//! When the one who asked stops waiting; the question then gets no other, for the same reason
//! as above.
//!
//! With its connection: the panel closes that for a new question, Stop, when it is closed
//! itself, and on blackout. Blackout and lock (which need not black out) also end it from this
//! side, and so does a configuration that no longer lets the AI propose it, or cannot be read.
//!
//! # The web
//! A question brings along what of the user's typing a web lookup may use, and a lookup lives as
//! long as its question: see [`Lookup`] and [`crate::web`].
//!
//! # Audit log
//! [`ConfirmEvent`] for every step, but the content only once a person has approved it.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use tokio::sync::{mpsc, oneshot, watch};
use tracing::warn;
use trellis_machine::processes::Identity;
use trellis_proto::clock::Clock;
use trellis_proto::confirm::{
    ConfirmEvent, ConfirmLogEntry, Decision, OFFER_LIFETIME, Offer, Origin, Proposal,
};
use trellis_proto::documents::{ChatScope, Document};
use trellis_proto::system_report::ReportKind;
use trellis_proto::terminal_command::TerminalCommand;
use trellis_proto::web::Lane;
use trellis_proto::{ActionError, ActionErrorCode, SupervisorEvent};

use crate::actions::ActionLog;
use crate::consent::Consent;
use crate::services::Service;

mod web;

use web::WebRead;
pub use web::{Lookup, MAX_ACTIONS_AFTER_WEB, MAX_LOOKUPS, WEB_READ_FILE};

/// How often the wall clock is looked at while a proposal waits: timers stand still during
/// sleep. Longer than a decision after waking may take, which is why [`ConfirmDesk::decide`]
/// looks for itself.
const LOOK_AGAIN: Duration = Duration::from_secs(1);

/// Most proposals for one question, so that Cancel cannot be worn down.
pub const MAX_OFFERS: u32 = 3;

/// Most different things allowed for one chat. After that the user is asked again.
const MAX_CHAT_SCOPES: usize = 32;

/// The conversation of the question the panel shows, or showed last.
#[derive(Debug)]
struct Chat {
    token: String,
    /// Tells it from the same conversation before a lock, for which something was allowed.
    number: u64,
    allowed: Vec<ChatScope>,
    /// What the AI is told about the machine without asking again.
    reports: Vec<ReportKind>,
}

/// Names a conversation for [`ConfirmDesk::allow_for_chat`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChatNumber(u64);

#[derive(Debug)]
struct Pending {
    offer: Offer,
    since: Clock,
    /// Who waits for the decision. Dropped without an answer, it means no.
    asker: Option<oneshot::Sender<Proposal>>,
}

/// Whether an offer counts against [`MAX_OFFERS`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    First,
    Next,
}

/// Someone waiting for the user's decision. Dropping it withdraws what was asked.
#[derive(Debug)]
pub struct Asking {
    desk: ConfirmDesk,
    id: u64,
    answer: oneshot::Receiver<Proposal>,
}

impl Asking {
    /// What the user approved, or `None` for anything else. Safe to drop and call again until
    /// it has answered.
    pub async fn decision(&mut self) -> Option<Proposal> {
        (&mut self.answer).await.ok()
    }
}

impl Drop for Asking {
    fn drop(&mut self) {
        self.desk.withdraw(self.id);
    }
}

/// Something the user approved, to be carried out now.
#[derive(Debug)]
pub struct Approved {
    /// What.
    pub what: Proposal,
    /// The chat to allow it for once it was carried out, if they said so.
    pub chat: Option<ChatNumber>,
    asker: Option<oneshot::Sender<Proposal>>,
}

impl Approved {
    /// Tells whoever waits for the decision, who then carries it out.
    ///
    /// # Errors
    /// [`ActionErrorCode::NotFound`] if nobody waits any more.
    pub fn hand_back(self) -> Result<(), ActionError> {
        self.asker
            .and_then(|asker| asker.send(self.what).ok())
            .ok_or_else(gone)
    }
}

/// The question the panel is showing.
#[derive(Debug)]
struct Question {
    generation: u64,
    token: String,
    events: mpsc::UnboundedSender<SupervisorEvent>,
    offers: u32,
    /// Why nothing more is offered for it, for the model.
    shut: Option<&'static str>,
    pending: Option<Pending>,
    /// What a web lookup may use; `None` if the question was not typed.
    lane: Option<Lane>,
    lookups: u32,
    /// A lookup is under way.
    looking: bool,
    /// Lookups end when this is dropped.
    alive: watch::Sender<()>,
}

/// A question as the panel shows it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ShownQuestion {
    /// Names it.
    pub token: String,
    /// Names the conversation it is part of.
    pub chat: Option<String>,
    /// The typed messages a web lookup may use, itself first.
    pub typed: Vec<String>,
}

#[derive(Debug, Default)]
struct State {
    question: Option<Question>,
    last_generation: u64,
    chat: Option<Chat>,
    last_chat: u64,
    /// The user did not agree to have documents opened without asking.
    standing_declined: bool,
    /// Stamps of the scenes that the AI may not start without asking, as the user said.
    declined_scenes: BTreeSet<String>,
    /// The conversations that hold text from the web.
    web_read: WebRead,
    /// What the AI did on the desktop for the newest question.
    actions: u32,
    /// The processes the AI was last told of, and the conversation that was in.
    listed: Option<(u64, Vec<Identity>)>,
    /// The same of services.
    services: Option<(u64, Vec<Service>)>,
}

/// Holds what is pending; see the [module docs](self).
#[derive(Debug, Clone)]
pub struct ConfirmDesk {
    state: Arc<Mutex<State>>,
    lifetime: Duration,
    log: Option<ActionLog>,
    dir: Option<String>,
    consent: Consent,
    /// Where the conversations that have read from the web are kept; they outlive this program.
    web_mark: Option<PathBuf>,
    /// Where `trellis-ai` keeps the conversations.
    conversations: Option<PathBuf>,
}

impl Default for ConfirmDesk {
    fn default() -> Self {
        Self {
            state: Arc::default(),
            lifetime: OFFER_LIFETIME,
            log: None,
            dir: None,
            consent: Consent::default(),
            web_mark: None,
            conversations: None,
        }
    }
}

/// The panel connection's end of a question. Dropping it ends the question.
#[derive(Debug)]
pub struct ConfirmingPanel {
    desk: ConfirmDesk,
    generation: u64,
    events: mpsc::UnboundedReceiver<SupervisorEvent>,
}

impl ConfirmingPanel {
    /// The next thing to tell the panel: an offer to show, or that one is gone. `None` once
    /// the question is over. Safe to drop and call again.
    pub async fn next(&mut self) -> Option<SupervisorEvent> {
        loop {
            let left = self.desk.time_left(self.generation, Clock::now());
            let expiry = async {
                match left {
                    Some(left) => tokio::time::sleep(left.min(LOOK_AGAIN)).await,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                biased;
                event = self.events.recv() => return event,
                () = expiry => {
                    if let Some(id) = self.desk.expire(self.generation, Clock::now()) {
                        return Some(SupervisorEvent::OfferGone(id));
                    }
                }
            }
        }
    }

    /// Takes the user's decision about offer `id`, shown as `shown`. Returns what to carry
    /// out if they approved it.
    ///
    /// # Errors
    /// [`ActionErrorCode::NotFound`] if that offer is not waiting (any more), and
    /// [`ActionErrorCode::Invalid`] if something else was shown, which uses it up.
    pub fn decide(
        &self,
        id: u64,
        shown: &Proposal,
        decision: Decision,
    ) -> Result<Option<Approved>, ActionError> {
        self.desk
            .decide(self.generation, Clock::now(), id, shown, decision)
    }

    /// The conversation is over; the question may go on.
    pub fn end_chat(&self) {
        let mut state = self.desk.state();
        if state
            .question
            .as_ref()
            .is_some_and(|q| q.generation == self.generation)
        {
            state.chat = None;
        }
    }
}

impl Drop for ConfirmingPanel {
    fn drop(&mut self) {
        self.desk.end(Some(self.generation));
    }
}

const TOO_LATE: &str = "The user did not decide about the last proposal in time. Do not propose \
                        more for this question; they can ask again.";

const WITHDRAWN: &str = "The last proposal was withdrawn before the user decided. Do not \
                         propose more for this question; they can ask again.";

const WIDGET_CHANGED: &str = "Nothing can be proposed after a widget was changed in answer to \
                              the same question. Tell the user instead; they can ask again.";

const NOT_ENDED: &str = "The user did not want that program ended. Do not propose more for this \
                         question; they can ask again.";

fn gone() -> ActionError {
    ActionError::new(
        ActionErrorCode::NotFound,
        "That is no longer waiting for a decision; ask again.",
    )
}

impl ConfirmDesk {
    /// A desk that keeps its log in `log`'s folder.
    #[must_use]
    pub fn with_log(log: ActionLog) -> Self {
        Self {
            log: Some(log),
            ..Self::default()
        }
    }

    /// Lets offers wait for `lifetime` instead (tests).
    #[must_use]
    pub const fn with_lifetime(mut self, lifetime: Duration) -> Self {
        self.lifetime = lifetime;
        self
    }

    /// Commands run in `dir`; without one none can be proposed.
    #[must_use]
    pub fn with_dir(mut self, dir: Option<String>) -> Self {
        self.dir = dir;
        self
    }

    /// Keeps what the user agrees to for good there.
    #[must_use]
    pub fn with_consent(mut self, consent: Consent) -> Self {
        self.consent = consent;
        self
    }

    /// Whether the user said no, or nothing in time, when asked to agree to something for good.
    /// Kept until the supervisor ends, so that they are not worn down.
    #[must_use]
    pub fn standing_declined(&self) -> bool {
        self.state().standing_declined
    }

    fn note_declined(&self, what: &Proposal) {
        match what {
            Proposal::OpenDocument(offer) if offer.standing => {
                self.state().standing_declined = true;
            }
            Proposal::StartScene(offer) if offer.standing => {
                let stamp = offer.plan.stamp.clone();
                self.state().declined_scenes.insert(stamp);
            }
            Proposal::EndProgram(_) => {
                if let Some(question) = self.state().question.as_mut() {
                    question.shut = Some(NOT_ENDED);
                }
            }
            _ => {}
        }
    }

    /// The same as [`Self::standing_declined`] for the scene with this stamp.
    #[must_use]
    pub fn scene_declined(&self, stamp: &str) -> bool {
        self.state().declined_scenes.contains(stamp)
    }

    /// What the user agreed to for good.
    #[must_use]
    pub const fn consent(&self) -> &Consent {
        &self.consent
    }

    /// `command` in the folder commands run in, checked.
    ///
    /// # Errors
    /// Why it cannot be proposed, as a sentence for the model.
    pub fn place(&self, command: String) -> Result<TerminalCommand, ActionError> {
        let what = TerminalCommand {
            command,
            dir: self.dir.clone().unwrap_or_default(),
        };
        what.validate()?;
        Ok(what)
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Writes one log line. `approved` is given for [`ConfirmEvent::Approved`] and
    /// [`ConfirmEvent::ApprovedForChat`] alone.
    pub fn record(&self, event: ConfirmEvent, approved: Option<&Proposal>) {
        let Some(log) = &self.log else {
            return;
        };
        let entry = ConfirmLogEntry {
            time: std::time::SystemTime::now().into(),
            confirm_event: event,
            approved: approved.map(Proposal::for_log),
        };
        if let Err(err) = log.append_decision(&entry) {
            warn!(error = %err, "could not write the log of decisions");
        }
    }

    /// The panel shows the question named `token` now, part of the conversation named `chat`; an
    /// earlier one is over. So is what was allowed for any other conversation.
    #[must_use]
    pub fn open(&self, token: String, chat: Option<String>) -> ConfirmingPanel {
        self.open_question(ShownQuestion {
            token,
            chat,
            ..ShownQuestion::default()
        })
    }

    /// [`Self::open`], with everything the panel says about the question.
    #[must_use]
    pub fn open_question(&self, shown: ShownQuestion) -> ConfirmingPanel {
        let ShownQuestion { token, chat, typed } = shown;
        self.end(None);
        let (tx, events) = mpsc::unbounded_channel();
        let mut state = self.state();
        if state.chat.as_ref().map(|c| &c.token) != chat.as_ref() {
            state.last_chat = state.last_chat.wrapping_add(1);
            let number = state.last_chat;
            state.chat = chat.map(|token| Chat {
                token,
                number,
                allowed: Vec::new(),
                reports: Vec::new(),
            });
        }
        state.last_generation = state.last_generation.wrapping_add(1);
        let generation = state.last_generation;
        state.question = Some(Question {
            generation,
            token,
            events: tx,
            offers: 0,
            shut: None,
            pending: None,
            lane: Lane::new(&typed),
            lookups: 0,
            looking: false,
            alive: watch::channel(()).0,
        });
        state.actions = 0;
        drop(state);
        ConfirmingPanel {
            desk: self.clone(),
            generation,
            events,
        }
    }

    /// Ends the question, or only question `generation`. A waiting offer goes with it.
    pub fn end(&self, generation: Option<u64>) {
        self.end_if(|q| generation.is_none_or(|g| g == q.generation));
    }

    /// Ends the question and forgets what was allowed for its conversation.
    pub fn end_all(&self) {
        self.forget_chat();
        self.forget_listed();
        self.end(None);
    }

    /// Forgets what was allowed for the conversation.
    pub fn forget_chat(&self) {
        self.state().chat = None;
    }

    /// The AI is told of `listed` now, and of none before.
    pub fn note_listed(&self, listed: Vec<Identity>) {
        let conversation = self.conversation();
        self.state().listed = conversation.map(|number| (number, listed));
    }

    fn forget_listed(&self) {
        let mut state = self.state();
        state.listed = None;
        state.services = None;
    }

    /// The AI is told of the failed `services` now, and of none before.
    pub fn note_services(&self, services: Vec<Service>) {
        let conversation = self.conversation();
        self.state().services = conversation.map(|number| (number, services));
    }

    /// The service with this `number`, from 1, in the list the AI was told of last, in the
    /// conversation under way.
    #[must_use]
    pub fn service(&self, number: usize) -> Option<Service> {
        let conversation = self.conversation()?;
        let told = self.state().services.clone();
        let (_, services) = told.filter(|(told_in, _)| *told_in == conversation)?;
        services.into_iter().nth(number.checked_sub(1)?)
    }

    /// Whether the AI was told of `process` last, in the conversation under way.
    #[must_use]
    pub fn was_listed(&self, process: Identity) -> bool {
        let conversation = self.conversation();
        let state = self.state();
        state.listed.as_ref().is_some_and(|(number, listed)| {
            Some(*number) == conversation && listed.contains(&process)
        })
    }

    /// Whether the user allowed opening `document` for the conversation that question `token`,
    /// which the panel has open, is part of.
    #[must_use]
    pub fn chat_allows(&self, token: &str, document: &Document) -> bool {
        let Some(scope) = document.chat_scope() else {
            return false;
        };
        let state = self.state();
        state.question.as_ref().is_some_and(|q| q.token == token)
            && state
                .chat
                .as_ref()
                .is_some_and(|chat| chat.allowed.contains(&scope))
    }

    /// Allows opening `document` and its like for the conversation `chat`, unless that is over.
    pub fn allow_for_chat(&self, chat: ChatNumber, document: &Document) {
        let Some(scope) = document.chat_scope() else {
            return;
        };
        let mut state = self.state();
        if let Some(chat) = state.chat.as_mut().filter(|c| c.number == chat.0)
            && chat.allowed.len() < MAX_CHAT_SCOPES
            && !chat.allowed.contains(&scope)
        {
            chat.allowed.push(scope);
        }
    }

    /// Whether the user allowed reports about `kind` for the conversation that question `token`,
    /// which the panel has open, is part of.
    #[must_use]
    pub fn chat_allows_report(&self, token: &str, kind: ReportKind) -> bool {
        let state = self.state();
        state.question.as_ref().is_some_and(|q| q.token == token)
            && state
                .chat
                .as_ref()
                .is_some_and(|chat| chat.reports.contains(&kind))
    }

    /// Allows reports about `kind` for the conversation `chat`, unless that is over.
    pub fn allow_report_for_chat(&self, chat: ChatNumber, kind: ReportKind) {
        let mut state = self.state();
        if let Some(chat) = state.chat.as_mut().filter(|c| c.number == chat.0)
            && !chat.reports.contains(&kind)
        {
            chat.reports.push(kind);
        }
    }

    /// Forgets which reports were allowed for the conversation.
    pub fn forget_reports(&self) {
        self.forget_listed();
        let mut state = self.state();
        if let Some(chat) = state.chat.as_mut() {
            chat.reports.clear();
        }
    }

    /// Ends the question if an offer waits that is one of `which`.
    pub fn end_waiting(&self, which: impl Fn(&Proposal) -> bool) {
        self.end_if(|q| q.pending.as_ref().is_some_and(|p| which(&p.offer.what)));
    }

    fn end_if(&self, which: impl FnOnce(&Question) -> bool) {
        let ended = {
            let mut state = self.state();
            state.question.take_if(|q| which(q))
        };
        if let Some(Question {
            pending: Some(pending),
            events,
            ..
        }) = ended
        {
            let _ = events.send(SupervisorEvent::OfferGone(pending.offer.id));
            self.record(ConfirmEvent::Withdrawn, None);
        }
    }

    /// Whether the AI may act now. `on_widgets` says that the action changes a widget, after
    /// which the open question gets no more proposals.
    ///
    /// # Errors
    /// [`ActionErrorCode::RateLimited`] while a proposal waits for the user's decision.
    pub fn admit_action(&self, on_widgets: bool) -> Result<(), ActionError> {
        let mut state = self.state();
        if let Some(question) = state.question.as_mut() {
            if question.pending.is_some() {
                return Err(ActionError::new(
                    ActionErrorCode::RateLimited,
                    "A proposal is waiting for the user's decision, and nothing else can be done \
                     until then. Finish your reply.",
                ));
            }
            if on_widgets {
                question.shut = Some(WIDGET_CHANGED);
            }
        }
        drop(state);
        Ok(())
    }

    /// Tells the panel, if it shows a question, that a document was opened or a scene started. The token does not
    /// matter: the user should know whichever AI did it.
    pub fn tell_opened(&self, name: &str) {
        if let Some(question) = &self.state().question {
            let _ = question.events.send(SupervisorEvent::DocumentOpened {
                name: name.to_owned(),
            });
        }
    }

    /// Shows `what` in the panel, if question `token` is open there and nothing is waiting.
    ///
    /// # Errors
    /// Why not, as a sentence for the model.
    pub fn offer(&self, token: &str, what: Proposal) -> Result<(), ActionError> {
        self.show(token, what, None, Step::First).map(|_| ())
    }

    /// Like [`Self::offer`], for one who waits for the decision.
    ///
    /// # Errors
    /// As for [`Self::offer`].
    pub fn ask(&self, token: &str, what: Proposal) -> Result<Asking, ActionError> {
        self.ask_at(token, what, Step::First)
    }

    /// [`Self::ask`] for the next step of something the user has just agreed to. It is asked
    /// even if [`MAX_OFFERS`] is reached, as the first step would otherwise end half-way.
    ///
    /// # Errors
    /// As for [`Self::offer`].
    pub fn ask_next(&self, token: &str, what: Proposal) -> Result<Asking, ActionError> {
        self.ask_at(token, what, Step::Next)
    }

    fn ask_at(&self, token: &str, what: Proposal, step: Step) -> Result<Asking, ActionError> {
        let (asker, answer) = oneshot::channel();
        let id = self.show(token, what, Some(asker), step)?;
        Ok(Asking {
            desk: self.clone(),
            id,
            answer,
        })
    }

    /// Takes offer `id` back if it still waits, because nobody waits for the decision any more.
    fn withdraw(&self, id: u64) {
        let withdrawn = {
            let mut state = self.state();
            state.question.as_mut().is_some_and(|question| {
                let waited = question.pending.take_if(|p| p.offer.id == id).is_some();
                if waited {
                    question.shut = Some(WITHDRAWN);
                    let _ = question.events.send(SupervisorEvent::OfferGone(id));
                }
                waited
            })
        };
        if withdrawn {
            self.record(ConfirmEvent::Withdrawn, None);
        }
    }

    /// Whether something could be offered for question `token` now.
    ///
    /// # Errors
    /// Why not, as a sentence for the model.
    pub fn check_offer(&self, token: &str) -> Result<(), ActionError> {
        Self::may_offer(&mut self.state(), token, Step::First).map(|_| ())
    }

    fn may_offer<'a>(
        state: &'a mut State,
        token: &str,
        step: Step,
    ) -> Result<&'a mut Question, ActionError> {
        let Some(question) = state.question.as_mut().filter(|q| q.token == token) else {
            return Err(ActionError::new(
                ActionErrorCode::Unsupported,
                "This can only be proposed in answer to the question the Trellis chat panel is \
                 showing, and it is closed or shows another one. Tell the user instead.",
            ));
        };
        if question.pending.is_some() {
            return Err(ActionError::new(
                ActionErrorCode::RateLimited,
                "Another proposal is still waiting for the user's decision. Do not propose more; \
                 finish your reply.",
            ));
        }
        if let Some(why) = question.shut {
            return Err(ActionError::new(ActionErrorCode::RateLimited, why));
        }
        // Titles from the web would appear next to the card.
        if question.looking {
            return Err(ActionError::new(
                ActionErrorCode::RateLimited,
                "Wait for the web lookup to end first.",
            ));
        }
        if step == Step::First && question.offers >= MAX_OFFERS {
            return Err(ActionError::new(
                ActionErrorCode::RateLimited,
                "Enough was proposed for this question. Finish your reply; the user \
                 can ask again.",
            ));
        }
        Ok(question)
    }

    /// Shows `what` and returns the offer's id.
    fn show(
        &self,
        token: &str,
        what: Proposal,
        asker: Option<oneshot::Sender<Proposal>>,
        step: Step,
    ) -> Result<u64, ActionError> {
        // Not in the log or anywhere else before the user has decided.
        let id = random_id().map_err(|e| {
            ActionError::new(ActionErrorCode::Failed, format!("No random numbers: {e}"))
        })?;
        let mut state = self.state();
        let question = Self::may_offer(&mut state, token, step)?;
        let offer = Offer {
            id,
            what,
            origin: Origin::Question(token.to_owned()),
            expires_in_ms: u64::try_from(self.lifetime.as_millis()).unwrap_or(u64::MAX),
        };
        if question
            .events
            .send(SupervisorEvent::Offer(offer.clone()))
            .is_err()
        {
            return Err(gone());
        }
        question.offers += 1;
        question.pending = Some(Pending {
            offer,
            since: Clock::now(),
            asker,
        });
        drop(state);
        self.record(ConfirmEvent::Proposed, None);
        Ok(id)
    }

    /// How much longer the offer of question `generation` waits, if one does.
    fn time_left(&self, generation: u64, now: Clock) -> Option<Duration> {
        self.state()
            .question
            .as_ref()
            .filter(|q| q.generation == generation)
            .and_then(|q| q.pending.as_ref())
            .map(|pending| self.lifetime.saturating_sub(now.passed(pending.since)))
    }

    fn is_over(&self, pending: &Pending, now: Clock) -> bool {
        now.passed(pending.since) >= self.lifetime
    }

    /// Drops the offer of question `generation` if its time is over. Returns its id.
    fn expire(&self, generation: u64, now: Clock) -> Option<u64> {
        let expired = {
            let mut state = self.state();
            let question = state
                .question
                .as_mut()
                .filter(|q| q.generation == generation)?;
            let expired = question.pending.take_if(|p| self.is_over(p, now))?;
            question.shut = Some(TOO_LATE);
            drop(state);
            expired
        };
        self.note_declined(&expired.offer.what);
        self.record(ConfirmEvent::Expired, None);
        Some(expired.offer.id)
    }

    fn decide(
        &self,
        generation: u64,
        now: Clock,
        id: u64,
        shown: &Proposal,
        decision: Decision,
    ) -> Result<Option<Approved>, ActionError> {
        // Taken out in the same step as it is checked: it can never count twice.
        let (pending, chat) = {
            let mut state = self.state();
            let chat = state.chat.as_ref().map(|chat| ChatNumber(chat.number));
            state
                .question
                .as_mut()
                .filter(|q| q.generation == generation)
                .and_then(|q| {
                    let pending = q.pending.take_if(|p| p.offer.id == id)?;
                    if self.is_over(&pending, now) {
                        q.shut = Some(TOO_LATE);
                    }
                    Some((pending, chat))
                })
        }
        .ok_or_else(gone)?;
        if self.is_over(&pending, now) {
            self.note_declined(&pending.offer.what);
            self.record(ConfirmEvent::Expired, None);
            return Err(gone());
        }
        let for_chat = decision == Decision::ForChat;
        // The panel has no such button on a card that does not say what it would cover.
        let possible = !for_chat || pending.offer.what.card_text().chat.is_some();
        if pending.offer.what != *shown || !possible {
            self.record(ConfirmEvent::Refused(ActionErrorCode::Invalid), None);
            return Err(ActionError::new(
                ActionErrorCode::Invalid,
                "What was shown is not what was proposed, so nothing was done.",
            ));
        }
        if decision == Decision::No {
            self.note_declined(&pending.offer.what);
            self.record(ConfirmEvent::Cancelled, None);
            return Ok(None);
        }
        // Before it is carried out, so that the log has it whatever happens next.
        // Without a chat (over since the card came up) the yes is good for once.
        let chat = chat.filter(|_| for_chat);
        let event = if chat.is_some() {
            ConfirmEvent::ApprovedForChat
        } else {
            ConfirmEvent::Approved
        };
        self.record(event, Some(&pending.offer.what));
        Ok(Some(Approved {
            what: pending.offer.what,
            chat,
            asker: pending.asker,
        }))
    }
}

fn random_id() -> std::io::Result<u64> {
    use std::io::Read as _;
    let mut bytes = [0_u8; 8];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(u64::from_ne_bytes(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The laptop slept: only the wall clock went on.
    fn asleep(seconds: u64) -> Clock {
        let now = Clock::now();
        Clock {
            wall: now.wall + Duration::from_secs(seconds),
            ..now
        }
    }

    #[test]
    fn time_asleep_counts_against_a_proposal() -> Result<(), ActionError> {
        let lasts = OFFER_LIFETIME.as_secs();
        let desk = ConfirmDesk::default().with_dir(Some("/home/me".to_owned()));
        let what = Proposal::TerminalCommand(desk.place("ls".to_owned())?);
        let id_of = |desk: &ConfirmDesk| {
            desk.state()
                .question
                .as_ref()
                .and_then(|q| q.pending.as_ref())
                .map_or(0, |p| p.offer.id)
        };

        let panel = desk.open("a".to_owned(), None);
        desk.offer("a", what.clone())?;
        let id = id_of(&desk);
        assert_eq!(desk.expire(panel.generation, asleep(lasts - 10)), None);
        let left = desk.time_left(panel.generation, asleep(lasts - 10));
        assert!(left.is_some_and(|left| left <= Duration::from_secs(10)));
        // A decision right after waking finds it too old, before any timer did.
        let late = desk.decide(
            panel.generation,
            asleep(lasts + 1),
            id,
            &what,
            Decision::Yes,
        );
        assert_eq!(late.err().map(|e| e.code), Some(ActionErrorCode::NotFound));
        let more = desk.offer("a", what.clone());
        assert_eq!(more.map_err(|e| e.code), Err(ActionErrorCode::RateLimited));

        let panel = desk.open("b".to_owned(), None);
        desk.offer("b", what.clone())?;
        let id = id_of(&desk);
        assert_eq!(desk.expire(panel.generation, asleep(lasts + 1)), Some(id));

        let panel = desk.open("c".to_owned(), None);
        desk.offer("c", what.clone())?;
        let id = id_of(&desk);
        let in_time = desk.decide(
            panel.generation,
            asleep(lasts - 10),
            id,
            &what,
            Decision::Yes,
        )?;
        assert!(in_time.is_some_and(|a| a.what == what && a.chat.is_none()));
        Ok(())
    }

    /// The laptop slept through a card that asked for good, and the answer came before any timer.
    #[test]
    fn a_standing_yes_that_came_too_late_counts_as_declined() -> Result<(), ActionError> {
        use trellis_proto::documents::{DocumentOffer, DocumentPlace, DocumentRisk, OpenAs};
        let lasts = OFFER_LIFETIME.as_secs();
        let desk = ConfirmDesk::default();
        let what = Proposal::OpenDocument(DocumentOffer {
            after_web: false,
            document: Document {
                path: "/home/me/Projects/a.md".to_owned(),
                app: "viewer".to_owned(),
                app_name: "Viewer".to_owned(),
                risk: DocumentRisk::None,
                place: DocumentPlace::Trusted,
                how: OpenAs::Default,
                options: Vec::new(),
                stamp: String::new(),
                folder_stamp: "4:5".to_owned(),
            },
            standing: true,
        });
        let panel = desk.open("a".to_owned(), None);
        desk.offer("a", what.clone())?;
        let id = desk
            .state()
            .question
            .as_ref()
            .and_then(|q| q.pending.as_ref())
            .map_or(0, |p| p.offer.id);
        assert!(!desk.standing_declined());
        let late = desk.decide(
            panel.generation,
            asleep(lasts + 1),
            id,
            &what,
            Decision::Yes,
        );
        assert_eq!(late.err().map(|e| e.code), Some(ActionErrorCode::NotFound));
        assert!(desk.standing_declined());
        Ok(())
    }
}
