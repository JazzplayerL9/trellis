//! A scene the AI starts: the user is asked once, for exactly what is in it.

use trellis_proto::scene_plan::{SavePlan, SceneOffer, ScenePlan, SceneStep};

use super::*;

fn plan(stamp: &str) -> ScenePlan {
    ScenePlan {
        scene: "work".to_owned(),
        places: vec!["2: Editor (editor)".to_owned()],
        leaves_out: false,
        opens: false,
        pinned: false,
        stamp: stamp.repeat(64),
    }
}

fn start(question: &str) -> IpcRequest {
    IpcRequest::StartScene {
        question: question.to_owned(),
        scene: "work".to_owned(),
    }
}

impl Client {
    /// As the compositor: the next step about a scene, answered with `outcome`.
    async fn scene_step(
        &mut self,
        outcome: Result<ScenePlan, ActionError>,
    ) -> Result<SceneStep, AnyError> {
        let report = outcome.map(|plan| ActionReport {
            summary: "Started it.".to_owned(),
            scene: Some(Box::new(plan)),
            ..ActionReport::default()
        });
        self.step(report).await
    }

    /// The same about a scene to be saved.
    async fn save_step(
        &mut self,
        outcome: Result<SavePlan, ActionError>,
    ) -> Result<SceneStep, AnyError> {
        let report = outcome.map(|save| ActionReport {
            summary: "Saved it.".to_owned(),
            saving: Some(Box::new(save)),
            ..ActionReport::default()
        });
        self.step(report).await
    }

    async fn step(&mut self, outcome: ActionResult) -> Result<SceneStep, AnyError> {
        let SupervisorEvent::Scene(request) = self.event().await? else {
            return Err("no scene".into());
        };
        self.send(&IpcRequest::AnswerAction {
            id: request.id,
            outcome,
        })
        .await?;
        assert_eq!(self.event().await?, ok());
        Ok(request.step)
    }
}

#[tokio::test]
async fn saving_what_is_open_is_asked_each_time_and_writes_what_was_shown() -> TestResult {
    let session = Session::unhurried("savescene", LAUNCH, LONG)?;
    let mut comp = session.compositor().await?;
    let mut panel = session.panel(ONE).await?;
    let mut ai = session.connect(ClientRole::AiActions).await?;
    let save = |name: &str| SavePlan {
        name: name.to_owned(),
        plan: plan("a"),
        replaces: false,
    };
    let ask = IpcRequest::SaveScene {
        question: ONE.to_owned(),
        name: "My work".to_owned(),
    };
    for yes in [true, false, true] {
        ai.send(&ask).await?;
        let step = comp.save_step(Ok(save("My work"))).await?;
        assert_eq!(step, SceneStep::InspectOpen("My work".to_owned()));
        let told = ai.told().await??;
        assert!(told.summary.contains("asked"), "{}", told.summary);
        assert_eq!(told.saving, None, "the AI is not told what is open");
        let offer = panel.offer().await?;
        assert_eq!(offer.what, Proposal::SaveScene(save("My work")));
        assert!(comp.quiet().await);
        panel.send(&answer(&offer, yes)).await?;
        if yes {
            let step = comp.save_step(Ok(save("My work"))).await?;
            assert_eq!(step, SceneStep::Save(save("My work")));
        }
        panel.event().await?;
        assert!(comp.quiet().await);
    }

    // Another name than was asked for, and no panel to ask in.
    drop(panel);
    let mut panel = session.panel(TWO).await?;
    let asked = |question: &str| IpcRequest::SaveScene {
        question: question.to_owned(),
        name: "My work".to_owned(),
    };
    for (question, found) in [(TWO, "Other"), ("", "My work")] {
        ai.send(&asked(question)).await?;
        comp.save_step(Ok(save(found))).await?;
        assert!(ai.told().await?.is_err());
        assert!(comp.quiet().await && panel.quiet().await);
    }
    Ok(())
}

#[tokio::test]
async fn each_scene_asks_once_until_it_changes() -> TestResult {
    let session = Session::unhurried("scene", LAUNCH, LONG)?;
    let mut comp = session.compositor().await?;
    let mut panel = session.panel(ONE).await?;
    let mut ai = session.connect(ClientRole::AiActions).await?;
    let consent = Consent::new(session.dir.join("consent"));
    let (first, second) = (plan("a"), plan("b"));
    let inspect = SceneStep::Inspect("work".to_owned());

    // A yes to what then does not start, and a no, remember nothing but the no: after it the
    // card is for once.
    for (yes, standing) in [(true, true), (false, true), (false, false)] {
        ai.send(&start(ONE)).await?;
        assert_eq!(comp.scene_step(Ok(first.clone())).await?, inspect);
        let told = ai.told().await??;
        assert!(told.summary.contains("asked"), "{}", told.summary);
        assert_eq!(told.scene, None);
        let offer = panel.offer().await?;
        assert_eq!(
            offer.what,
            Proposal::StartScene(SceneOffer {
                plan: first.clone(),
                standing,
            })
        );
        panel.send(&answer(&offer, yes)).await?;
        if yes {
            let changed = ActionError::new(ActionErrorCode::Failed, "changed");
            let step = comp.scene_step(Err(changed)).await?;
            assert_eq!(step, SceneStep::Start(first.clone()));
        }
        panel.event().await?;
        assert!(comp.quiet().await);
        assert!(!consent.allows_scene(&first.stamp));
    }

    // MAX_OFFERS was reached for that question.
    drop(panel);
    let mut panel = session.panel(TWO).await?;
    for (found, standing) in [(&first, false), (&second, true)] {
        ai.send(&start(TWO)).await?;
        comp.scene_step(Ok(found.clone())).await?;
        ai.told().await??;
        let offer = panel.offer().await?;
        panel.send(&answer(&offer, true)).await?;
        comp.scene_step(Ok(found.clone())).await?;
        let name = "the scene work".to_owned();
        let told = [panel.event().await?, panel.event().await?];
        assert!(told.contains(&SupervisorEvent::DocumentOpened { name }));
        assert_eq!(consent.allows_scene(&found.stamp), standing);
    }
    assert!(!consent.is_given(), "documents are another matter");

    // Now at once, also where nobody can be asked.
    let plain = IpcRequest::PerformAction(DesktopAction::StartScene {
        scene: "work".to_owned(),
    });
    ai.send(&plain).await?;
    assert_eq!(comp.scene_step(Ok(second.clone())).await?, inspect);
    let step = comp.scene_step(Ok(second.clone())).await?;
    assert_eq!(step, SceneStep::Start(second));
    assert_eq!(ai.told().await??.summary, "Started it.");

    // Another program behind it, or an answer about another scene.
    let mut other = plan("b");
    other.scene = "play".to_owned();
    for found in [plan("c"), other] {
        ai.send(&plain).await?;
        comp.scene_step(Ok(found)).await?;
        assert!(ai.told().await?.is_err());
        assert!(comp.quiet().await);
    }
    Ok(())
}
