//! The broker's checks for proposals: who may make, show and approve one, and when, and what
//! carries it out. See [`crate::confirm`] for the rules and [`trellis_proto::confirm`] for the
//! path.

use trellis_proto::confirm::{ConfirmEvent, Decision, Proposal, is_question_token};
use trellis_proto::terminal_command::TerminalCommand;
use trellis_proto::workshop_call::WorkshopCall;
use trellis_proto::{
    ActionError, ActionErrorCode, ActionGroup, ActionReport, ActionResult, ClientRole,
    PrivacyState, TrellisConfig,
};

use super::SupervisorBroker;
use crate::confirm::{Approved, Asking, ConfirmingPanel, ShownQuestion};

/// Refuses during blackout, and while the session is locked: a lock need not black out
/// (`blackout_on_screen_lock = false`), but nobody is there to decide.
pub(super) fn user_can_decide(privacy: &PrivacyState) -> Result<(), ActionError> {
    if privacy.active {
        return Err(ActionError::blackout());
    }
    if privacy.session_locked {
        return Err(ActionError::new(
            ActionErrorCode::Locked,
            "The session is locked: nothing can be proposed until the user unlocks it.",
        ));
    }
    Ok(())
}

impl SupervisorBroker {
    /// Shows a command from the AI in the chat panel. The answer says only that it is shown.
    /// The AI is not told the decision or the output, but it may see both later like anything
    /// on the desktop: `desktop_state` lists the new window, `screenshot` shows it.
    pub(super) async fn propose_command(
        &self,
        role: ClientRole,
        question: &str,
        command: String,
    ) -> ActionResult {
        self.may_act(role).await?;
        self.admit(None).await?;
        // Not while an action is still under way: it would happen beside the proposal.
        let _turn = self.actions.take_turn().await;
        let shown = self.show_command(question, command).await;
        self.record_refusal(&shown);
        shown.map(|()| ActionReport {
            summary: "The command is shown to the user, who decides whether it runs in a new \
                      terminal. You are not told the decision or the output. Say in one sentence \
                      what it does, and end your reply: you can do nothing else until then."
                .to_owned(),
            undo: None,
            document: None,
            scene: None,
            saving: None,
        })
    }

    pub(super) fn record_refusal<T>(&self, shown: &Result<T, ActionError>) {
        if let Err(error) = shown
            && error.code != ActionErrorCode::PrivacyBlackout
        {
            self.actions
                .confirm()
                .record(ConfirmEvent::Refused(error.code), None);
        }
    }

    /// Asks the user about a step of a workshop chat. Dropping the result withdraws it.
    ///
    /// It needs no group in `[ai.actions]`: those are about the desktop, and the user started
    /// the workshop chat for this very folder.
    pub(crate) async fn ask_user(
        &self,
        role: ClientRole,
        question: &str,
        call: WorkshopCall,
    ) -> Result<Asking, ActionError> {
        self.may_act(role).await?;
        self.admit(None).await?;
        // As for a command: not beside an action that is still under way.
        let _turn = self.actions.take_turn().await;
        let asked = self.show_call(question, call).await;
        self.record_refusal(&asked);
        asked
    }

    async fn show_call(&self, question: &str, call: WorkshopCall) -> Result<Asking, ActionError> {
        // Held for the same reason as in `show_command`.
        let guard = self.inner.read().await;
        user_can_decide(&guard.privacy)?;
        call.validate()?;
        let asked = self
            .actions
            .confirm()
            .ask(question, Proposal::WorkshopCall(call));
        drop(guard);
        asked
    }

    async fn show_command(&self, question: &str, command: String) -> Result<(), ActionError> {
        // Held until the command is waiting: a blackout ends what is waiting when it begins,
        // and must not find the moment between the check and that.
        let guard = self.inner.read().await;
        user_can_decide(&guard.privacy)?;
        guard.config.ai.actions.require(ActionGroup::Terminal)?;
        let desk = self.actions.confirm();
        let result = desk
            .place(command)
            .and_then(|what| desk.offer(question, Proposal::TerminalCommand(what)));
        drop(guard);
        result
    }

