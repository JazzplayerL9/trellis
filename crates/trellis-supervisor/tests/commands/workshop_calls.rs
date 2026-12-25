//! Steps of a workshop chat: the one who asks waits, hears yes for exactly what the user saw,
//! and otherwise only no.

use trellis_proto::file_change::{ChangedLine, FileChange, LineChange};
use trellis_proto::workshop_call::{FileContent, OldFile, WorkshopCall, WorkshopStep};

use super::*;

/// Nothing about terminal commands or the desktop is allowed.
const NOTHING: &str = "";

/// A line of the user's file.
const PRIVATE_LINE: &str = "my own words";

fn call(path: &str) -> WorkshopCall {
    WorkshopCall {
        project: "/home/me/lamp".to_owned(),
        path: path.to_owned(),
        step: WorkshopStep::Overwrite {
            content: FileContent {
                bytes: 3,
                sha256: "ab".repeat(32),
            },
            replaces: OldFile {
                size: 9,
                kept: Some("/home/me/kept".to_owned()),
            },
            change: FileChange::Lines(LineChange {
                added: 1,
                removed: 0,
                first: vec![ChangedLine {
                    added: true,
                    text: PRIVATE_LINE.to_owned(),
                }],
            }),
            runnable: false,
        },
        digest: "0".repeat(64),
    }
}

fn ask(question: &str, call: WorkshopCall) -> IpcRequest {
    IpcRequest::AskUser {
        question: question.to_owned(),
        call,
    }
}

fn decided(approved: Option<WorkshopCall>) -> SupervisorEvent {
    SupervisorEvent::Response(IpcResponse::Decision(approved.map(Box::new)))
}

#[tokio::test]
async fn the_asker_hears_yes_once_for_exactly_what_was_shown() -> TestResult {
    let session = Session::start("askyes", NOTHING, LONG)?;
    let mut comp = session.compositor().await?;
    let mut panel = session.panel(ONE).await?;
    let mut ai = session.connect(ClientRole::AiActions).await?;
    ai.send(&ask(ONE, call("a.step"))).await?;
    let offer = panel.offer().await?;
    assert_eq!(offer.what, Proposal::WorkshopCall(call("a.step")));
    assert!(ai.quiet().await, "nothing is said before the decision");

    // Another question on the waiting connection, and any action, are refused meanwhile.
    assert!(denied(&ai.ask(&ask(ONE, call("b"))).await?));
    let mut other = session.connect(ClientRole::AiActions).await?;
    let second = other.result(&ask(ONE, call("b"))).await?;
    assert_eq!(code(&second), Some(ActionErrorCode::RateLimited));
    assert!(panel.quiet().await, "the card is not swapped");

    let told = panel.result(&answer(&offer, true)).await??;
    assert_eq!(told.summary, "Approved, this once.");
    assert_eq!(ai.event().await?, decided(Some(call("a.step"))));
    let again = panel.result(&answer(&offer, true)).await?;
    assert_eq!(code(&again), Some(ActionErrorCode::NotFound));
    assert!(ai.quiet().await && comp.quiet().await);
    let log: ConfirmLogEntry = serde_json::from_str(session.text(APPROVAL_LOG_FILE).trim_end())?;
    assert_eq!(log.approved, Some(offer.what.for_log()));
    assert!(!session.text(APPROVAL_LOG_FILE).contains(PRIVATE_LINE));
    Ok(())
}

#[tokio::test]
async fn no_a_changed_card_and_too_late_are_the_same_no() -> TestResult {
    let session = Session::start("askno", NOTHING, Duration::from_millis(1_500))?;
    let mut panel = session.panel(ONE).await?;
    let mut ai = session.connect(ClientRole::AiActions).await?;

    ai.send(&ask(ONE, call("a"))).await?;
    let offer = panel.offer().await?;
    panel.result(&answer(&offer, false)).await??;
    assert_eq!(ai.event().await?, decided(None));

    ai.send(&ask(ONE, call("a"))).await?;
    let mut offer = panel.offer().await?;
    offer.what = Proposal::WorkshopCall(call("b"));
    let swapped = panel.result(&answer(&offer, true)).await?;
    assert_eq!(code(&swapped), Some(ActionErrorCode::Invalid));
    assert_eq!(ai.event().await?, decided(None));

    ai.send(&ask(ONE, call("a"))).await?;
    let offer = panel.offer().await?;
    assert_eq!(panel.event().await?, SupervisorEvent::OfferGone(offer.id));
    assert_eq!(ai.event().await?, decided(None));
    assert_eq!(session.text(APPROVAL_LOG_FILE), "");
    Ok(())
}

