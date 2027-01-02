//! Saving a scene for the AI, and starting one: at once, or after asking the user in the chat panel. See
//! [`trellis_proto::scene_plan`] for when they are asked and [`crate::consent`] for what is
//! remembered.

use tracing::warn;
use trellis_proto::confirm::{ConfirmEvent, Proposal};
use trellis_proto::scene_plan::{SavePlan, SceneOffer, ScenePlan, SceneStep};
use trellis_proto::{
    ActionError, ActionErrorCode, ActionGroup, ActionReport, ActionResult, ClientRole,
    DesktopAction,
};

use super::SupervisorBroker;
use super::confirm::user_can_decide;

/// What the model is told when a card was shown.
const ASKED: &str = "The user is asked in the chat panel whether you may start that scene. You are \
                     not told the decision. Say in one sentence that they are asked, and end your \
                     reply: you can do nothing else until then.";

/// The same for a scene to be saved.
const ASKED_TO_SAVE: &str = "The user is asked in the chat panel whether to save that scene, and sees what is in it. You \
     are not told the decision. Say in one sentence that they are asked, and end your reply: you \
     can do nothing else until then.";

impl SupervisorBroker {
    /// Asks the user in the panel that shows `question` whether to save what is open as `name`.
    pub(super) async fn save_scene(
        &self,
        role: ClientRole,
        question: &str,
        name: String,
    ) -> ActionResult {
        self.may_act(role).await?;
        let action = DesktopAction::SaveScene { name };
        self.admit(Some(&action)).await?;
        let _turn = self.actions.take_turn().await;
        let asked = match self.inspect_open(&action).await {
            Ok(save) => self.ask(question, Proposal::SaveScene(save)).await,
            Err(error) => Err(error),
        };
        let Err(error) = asked else {
            return Ok(ActionReport {
                summary: ASKED_TO_SAVE.to_owned(),
                ..ActionReport::default()
            });
        };
        let result = Err(error);
        self.log_action(&action, false, &result).await;
        result
    }

    async fn inspect_open(&self, action: &DesktopAction) -> Result<SavePlan, ActionError> {
        self.check_scene_action(action).await?;
        let DesktopAction::SaveScene { name } = action else {
            return Err(ActionError::new(ActionErrorCode::Invalid, "No name."));
        };
        let step = SceneStep::InspectOpen(name.clone());
        let found = self.actions.forward_scene(step).await?.saving;
        found
            .map(|save| *save)
            .filter(|save| save.name == *name)
            .ok_or_else(|| {
                ActionError::new(
                    ActionErrorCode::Failed,
                    "The compositor did not say what would be saved.",
                )
            })
    }

    /// The user said yes to saving `save`.
    pub(super) async fn save_approved(&self, save: SavePlan) -> ActionResult {
        let _turn = self.actions.take_turn().await;
        {
            let guard = self.inner.read().await;
            user_can_decide(&guard.privacy)?;
            guard.config.ai.actions.require(ActionGroup::Launch)?;
        }
        let action = DesktopAction::SaveScene {
            name: save.name.clone(),
        };
        let result = self.actions.forward_scene(SceneStep::Save(save)).await;
        let result = result.map(|report| ActionReport {
            summary: report.summary,
            ..ActionReport::default()
        });
        self.log_action(&action, false, &result).await;
        result
    }

    /// The checks of any action, for one about scenes.
    async fn check_scene_action(&self, action: &DesktopAction) -> Result<(), ActionError> {
        action.check_requested()?;
        self.check_action(action).await?;
        self.actions.confirm().admit_action(false)?;
        self.check_after_web(action, false)
    }

    /// Shows `what` if the user can decide, and logs why not.
    async fn ask(&self, question: &str, what: Proposal) -> Result<(), ActionError> {
        let asked = self.offer_scene(question, what).await;
        if let Err(error) = &asked
            && error.code != ActionErrorCode::PrivacyBlackout
        {
            let event = ConfirmEvent::Refused(error.code);
            self.actions.confirm().record(event, None);
        }
        asked
    }

