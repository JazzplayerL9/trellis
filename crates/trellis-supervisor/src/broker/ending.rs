//! The broker's part in ending a program: who may ask for it and when, and that the user agreed
//! to each step. See [`trellis_proto::end_program`].

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use trellis_proto::confirm::{ConfirmEvent, Proposal};
use trellis_proto::end_program::EndOffer;
use trellis_proto::{
    ActionError, ActionErrorCode, ActionGroup, ActionReport, ActionResult, ClientRole,
};

use super::SupervisorBroker;
use super::confirm::user_can_decide;
use crate::confirm::Asking;
use crate::ending::{Outcome, Target};

/// How long a program has to end before the user is asked about force.
const PATIENCE: Duration = Duration::from_secs(5);

const PROC: &str = "/proc";

const NOT_FOUND: &str = "There is no process with this number and name that can be ended. Only one \
                         from your last system_report about programs can be, in this conversation. \
                         It may also be gone by now, or be never ended because the session needs \
                         it. Do not try others.";

const DECLINED: &str = "The user did not agree, so the program was left alone. Do not ask again \
                        for this question.";

const NOT_FORCED: &str = "The program was asked to end and is still there. The user did not agree \
                          to force, so it was left alone. Do not ask again for this question.";

impl SupervisorBroker {
    /// Ends process `process`, called `name`, once the user has agreed to it in the panel that
    /// shows `question`; by force only after another yes. Waits for them.
    pub(super) async fn end_program(
        &self,
        role: ClientRole,
        question: &str,
        process: u32,
        name: String,
    ) -> ActionResult {
        self.may_act(role).await?;
        self.admit(None).await?;
        let found = self.find_target(question, process, name).await;
        self.record_refusal(&found);
        let target = Arc::new(found?);
        let mut outcome = Outcome::StillThere;
        for (force, no) in [(false, DECLINED), (true, NOT_FORCED)] {
            outcome = self.end_if_agreed(question, &target, force, no).await?;
            if outcome != Outcome::StillThere {
                break;
            }
        }
        if outcome != Outcome::Ended {
            let failed = ConfirmEvent::Failed(ActionErrorCode::Failed);
            self.actions.confirm().record(failed, None);
        }
        match outcome {
            Outcome::Ended => Ok(ActionReport {
                summary: "The program has ended.".to_owned(),
                ..ActionReport::default()
            }),
            Outcome::Changed => Err(ActionError::new(
                ActionErrorCode::Failed,
                "That process runs another program by now, so it was left alone. Tell the user.",
            )),
            Outcome::Refused => Err(ActionError::new(
                ActionErrorCode::Failed,
                "The system does not let the user end that program. Tell them.",
            )),
            Outcome::StillThere => Err(ActionError::new(
                ActionErrorCode::Failed,
                "Even by force it has not ended. It waits for a disk or a driver, and ends when \
                 that answers, or when the computer starts again. Tell the user.",
            )),
        }
    }

    async fn find_target(
        &self,
        question: &str,
        process: u32,
        name: String,
    ) -> Result<Target, ActionError> {
        let private = self.may_report().await?;
        self.actions.confirm().check_offer(question)?;
        let desk = self.actions.confirm().clone();
        let found = tokio::task::spawn_blocking(move || {
            let was_told = |process| desk.was_listed(process);
            Target::find(Path::new(PROC), process, &name, &private, was_told)
        });
        let found = found.await.ok().flatten();
        found.ok_or_else(|| ActionError::new(ActionErrorCode::NotFound, NOT_FOUND))
    }

    /// Shows the card and does what it says after a yes; after anything else the error is `no`.
    async fn end_if_agreed(
        &self,
        question: &str,
        target: &Arc<Target>,
        force: bool,
        no: &str,
    ) -> Result<Outcome, ActionError> {
        let asked = self.ask_about_end(question, &target.offer, force).await;
        self.record_refusal(&asked);
        // A blackout, a lock or a closed panel ends the wait, too.
        let Some(Proposal::EndProgram(agreed)) = asked?.decision().await else {
            return Err(ActionError::new(ActionErrorCode::NotAllowed, no));
        };
        let _turn = self.actions.take_turn().await;
        // Time has passed since the decision.
        self.may_report().await?;
        let target = Arc::clone(target);
        let end = tokio::task::spawn_blocking(move || {
            target.end(Path::new(PROC), agreed.force, PATIENCE)
        });
        end.await.map_err(|_| {
            ActionError::new(ActionErrorCode::Failed, "The program could not be ended.")
        })
    }

    async fn ask_about_end(
        &self,
        question: &str,
        what: &EndOffer,
        force: bool,
    ) -> Result<Asking, ActionError> {
        // Not while an action is still under way: it would happen beside the card.
        let _turn = self.actions.take_turn().await;
        // Held until the card is waiting, as for a command.
        let guard = self.inner.read().await;
        user_can_decide(&guard.privacy)?;
        guard.config.ai.actions.require(ActionGroup::System)?;
        let desk = self.actions.confirm();
        let offer = EndOffer {
            force,
            after_web: desk.has_read_web(),
            ..what.clone()
        };
        offer.validate()?;
        let what = Proposal::EndProgram(offer);
        let asked = if force {
            desk.ask_next(question, what)
        } else {
            desk.ask(question, what)
        };
        drop(guard);
        asked
    }
}
