//! What the AI is told about the machine: only what the user has read and agreed to.

use trellis_proto::system_report::{ReportKind, SystemReport};
use trellis_supervisor::devices::DeviceReader;
use trellis_supervisor::services::ServiceReader;
use trellis_test_support::scratch::ScratchDir;

use super::*;

const SYSTEM: &str = "[ai.actions]\nallow = [\"system\"]\n";

fn report(question: &str, about: ReportKind) -> IpcRequest {
    IpcRequest::ReportSystem {
        question: question.to_owned(),
        about,
        service: None,
    }
}

fn shown(offer: &Offer) -> Result<&SystemReport, AnyError> {
    match &offer.what {
        Proposal::SystemReport(report) => Ok(report),
        other => Err(format!("not a report: {other:?}").into()),
    }
}

const fn log(question: String, service: usize) -> IpcRequest {
    IpcRequest::ReportSystem {
        question,
        about: ReportKind::Log,
        service: Some(service),
    }
}

/// Stand-ins for `systemctl` and `journalctl`. Real ones are never asked in a test.
fn services(dir: &std::path::Path) -> Result<ServiceReader, AnyError> {
    let (systemctl, journalctl) = (dir.join("systemctl"), dir.join("journalctl"));
    let show = "#!/bin/sh\ncase \"$*\" in *--user*) exit 0;; esac\n\
                printf 'Id=mail.service\\nResult=exit-code\\nExecMainStatus=1\\n'\n\
                printf 'InactiveEnterTimestamp=@900\\n\\nId=keepassxc.service\\nResult=signal\\n'\n";
    trellis_test_support::install_executable(&systemctl, show.as_bytes())?;
    let print = "#!/bin/sh\ncase \"$*\" in *--unit=mail.service*) ;; *) exit 1;; esac\n\
                 echo '{\"MESSAGE\":\"Cannot reach 203.0.113.9\"}'\n\
                 echo '{\"MESSAGE\":\"password=hunter2\"}'\n";
    trellis_test_support::install_executable(&journalctl, print.as_bytes())?;
    Ok(ServiceReader::new(systemctl, journalctl))
}

#[tokio::test]
async fn the_log_of_a_listed_service_is_read_and_makes_the_ai_ask_more() -> TestResult {
    let programs = ScratchDir::new("report-services")?;
    let reader = services(&programs)?;
    let session = Session::start_with("report-log", SYSTEM, LONG, Instant::now, |broker| {
        broker.with_services(reader)
    })?;
    let mut ai = session.connect(ClientRole::AiActions).await?;
    let mut panel = chat_panel(&session, ONE).await?;
    let early = ai.result(&log(ONE.to_owned(), 1)).await?;
    assert_eq!(
        code(&early),
        Some(ActionErrorCode::NotFound),
        "not in a list"
    );

    ai.send(&report(ONE, ReportKind::Services)).await?;
    let offer = panel.offer().await?;
    let list = shown(&offer)?.text();
    assert!(list.starts_with("1: mail.service: exit-code 1, "), "{list}");
    assert!(!list.contains("keepass"), "{list}");
    assert_eq!(offer.what.card_text().chat, None, "asked each time");
    panel.result(&answer(&offer, true)).await??;
    told(&mut ai).await??;
    assert!(!session.desk.has_read_web());

    for number in [0, 2, usize::MAX] {
        let other = ai.result(&log(ONE.to_owned(), number)).await?;
        assert_eq!(code(&other), Some(ActionErrorCode::NotFound), "{number}");
    }
    ai.send(&log(ONE.to_owned(), 1)).await?;
    let offer = panel.offer().await?;
    let lines = shown(&offer)?.text();
    assert!(lines.contains("Cannot reach <address>"), "{lines}");
    assert!(lines.contains("(1 left out"), "{lines}");
    assert!(
        !lines.contains("hunter2") && !lines.contains("203.0"),
        "{lines}"
    );
    panel.result(&answer(&offer, true)).await??;
    assert!(told(&mut ai).await??.summary.starts_with(&lines));
    assert!(session.desk.has_read_web(), "strangers wrote in it");

    in_conversation(&session.dir, 2)?;
    let elsewhere = ai.result(&log(ONE.to_owned(), 1)).await?;
    assert_eq!(
        code(&elsewhere),
        Some(ActionErrorCode::NotFound),
        "another conversation"
    );
    Ok(())
}

#[tokio::test]
async fn the_devices_are_told_once_the_user_has_read_them() -> TestResult {
    let root = ScratchDir::new("report-devices")?;
    let nmcli = b"#!/bin/sh\necho portal\n";
    trellis_test_support::install_executable(&root.join("nmcli"), nmcli)?;
    let reader = DeviceReader::in_folder(&root);
    let session = Session::start_with("report-devices", SYSTEM, LONG, Instant::now, |broker| {
        broker.with_devices(reader)
    })?;
    let mut ai = session.connect(ClientRole::AiActions).await?;
    let mut panel = chat_panel(&session, ONE).await?;
    for agreed in [true, false] {
        ai.send(&report(ONE, ReportKind::Devices)).await?;
        let offer = panel.offer().await?;
        let lines = shown(&offer)?.text();
        assert!(lines.contains("wants a sign-in on a web page"), "{lines}");
        assert_eq!(offer.what.card_text().chat, None, "asked each time");
        panel.result(&answer(&offer, agreed)).await??;
        let told = told(&mut ai).await?;
        assert_eq!(
            told.is_ok_and(|told| told.summary.starts_with(&lines)),
            agreed
        );
    }
    Ok(())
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
