use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::rc::Rc;

use trellis_speak::store::Places;

use super::*;

/// A private folder, removed even when the test fails.
struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> std::io::Result<Self> {
        let dir = std::env::temp_dir().join(format!("ts-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir)?;
        Ok(Self(dir))
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Notes what it was asked and says what it is told to.
#[derive(Clone, Default)]
struct Fake {
    asked: Rc<RefCell<Vec<SpeechRequest>>>,
    says: Rc<RefCell<VecDeque<SpeechEvent>>>,
    prepared: Rc<Cell<bool>>,
}

impl Speaker for Fake {
    fn prepare(&mut self) -> Result<(), String> {
        self.prepared.set(true);
        Ok(())
    }
    fn send(&mut self, request: &SpeechRequest) -> Result<(), String> {
        self.asked.borrow_mut().push(request.clone());
        Ok(())
    }
    fn hear(&mut self) -> Option<SpeechEvent> {
        self.says.borrow_mut().pop_front()
    }
}

impl Fake {
    /// The last sample: its number, text and speed.
    fn last(&self) -> Option<(u32, String, f64)> {
        match self.asked.borrow().last()? {
            SpeechRequest::Sample { id, text, voice } => {
                Some((*id, text.clone(), voice.get("speed")?.as_f64()?))
            }
            _ => None,
        }
    }
}

fn page(dir: &Dir, have: bool) -> (VoicePage, Fake) {
    let speaker = Fake::default();
    let outside = Outside {
        speaker: Box::new(speaker.clone()),
        fetch: Fetch::new("/nonexistent/setup".into(), None),
        have_files: Box::new(move || have),
    };
    let store = Store::new(Places::inside(&dir.0));
    (VoicePage::new(store, outside), speaker)
}

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[test]
fn one_click_chooses_saves_and_is_heard() -> TestResult {
    let dir = Dir::new("page-choose")?;
    let (mut page, speaker) = page(&dir, true);
    assert!(
        speaker.prepared.get(),
        "the model loads before the first click"
    );
    assert_eq!(speaker.last(), None, "opening the page makes no sound");
    page.choose("TeatimeBrit");
    let store = Store::new(Places::inside(&dir.0));
    assert_eq!(store.voices()?.active().name, "TeatimeBrit");
    let (id, text, speed) = speaker.last().ok_or("silence")?;
    assert!(text.starts_with("Oh, that's coming along") && (speed - 1.0).abs() < 1e-9);
    assert!(page.is_speaking());
    // The end of an earlier one is not the end of this one.
    speaker
        .says
        .borrow_mut()
        .push_back(SpeechEvent::SampleEnded { id: id + 1 });
    page.tick();
    assert!(page.is_speaking());
    speaker
        .says
        .borrow_mut()
        .push_back(SpeechEvent::SampleEnded { id });
    page.tick();
    assert!(!page.is_speaking());
    page.undo();
    assert_eq!(page.active.name, "WarmAssistant");
    assert_eq!(
        page.notice.as_ref().map(|n| n.text.as_str()),
        Some("Undone: choosing Teatime Brit.")
    );
    Ok(())
}

#[test]
fn a_value_is_saved_when_it_is_let_go_and_tried_before_that() -> TestResult {
    let dir = Dir::new("page-set")?;
    let (mut page, speaker) = page(&dir, true);
    page.moved("speed", 1.4.into());
    assert!((page.profile().speed - 1.4).abs() < 1e-9);
    assert_eq!(page.undo, None, "nothing is saved yet");
    page.test();
    assert!(
        speaker
            .last()
            .is_some_and(|(_, _, speed)| (speed - 1.4).abs() < 1e-9)
    );
    page.set("speed", 1.5.into());
    assert!(
        speaker
            .last()
            .is_some_and(|(_, _, speed)| (speed - 1.5).abs() < 1e-9)
    );
    assert_eq!(page.active.changed, ["speed"]);
    assert_eq!(page.undo.as_deref(), Some("Speed of Warm Assistant"));
    page.set("speed", 9.into());
    assert!(
        page.notice
            .as_ref()
            .is_some_and(|n| n.bad && n.text.contains("0.5 to 2"))
    );
    assert!((page.profile().speed - 1.5).abs() < 1e-9);
    page.reset(Some("speed"));
    assert!(page.active.changed.is_empty() && page.notice.is_none());
    page.moved("speed", 99.into());
    assert!((page.profile().speed - 1.0).abs() < 1e-9);
    Ok(())
}

#[test]
fn the_box_follows_the_voice_until_something_is_typed() -> TestResult {
    let dir = Dir::new("page-text")?;
    let (mut page, speaker) = page(&dir, true);
    assert!(page.text.starts_with("Good morning."));
    page.choose("BritishMate");
    assert!(page.text.starts_with("Right then"));
    (page.text, page.typed) = ("My own.".into(), true);
    page.choose("TeatimeBrit");
    assert_eq!(speaker.last().ok_or("silence")?.1, "My own.");
    // The same again is a stop, another text is not.
    page.test();
    assert_eq!(
        speaker.asked.borrow().last(),
        Some(&SpeechRequest::EndSample)
    );
    assert!(!page.is_speaking());
    page.test();
    page.text = "Another.".into();
    page.test();
    assert_eq!(speaker.last().ok_or("silence")?.1, "Another.");
    page.stop();
    page.stop();
    let stops = speaker
        .asked
        .borrow()
        .iter()
        .filter(|r| **r == SpeechRequest::EndSample)
        .count();
    assert_eq!(stops, 2, "nothing to stop, nothing sent");
    page.text = "  ".into();
    page.test();
    assert!(!page.is_speaking());
    let saved = std::fs::read_to_string(&page.store.places().voices)?;
    let history = std::fs::read_to_string(&page.store.places().history)?;
    assert!(
        !saved.contains("My own.") && !history.contains("My own."),
        "typed text stays here"
    );
    Ok(())
}

#[test]
fn a_voice_is_kept_renamed_and_deleted() -> TestResult {
    let dir = Dir::new("page-keep")?;
    let (mut page, _) = page(&dir, true);
    page.set("pauses", 2.into());
    page.ask_name(Naming::Save);
    page.naming = Some((Naming::Save, "teatime brit".into()));
    page.named();
    assert!(page.naming.is_some() && page.notice.as_ref().is_some_and(|n| n.bad));
    page.naming = Some((Naming::Save, "Slow".into()));
    page.named();
    assert_eq!(
        (page.active.name.as_str(), page.active.origin),
        ("Slow", trellis_speak::voices::Origin::Own)
    );
    page.ask_name(Naming::Rename);
    assert_eq!(page.naming, Some((Naming::Rename, "Slow".into())));
    page.naming = Some((Naming::Rename, "Slower".into()));
    page.named();
    assert_eq!(page.active.name, "Slower");
    page.delete();
    assert_eq!(page.active.name, "WarmAssistant");
    page.undo();
    assert_eq!(page.active.name, "Slower");
    Ok(())
}

#[test]
fn changes_by_others_are_seen_and_a_mistake_is_offered_a_way_out() -> TestResult {
    let dir = Dir::new("page-live")?;
    let (mut page, speaker) = page(&dir, true);
    let store = Store::new(Places::inside(&dir.0));
    store.change("elsewhere", |v| v.choose("LateNightRadio"))?;
    page.tick();
    assert_eq!(page.active.name, "LateNightRadio");
    assert_eq!(speaker.last(), None, "nobody clicked here");
    std::fs::write(&store.places().voices, "active = \"Nobody\"")?;
    page.tick();
    assert!(
        page.broken
            .as_ref()
            .is_some_and(|why| why.contains("Nobody"))
    );
    page.start_afresh();
    assert_eq!(
        (page.broken.as_ref(), page.active.name.as_str()),
        (None, "WarmAssistant")
    );
    std::fs::create_dir_all(&store.places().cadenzia)?;
    std::fs::write(store.places().cadenzia.join("say.conf"), "--voice af_sky")?;
    page.tick();
    assert_eq!(page.active.name, "My voice");
    Ok(())
}

#[test]
fn without_files_a_voice_can_be_chosen_and_the_problem_is_said() -> TestResult {
    let dir = Dir::new("page-files")?;
    let (mut page, speaker) = page(&dir, false);
    assert!(!speaker.prepared.get());
    page.choose("TeatimeBrit");
    assert_eq!(page.active.name, "TeatimeBrit");
    assert!(speaker.asked.borrow().is_empty() && !page.is_speaking());
    page.get_files();
    assert!(
        page.notice
            .as_ref()
            .is_some_and(|n| n.bad && n.text.contains("does not start"))
    );
    let failed = SpeechEvent::Failed {
        message: "No sound.".into(),
    };
    speaker.says.borrow_mut().push_back(failed);
    page.tick();
    assert_eq!(
        page.notice,
        Some(Notice {
            text: "No sound.".into(),
            bad: true
        })
    );
    Ok(())
}
