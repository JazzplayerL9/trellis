//! The panel's side of what the AI proposes: its line to the supervisor ([`Link`]) and the
//! rules for the user's decision ([`Card`]).
//!
//! A proposal comes from the supervisor over a connection the panel opened for the question on
//! screen, never out of the reply: nothing the model writes, however much it looks like one,
//! can become a card. What is drawn, what is sent back and what then runs are the same
//! [`Proposal`]. See [`trellis_proto::confirm`] for the whole path.
//!
//! # Which question
//! A card belongs to the newest question, which it quotes: an offer whose [`Origin`] is not
//! that question gets none, and a new question withdraws the old one's. Offers from elsewhere
//! (background jobs, one day) must never appear here; they need a list of their own.
//!
//! # Nobody talks the user into it
//! Reply text could explain the card away ("a reference number will appear, confirm it").
//! While a card waits the panel hides the text of that reply ([`super::model::Reply::hidden`]),
//! does not read it aloud, and the card holds only Trellis's own words, the user's question
//! and the exact content. The panel is above every widget and notification meanwhile
//! (`overlay`, see `trellis-comp`'s `layer_shell`), and the supervisor lets the AI act on
//! nothing (`trellis-supervisor`'s `confirm`). What was there before the card stays: earlier
//! replies, speech, an older widget, a web page beside the panel. This narrows the way in, it
//! does not close it.
//!
//! # A decision, not a slip
//! A card appears while the user may be typing or clicking. So nothing counts in the first
//! [`SETTLE`] after it was drawn, nor in the first after the panel got the keyboard: a menu that
//! was in front of the card had it until then. A click on the button approves, or Ctrl+Enter; plain Enter,
//! which sends messages, never does. Ctrl+Enter counts only if no other key was used and the
//! keyboard did not come to the panel for as long before it, and if the message box is empty:
//! elsewhere that chord sends a message. It never means two things: while a card waits, and
//! for [`SETTLE`] after it went away ([`is_late`]), Ctrl+Enter is for the card alone. A memory
//! offer ([`super::offer`]) ends when a card appears, and none is made while one waits; it does
//! not come back, its entry stays on the review list. A card that appears while such an offer
//! stands takes clicks only, for as long as it is there: the user was just told to press
//! Ctrl+Enter, for something else. A held key does not repeat the chord,
//! and time asleep counts against the card ([`Clock`]).
//! The only things that can be approved in advance are opening plain documents, and opening
//! something again during the same chat; the card says so ([`trellis_proto::documents`]). The
//! second has a button of its own and takes a click, never a key.
//!
//! No spoken word decides: what is recognised only ever goes into the message box, and is not
//! even sent as a question while a card waits or if one came up meanwhile. Nor do the keys held
//! to talk, or anything else until they are up ([`super::hold`]).
//!
//! # After the reply
//! A card outlives the reply it came with, for the user to decide in peace, but once that
//! reply has ended no other gets one: the connection ends with the reply, or with the
//! decision about the card that is still waiting then.
//!
//! # Research
//! - **Firefox** (`security.dialog_enable_delay`, 1000 ms) and **Chromium** (permission prompts
//!   ignore input at first), behaviour only: buttons of security prompts stay dead for a
//!   moment, against clicks and keys meant for something else.

use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use super::clean::clean_line;
use trellis_proto::clock::Clock;
use trellis_proto::confirm::{CardText, Decision, Offer, Origin, Proposal, random_question_token};
use trellis_proto::ipc::{MAX_IPC_FRAME_BYTES, decode_frame, encode_frame};
use trellis_proto::web::WebEvent;
use trellis_proto::{
    ActionResult, CURRENT_PROTOCOL_VERSION, ClientRole, IpcRequest, IpcResponse, SupervisorEvent,
};

/// How long a card must have been visible, and the keyboard quiet, before a decision counts.
pub const SETTLE: Duration = Duration::from_secs(1);

/// Most characters of the question kept for its card.
const MAX_QUESTION_CHARS: usize = 200;

/// Longest wait for the supervisor to take a message.
const WRITE_TIMEOUT: Duration = Duration::from_secs(1);

