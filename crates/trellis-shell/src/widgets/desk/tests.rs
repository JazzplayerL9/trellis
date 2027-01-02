//! When scripts run, what clicks do, and that broken widgets cost nothing.

use super::*;
use crate::gallery::wire::Act;
use chrono::TimeZone as _;
use std::path::PathBuf;
use trellis_proto::PrivacyState;
use trellis_rhai_host::NewWidget;
use trellis_rhai_host::ui_tree::UiNode;
use trellis_rhai_host::widgets::Place;

type TestResult = Result<(), Box<dyn std::error::Error>>;

struct Fixture {
    dir: PathBuf,
    desk: Desk,
    /// The moment the test began, and 14:30:05.250 on the clock.
    start: Instant,
    wall: DateTime<Local>,
    /// How long the user has looked, in milliseconds.
    looked: u32,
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
            looked: 0,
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
            .next_due(self.start)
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
fn times_follow_the_clock_in_the_bar() -> TestResult {
    let mut f = Fixture::new("twelve")?;
    let id = f.add("Clock", "ui_label(clock_time())")?;
    let mut snapshot = StateSnapshot::default();
    for (format, ends) in [("%-I:%M %p", true), ("%H:%M", false)] {
        format.clone_into(&mut snapshot.config.bar.clock_format);
        f.desk.set_snapshot(snapshot.clone(), f.start);
        f.run(200);
        assert_eq!(f.text(id).ends_with('M'), ends, "{}", f.text(id));
    }
    Ok(())
}

/// A terminal that animates its title changes the state many times a second, and a widget of
/// the machine's load used to draw its charts anew each time.
#[test]
fn a_widget_does_not_run_for_what_its_script_does_not_read() -> TestResult {
    let mut f = Fixture::new("parts")?;
    f.add(
        "Load",
        "refresh_every(60); ui_label(`${state.system.load}`)",
    )?;
    f.add("Places", "ui_label(state.wm.workspace)")?;
    f.run(0);
    let by_itself = f.next();
    assert!(by_itself.is_some_and(|at| at > 3100), "{by_itself:?}");
    let mut snapshot = volume(0);
    snapshot.wm.outputs = vec![trellis_proto::OutputState::default()];
    f.desk.set_snapshot(snapshot.clone(), f.at(900));
    f.run(1000);
    for output in &mut snapshot.wm.outputs {
        output.focused_title = Some("* busy".to_owned());
    }
    snapshot.audio.sink_volume_pct = 30;
    f.desk.set_snapshot(snapshot.clone(), f.at(2000));
    assert_eq!(f.next(), by_itself, "a title and the volume");
    for output in &mut snapshot.wm.outputs {
        output.selected_tags = 2;
    }
    f.desk.set_snapshot(snapshot, f.at(3000));
    assert_eq!(f.next(), Some(3100), "another workspace");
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
    f.desk.store().close("a")?;
    f.desk.reload(f.start)?;
    assert_eq!(f.desk.items().len(), 1);
    assert!(!f.desk.reload_if_changed(f.start)?, "own changes are known");
    Ok(())
}

/// Acts as the drawer and the menus do; before keeping something, the user looks at it.
fn act(f: &mut Fixture, id: i64, act: &Act) -> Result<String, String> {
    let to = Move {
        output: "eDP-1".to_owned(),
        from: Place { x: 1, y: 1 },
        to: Place { x: 9, y: 9 },
    };
    let now = if matches!(act, Act::Keep { .. } | Act::ToolsOnly { .. }) {
        f.looked += 2000;
        f.at(f.looked)
    } else {
        f.start
    };
    f.desk.act(id, act, Some(&to), now)
}

#[test]
fn a_kept_widget_off_the_screen_runs_only_while_its_picture_is_on_view() -> TestResult {
    let mut f = Fixture::new("offscreen")?;
    let id = f.add("Clock", "refresh_every(1);\nui_label(format_time(\"%S\"))")?;
    f.run(0);
    assert_eq!(f.text(id), "05");
    let seen = f
        .desk
        .fingerprint("refresh_every(1);\nui_label(format_time(\"%S\"))");
    act(&mut f, id, &Act::Keep { seen })?;
    act(&mut f, id, &Act::Close)?;
    f.run(60_000);
    assert_eq!(f.text(id), "05", "it did not run");
    assert_eq!(f.next(), None, "and nothing wakes for it");

    f.desk.watch(vec![id], f.at(63_000));
    f.run(60_000);
    assert_eq!(f.text(id), "05");
    f.run(61_000);
    assert_eq!(f.text(id), "06");
    f.run(64_000);
    assert_eq!(f.text(id), "06", "the drawer is closed");

    act(&mut f, id, &Act::Show)?;
    f.run(65_000);
    assert_eq!(f.text(id), "10");
    Ok(())
}

#[test]
fn every_act_can_be_undone() -> TestResult {
    let mut f = Fixture::new("undo")?;
    let id = f.add("Tea", "ui_label(1)")?;
    let seen = f.desk.fingerprint("ui_label(1)");
    f.desk
        .store()
        .set_place(id, "eDP-1", Place { x: 1, y: 1 })?;
    act(&mut f, id, &Act::Float(true))?;

    // Closing a temporary one, which floats again.
    act(&mut f, id, &Act::Close)?;
    assert!(f.desk.items().is_empty());
    assert_eq!(f.desk.undo_label(), Some("Closed \u{201c}Tea\u{201d}"));
    f.desk.undo(f.start)?;
    assert!(f.desk.store().find("tea")?.on_top);

    act(&mut f, id, &Act::Keep { seen })?;
    let before = f.desk.store().find("tea")?;
    for one in [
        Act::Close,
        Act::Float(false),
        Act::Place("top-left".to_owned()),
        Act::Delete,
    ] {
        act(&mut f, id, &one)?;
        let said = f.desk.undo(f.start)?;
        assert!(said.starts_with("Undone: "), "{said}");
        assert_eq!(f.desk.store().find("tea")?, before, "{one:?}");
        let place = f.desk.store().place(id, "eDP-1")?;
        assert_eq!(place, Some(Place { x: 1, y: 1 }), "{one:?}");
    }

    // The AI's change, undone and then wanted after all.
    f.desk
        .store()
        .set_script("tea", "ui_label(2)", Utc::now())?;
    act(&mut f, id, &Act::UndoAi)?;
    assert_eq!(f.desk.store().find("tea")?.script, "ui_label(1)");
    f.desk.undo(f.start)?;
    let theirs = f.desk.store().find("tea")?;
    assert_eq!(
        (theirs.script.as_str(), theirs.changed_by_ai),
        ("ui_label(2)", true)
    );

    let ready = f.desk.add_ready("System", true, f.start)?;
    assert_eq!(ready, "Added \u{201c}System\u{201d}");
    assert!(f.desk.add_ready("Nope", true, f.start).is_err());
    f.desk.undo(f.start)?;
    assert_eq!(f.desk.items().len(), 1);
    Ok(())
}

#[test]
fn a_step_back_that_cannot_be_taken_gives_way_to_the_one_before() -> TestResult {
    let mut f = Fixture::new("undo-gone")?;
    let (a, b) = (f.add("A", "1")?, f.add("B", "1")?);
    act(&mut f, a, &Act::Close)?;
    act(&mut f, b, &Act::Float(true))?;
    f.desk.store().delete(b, Utc::now())?;
    let why = f.desk.undo(f.start).err();
    assert_eq!(why.as_deref(), Some("That widget is not there any more."));
    f.desk.undo(f.start)?;
    assert!(f.desk.store().find("a").is_ok());
    assert!(f.desk.undo(f.start).is_err(), "nothing left");
    // What was deleted can be had back after a restart too; one that was never kept comes back
    // to the recently closed ones.
    f.desk.steps.clear();
    f.desk.remember_deleted();
    f.desk.undo(f.start)?;
    assert!(f.desk.store().find_stored("b").is_ok());
    Ok(())
}

/// Whatever else the user does afterwards, for the whole day.
#[test]
fn deleting_can_be_undone_however_much_came_after() -> TestResult {
    let mut f = Fixture::new("undo-many")?;
    let (a, b) = (f.add("A", "1")?, f.add("B", "1")?);
    f.desk.store().keep("a")?;
    act(&mut f, a, &Act::Delete)?;
    for n in 0..acts::MAX_UNDO + 5 {
        act(&mut f, b, &Act::Float(n % 2 == 0))?;
    }
    for _ in 0..acts::MAX_UNDO {
        assert!(f.desk.undo(f.start)?.contains('B'));
    }
    assert!(f.desk.undo(f.start)?.contains("Deleted"));
    assert!(f.desk.store().find("a")?.kept);

    // From the list of deleted ones, which leaves no second way back behind.
    act(&mut f, a, &Act::Delete)?;
    act(&mut f, a, &Act::Undelete)?;
    assert!(f.desk.store().find("a")?.kept);
    assert_eq!(f.desk.undo_label(), None);
    assert!(act(&mut f, a, &Act::Undelete).is_err());

    // Once it is gone for good there is nothing to offer.
    act(&mut f, a, &Act::Delete)?;
    let later = Utc::now() + chrono::TimeDelta::days(2);
    f.desk.store().drop_deleted(later)?;
    f.desk.put_away_expired(f.start)?;
    assert_eq!(f.desk.undo_label(), None);
    Ok(())
}

#[test]
fn an_undo_that_fails_can_be_tried_again() -> TestResult {
    let mut f = Fixture::new("undo-again")?;
    let id = f.add("A", "1")?;
    f.desk.store().keep("a")?;
    act(&mut f, id, &Act::Delete)?;
    // Its file cannot be written.
    let (folder, aside) = (f.dir.join("sprouts"), f.dir.join("aside"));
    std::fs::rename(&folder, &aside)?;
    std::fs::write(&folder, "")?;
    assert!(f.desk.undo(f.start).is_err());
    assert_eq!(f.desk.undo_label(), Some("Deleted \u{201c}A\u{201d}"));
    std::fs::remove_file(&folder)?;
    std::fs::rename(&aside, &folder)?;
    f.desk.undo(f.start)?;
    assert!(f.desk.store().find("a")?.kept);
    Ok(())
}

#[test]
fn a_change_has_a_way_back_even_if_loading_fails_after_it() -> TestResult {
    let mut f = Fixture::new("undo-load")?;
    let (a, b) = (f.add("A", "1")?, f.add("B", "1")?);
    f.desk.store().keep("a")?;
    let other = rusqlite::Connection::open(f.dir.join("tools.db"))?;
    let set = |text: &str| {
        other.execute(
            "UPDATE widgets SET on_top = ?1 WHERE tool_id = ?2",
            rusqlite::params![text, b],
        )
    };
    set("nonsense")?;
    assert!(f.desk.reload(f.start).is_err(), "it cannot be loaded");
    act(&mut f, a, &Act::Delete)?;
    assert_eq!(f.desk.undo_label(), Some("Deleted \u{201c}A\u{201d}"));
    set("0")?;
    f.desk.undo(f.start)?;
    assert!(f.desk.store().find("a")?.kept);
    Ok(())
}

#[test]
fn a_script_is_kept_only_after_it_was_there_to_be_seen() -> TestResult {
    let mut f = Fixture::new("glance")?;
    let id = f.add("A", "ui_label(1)")?;
    let seen = f.desk.fingerprint("ui_label(1)");
    let keep = |f: &mut Fixture, ms| {
        let now = f.at(ms);
        f.desk.act(id, &Act::Keep { seen }, None, now)
    };
    let why = keep(&mut f, 1499).err();
    assert!(why.is_some_and(|w| w.contains("a moment ago")));
    assert!(!f.desk.store().find("a")?.kept);
    keep(&mut f, 1500)?;
    assert!(f.desk.store().find("a")?.kept);
    Ok(())
}

#[test]
fn a_locked_session_is_as_good_as_a_blackout() -> TestResult {
    let mut f = Fixture::new("locked")?;
    let id = f.add("A", "ui_label(state.audio.sink_volume_pct)")?;
    let mut locked = volume(20);
    locked.privacy.session_locked = true;
    f.desk.set_snapshot(locked, f.start);
    f.run(500);
    assert_eq!(f.text(id), "None", "nothing runs");
    f.desk.set_snapshot(volume(20), f.start);
    f.run(500);
    assert_eq!(f.text(id), "20");
    Ok(())
}

#[test]
fn only_what_the_user_saw_is_kept() -> TestResult {
    let mut f = Fixture::new("seen")?;
    let id = f.add("A", "ui_label(1)")?;
    let seen = f.desk.fingerprint("ui_label(1)");
    // The AI changes it, and this process has not noticed yet.
    f.desk.store().set_script("a", "ui_label(2)", Utc::now())?;
    let why = act(&mut f, id, &Act::Keep { seen }).err();
    assert!(why.is_some_and(|w| w.contains("look at it again")));
    // Noticed by now, but the user still looks at the old picture.
    assert!(act(&mut f, id, &Act::Keep { seen }).is_err());
    assert!(!f.desk.store().find("a")?.kept);
    let seen = f.desk.fingerprint("ui_label(2)");
    act(&mut f, id, &Act::Keep { seen })?;
    assert!(f.desk.store().find("a")?.kept);
    Ok(())
}

#[test]
fn tools_only_keeps_what_was_seen_and_takes_it_off_the_screen() -> TestResult {
    let mut f = Fixture::new("toolsonly")?;
    let id = f.add("Tea", "ui_label(1)")?;
    let unseen = Act::ToolsOnly { seen: 1 };
    assert!(act(&mut f, id, &unseen).is_err());
    let before = f.desk.store().find("tea")?;
    assert!(!before.kept && before.on_screen, "all or nothing");
    let seen = f.desk.fingerprint("ui_label(1)");
    act(&mut f, id, &Act::ToolsOnly { seen })?;
    let tea = f.desk.store().find("tea")?;
    assert!(tea.kept && !tea.on_screen);
    f.desk.undo(f.start)?;
    assert!(f.desk.store().find("tea")?.on_screen);

    // A ready-made one, for good; undone it can still be had back.
    f.desk.add_ready("Focus", false, f.start)?;
    let focus = f.desk.store().find("focus")?;
    assert!(focus.kept && !focus.on_screen);
    f.desk.undo(f.start)?;
    assert!(f.desk.store().find("focus").is_err());
    assert_eq!(f.desk.store().deleted()?.len(), 1);
    Ok(())
}

/// The one thing a widget does off the screen, and it runs no script.
#[test]
fn a_timer_ends_wherever_its_widget_is() -> TestResult {
    let mut f = Fixture::new("alert")?;
    let script = "refresh_every(1);\nfn begin(s) { alert_at(now().unix + s, \"Tea\"); }\n\
                  fn stop() { alert_at(()); }\nui_label(format_time(\"%S\"))";
    let id = f.add("Timer", script)?;
    f.run(0);
    let go = |seconds: i64| Control::Button {
        action: "begin".to_owned(),
        arg: Some(serde_json::json!(seconds)),
    };
    f.click(id, &go(60));
    f.desk.store().hide(id)?;
    f.desk.reload(f.start)?;
    let wall = |ms: i64| (f.wall + chrono::TimeDelta::milliseconds(ms)).to_utc();
    let (early, due, later) = (wall(0), wall(60_000), wall(90_000));
    // 14:30:05.250 to 14:31:05.
    assert_eq!(
        f.desk.next_alert(early, f.start),
        Some(Duration::from_millis(59_750))
    );
    assert_eq!(f.next(), None, "no script wakes for it");
    assert_eq!(f.desk.due_alerts(early, f.start), []);

    // Nothing of the widgets is said behind the lock; it waits.
    let mut locked = StateSnapshot::default();
    locked.privacy.session_locked = true;
    f.desk.set_snapshot(locked, f.start);
    assert_eq!(f.desk.due_alerts(due, f.start), []);
    // Its own time has long passed by then: it stays for this.
    f.desk
        .store()
        .put_away_expired(chrono::Utc::now() + chrono::TimeDelta::days(3))?;
    f.desk.reload(f.start)?;
    f.desk.set_snapshot(StateSnapshot::default(), f.start);
    let told = f.desk.due_alerts(later, f.start);
    assert!(
        matches!(told.as_slice(), [(_, title, alert)] if title == "Timer" && alert.text == "Tea"),
        "{told:?}"
    );
    assert_eq!(f.desk.due_alerts(later, f.start), [], "once");
    let (_, _, alert) = told.first().ok_or("none")?.clone();

    // The program failed: it is still set, and tried again until only the drawer is left.
    let mut now = f.start;
    for wait in super::super::alerts::RETRY {
        f.desk.alert_told(id, &alert, false, now);
        assert_eq!(f.desk.next_alert(later, now), Some(wait));
        assert!(f.desk.store().find("timer")?.storage.alert().is_some());
        now += wait;
        assert_eq!(f.desk.due_alerts(later, now).len(), 1);
    }
    f.desk.alert_told(id, &alert, false, now);
    assert_eq!(f.desk.next_alert(later, now), None);
    let missed = |f: &Fixture| f.desk.items().first().and_then(|i| f.desk.missed_alert(i));
    assert_eq!(missed(&f), Some(alert.clone()));
    act(&mut f, id, &Act::AlertSeen { at: alert.at - 1 })?;
    assert!(missed(&f).is_some(), "another one was meant");
    act(&mut f, id, &Act::AlertSeen { at: alert.at })?;
    assert_eq!(missed(&f), None);
    assert_eq!(f.desk.due_alerts(later, now), []);

    // Told, it is over.
    f.click(id, &go(60));
    assert_eq!(f.desk.due_alerts(later, now).len(), 1);
    f.desk.alert_told(id, &alert, true, now);
    f.desk.reload(f.start)?;
    assert_eq!(f.desk.next_alert(later, now), None, "also after a restart");

    f.click(id, &go(60));
    f.click(id, &button("stop"));
    assert_eq!(f.desk.next_alert(early, now), None);
    Ok(())
}

#[test]
fn hidden_widgets_run_nothing_and_are_otherwise_as_they_were() -> TestResult {
    let mut f = Fixture::new("hidden")?;
    let script = "refresh_every(1);\nui_label(format_time(\"%S\"))";
    let clock = f.add("Clock", script)?;
    let before = f.desk.store().find("clock")?;
    f.run(0);
    assert_eq!(f.desk.hide_all(), 1);
    assert_eq!(f.next(), None);
    f.run(5000);
    assert_eq!(f.text(clock), "05");
    assert_eq!(f.desk.store().find("clock")?, before);

    // One that comes later is there.
    let later = f.add("Later", "ui_label(1)")?;
    let shown = |f: &Fixture| -> Vec<i64> {
        let items = f.desk.items().iter();
        items
            .filter(|i| f.desk.is_shown(i))
            .map(|i| i.widget.id)
            .collect()
    };
    assert_eq!(shown(&f), [later]);
    f.desk.bring_back();
    assert_eq!(shown(&f), [clock, later]);
    f.run(7000);
    assert_eq!(f.text(clock), "12");

    // Taken off the screen while hidden, and put there again: the user wants to see it.
    f.desk.hide_all();
    act(&mut f, clock, &Act::Close)?;
    f.desk.undo(f.start)?;
    assert_eq!(shown(&f), [clock]);
    f.desk.hide_all();
    act(&mut f, later, &Act::Show)?;
    assert_eq!(shown(&f), [later]);
    Ok(())
}

#[test]
fn looking_at_the_desktop_shows_hidden_widgets_and_forgets_nothing() -> TestResult {
    let mut f = Fixture::new("peek")?;
    let script = "refresh_every(1);\nui_label(format_time(\"%S\"))";
    let clock = f.add("Clock", script)?;
    let float = f.add("Float", "ui_label(1)")?;
    act(&mut f, float, &Act::Float(true))?;
    f.run(0);
    let shown = |f: &Fixture| -> Vec<i64> {
        let items = f.desk.items().iter();
        items
            .filter(|i| f.desk.is_shown(i))
            .map(|i| i.widget.id)
            .collect()
    };
    assert_eq!(f.desk.hide_all(), 2);
    let hidden = f.desk.away().clone();
    assert_eq!(shown(&f), Vec::<i64>::new());
    assert_eq!(f.next(), None);

    f.desk.set_peek(true);
    assert_eq!(shown(&f), [clock, float]);
    assert_eq!(*f.desk.away(), hidden, "they are still the hidden ones");
    // A widget that is seen runs.
    f.run(5000);
    assert_eq!(f.text(clock), "10");
    // One that makes way for a window still does, and one off the screen stays off it.
    f.desk.set_aside(true);
    assert_eq!(shown(&f), [clock]);
    f.desk.set_aside(false);
    act(&mut f, float, &Act::Close)?;
    assert_eq!(shown(&f), [clock]);

    f.desk.set_peek(false);
    assert_eq!(shown(&f), Vec::<i64>::new());
    assert!(f.desk.away().contains(&clock));
    assert_eq!(f.next(), None);

    // Nothing was hidden: looking changes nothing, before or after.
    f.desk.bring_back();
    f.desk.set_peek(true);
    assert_eq!(shown(&f), [clock]);
    f.desk.set_peek(false);
    assert_eq!(shown(&f), [clock]);
    Ok(())
}

#[test]
fn only_floating_widgets_make_way() -> TestResult {
    let mut f = Fixture::new("aside")?;
    let float = f.add("Float", "refresh_every(1); ui_label(1)")?;
    let behind = f.add("Behind", "ui_label(1)")?;
    act(&mut f, float, &Act::Float(true))?;
    f.run(0);
    f.desk.set_aside(true);
    let shown = |f: &Fixture, id| {
        let item = f.desk.items().iter().find(|i| i.widget.id == id);
        item.is_some_and(|i| f.desk.is_shown(i))
    };
    assert!(!shown(&f, float) && shown(&f, behind));
    assert_eq!(f.next(), None, "it runs nothing");
    f.desk.set_aside(false);
    assert!(shown(&f, float));
    Ok(())
}

/// Behind a window or in the dark no script runs. The machine is still watched for the curves,
/// and everything is up to date as soon as it is seen again.
#[test]
fn what_nobody_sees_does_not_run_and_catches_up_when_seen() -> TestResult {
    let mut f = Fixture::new("unseen")?;
    let clock = f.add(
        "Clock",
        "refresh_every(1); ui_label(`${format_time(\"%S\")}`)",
    )?;
    let load = f.add("Load", "refresh_every(2); ui_label(`${state.system.load}`)")?;
    let volume_id = f.add("Volume", "ui_label(state.audio.sink_volume_pct)")?;
    f.run(0);
    let before = f.text(clock);
    f.desk
        .set_unseen([clock, load, volume_id].into(), f.at(100));
    for ms in [1000, 2000, 3000, 4000, 9000] {
        f.run(ms);
        assert_eq!(f.text(clock), before, "{ms}");
    }
    assert!(f.desk.sampled.is_some_and(|at| at >= f.at(9000)), "a gap");
    f.desk.set_snapshot(volume(40), f.at(9100));
    f.run(9300);
    assert_eq!(f.text(volume_id), "0");
    // Only the readings wake the process.
    assert!(f.next().is_some_and(|at| at > 9300), "{:?}", f.next());

    f.desk.set_unseen(BTreeSet::new(), f.at(9400));
    assert!(f.next().is_some_and(|at| at <= 9400), "{:?}", f.next());
    f.run(9400);
    assert_ne!(f.text(clock), before);
    assert_eq!(f.text(volume_id), "40");
    Ok(())
}

/// The timers here stand still while the machine sleeps, so a clock without seconds would be
/// wrong for up to a minute afterwards.
#[test]
fn a_clock_without_seconds_runs_every_minute_and_when_the_clock_jumps() -> TestResult {
    let mut f = Fixture::new("minute")?;
    let id = f.add("Clock", "ui_label(format_time(\"%H:%M\"))")?;
    let fixed = f.add("Fixed", "ui_label(\"same\")")?;
    f.run(0);
    assert_eq!(f.text(id), "14:30");
    // It is 14:30:05.250.
    assert!(f.next().is_some_and(|at| (54_750..54_900).contains(&at)));
    f.desk.clock_jumped(f.at(1000));
    assert_eq!(f.next(), Some(1000));
    assert_eq!(f.desk.due_of(fixed), None, "it does not go by the clock");
    f.wall += chrono::TimeDelta::hours(2);
    f.run(1000);
    assert_eq!(f.text(id), "16:30");
    Ok(())
}

#[test]
fn what_each_script_takes_is_counted_and_forgotten_with_the_widget() -> TestResult {
    let mut f = Fixture::new("record")?;
    f.add("Clock", "refresh_every(1); ui_label(clock_time())")?;
    f.run(0);
    f.run(1000);
    f.run(2000);
    let counted = |f: &mut Fixture, name: &str| f.desk.record().report().pieces.get(name).copied();
    assert!(counted(&mut f, "script of Clock").is_some_and(|piece| piece.runs >= 2));
    f.desk
        .record()
        .note("script of Gone", Duration::ZERO, Duration::ZERO);
    f.desk
        .record()
        .note("other", Duration::ZERO, Duration::ZERO);
    f.add("Second", "ui_label(1)")?;
    f.run(3000);
    assert_eq!(counted(&mut f, "script of Gone"), None);
    assert!(counted(&mut f, "other").is_some());
    assert!(counted(&mut f, "script of Clock").is_some());
    Ok(())
}

/// Names of running programs say what the user is doing. The AI can read what a widget stores and
/// why it failed, so neither may carry them.
#[test]
fn names_of_running_programs_stay_on_the_screen() -> TestResult {
    let mut f = Fixture::new("programs")?;
    let dir = f.dir.clone();
    let write = |path: &str, text: &str| -> std::io::Result<()> {
        let path = dir.join(path);
        std::fs::create_dir_all(path.parent().unwrap_or(&dir))?;
        std::fs::write(path, text)
    };
    let machine = |ticks: u32| -> std::io::Result<()> {
        write("proc/stat", &format!("cpu {ticks} 0 0 0 0 0 0 0\n"))?;
        let stat =
            format!("7 (private-work) S 1 1 1 0 -1 0 0 0 0 0 {ticks} 0 0 0 20 0 1 0 5 0 0 0");
        write("proc/7/stat", &stat)
    };
    machine(100)?;
    let names = "let n = \"\"; for p in state.system.busy_programs { n += p.name; }";
    let shown = f.add(
        "Shown",
        &format!("{names} fn keep() {{ storage.x = 1; }} ui_label(n)"),
    )?;
    let failing = f.add("Failing", &format!("{names} throw n"))?;
    // It does not say that it wants them, but goes through everything.
    let sly = f.add(
        "Sly",
        "ui_label(`${state.system[\"busy_\" + \"programs\"]}`)",
    )?;
    f.run(0);
    machine(200)?;
    f.run(5000);
    assert_eq!(f.text(shown), "private-work");
    assert!(
        f.text(failing).contains("private-work"),
        "the user sees why"
    );
    assert_eq!(f.text(sly), "[]");
    f.click(shown, &button("keep"));
    let kept = f.desk.store().active()?;
    for widget in &kept {
        assert!(widget.storage.is_empty(), "{}", widget.title);
        let error = widget.error.clone().unwrap_or_default();
        assert!(!error.contains("private"), "{error}");
        assert_eq!(widget.id == failing, !error.is_empty(), "{}", widget.title);
    }
    Ok(())
}
