//! Ending a program: each step only after its own yes, and only the one on the card.

use std::path::Path;
use std::process::{Child, Command};

use trellis_machine::processes;
use trellis_proto::end_program::EndOffer;

use super::*;

const SYSTEM: &str = "[ai.actions]\nallow = [\"system\"]\n";

/// A program of the test's own.
struct Own(Child);

impl Own {
    /// `None` where the test runs as part of a session, whose programs are never ended.
    async fn start(script: &str) -> Result<Option<Self>, AnyError> {
        let group = std::fs::read_to_string("/proc/self/cgroup")?;
        if trellis_supervisor::ending::is_in_session(&group) {
            return Ok(None);
        }
        let own = Self(Command::new("sh").args(["-c", script]).spawn()?);
        // Until it has come as far as its loop.
        tokio::time::sleep(Duration::from_millis(300)).await;
        Ok(Some(own))
    }

    /// As if it had been in a report the user agreed to.
    fn tell(&self, session: &Session) -> TestResult {
        let own = processes::one(Path::new("/proc"), self.0.id()).ok_or("not running")?;
        session.desk.note_listed(vec![own.identity()]);
        Ok(())
    }

    fn end(&self, question: &str) -> IpcRequest {
        end(question, self.0.id(), "sh")
    }

    fn runs(&mut self) -> Result<bool, AnyError> {
        Ok(self.0.try_wait()?.is_none())
    }
}

impl Drop for Own {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn end(question: &str, process: u32, name: &str) -> IpcRequest {
    IpcRequest::EndProgram {
        question: question.to_owned(),
        process,
        name: name.to_owned(),
    }
}

fn shown(offer: &Offer) -> Result<&EndOffer, AnyError> {
    match &offer.what {
        Proposal::EndProgram(what) => Ok(what),
        other => Err(format!("not an end: {other:?}").into()),
    }
}

#[tokio::test]
async fn it_is_asked_first_and_forced_only_after_another_yes() -> TestResult {
    let Some(mut deaf) = Own::start("trap '' TERM; while :; do sleep 0.05; done").await? else {
        return Ok(());
    };
    let session = Session::start("end", SYSTEM, LONG)?;
    let mut panel = session.panel(ONE).await?;
    let mut ai = session.connect(ClientRole::AiActions).await?;
    let untold = ai.result(&deaf.end(ONE)).await?;
    assert_eq!(code(&untold), Some(ActionErrorCode::NotFound));
    deaf.tell(&session)?;
    ai.send(&deaf.end(ONE)).await?;
    let first = panel.offer().await?;
    assert!(!shown(&first)?.force);
    assert_eq!(shown(&first)?.process, deaf.0.id());
    assert!(ai.quiet().await && deaf.runs()?, "nothing before the yes");
    panel.result(&answer(&first, true)).await??;
    // It does not listen.
    let second = panel.offer().await?;
    assert!(shown(&second)?.force && deaf.runs()?);
    panel.result(&answer(&second, true)).await??;
    assert!(ai.told().await??.summary.contains("ended"));
    assert!(!deaf.runs()?);
    let log = session.text(APPROVAL_LOG_FILE);
    assert!(log.contains("\"force\":true"), "{log}");
    Ok(())
}

#[tokio::test]
async fn a_no_or_a_changed_answer_ends_nothing() -> TestResult {
    let Some(mut own) = Own::start("while :; do sleep 0.05; done").await? else {
        return Ok(());
    };
    let session = Session::start("end-no", SYSTEM, LONG)?;
    own.tell(&session)?;
    let mut panel = session.panel(ONE).await?;
    let mut ai = session.connect(ClientRole::AiActions).await?;
    ai.send(&own.end(ONE)).await?;
    let offer = panel.offer().await?;
    panel.result(&answer(&offer, false)).await??;
    assert_eq!(code(&ai.told().await?), Some(ActionErrorCode::NotAllowed));

    // Not again for this question.
    let again = ai.result(&own.end(ONE)).await?;
    assert_eq!(code(&again), Some(ActionErrorCode::RateLimited));

    // By force at once, which the card did not say; then for the rest of the chat.
    for for_chat in [false, true] {
        let mut panel = session.panel(TWO).await?;
        ai.send(&own.end(TWO)).await?;
        let offer = panel.offer().await?;
        let mut shown = offer.what.clone();
        if let Proposal::EndProgram(what) = &mut shown {
            what.force = !for_chat;
        }
        let decision = if for_chat {
            Decision::ForChat
        } else {
            Decision::Yes
        };
        let id = offer.id;
        let bad = IpcRequest::AnswerOffer {
            id,
            shown,
            decision,
        };
        assert!(panel.result(&bad).await?.is_err());
        assert!(ai.told().await?.is_err());
        assert!(own.runs()?);
    }

    // A lock while the card waits.
    let mut panel = session.panel(TWO).await?;
    ai.send(&own.end(TWO)).await?;
    panel.offer().await?;
    let mut lock = session.connect(ClientRole::Compositor).await?;
    lock.ask(&IpcRequest::SetPrivacyState(locked())).await?;
    assert!(ai.told().await?.is_err());
    assert!(ai.result(&own.end(TWO)).await?.is_err());
    assert!(own.runs()?);
    // What the AI was told of before the lock is forgotten.
    let me = processes::one(Path::new("/proc"), own.0.id()).ok_or("not running")?;
    assert!(!session.desk.was_listed(me.identity()));
    Ok(())
}

#[tokio::test]
async fn what_may_not_end_looks_like_what_is_not_there() -> TestResult {
    let session = Session::start("end-which", SYSTEM, LONG)?;
    let mut panel = session.panel(ONE).await?;
    let mut ai = session.connect(ClientRole::AiActions).await?;
    let first = std::fs::read_to_string("/proc/1/comm")?;
    let mut answers = Vec::new();
    for (process, name) in [
        (1, first.trim()),
        (u32::MAX, "sh"),
        (std::process::id(), "sh"),
    ] {
        let refused = ai.result(&end(ONE, process, name)).await?;
        answers.push(refused.err().ok_or("not refused")?);
    }
    // One the AI was told of, but of another user.
    if let Some(first_process) = processes::one(Path::new("/proc"), 1) {
        session.desk.note_listed(vec![first_process.identity()]);
        let refused = ai.result(&end(ONE, 1, first.trim())).await?;
        answers.push(refused.err().ok_or("not refused")?);
    }
    answers.dedup();
    assert_eq!(answers.len(), 1, "{answers:?}");
    assert!(panel.quiet().await, "no card");

    // Without the group, from another program, or for a question that is not on screen.
    let refused = ai.result(&end(TWO, u32::MAX, "sh")).await?;
    assert_eq!(code(&refused), Some(ActionErrorCode::Unsupported));
    let mut other = session.connect(ClientRole::Shell).await?;
    assert!(other.result(&end(ONE, u32::MAX, "sh")).await?.is_err());
    session.broker.apply_config_toml(ALLOWED).await?;
    let refused = ai.result(&end(ONE, u32::MAX, "sh")).await?;
    assert_eq!(code(&refused), Some(ActionErrorCode::NotAllowed));
    Ok(())
}