/// What comes from the supervisor about a question's proposals.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfirmMessage {
    /// Show this.
    Offer(Offer),
    /// The offer with this id can no longer be answered.
    Gone(u64),
    /// The AI opened the document with this name.
    Opened(String),
    /// What a web lookup is doing.
    Web(WebEvent),
    /// What came of the user's decision.
    Answered(ActionResult),
    /// The connection is over; nothing can be answered.
    Closed,
}

#[derive(Debug, Default)]
struct Shared {
    stream: Option<UnixStream>,
    closed: bool,
}

/// What the supervisor is told about a question besides its token.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Asked {
    /// Names the conversation.
    pub chat: Option<String>,
    /// What a web lookup may use ([`super::typed`]); empty if there is to be none.
    pub typed: Vec<String>,
    /// The AI's conversation begins with it.
    pub begins: bool,
}

/// The connection for one question. Dropping it withdraws whatever was waiting.
#[derive(Debug)]
pub struct Link {
    token: String,
    shared: Arc<Mutex<Shared>>,
}

impl Link {
    /// Opens a connection to the supervisor at `socket` for a new question; `report` is called
    /// from another thread. `None` if there are no random numbers for its token.
    #[must_use]
    pub fn open(
        socket: PathBuf,
        asked: Asked,
        report: impl Fn(ConfirmMessage) + Send + 'static,
    ) -> Option<Self> {
        let token = random_question_token().ok()?;
        let shared = Arc::<Mutex<Shared>>::default();
        let (question, thread_shared) = (token.clone(), Arc::clone(&shared));
        std::thread::spawn(move || {
            let Asked {
                chat,
                typed,
                begins,
            } = asked;
            if let Err(why) = listen(
                &socket,
                &IpcRequest::ShowOffers {
                    question,
                    chat,
                    typed,
                    begins,
                },
                &thread_shared,
                &report,
            ) {
                tracing::debug!(error = %why, "nothing can be proposed for this question");
            }
            report(ConfirmMessage::Closed);
        });
        Some(Self { token, shared })
    }

    /// Names the question to the `trellis-ai` that answers it.
    #[must_use]
    pub fn token(&self) -> &str {
        &self.token
    }

    /// Sends the user's decision about offer `id`, which was shown as `shown`.
    ///
    /// # Errors
    /// Any I/O error; nothing happens then.
    pub fn answer(&self, id: u64, shown: Proposal, decision: Decision) -> std::io::Result<()> {
        self.send(&IpcRequest::AnswerOffer {
            id,
            shown,
            decision,
        })
    }

    /// Says that the conversation the question began in is over.
    ///
    /// # Errors
    /// Any I/O error. The connection is over then, and the next question names another
    /// conversation, which has the same effect.
    pub fn end_chat(&self) -> std::io::Result<()> {
        self.send(&IpcRequest::EndChat)
    }

    fn send(&self, request: &IpcRequest) -> std::io::Result<()> {
        let mut shared = self.shared.lock().unwrap_or_else(PoisonError::into_inner);
        let sent = shared.stream.as_mut().map_or_else(
            || Err(std::io::ErrorKind::NotConnected.into()),
            |stream| send(stream, request),
        );
        drop(shared);
        sent
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        let mut shared = self.shared.lock().unwrap_or_else(PoisonError::into_inner);
        shared.closed = true;
        if let Some(stream) = shared.stream.take() {
            let _ = stream.shutdown(Shutdown::Both);
        }
    }
}

fn send(stream: &mut UnixStream, request: &IpcRequest) -> std::io::Result<()> {
    let frame = encode_frame(request).map_err(std::io::Error::other)?;
    stream.write_all(frame.as_bytes())
}

