//! The broker's part in system reports: who may ask for one and when, and that the user has
//! read what is handed out. See [`trellis_proto::system_report`].

use std::path::Path;
use std::sync::PoisonError;

use trellis_proto::confirm::Proposal;
use trellis_proto::system_report::{ReportKind, SystemReport};
use trellis_proto::{
    ActionError, ActionErrorCode, ActionGroup, ActionReport, ActionResult, ClientRole,
};

use super::SupervisorBroker;
use super::confirm::user_can_decide;
use crate::confirm::Asking;
use crate::report::Reading;
use crate::stalls::{Remembering, StallLog};

const DECLINED: &str = "The user did not agree, so you are told nothing. Do not ask again for \
                        this question; go on without it.";

const NOT_LISTED: &str = "There is no service with this number in a list you were given in this \
                          conversation. Ask for system_report about services first.";

impl SupervisorBroker {
    /// Reads about `kind` and returns the text once the user has agreed to it in the panel that
    /// shows `question`. Waits for them.
    pub(super) async fn system_report(
        &self,
        role: ClientRole,
        question: &str,
        kind: ReportKind,
        service: Option<usize>,
    ) -> ActionResult {
        self.may_act(role).await?;
        self.admit(None).await?;
        let shown = self.show_report(question, kind, service).await;
        self.record_refusal(&shown);
        let (shown, told) = shown?;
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
        let desk = self.actions.confirm();
        match kind {
            ReportKind::Programs => desk.note_listed(told.listed),
            ReportKind::Services => desk.note_services(told.services),
            // Anybody who can reach a service can have it write something down.
            ReportKind::Log => desk.note_strangers_text()?,
            ReportKind::Figures | ReportKind::Stalls | ReportKind::Devices => {}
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

    /// Whether the supervisor may remember which programs run, for a later report, and under
    /// what conditions. Waits, so not for async code.
    pub(crate) fn may_remember_programs(&self) -> Remembering {
        let guard = self.inner.blocking_read();
        if guard
            .config
            .ai
            .actions
            .require(ActionGroup::System)
            .is_err()
        {
            return Remembering::Never;
        }
        if user_can_decide(&guard.privacy).is_err() {
            return Remembering::NotNow;
        }
        Remembering::Without {
            private: guard.config.privacy.private_windows.clone(),
            blackouts: *self.privacy_active_tx.borrow(),
        }
    }

    /// Does `work` with what held programs up lately.
    pub(crate) fn with_stalls<T>(&self, work: impl FnOnce(&mut StallLog) -> T) -> T {
        work(&mut self.stalls.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// Reads about `kind`; of log, that of the service with the number `service`.
    async fn read_about(
        &self,
        kind: ReportKind,
        service: Option<usize>,
        private: Vec<String>,
    ) -> Result<Reading, ActionError> {
        match kind {
            ReportKind::Services => return Ok(self.services.failed(&private).await),
            ReportKind::Devices => return Ok(self.devices.read(&private).await),
            ReportKind::Log => {
                let service = service.and_then(|number| self.actions.confirm().service(number));
                let service = service
                    .ok_or_else(|| ActionError::new(ActionErrorCode::NotFound, NOT_LISTED))?;
                return Ok(self.services.log(&service, &private).await);
            }
            ReportKind::Figures | ReportKind::Programs | ReportKind::Stalls => {}
        }
        let stalls = self.with_stalls(|log| log.clone());
        let read = tokio::task::spawn_blocking(move || {
            crate::report::read(Path::new("/proc"), kind, &private, &stalls)
        });
        read.await.map_err(|_| {
            ActionError::new(ActionErrorCode::Failed, "The machine could not be read.")
        })
    }

    /// Also returns what was read, without its lines.
    async fn show_report(
        &self,
        question: &str,
        kind: ReportKind,
        service: Option<usize>,
    ) -> Result<(Shown, Reading), ActionError> {
        // Not while an action is still under way: it would happen beside the card.
        let _turn = self.actions.take_turn().await;
        let private = self.may_report().await?;
        // Before the reading, which takes a second.
        self.actions.confirm().check_offer(question)?;
        let mut read = self.read_about(kind, service, private).await?;
        let lines = std::mem::take(&mut read.lines);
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
        shown.map(|shown| (shown, read))
    }
}

enum Shown {
    /// The user has allowed it for this chat.
    Allowed(SystemReport),
    /// The card is up.
    Asked(Asking),
}

#[cfg(test)]
mod tests {
    use trellis_proto::{PrivacyState, TrellisConfig};

    use super::*;

    #[tokio::test]
    async fn nothing_is_remembered_in_private() -> Result<(), Box<dyn std::error::Error>> {
        let now = |broker: &SupervisorBroker| {
            let broker = broker.clone();
            tokio::task::spawn_blocking(move || broker.may_remember_programs())
        };
        let allowed =
            "[ai.actions]\nallow = [\"system\"]\n[privacy]\nprivate_windows = [\"diary\"]\n";
        let broker = SupervisorBroker::new(TrellisConfig::parse_and_validate(allowed)?);
        let before = now(&broker).await?;
        assert!(
            matches!(&before, Remembering::Without { private, .. } if private == &["diary"]),
            "{before:?}"
        );
        for (active, session_locked) in [(true, false), (false, true), (true, true)] {
            let privacy = PrivacyState {
                active,
                session_locked,
                ..PrivacyState::default()
            };
            broker.set_privacy(ClientRole::Compositor, privacy).await;
            assert_eq!(now(&broker).await?, Remembering::NotNow);
        }
        broker
            .set_privacy(ClientRole::Compositor, PrivacyState::default())
            .await;
        let after = now(&broker).await?;
        assert!(matches!(after, Remembering::Without { .. }), "{after:?}");
        assert_ne!(before, after, "a blackout in between is noticed");

        let refused = "[ai.actions]\nallow = []\n";
        let broker = SupervisorBroker::new(TrellisConfig::parse_and_validate(refused)?);
        assert_eq!(now(&broker).await?, Remembering::Never);
        Ok(())
    }
}
