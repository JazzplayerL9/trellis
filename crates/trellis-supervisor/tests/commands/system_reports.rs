//! What the AI is told about the machine: only what the user has read and agreed to.

use trellis_proto::system_report::{ReportKind, SystemReport};

use super::*;

const SYSTEM: &str = "[ai.actions]\nallow = [\"system\"]\n";

fn report(question: &str, about: ReportKind) -> IpcRequest {
    IpcRequest::ReportSystem {
        question: question.to_owned(),
        about,
    }
}

fn shown(offer: &Offer) -> Result<&SystemReport, AnyError> {
    match &offer.what {
        Proposal::SystemReport(report) => Ok(report),
        other => Err(format!("not a report: {other:?}").into()),
    }
}

async fn told(ai: &mut Client) -> Result<ActionResult, AnyError> {
    match ai.event().await? {
        SupervisorEvent::Response(IpcResponse::Action(outcome)) => Ok(outcome),
        other => Err(format!("not a result: {other:?}").into()),
    }
}

/// The panel with a question that belongs to a conversation.
async fn chat_panel(session: &Session, question: &str) -> Result<Client, AnyError> {
    let mut panel = session.connect(ClientRole::Shell).await?;
    let show = IpcRequest::ShowOffers {
        question: question.to_owned(),
        chat: Some("a".repeat(32)),
        typed: Vec::new(),
    };
    assert_eq!(panel.ask(&show).await?, ok());
    Ok(panel)
}

#[tokio::test]
async fn the_ai_gets_the_text_on_the_card_and_only_after_a_yes() -> TestResult {
    let session = Session::start("report", SYSTEM, LONG)?;
    let mut panel = session.panel(ONE).await?;
    let mut ai = session.connect(ClientRole::AiActions).await?;
    ai.send(&report(ONE, ReportKind::Programs)).await?;
    let offer = panel.offer().await?;
    assert!(ai.quiet().await, "nothing before the decision");
    panel.result(&answer(&offer, true)).await??;
    let text = told(&mut ai).await??.summary;
    assert!(text.starts_with(&shown(&offer)?.text()), "{text}");
    // The log says that it was approved, not what it said.
    let log = session.text(APPROVAL_LOG_FILE);
    assert!(log.contains("programs"), "{log}");
    let mut lines = shown(&offer)?.lines.iter();
    assert!(lines.all(|line| !log.contains(line)), "{log}");

    ai.send(&report(ONE, ReportKind::Figures)).await?;
    let offer = panel.offer().await?;
    panel.result(&answer(&offer, false)).await??;
    let refused = told(&mut ai).await?;
    assert_eq!(code(&refused), Some(ActionErrorCode::NotAllowed));
    let said = refused.err().map(|e| e.message).unwrap_or_default();
    let mut lines = shown(&offer)?.lines.iter();
    assert!(lines.all(|line| !said.contains(line)), "{said}");
    Ok(())
}

#[tokio::test]
async fn a_changed_answer_or_a_lock_hands_out_nothing() -> TestResult {
    let session = Session::start("report-lock", SYSTEM, LONG)?;
    let mut ai = session.connect(ClientRole::AiActions).await?;
    let mut panel = session.panel(ONE).await?;
    ai.send(&report(ONE, ReportKind::Figures)).await?;
    let mut offer = panel.offer().await?;
    if let Proposal::SystemReport(report) = &mut offer.what {
        report.lines.push("more".to_owned());
    }
    assert!(panel.result(&answer(&offer, true)).await?.is_err());
    assert!(told(&mut ai).await?.is_err());

    let mut panel = session.panel(TWO).await?;
    ai.send(&report(TWO, ReportKind::Figures)).await?;
    panel.offer().await?;
    let mut lock = session.connect(ClientRole::Compositor).await?;
    lock.ask(&IpcRequest::SetPrivacyState(locked())).await?;
    assert!(told(&mut ai).await?.is_err());
    assert!(ai.result(&report(TWO, ReportKind::Figures)).await?.is_err());
    Ok(())
}

#[tokio::test]
async fn the_rest_of_the_chat_covers_one_subject_in_one_chat() -> TestResult {
    let session = Session::start("report-chat", SYSTEM, LONG)?;
    let mut ai = session.connect(ClientRole::AiActions).await?;
    let mut panel = chat_panel(&session, ONE).await?;
    ai.send(&report(ONE, ReportKind::Figures)).await?;
    let offer = panel.offer().await?;
    let for_chat = IpcRequest::AnswerOffer {
        id: offer.id,
        shown: offer.what.clone(),
        decision: Decision::ForChat,
    };
    panel.result(&for_chat).await??;
    told(&mut ai).await??;
    // The next question of the same chat.
    let mut panel = chat_panel(&session, TWO).await?;
    ai.result(&report(TWO, ReportKind::Figures)).await??;
    assert!(panel.quiet().await, "not asked again");
    assert!(ai.result(&report(ONE, ReportKind::Figures)).await?.is_err());
    ai.send(&report(TWO, ReportKind::Programs)).await?;
    let offer = panel.offer().await?;
    panel.result(&answer(&offer, false)).await??;
    assert_eq!(offer.what.card_text().chat, None, "asked each time");
    assert!(told(&mut ai).await?.is_err(), "another subject");
    // Another chat.
    let mut panel = session.panel(ONE).await?;
    ai.send(&report(ONE, ReportKind::Figures)).await?;
    panel.offer().await?;
    Ok(())
}

#[tokio::test]
async fn it_needs_its_group_and_a_question_on_screen() -> TestResult {
    let session = Session::start("report-off", ALLOWED, LONG)?;
    let mut ai = session.connect(ClientRole::AiActions).await?;
    let mut panel = session.panel(ONE).await?;
    let refused = ai.result(&report(ONE, ReportKind::Figures)).await?;
    assert_eq!(code(&refused), Some(ActionErrorCode::NotAllowed));
    assert!(panel.quiet().await);
    session.broker.apply_config_toml(SYSTEM).await?;
    assert!(ai.result(&report(TWO, ReportKind::Figures)).await?.is_err());
    // Turned off while the card waits.
    ai.send(&report(ONE, ReportKind::Figures)).await?;
    panel.offer().await?;
    session.broker.apply_config_toml(ALLOWED).await?;
    assert!(told(&mut ai).await?.is_err());
    // Any other program.
    let mut other = session.connect(ClientRole::Shell).await?;
    let refused = other.result(&report(ONE, ReportKind::Figures)).await?;
    assert!(refused.is_err());
    Ok(())
}

#[tokio::test]
async fn what_held_programs_up_is_on_a_card_every_time() -> TestResult {
    let session = Session::start("report-stalls", SYSTEM, LONG)?;
    let mut panel = session.panel(ONE).await?;
    let mut ai = session.connect(ClientRole::AiActions).await?;
    for _ in 0..2 {
        ai.send(&report(ONE, ReportKind::Stalls)).await?;
        let offer = panel.offer().await?;
        assert!(!shown(&offer)?.again);
        panel.result(&answer(&offer, true)).await??;
        let text = told(&mut ai).await??.summary;
        assert!(text.starts_with(&shown(&offer)?.text()), "{text}");
    }
    Ok(())
}