    /// The chat panel shows a question on a connection. Refused during blackout and while
    /// locked.
    pub(crate) async fn show_offers(
        &self,
        shown: ShownQuestion,
    ) -> Result<ConfirmingPanel, &'static str> {
        let chat = shown.chat.as_deref();
        if !is_question_token(&shown.token) || chat.is_some_and(|c| !is_question_token(c)) {
            return Err("that is not a question token");
        }
        let guard = self.inner.read().await;
        if user_can_decide(&guard.privacy).is_err() {
            return Err("the session is locked or Privacy Blackout is on");
        }
        let panel = self.actions.confirm().open_question(shown);
        drop(guard);
        Ok(panel)
    }

    /// Carries out the user's decision about the offer `panel` shows.
    pub(crate) async fn answer_offer(
        &self,
        panel: &ConfirmingPanel,
        id: u64,
        shown: &Proposal,
        decision: Decision,
    ) -> ActionResult {
        let Some(approved) = panel.decide(id, shown, decision)? else {
            return Ok(ActionReport {
                summary: "Cancelled.".to_owned(),
                undo: None,
                document: None,
                scene: None,
                saving: None,
            });
        };
        let result = match &approved.what {
            Proposal::TerminalCommand(what) => self.run_command(what.clone()).await,
            Proposal::OpenDocument(offer) => self.open_approved(offer.clone(), approved.chat).await,
            Proposal::StartScene(offer) => self.start_approved(offer.clone()).await,
            Proposal::SaveScene(save) => self.save_approved(save.clone()).await,
            Proposal::WorkshopCall(_) | Proposal::SystemReport(_) | Proposal::EndProgram(_) => {
                self.hand_back(approved).await
            }
        };
        if let Err(error) = &result {
            self.actions
                .confirm()
                .record(ConfirmEvent::Failed(error.code), None);
        }
        result
    }

    /// Tells whoever waits for it, if work may still go on.
    async fn hand_back(&self, approved: Approved) -> ActionResult {
        let guard = self.inner.read().await;
        user_can_decide(&guard.privacy)?;
        if let Some(group) = approved.what.group() {
            guard.config.ai.actions.require(group)?;
        }
        if let (Proposal::SystemReport(report), Some(chat)) = (&approved.what, approved.chat) {
            self.actions
                .confirm()
                .allow_report_for_chat(chat, report.kind);
        }
        let summary = match approved.chat {
            Some(_) => "Approved, for this chat.",
            None => "Approved, this once.",
        };
        approved.hand_back()?;
        drop(guard);
        Ok(ActionReport {
            summary: summary.to_owned(),
            undo: None,
            document: None,
            scene: None,
            saving: None,
        })
    }

    /// Takes back a proposal that waits if `config`, which applies from now on, does not let the
    /// AI make it, and what it was allowed for the chat if it may open nothing. Ends a web lookup
    /// if those are off. Call it with the
    /// state locked: a proposal is checked under that lock, so none slips in behind this. A step
    /// of a workshop chat needs no group and stays.
    pub(super) fn withdraw_what_is_off(&self, config: &TrellisConfig) {
        let desk = self.actions.confirm();
        if !config.ai.actions.allows(ActionGroup::Open) {
            desk.forget_chat();
        }
        if !config.ai.actions.allows(ActionGroup::System) {
            desk.forget_reports();
        }
        if !config.ai.web.is_on() {
            desk.end_lookups();
        }
        desk.end_waiting(|what| {
            what.group()
                .is_some_and(|group| !config.ai.actions.allows(group))
        });
    }

    /// Has the compositor open the terminal, if that is still allowed.
    async fn run_command(&self, what: TerminalCommand) -> ActionResult {
        let _turn = self.actions.take_turn().await;
        {
            let guard = self.inner.read().await;
            user_can_decide(&guard.privacy)?;
            guard.config.ai.actions.require(ActionGroup::Terminal)?;
        }
        self.actions.forward_command(what).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::actions::ActionDesk;

    /// Turned off after Run was pressed and before the command's turn came.
    #[tokio::test]
    async fn an_approved_command_is_checked_again_when_its_turn_comes()
    -> Result<(), Box<dyn std::error::Error>> {
        let allowed = "[ai.actions]\nallow = [\"terminal\"]\n";
        let broker = SupervisorBroker::new(TrellisConfig::parse_and_validate(allowed)?)
            .with_actions(
                ActionDesk::default().with_confirm(|desk| desk.with_dir(Some("/".to_owned()))),
            );
        let what = broker.actions.confirm().place("ls".to_owned())?;
        let turn = broker.actions.take_turn().await;
        let waiting = {
            let broker = broker.clone();
            tokio::spawn(async move { broker.run_command(what).await })
        };
        tokio::task::yield_now().await;
        broker.apply_config_toml("").await?;
        drop(turn);
        let refused = waiting.await?.err().map(|e| e.code);
        assert_eq!(refused, Some(ActionErrorCode::NotAllowed));
        Ok(())
    }

    /// The same for a document; nothing is remembered either.
    #[tokio::test]
    async fn an_approved_document_is_checked_again_when_its_turn_comes()
    -> Result<(), Box<dyn std::error::Error>> {
        use trellis_proto::documents::{
            Document, DocumentOffer, DocumentPlace, DocumentRisk, OpenAs,
        };
        let broker = SupervisorBroker::new(TrellisConfig::default());
        let offer = DocumentOffer {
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
        };
        let turn = broker.actions.take_turn().await;
        let waiting = {
            let broker = broker.clone();
            tokio::spawn(async move { broker.open_approved(offer, None).await })
        };
        tokio::task::yield_now().await;
        broker
            .apply_config_toml("[ai.actions]\nallow = []\n")
            .await?;
        drop(turn);
        let refused = waiting.await?.err().map(|e| e.code);
        assert_eq!(refused, Some(ActionErrorCode::NotAllowed));
        Ok(())
    }
}
