//! Opening a document or folder: at once, or after asking the user in the chat panel. See
//! [`trellis_proto::documents`] for when they are asked and [`crate::consent`] for what is
//! remembered.

use tracing::warn;
use trellis_proto::confirm::{ConfirmEvent, Proposal};
use trellis_proto::documents::{
    Document, DocumentOffer, DocumentPlace, DocumentStep, OpenRequest, Permission, unavailable,
};
use trellis_proto::{
    ActionError, ActionErrorCode, ActionGroup, ActionReport, ActionResult, ClientRole,
    DesktopAction,
};

use super::SupervisorBroker;
use super::confirm::user_can_decide;
use crate::confirm::ChatNumber;

/// What the model is told when a card was shown.
const ASKED: &str = "The user is asked in the chat panel whether to open it. You are not told the \
                     decision. Say in one sentence that they are asked, and end your reply: you \
                     can do nothing else until then.";

impl SupervisorBroker {
    /// Opens `what`, or asks the user in the panel that shows `question`.
    pub(super) async fn open_document(
        &self,
        role: ClientRole,
        question: &str,
        what: OpenRequest,
    ) -> ActionResult {
        self.may_act(role).await?;
        let mut action = what.into_action();
        self.admit(Some(&action)).await?;
        let _turn = self.actions.take_turn().await;
        let result = match self.inspect(&action).await {
            Ok(document) if self.is_allowed(question, &document) => {
                let result = self.open_now(&document).await;
                if result.is_ok() {
                    action = document.request().into_action();
                }
                result
            }
            Ok(document) => {
                let trusted = document.place == DocumentPlace::Trusted;
                match self.ask_about(question, document).await {
                    // Nothing was done yet; the log of decisions has it.
                    Ok(()) => {
                        return Ok(ActionReport {
                            summary: ASKED.to_owned(),
                            ..ActionReport::default()
                        });
                    }
                    Err(error) => {
                        if error.code != ActionErrorCode::PrivacyBlackout {
                            let event = ConfirmEvent::Refused(error.code);
                            self.actions.confirm().record(event, None);
                        }
                        // Why the user cannot be asked would say that there is something to ask about.
                        Err(if trusted { error } else { unavailable() })
                    }
                }
            }
            Err(error) => Err(error),
        };
        self.log_action(&action, false, &result).await;
        result
    }

    /// Whether the user has agreed to this before, for good or for the chat of `question`. That
    /// does not count once the conversation has read from the web.
    fn is_allowed(&self, question: &str, document: &Document) -> bool {
        let desk = self.actions.confirm();
        if desk.has_read_web() {
            return false;
        }
        match document.permission() {
            Permission::Standing => desk.consent().is_given(),
            Permission::Chat => desk.chat_allows(question, document),
            Permission::Once => false,
        }
    }

    /// What the compositor finds for `action`, under the checks of any action.
    async fn inspect(&self, action: &DesktopAction) -> Result<Document, ActionError> {
        action.check_requested()?;
        self.check_action(action).await?;
        self.actions.confirm().admit_action(false)?;
        let Some(what) = OpenRequest::from_action(action) else {
            return Err(ActionError::new(ActionErrorCode::Invalid, "No document."));
        };
        let found = self
            .actions
            .forward_document(DocumentStep::Inspect(what))
            .await?;
        found.document.map(|document| *document).ok_or_else(|| {
            ActionError::new(
                ActionErrorCode::Failed,
                "The compositor did not say what the document is.",
            )
        })
    }

    async fn ask_about(&self, question: &str, document: Document) -> Result<(), ActionError> {
        let after_web = self.actions.confirm().has_read_web();
        let offer = DocumentOffer {
            after_web,
            standing: document.permission() == Permission::Standing
                && !after_web
                && !self.actions.confirm().standing_declined(),
            document,
        };
        offer.validate()?;
        // Held until it is waiting, as for a command.
        let guard = self.inner.read().await;
        user_can_decide(&guard.privacy)?;
        guard.config.ai.actions.require(ActionGroup::Open)?;
        let asked = self
            .actions
            .confirm()
            .offer(question, Proposal::OpenDocument(offer));
        drop(guard);
        asked
    }

    /// The user said yes to `offer`, and to its like for the conversation `chat` if given.
    pub(super) async fn open_approved(
        &self,
        offer: DocumentOffer,
        chat: Option<ChatNumber>,
    ) -> ActionResult {
        let _turn = self.actions.take_turn().await;
        {
            let guard = self.inner.read().await;
            user_can_decide(&guard.privacy)?;
            guard.config.ai.actions.require(ActionGroup::Open)?;
        }
        let result = self.open_now(&offer.document).await;
        if offer.standing
            && result.is_ok()
            && let Err(err) = self.actions.confirm().consent().give()
        {
            warn!(error = %err, "could not remember that the AI may open documents");
        }
        if let Some(chat) = chat
            && result.is_ok()
        {
            self.actions.confirm().allow_for_chat(chat, &offer.document);
        }
        let action = offer.document.request().into_action();
        self.log_action(&action, false, &result).await;
        result
    }

    /// Has the compositor open exactly `document`, and tells the panel. The caller has the turn.
    async fn open_now(&self, document: &Document) -> ActionResult {
        let step = DocumentStep::Open(document.clone());
        let report = self.actions.forward_document(step).await?;
        self.actions.confirm().tell_opened(&document.label());
        Ok(ActionReport {
            summary: report.summary,
            ..ActionReport::default()
        })
    }
}
