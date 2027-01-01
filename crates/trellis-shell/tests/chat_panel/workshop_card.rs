//! A step of a workshop chat, with the real panel and a real supervisor. The test plays
//! `trellis-workbench-mcp`: it has the question's token from the fake `trellis-ai`, and asks
//! with the function the real one uses.

use trellis_client::actions::ask_user;
use trellis_proto::confirm::is_question_token;
use trellis_proto::workshop_call::{OldFile, WorkshopCall, WorkshopStep};
use trellis_proto::{ActionError, ActionErrorCode, ActionGroup};

use super::commands::{Desk, SETTLED};
use super::*;

type Heard = Result<Option<WorkshopCall>, ActionError>;

fn delete(path: &str) -> WorkshopCall {
    WorkshopCall {
        project: "/home/me/lamp".to_owned(),
        path: path.to_owned(),
        step: WorkshopStep::Delete {
            old: OldFile {
                size: 7,
                kept: None,
            },
        },
        digest: "0".repeat(64),
    }
}

/// Asks from a thread and waits for the decision there. A panel that has not connected yet is
/// asked again.
fn ask(desk: &Desk, call: WorkshopCall) -> JoinHandle<Result<Heard, std::io::Error>> {
    let socket = desk.h.dir.join("trellis/supervisor.sock");
    let token = desk.token();
    thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        for _ in 0..50 {
            let heard = runtime.block_on(ask_user(&socket, token.clone(), call.clone()));
            match heard {
                Err(e) if e.code == ActionErrorCode::Unsupported => {
                    thread::sleep(Duration::from_millis(200));
                }
                // Every try counts as an action, and a slow machine needs many.
                Err(e) if e.code == ActionErrorCode::RateLimited => {
                    thread::sleep(Duration::from_secs(1));
                }
                heard => return Ok(heard),
            }
        }
        Err(std::io::ErrorKind::TimedOut.into())
    })
}

/// Types the way to the workshop chat about `~/lamp`.
fn to_workshop(desk: &Desk) -> TestResult {
    desk.h.type_text("/workshop ")?;
    desk.h.chord(Some(LEFT_SHIFT), GRAVE)?;
    desk.h.type_text("/lamp")?;
    desk.h.key(ENTER)
}

/// Nothing on the desktop is allowed here: a workshop chat does not need that.
#[test]
fn a_workshop_step_waits_for_ctrl_enter_and_escape_says_no() -> TestResult {
    let desk = Desk::running("ws-card", "[ai.actions]\nallow = []\n", Vec::new())?;
    std::fs::create_dir(desk.h.dir.join("lamp"))?;
    desk.h.open()?;
    to_workshop(&desk)?;
    desk.h.ask_slowly()?;
    assert!(wait_until(|| is_question_token(&desk.token())));

    let asking = ask(&desk, delete("old.stl"));
    assert!(wait_until(|| desk.shows_card()), "the card is drawn");
    desk.approve()?;
    thread::sleep(Duration::from_millis(200));
    assert!(!asking.is_finished(), "too soon after it appeared");
    thread::sleep(SETTLED);
    desk.approve()?;
    let heard = asking.join().map_err(|_| "the asking thread failed")??;
    assert_eq!(heard, Ok(Some(delete("old.stl"))));
    assert!(wait_until(|| !desk.shows_card()));

    let asking = ask(&desk, delete("new.stl"));
    assert!(wait_until(|| desk.shows_card()));
    desk.h.key(ESCAPE)?;
    let heard = asking.join().map_err(|_| "the asking thread failed")??;
    assert_eq!(heard, Ok(None));

    // Stop takes the last one away.
    let asking = ask(&desk, delete("other.stl"));
    assert!(wait_until(|| desk.shows_card()));
    desk.h.chord(Some(CTRL), PERIOD)?;
    let heard = asking.join().map_err(|_| "the asking thread failed")??;
    assert_eq!(heard, Ok(None));
    assert!(wait_until(|| !desk.shows_card()));
    Ok(())
}

/// What the user allowed "for this chat" does not outlast a visit to a workshop chat, although
/// the conversation itself goes on after it.
#[test]
fn a_workshop_chat_ends_what_was_allowed_for_the_other() -> TestResult {
    let desk = Desk::start_allowing("ws-chat", false, ActionGroup::Open)?;
    desk.with_notes("Documents", &["a.md", "b.md"])?;
    std::fs::create_dir(desk.h.dir.join("lamp"))?;
    assert!(wait_until(|| is_question_token(&desk.token())));
    desk.open_with_card("~/Documents/a.md");
    thread::sleep(SETTLED);
    let [for_chat, _, _] = desk.boxes(true, 3)?[..] else {
        return Err("three buttons".into());
    };
    desk.h.click(for_chat)?;
    let times = || desk.h.lines("viewed").len();
    assert!(wait_until(|| times() == 1), "it opens");
    desk.open("~/Documents/b.md")??;
    assert!(wait_until(|| times() == 2), "without asking");

    let (first, pid) = (desk.token(), desk.h.lines("provider").concat());
    desk.h.chord(Some(CTRL), PERIOD)?;
    assert!(wait_until(|| !running(&pid)), "Stop ends the reply");
    to_workshop(&desk)?;
    desk.h.type_text("/chat")?;
    desk.h.key(ENTER)?;
    desk.h.type_text("slow")?;
    desk.h.key(ENTER)?;
    assert!(wait_until(
        || is_question_token(&desk.token()) && desk.token() != first
    ));
    desk.open_with_card("~/Documents/b.md");
    thread::sleep(Duration::from_millis(300));
    assert_eq!(times(), 2, "asked again");
    Ok(())
}
