//! Opening a document: at once, or after asking the user in the chat panel. See
//! [`trellis_proto::documents`] for when they are asked and [`crate::consent`] for what is
//! remembered.

use tracing::warn;
use trellis_proto::confirm::{ConfirmEvent, Proposal};
use trellis_proto::documents::{Document, DocumentOffer, DocumentRisk, DocumentStep};
use trellis_proto::{
    ActionError, ActionErrorCode, ActionGroup, ActionReport, ActionResult, ClientRole,
    DesktopAction,
};

use super::SupervisorBroker;
use super::confirm::user_can_decide;

/// What the model is told when a card was shown.
const ASKED: &str = "The user is asked in the chat panel whether to open it. You are not told the \
                     decision. Say in one sentence that they are asked, and end your reply: you \
                     can do nothing else until then.";

impl SupervisorBroker {
    /// Opens the document at `path`, or asks the user in the panel that shows `question`.
    pub(super) async fn open_document(
        &self,
        role: ClientRole,
        question: &str,
        path: String,
    ) -> ActionResult {
        self.may_act(role).await?;
        let mut action = DesktopAction::OpenDocument { path };
        self.admit(Some(&action)).await?;
        let _turn = self.actions.take_turn().await;
        let result = match self.inspect(&action).await {
            Ok(document)
                if document.risk == DocumentRisk::None
                    && self.actions.confirm().consent().is_given() =>
            {
                let result = self.open_now(&document).await;
                if result.is_ok() {
                    action = DesktopAction::OpenDocument {
                        path: document.path,
                    };
                }
                result
            }
            Ok(document) => match self.ask_about(question, document).await {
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
                    Err(error)
                }
            },
            Err(error) => Err(error),
        };
        self.log_action(&action, false, &result).await;
        result
    }

    /// What the compositor finds at the path in `action`, under the checks of any action.
    async fn inspect(&self, action: &DesktopAction) -> Result<Document, ActionError> {
        action.check_requested()?;
        self.check_action(action).await?;
        self.actions.confirm().admit_action(false)?;
        let DesktopAction::OpenDocument { path } = action else {
            return Err(ActionError::new(ActionErrorCode::Invalid, "No document."));
        };
        let found = self
            .actions
            .forward_document(DocumentStep::Inspect(path.clone()))
            .await?;
        found.document.map(|document| *document).ok_or_else(|| {
            ActionError::new(
                ActionErrorCode::Failed,
                "The compositor did not say what the document is.",
            )
        })
    }

    async fn ask_about(&self, question: &str, document: Document) -> Result<(), ActionError> {
        let offer = DocumentOffer {
            standing: document.risk == DocumentRisk::None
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

    /// The user said yes to `offer`.
    pub(super) async fn open_approved(&self, offer: DocumentOffer) -> ActionResult {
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
        let action = DesktopAction::OpenDocument {
            path: offer.document.path,
        };
        self.log_action(&action, false, &result).await;
        result
    }

    /// Has the compositor open exactly `document`, and tells the panel. The caller has the turn.
    async fn open_now(&self, document: &Document) -> ActionResult {
        let step = DocumentStep::Open(document.clone());
        let report = self.actions.forward_document(step).await?;
        self.actions.confirm().tell_opened(document.name());
        Ok(ActionReport {
            summary: report.summary,
            ..ActionReport::default()
        })
    }
}