#[tokio::test]
async fn a_card_goes_when_its_asker_or_its_panel_does() -> TestResult {
    let session = Session::start("askgone", NOTHING, LONG)?;
    let mut panel = session.panel(ONE).await?;
    let mut ai = session.connect(ClientRole::AiActions).await?;
    ai.send(&ask(ONE, call("a"))).await?;
    let offer = panel.offer().await?;
    drop(ai);
    assert_eq!(panel.event().await?, SupervisorEvent::OfferGone(offer.id));
    let late = panel.result(&answer(&offer, true)).await?;
    assert_eq!(code(&late), Some(ActionErrorCode::NotFound));
    assert!(session.logged(ConfirmEvent::Withdrawn).await);
    // Nothing takes its place under the user's finger.
    let mut ai = session.connect(ClientRole::AiActions).await?;
    let next = ai.result(&ask(ONE, call("b"))).await?;
    assert_eq!(code(&next), Some(ActionErrorCode::RateLimited));
    assert!(panel.quiet().await);

    let mut panel = session.panel(TWO).await?;
    ai.send(&ask(TWO, call("a"))).await?;
    panel.offer().await?;
    drop(panel);
    assert_eq!(ai.event().await?, decided(None));
    Ok(())
}

#[tokio::test]
async fn lock_and_blackout_say_no() -> TestResult {
    for (name, state) in [("asklock", locked()), ("askdark", dark())] {
        let session = Session::start(name, NOTHING, LONG)?;
        let mut comp = session.compositor().await?;
        let mut panel = session.panel(ONE).await?;
        let mut ai = session.connect(ClientRole::AiActions).await?;
        ai.send(&ask(ONE, call("a"))).await?;
        let offer = panel.offer().await?;
        let is_dark = state.active;
        assert_eq!(comp.ask(&IpcRequest::SetPrivacyState(state)).await?, ok());
        assert_eq!(panel.event().await?, SupervisorEvent::OfferGone(offer.id));
        let heard = ai.event().await?;
        assert!(
            heard == decided(None)
                || (is_dark && heard == SupervisorEvent::PrivacyBlackoutDisconnect),
            "{heard:?}"
        );
        let late = panel.result(&answer(&offer, true)).await;
        assert!(late.map_or(true, |late| late.is_err()));
        assert_eq!(session.text(APPROVAL_LOG_FILE), "");
        if !is_dark {
            let more = ai.result(&ask(ONE, call("a"))).await?;
            assert_eq!(code(&more), Some(ActionErrorCode::Locked));
        }
    }
    Ok(())
}

#[tokio::test]
async fn only_a_verified_program_with_the_panels_token_is_heard() -> TestResult {
    let session = Session::start("askwho", NOTHING, LONG)?;
    let mut panel = session.panel(ONE).await?;
    for role in [
        ClientRole::AiAgent,
        ClientRole::Cli,
        ClientRole::ExternalMcp,
        ClientRole::Compositor,
        ClientRole::Shell,
    ] {
        let mut client = session.connect(role).await?;
        let refused = client.result(&ask(ONE, call("a"))).await?;
        assert_eq!(
            code(&refused),
            Some(ActionErrorCode::PermissionDenied),
            "{role:?}"
        );
    }
    let mut ai = session.connect(ClientRole::AiActions).await?;
    for token in [TWO, ""] {
        let refused = ai.result(&ask(token, call("a"))).await?;
        assert_eq!(code(&refused), Some(ActionErrorCode::Unsupported));
    }
    for path in ["../diary.txt", "a\nb", "/etc/passwd"] {
        let refused = ai.result(&ask(ONE, call(path))).await?;
        assert_eq!(code(&refused), Some(ActionErrorCode::Invalid), "{path:?}");
    }
    assert!(panel.quiet().await);
    Ok(())
}

/// `[ai.actions]` is about the desktop: turning all of it off leaves a workshop card alone.
#[tokio::test]
async fn new_settings_for_the_desktop_leave_a_card_alone() -> TestResult {
    let session = Session::start("asksettings", NOTHING, LONG)?;
    let mut panel = session.panel(ONE).await?;
    let mut ai = session.connect(ClientRole::AiActions).await?;
    ai.send(&ask(ONE, call("a"))).await?;
    let offer = panel.offer().await?;
    let off = "[ai.actions]\nallow = []\n";
    session.broker.apply_config_toml(off).await?;
    assert!(panel.quiet().await);
    panel.result(&answer(&offer, true)).await??;
    assert_eq!(ai.event().await?, decided(Some(call("a"))));
    Ok(())
}

/// One approval, one call: "for this chat" is no answer to a workshop card, even from a panel
/// that names a chat and would send it.
#[tokio::test]
async fn a_step_cannot_be_allowed_for_the_chat() -> TestResult {
    let session = Session::start("askchat", NOTHING, LONG)?;
    let mut panel = in_chat(&session, ONE, TWO).await?;
    let mut ai = session.connect(ClientRole::AiActions).await?;
    ai.send(&ask(ONE, call("a"))).await?;
    let offer = panel.offer().await?;
    let refused = panel.result(&for_chat(&offer)).await?;
    assert_eq!(code(&refused), Some(ActionErrorCode::Invalid));
    assert_eq!(ai.event().await?, decided(None));
    // And a yes is for one call: the same is asked about again.
    ai.send(&ask(ONE, call("a"))).await?;
    let offer = panel.offer().await?;
    panel.result(&answer(&offer, true)).await??;
    assert_eq!(ai.event().await?, decided(Some(call("a"))));
    ai.send(&ask(ONE, call("a"))).await?;
    assert_eq!(panel.offer().await?.what, offer.what);
    Ok(())
}