/// Connects, names the question and reports what comes, until the connection ends.
fn listen(
    socket: &Path,
    question: &IpcRequest,
    shared: &Mutex<Shared>,
    report: &dyn Fn(ConfirmMessage),
) -> std::io::Result<()> {
    // Never talk to a socket in a directory another user could have planted.
    if let Some(parent) = socket.parent() {
        trellis_proto::runtime_paths::verify_private_dir(parent)?;
    }
    let mut stream = UnixStream::connect(socket)?;
    stream.set_write_timeout(Some(WRITE_TIMEOUT))?;
    send(
        &mut stream,
        &IpcRequest::Hello {
            role: ClientRole::Shell,
            protocol_version: CURRENT_PROTOCOL_VERSION,
        },
    )?;
    send(&mut stream, question)?;
    {
        let mut shared = shared.lock().unwrap_or_else(PoisonError::into_inner);
        if shared.closed {
            return Ok(());
        }
        shared.stream = Some(stream.try_clone()?);
    }
    let limit = u64::try_from(MAX_IPC_FRAME_BYTES).unwrap_or(u64::MAX);
    let mut reader = BufReader::new(stream);
    loop {
        let mut line = String::new();
        let read = reader.by_ref().take(limit).read_line(&mut line)?;
        if read == 0 || !line.ends_with('\n') {
            return Ok(());
        }
        match decode_frame::<SupervisorEvent>(&line) {
            Ok(SupervisorEvent::Offer(offer)) => report(ConfirmMessage::Offer(offer)),
            Ok(SupervisorEvent::OfferGone(id)) => report(ConfirmMessage::Gone(id)),
            Ok(SupervisorEvent::DocumentOpened { name }) => {
                report(ConfirmMessage::Opened(name));
            }
            Ok(SupervisorEvent::Web(event)) => report(ConfirmMessage::Web(event)),
            Ok(SupervisorEvent::Response(IpcResponse::Action(result))) => {
                report(ConfirmMessage::Answered(result));
            }
            // An older supervisor, or blackout: nothing for this question.
            Ok(SupervisorEvent::Response(IpcResponse::Error { code, message })) => {
                return Err(std::io::Error::other(format!("{code}: {message}")));
            }
            Ok(SupervisorEvent::PrivacyBlackoutDisconnect) => return Ok(()),
            _ => {}
        }
    }
}

/// Whether a press at `now` may still be meant for the card that went away at `gone`.
#[must_use]
pub fn is_late(gone: Option<Instant>, now: Instant) -> bool {
    gone.is_some_and(|gone| now.saturating_duration_since(gone) < SETTLE)
}

/// A proposal on screen.
#[derive(Debug, Clone)]
pub struct Card {
    offer: Offer,
    question: String,
    text: CardText,
    /// When it arrived, and how long it is good for from then, asleep or awake.
    since: Clock,
    lifetime: Duration,
    /// Since when it has been on screen with the button that approves.
    visible_since: Option<Instant>,
    /// Ctrl+Enter does not approve it.
    click_only: bool,
}

impl Card {
    /// A card for `offer`, which arrived at `now` while the question `token`, in the user's
    /// words `question`, is the newest. `None` if it belongs to anything else or holds
    /// something that must not be shown. (The supervisor has checked too; what is on screen is
    /// this program's responsibility.)
    #[must_use]
    pub fn new(offer: Offer, (token, question): (&str, &str), now: Clock) -> Option<Self> {
        let Origin::Question(origin) = &offer.origin;
        if origin != token {
            return None;
        }
        offer.what.validate().ok()?;
        let text = offer.what.card_text();
        if !text.is_plain() {
            return None;
        }
        Some(Self {
            text,
            question: clean_line(question, MAX_QUESTION_CHARS),
            since: now,
            lifetime: Duration::from_millis(offer.expires_in_ms),
            offer,
            visible_since: None,
            click_only: false,
        })
    }

    /// The same card, approved by a click alone. For one that appears where Ctrl+Enter was
    /// just asked for something else.
    #[must_use]
    pub const fn with_click_only(mut self, click_only: bool) -> Self {
        self.click_only = click_only;
        self
    }

    /// Whether only a click approves it.
    #[must_use]
    pub const fn is_click_only(&self) -> bool {
        self.click_only
    }

    /// The offer's id.
    #[must_use]
    pub const fn id(&self) -> u64 {
        self.offer.id
    }

    /// The question it belongs to, on one line.
    #[must_use]
    pub fn question(&self) -> &str {
        &self.question
    }

    /// What is shown, and what would happen.
    #[must_use]
    pub const fn what(&self) -> &Proposal {
        &self.offer.what
    }

    /// What the card says about it.
    #[must_use]
    pub const fn text(&self) -> &CardText {
        &self.text
    }

    /// Notes that a frame was drawn at `now`, with the button that approves or without.
    pub fn drawn(&mut self, now: Instant, with_button: bool) {
        self.visible_since = with_button.then(|| self.visible_since.unwrap_or(now));
    }

