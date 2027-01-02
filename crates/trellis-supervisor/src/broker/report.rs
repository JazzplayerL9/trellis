//! The broker's part in system reports: who may ask for one and when, and that the user has
//! read what is handed out. See [`trellis_proto::system_report`].

use std::path::Path;
use std::sync::PoisonError;

use trellis_machine::processes::Identity;
use trellis_proto::confirm::Proposal;
use trellis_proto::system_report::{ReportKind, SystemReport};
use trellis_proto::{
    ActionError, ActionErrorCode, ActionGroup, ActionReport, ActionResult, ClientRole,
};

use super::SupervisorBroker;
use super::confirm::user_can_decide;
use crate::confirm::Asking;
use crate::report::Reading;
use crate::stalls::StallLog;

const DECLINED: &str = "The user did not agree, so you are told nothing. Do not ask again for \
                        this question; go on without it.";

impl SupervisorBroker {
    /// Reads about `kind` and returns the text once the user has agreed to it in the panel that
    /// shows `question`. Waits for them.
    pub(super) async fn system_report(
        &self,
        role: ClientRole,
        question: &str,
        kind: ReportKind,
    ) -> ActionResult {
        self.may_act(role).await?;
        self.admit(None).await?;
        let shown = self.show_report(question, kind).await;
        self.record_refusal(&shown);
        let (shown, listed) = shown?;
        let text = match shown {
            Shown::Allowed(report) => report.text(),
            // A blackout, a lock or a closed panel ends the wait, too.
            Shown::Asked(mut asking) => match asking.decision().await {
                Some(Proposal::SystemReport(report)) => report.text(),
                _ => return Err(ActionError::new(ActionErrorCode::NotAllowed, DECLINED)),
            },
        };
        // Time has passed since the decision or the reading.
        self.may_report().await?;
        if kind == ReportKind::Programs {
            self.actions.confirm().note_listed(listed);
        }
        Ok(ActionReport {
            summary: format!("{text}\n\n{}", SystemReport::NOTE),
            ..ActionReport::default()
        })
    }

    /// Whether the user is there and lets the AI ask. Returns the programs never to be named.
    pub(super) async fn may_report(&self) -> Result<Vec<String>, ActionError> {
        let guard = self.inner.read().await;
        user_can_decide(&guard.privacy)?;
        guard.config.ai.actions.require(ActionGroup::System)?;
        Ok(guard.config.privacy.private_windows.clone())
    }

    /// Whether the supervisor may remember which programs run, for a later report. Waits, so not
    /// for async code.
    pub(crate) fn may_remember_programs(&self) -> bool {
        let guard = self.inner.blocking_read();
        user_can_decide(&guard.privacy).is_ok()
            && guard.config.ai.actions.require(ActionGroup::System).is_ok()
    }

    /// Does `work` with what held programs up lately.
    pub(crate) fn with_stalls<T>(&self, work: impl FnOnce(&mut StallLog) -> T) -> T {
        work(&mut self.stalls.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// Also returns the processes whose numbers are in the report.
    async fn show_report(
        &self,
        question: &str,
        kind: ReportKind,
    ) -> Result<(Shown, Vec<Identity>), ActionError> {
        // Not while an action is still under way: it would happen beside the card.
        let _turn = self.actions.take_turn().await;
        let private = self.may_report().await?;
        // Before the reading, which takes a second.
        self.actions.confirm().check_offer(question)?;
        let stalls = self.with_stalls(|log| log.clone());
        let read = tokio::task::spawn_blocking(move || {
            crate::report::read(Path::new("/proc"), kind, &private, &stalls)
        });
        let Reading { lines, listed } = read.await.map_err(|_| {
            ActionError::new(ActionErrorCode::Failed, "The machine could not be read.")
        })?;
        // Held until the card is waiting, as for a command.
        let guard = self.inner.read().await;
        user_can_decide(&guard.privacy)?;
        guard.config.ai.actions.require(ActionGroup::System)?;
        let desk = self.actions.confirm();
        let after_web = desk.has_read_web();
        let report = SystemReport::new(kind, lines, !after_web);
        report.validate()?;
        let shown = if !after_web && desk.chat_allows_report(question, kind) {
            Ok(Shown::Allowed(report))
        } else {
            desk.ask(question, Proposal::SystemReport(report))
                .map(Shown::Asked)
        };
        drop(guard);
        shown.map(|shown| (shown, listed))
    }
}

enum Shown {
    /// The user has allowed it for this chat.
    Allowed(SystemReport),
    /// The card is up.
    Asked(Asking),
}