    async fn offer_scene(&self, question: &str, what: Proposal) -> Result<(), ActionError> {
        what.validate()?;
        // Held until it is waiting, as for a command.
        let guard = self.inner.read().await;
        user_can_decide(&guard.privacy)?;
        guard.config.ai.actions.require(ActionGroup::Launch)?;
        let asked = self.actions.confirm().offer(question, what);
        drop(guard);
        asked
    }

    /// Starts `scene`, or asks the user in the panel that shows `question`.
    pub(super) async fn start_scene(
        &self,
        role: ClientRole,
        question: &str,
        scene: String,
    ) -> ActionResult {
        self.may_act(role).await?;
        let action = DesktopAction::StartScene { scene };
        self.admit(Some(&action)).await?;
        let _turn = self.actions.take_turn().await;
        let result = match self.inspect_scene(&action).await {
            Ok(plan) if self.actions.confirm().consent().allows_scene(&plan.stamp) => {
                self.start_now(plan).await
            }
            Ok(plan) => match self.ask_about_scene(question, plan).await {
                // Nothing was done yet; the log of decisions has it.
                Ok(()) => {
                    return Ok(ActionReport {
                        summary: ASKED.to_owned(),
                        ..ActionReport::default()
                    });
                }
                Err(error) => Err(error),
            },
            Err(error) => Err(error),
        };
        self.log_action(&action, false, &result).await;
        result
    }

    /// What the compositor finds for `action`, under the checks of any action.
    async fn inspect_scene(&self, action: &DesktopAction) -> Result<ScenePlan, ActionError> {
        self.check_scene_action(action).await?;
        let DesktopAction::StartScene { scene } = action else {
            return Err(ActionError::new(ActionErrorCode::Invalid, "No scene."));
        };
        let step = SceneStep::Inspect(scene.clone());
        let found = self.actions.forward_scene(step).await?.scene;
        // The user must not be asked about one scene and see another.
        found
            .map(|plan| *plan)
            .filter(|plan| plan.scene == *scene)
            .ok_or_else(|| {
                ActionError::new(
                    ActionErrorCode::Failed,
                    "The compositor did not say what is in the scene.",
                )
            })
    }

    async fn ask_about_scene(&self, question: &str, plan: ScenePlan) -> Result<(), ActionError> {
        let offer = SceneOffer {
            standing: !self.actions.confirm().scene_declined(&plan.stamp),
            plan,
        };
        self.ask(question, Proposal::StartScene(offer)).await
    }

    /// The user said yes to `offer`.
    pub(super) async fn start_approved(&self, offer: SceneOffer) -> ActionResult {
        let _turn = self.actions.take_turn().await;
        {
            let guard = self.inner.read().await;
            user_can_decide(&guard.privacy)?;
            guard.config.ai.actions.require(ActionGroup::Launch)?;
        }
        let SceneOffer { plan, standing } = offer;
        let action = DesktopAction::StartScene {
            scene: plan.scene.clone(),
        };
        let stamp = plan.stamp.clone();
        let result = self.start_now(plan).await;
        if standing
            && result.is_ok()
            && let Err(err) = self.actions.confirm().consent().allow_scene(&stamp)
        {
            warn!(error = %err, "could not remember that the AI may start a scene");
        }
        self.log_action(&action, false, &result).await;
        result
    }

    /// Has the compositor start exactly `plan`, and tells the panel. The caller has the turn.
    async fn start_now(&self, plan: ScenePlan) -> ActionResult {
        let label = format!("the scene {}", plan.scene);
        let report = self.actions.forward_scene(SceneStep::Start(plan)).await?;
        self.actions.confirm().tell_opened(&label);
        Ok(ActionReport {
            summary: report.summary,
            ..ActionReport::default()
        })
    }
}