    /// Whether its time is over. The supervisor says so too, but may need a moment after sleep.
    #[must_use]
    pub fn expired(&self, now: Clock) -> bool {
        now.passed(self.since) >= self.lifetime
    }

    /// Whether a click on that button at `now` counts. `focused` is since when the panel has
    /// had the keyboard: whatever may cover the card (the power menu, a launcher) takes it, so
    /// without it nobody knows whether the card can be read.
    #[must_use]
    pub fn takes_click(&self, now: Clock, focused: Option<Instant>) -> bool {
        let settled = |since: Option<Instant>| {
            since.is_some_and(|since| now.steady.saturating_duration_since(since) >= SETTLE)
        };
        !self.expired(now) && settled(self.visible_since) && settled(focused)
    }

    /// Whether Ctrl+Enter at `now` counts. `last_key` is when another key was last used;
    /// `focused` as for [`Self::takes_click`].
    #[must_use]
    pub fn takes_chord(
        &self,
        now: Clock,
        (last_key, focused): (Option<Instant>, Option<Instant>),
        box_empty: bool,
    ) -> bool {
        box_empty
            && !self.click_only
            && self.takes_click(now, focused)
            && last_key.is_none_or(|last| now.steady.saturating_duration_since(last) >= SETTLE)
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt as _;
    use std::os::unix::net::UnixListener;
    use std::sync::mpsc;

    use trellis_proto::terminal_command::{CommandWarning, TerminalCommand};
    use trellis_proto::{ActionReport, ActionResult};

    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn offer(command: &str) -> Offer {
        Offer {
            id: 9,
            what: Proposal::TerminalCommand(TerminalCommand {
                command: command.to_owned(),
                dir: "/home/me".to_owned(),
            }),
            origin: Origin::Question("t".to_owned()),
            expires_in_ms: 60_000,
        }
    }

    #[test]
    fn a_slip_of_the_hand_approves_nothing() -> TestResult {
        let start = Clock::now();
        let key = |ms: u64| start.steady + Duration::from_millis(ms);
        let at = |ms: u64| Clock {
            steady: key(ms),
            wall: start.wall + Duration::from_millis(ms),
        };
        let mut card = Card::new(offer("ls"), ("t", "q"), start).ok_or("card")?;
        // The panel had the keyboard all along.
        let long = Some(key(0));
        assert!(!card.takes_click(at(5_000), long), "never drawn");
        card.drawn(key(0), true);
        card.drawn(key(900), true);
        assert!(!card.takes_click(at(999), long));
        assert!(card.takes_click(at(1_000), long));
        assert!(card.takes_chord(at(1_000), (None, long), true));
        assert!(!card.takes_chord(at(999), (None, long), true));
        assert!(
            !card.takes_chord(at(5_000), (None, long), false),
            "a message"
        );
        assert!(!card.takes_chord(at(5_000), (Some(key(4_001)), long), true));
        assert!(card.takes_chord(at(5_000), (Some(key(4_000)), long), true));
        // A menu had the keyboard, and may have covered it, or still does.
        for focused in [Some(key(4_001)), None] {
            assert!(!card.takes_click(at(5_000), focused));
            assert!(!card.takes_chord(at(5_000), (None, focused), true));
        }
        assert!(card.takes_click(at(5_000), Some(key(4_000))));
        let clicked = card.clone().with_click_only(true);
        assert!(clicked.takes_click(at(5_000), long));
        assert!(!clicked.takes_chord(at(5_000), (None, long), true));
        // Its button went out of view and came back.
        card.drawn(key(6_000), false);
        assert!(!card.takes_click(at(7_000), long));
        card.drawn(key(7_000), true);
        assert!(!card.takes_click(at(7_500), long));
        assert!(card.takes_click(at(59_999), long));
        assert!(!card.takes_click(at(60_000), long), "expired");
        // The laptop slept: only the wall clock went on.
        let woke = |seconds: u64| Clock {
            steady: key(9_000),
            wall: start.wall + Duration::from_secs(seconds),
        };
        assert!(card.takes_click(woke(59), long) && card.takes_chord(woke(59), (None, long), true));
        assert!(
            !card.takes_click(woke(60), long) && !card.takes_chord(woke(60), (None, long), true)
        );
        assert!(card.expired(woke(60)));
        Ok(())
    }

    #[test]
    fn a_press_for_a_card_that_just_went_is_for_nothing_else() {
        let gone = Instant::now();
        assert!(!is_late(None, gone));
        assert!(is_late(Some(gone), gone));
        assert!(is_late(Some(gone), gone + Duration::from_millis(999)));
        assert!(!is_late(Some(gone), gone + SETTLE));
    }

    #[test]
    fn what_could_deceive_gets_no_card() {
        let now = Clock::now();
        for bad in ["", " ls", "a\nb", "ls \u{202e}x", "ls\u{1b}[8m"] {
            assert!(Card::new(offer(bad), ("t", "q"), now).is_none(), "{bad:?}");
        }
        assert!(
            Card::new(offer("ls"), ("other", "q"), now).is_none(),
            "another question"
        );
        let card = Card::new(offer("sudo ls"), ("t", "two\n\u{202e}lines"), now);
        assert_eq!(card.as_ref().map(Card::question), Some("two lines"));
        assert_eq!(
            card.as_ref().map(|c| c.text().warnings.as_slice()),
            Some(&[CommandWarning::Administrator.describe()][..])
        );
    }

    #[test]
    fn the_line_to_the_supervisor_lives_as_long_as_the_question() -> TestResult {
        let dir = std::env::temp_dir().join(format!("trellis-confirm-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir)?;
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
        let socket = dir.join("s.sock");
        let listener = UnixListener::bind(&socket)?;
        let (tx, rx) = mpsc::channel();
        let asked = Asked {
            chat: Some("c".to_owned()),
            typed: vec!["what I typed".to_owned()],
            begins: true,
        };
        let link = Link::open(socket, asked, move |message| {
            let _ = tx.send(message);
        })
        .ok_or("no link")?;
        let next = || rx.recv_timeout(Duration::from_secs(10));

        let (mut peer, _) = listener.accept()?;
        peer.set_read_timeout(Some(Duration::from_secs(10)))?;
        let mut lines = BufReader::new(peer.try_clone()?);
        let mut request = || -> Result<IpcRequest, Box<dyn std::error::Error>> {
            let mut frame = String::new();
            if lines.read_line(&mut frame)? == 0 {
                return Err("closed".into());
            }
            Ok(decode_frame(&frame)?)
        };
        assert!(matches!(
            request()?,
            IpcRequest::Hello {
                role: ClientRole::Shell,
                ..
            }
        ));
        assert!(
            matches!(request()?, IpcRequest::ShowOffers { question, chat, typed, begins: true }
                if question == link.token() && chat.as_deref() == Some("c") && typed == ["what I typed"])
        );

        let mut say = |event: &SupervisorEvent| -> TestResult {
            peer.write_all(encode_frame(event)?.as_bytes())?;
            Ok(())
        };
        say(&SupervisorEvent::Response(IpcResponse::Ok))?;
        say(&SupervisorEvent::Offer(offer("ls")))?;
        assert_eq!(next()?, ConfirmMessage::Offer(offer("ls")));
        let opening = WebEvent::Opening {
            url: "https://example.com/".to_owned(),
        };
        say(&SupervisorEvent::Web(opening.clone()))?;
        assert_eq!(next()?, ConfirmMessage::Web(opening));
        link.end_chat()?;
        assert_eq!(request()?, IpcRequest::EndChat);
        link.answer(9, offer("ls").what, Decision::Yes)?;
        assert!(matches!(
            request()?,
            IpcRequest::AnswerOffer { id: 9, shown, decision: Decision::Yes } if shown == offer("ls").what
        ));
        let done: ActionResult = Ok(ActionReport {
            summary: "Running.".to_owned(),
            undo: None,
            document: None,
        });
        say(&SupervisorEvent::Response(IpcResponse::Action(
            done.clone(),
        )))?;
        assert_eq!(next()?, ConfirmMessage::Answered(done));
        say(&SupervisorEvent::OfferGone(9))?;
        assert_eq!(next()?, ConfirmMessage::Gone(9));

        drop(link);
        assert!(request().is_err(), "the supervisor sees it end");
        assert_eq!(next()?, ConfirmMessage::Closed);
        std::fs::remove_dir_all(&dir)?;
        Ok(())
    }
}
