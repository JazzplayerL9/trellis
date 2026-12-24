//! When scripts run, what clicks do, and that broken widgets cost nothing.

use super::*;
use chrono::TimeZone as _;
use std::path::PathBuf;
use trellis_proto::PrivacyState;
use trellis_rhai_host::NewWidget;
use trellis_rhai_host::ui_tree::UiNode;

type TestResult = Result<(), Box<dyn std::error::Error>>;

struct Fixture {
    dir: PathBuf,
    desk: Desk,
    /// The moment the test began, and 14:30:05.250 on the clock.
    start: Instant,
    wall: DateTime<Local>,
}

impl Fixture {
    fn new(label: &str) -> Result<Self, Box<dyn std::error::Error>> {
        let dir = std::env::temp_dir().join(format!("trellis-desk-{label}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = WidgetStore::open(&dir.join("tools.db"), &dir.join("sprouts"))?;
        let wall = Local
            .with_ymd_and_hms(2026, 12, 23, 14, 30, 5)
            .earliest()
            .ok_or("no such time")?
            + chrono::TimeDelta::milliseconds(250);
        Ok(Self {
            desk: Desk::new(store, Sampler::new(&dir)),
            dir,
            start: Instant::now(),
            wall,
        })
    }

    fn add(&mut self, title: &str, script: &str) -> Result<i64, Box<dyn std::error::Error>> {
        let new = NewWidget {
            title,
            description: "",
            script,
        };
        let id = self.desk.store().create(new, Utc::now())?.id;
        self.desk.reload(self.start)?;
        Ok(id)
    }

    /// Runs what is due `ms` after the start.
    fn run(&mut self, ms: u32) {
        let wall = self.wall + chrono::TimeDelta::milliseconds(i64::from(ms));
        self.desk.run_due(self.at(ms), wall);
    }

    fn at(&self, ms: u32) -> Instant {
        self.start + Duration::from_millis(u64::from(ms))
    }

    fn click(&mut self, id: i64, control: &Control) {
        let (now, wall) = (self.start, self.wall);
        self.desk.press(id, control, now, wall);
    }

    /// The text of widget `id`'s single label or big text, or its problem.
    fn text(&self, id: i64) -> String {
        self.desk
            .items()
            .iter()
            .find(|i| i.widget.id == id)
            .map_or_else(String::new, |i| match &i.contents {
                Some(Contents::Tree(UiNode::Label { text, .. } | UiNode::Big { text, .. })) => {
                    text.clone()
                }
                Some(Contents::Problem(why)) => format!("problem: {why}"),
                other => format!("{other:?}"),
            })
    }

    /// Milliseconds from the start to the next run.
    fn next(&self) -> Option<u128> {
        self.desk
            .next_due()
            .map(|at| at.saturating_duration_since(self.start).as_millis())
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn volume(pct: u16) -> StateSnapshot {
    let mut snapshot = StateSnapshot::default();
    snapshot.audio.sink_volume_pct = pct;
    snapshot
}

fn button(action: &str) -> Control {
    Control::Button {
        action: action.to_owned(),
        arg: None,
    }
}

#[test]
fn clocks_turn_over_together_on_the_whole_second() -> TestResult {
    let mut f = Fixture::new("clock")?;
    let seconds = f.add("Seconds", "ui_big(format_time(\"%H:%M:%S\"))")?;
    f.add("Five", "refresh_every(5); ui_big(format_time(\"%S\"))")?;
    f.run(0);
    assert_eq!(f.text(seconds), "14:30:05");
    // The 5-second one is due at :10, the other at :06, just after the second begins.
    assert_eq!(f.next(), Some(753));
    f.run(700);
    assert_eq!(f.text(seconds), "14:30:05", "not due yet");
    f.run(753);
    assert_eq!(f.text(seconds), "14:30:06");
    assert_eq!(f.next(), Some(1753));
    Ok(())
}

#[test]
fn a_widget_without_a_clock_runs_only_when_the_state_changes() -> TestResult {
    let mut f = Fixture::new("state")?;
    let id = f.add("Volume", "ui_label(state.audio.sink_volume_pct)")?;
    let fixed = f.add("Fixed", "ui_label(\"same\")")?;
    f.run(0);
    assert_eq!((f.text(id).as_str(), f.text(fixed).as_str()), ("0", "same"));
    assert_eq!(f.next(), None, "nothing to wake up for");
    f.desk.set_snapshot(volume(40), f.at(1000));
    assert_eq!(f.next(), Some(1100), "changes are collected briefly");
    f.desk.set_snapshot(volume(55), f.at(1050));
    assert_eq!(f.next(), Some(1100));
    f.run(1100);
    assert_eq!(f.text(id), "55");
    f.desk.set_snapshot(volume(55), f.at(2000));
    assert_eq!(f.next(), None, "the same state again");
    Ok(())
}

#[test]
fn clicks_change_the_widget_and_are_remembered() -> TestResult {
    let mut f = Fixture::new("click")?;
    let id = f.add(
        "Counter",
        "fn add() { save(\"n\", load(\"n\", 0) + 1); }\nfn bad() { save(\"n\", 99); nope(); }\nui_label(load(\"n\", 0))",
    )?;
    f.run(0);
    f.click(id, &button("add"));
    f.click(id, &button("add"));
    assert_eq!(f.text(id), "2");
    f.click(id, &button("bad"));
    assert!(f.text(id).starts_with("problem:"), "{}", f.text(id));
    f.click(id, &button("add"));
    assert_eq!(f.text(id), "3", "the failed click stored nothing");
    f.click(
        id,
        &Control::Checkbox {
            key: "box".to_owned(),
            checked: false,
        },
    );
    let stored = f.desk.store().find("counter")?.storage;
    assert!(stored.is_on("box"));
    f.click(id + 100, &button("add"));
    Ok(())
}

#[test]
fn a_runaway_script_is_paused_and_a_click_or_change_wakes_it() -> TestResult {
    let mut f = Fixture::new("runaway")?;
    let id = f.add(
        "Loop",
        "if !load(\"ok\", false) { loop { } } ui_label(state.wm.window_count)",
    )?;
    let mut at = 0;
    for run in 0..MAX_LIMIT_HITS {
        f.run(at);
        assert!(
            f.text(id).contains("operation"),
            "run {run}: {}",
            f.text(id)
        );
        at = f.next().and_then(|n| u32::try_from(n).ok()).unwrap_or(at);
    }
    assert_eq!(f.next(), None, "paused");
    f.desk.set_snapshot(volume(1), f.at(at));
    assert_eq!(f.next(), None, "the state does not wake it");
    assert!(
        f.desk.store().find("loop")?.error.is_some(),
        "the AI can see why"
    );
    f.click(
        id,
        &Control::Checkbox {
            key: "ok".to_owned(),
            checked: false,
        },
    );
    assert_eq!(f.text(id), "0");
    assert_eq!(f.desk.store().find("loop")?.error, None);

    // So is one with more text than can be laid out quickly.
    let flood = f.add(
        "Flood",
        "let r = []; for i in 0..20 { let s = \"\"; s.pad(500, \"x\"); r.push(ui_label(s)); } ui_column(r)",
    )?;
    for _ in 0..MAX_LIMIT_HITS {
        f.run(at);
        assert!(f.text(flood).contains("bytes of text"), "{}", f.text(flood));
        at = f.next().and_then(|n| u32::try_from(n).ok()).unwrap_or(at);
    }
    assert_eq!(f.next(), None, "paused");

    // One that does not compile waits for a new script.
    let broken = f.add("Broken", "let x = ;")?;
    f.run(0);
    assert!(f.text(broken).contains("line 1"), "{}", f.text(broken));
    assert_eq!(f.next(), None);
    f.desk
        .store()
        .set_script("broken", "ui_label(1)", Utc::now())?;
    f.desk.reload(f.at(0))?;
    f.run(0);
    assert_eq!(f.text(broken), "1");
    Ok(())
}

#[test]
fn other_failures_are_retried_ever_more_slowly() -> TestResult {
    let mut f = Fixture::new("retry")?;
    let id = f.add("Zero", "ui_label(1 / state.audio.sink_volume_pct)")?;
    f.run(0);
    assert!(f.text(id).starts_with("problem:"));
    assert_eq!(f.next(), Some(5000));
    f.run(5000);
    assert_eq!(f.next(), Some(15_000));
    f.desk.set_snapshot(volume(1), f.at(6000));
    f.run(6100);
    assert_eq!(f.text(id), "1");
    Ok(())
}

#[test]
fn nothing_runs_in_a_blackout() -> TestResult {
    let mut f = Fixture::new("blackout")?;
    let id = f.add("Clock", "ui_label(format_time(\"%S\"))")?;
    f.run(0);
    let dark = StateSnapshot {
        privacy: PrivacyState {
            active: true,
            ..PrivacyState::default()
        },
        ..StateSnapshot::default()
    };
    f.desk.set_snapshot(dark, f.at(100));
    f.run(5000);
    f.click(id, &button("x"));
    assert_eq!(f.text(id), "05", "as it was");
    f.desk.set_snapshot(StateSnapshot::default(), f.at(6000));
    f.run(6100);
    assert_eq!(f.text(id), "11");
    Ok(())
}

#[test]
fn reloading_keeps_what_did_not_change() -> TestResult {
    let mut f = Fixture::new("reload")?;
    let a = f.add("A", "ui_label(\"a\")")?;
    f.run(0);
    let b = f.add("B", "ui_label(\"b\")")?;
    assert_eq!(f.text(a), "a", "still drawn");
    f.run(0);
    assert_eq!(f.text(b), "b");
    f.desk.store().put_away("a")?;
    f.desk.reload(f.start)?;
    assert_eq!(f.desk.items().len(), 1);
    assert!(!f.desk.reload_if_changed(f.start)?, "own changes are known");
    Ok(())
}
