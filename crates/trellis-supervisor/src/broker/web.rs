//! The broker's part in web lookups: who may ask for one and when, and what the AI may do on the
//! desktop after one. See [`crate::web`].

use trellis_proto::{
    ActionError, ActionErrorCode, ActionReport, ActionResult, ClientRole, DesktopAction,
};

use super::SupervisorBroker;
use super::confirm::user_can_decide;

/// `arrange` takes widths in these steps after a lookup, so that they carry no message.
const WIDTH_STEP: u8 = 10;

impl SupervisorBroker {
    /// Looks up what the user typed for `question`, and answers when that is done.
    pub(super) async fn web_lookup(&self, role: ClientRole, question: &str) -> ActionResult {
        self.may_act(role).await?;
        self.admit(None).await?;
        let (provider, lookup) = {
            // Held until it can be ended: a blackout or a new configuration does that, and must
            // not find the moment between the check and that.
            let guard = self.inner.read().await;
            user_can_decide(&guard.privacy)?;
            let provider = self.web.provider(guard.config.ai.web.search)?;
            let lookup = self.actions.confirm().begin_lookup(question)?;
            drop(guard);
            (provider, lookup)
        };
        let found = tokio::select! {
            biased;
            () = lookup.over() => None,
            found = self.web.look_up(provider.as_ref(), &lookup) => Some(found),
        };
        let Some(found) = found else {
            if self.is_privacy_active().await {
                return Err(ActionError::blackout());
            }
            return Err(ActionError::new(
                ActionErrorCode::Failed,
                "The web lookup was stopped. Finish your reply.",
            ));
        };
        Ok(ActionReport {
            summary: found?,
            ..ActionReport::default()
        })
    }

    /// What is refused once the conversation has read from the web, which may hold instructions
    /// for the AI. `undo`: it puts back what was, and is not the AI's choice.
    pub(super) fn check_after_web(
        &self,
        action: &DesktopAction,
        undo: bool,
    ) -> Result<(), ActionError> {
        let desk = self.actions.confirm();
        if !desk.has_read_web() {
            return Ok(());
        }
        let refuse = |code, what: &str| {
            Err(ActionError::new(
                code,
                format!(
                    "This conversation has read from the web or a log, or may have, so {what} The user can \
                     do it, or start a new conversation in the chat panel."
                ),
            ))
        };
        match action {
            DesktopAction::CloseWindow { .. } => {
                return refuse(ActionErrorCode::NotAllowed, "you cannot close windows.");
            }
            DesktopAction::LaunchApp { app_id } if !self.actions.is_system_app(app_id) => {
                return refuse(
                    ActionErrorCode::NotAllowed,
                    "you can only start applications that are installed for the whole system.",
                );
            }
            DesktopAction::StartScene { .. } => {
                return refuse(ActionErrorCode::NotAllowed, "you cannot start scenes.");
            }
            DesktopAction::SaveScene { .. } => {
                return refuse(ActionErrorCode::NotAllowed, "you cannot save scenes.");
            }
            DesktopAction::Arrange(to)
                if !undo && to.master_pct.is_some_and(|pct| pct % WIDTH_STEP != 0) =>
            {
                return refuse(
                    ActionErrorCode::Invalid,
                    "master_percent has to be a multiple of ten.",
                );
            }
            _ => {}
        }
        desk.count_after_web()
    }
}
