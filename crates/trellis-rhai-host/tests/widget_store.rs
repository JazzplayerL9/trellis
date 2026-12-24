//! The life of widgets in the archive and the folder: temporary, kept, stored, forgotten.

use std::error::Error;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};

use chrono::{DateTime, TimeDelta, Utc};
use serde_json::json;
use trellis_rhai_host::widgets::{
    MAX_AI_TEMPORARY, MAX_ERROR_CHARS, MAX_STORED_TEMPORARY, MAX_TITLE_CHARS, MAX_VERSIONS, Place,
    TEMPORARY_LIFETIME,
};
use trellis_rhai_host::{NewWidget, Origin, RhaiHostError, WidgetStorage, WidgetStore};

type TestResult = Result<(), Box<dyn Error>>;

static NEXT: AtomicU32 = AtomicU32::new(0);

struct Home(PathBuf);

impl Home {
    fn new() -> std::io::Result<Self> {
        let dir = std::env::temp_dir().join(format!(
            "trellis-widget-store-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&dir)?;
        Ok(Self(dir))
    }

    fn open(&self) -> trellis_rhai_host::Result<WidgetStore> {
        WidgetStore::open(&self.0.join("data/tools.db"), &self.sprouts())
    }

    fn sprouts(&self) -> PathBuf {
        self.0.join("sprouts")
    }

    fn files(&self) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(self.sprouts())
            .map(|entries| {
                entries
                    .filter_map(|e| e.ok()?.file_name().into_string().ok())
                    .collect()
            })
            .unwrap_or_default();
        names.sort();
        names
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

const fn new<'a>(title: &'a str, script: &'a str) -> NewWidget<'a> {
    NewWidget {
        title,
        description: "",
        script,
    }
}

fn slugs(store: &WidgetStore) -> trellis_rhai_host::Result<Vec<String>> {
    Ok(store.active()?.into_iter().map(|w| w.slug).collect())
}

#[test]
fn a_widget_is_temporary_until_kept_and_then_a_readable_file() -> TestResult {
    let home = Home::new()?;
    let store = home.open()?;
    let now = Utc::now();
    let made = store.create(new("Battery & Countdown", "ui_label(1)"), now)?;
    assert_eq!(made.slug, "battery-countdown");
    assert_eq!(
        (made.kept, made.origin, made.on_top),
        (false, Origin::Ai, false)
    );
    assert_eq!(made.expires_at, Some(now + TEMPORARY_LIFETIME));
    assert_eq!(home.files(), Vec::<String>::new());

    store.keep(&made.slug)?;
    store.keep(&made.slug)?;
    let kept = home.open()?.find(&made.slug)?;
    assert!(kept.kept && kept.expires_at.is_none());
    assert_eq!(home.files(), ["battery-countdown.rhai"]);
    let file = home.sprouts().join("battery-countdown.rhai");
    assert_eq!(fs::read_to_string(&file)?, "ui_label(1)");

    store.set_script(&made.slug, "ui_label(2)", now)?;
    assert_eq!(
        fs::read_to_string(&file)?,
        "ui_label(2)",
        "the file follows"
    );
    store.sync_folder()?;
    assert_eq!(
        slugs(&store)?,
        ["battery-countdown"],
        "its own file is no new widget"
    );
    Ok(())
}

#[test]
fn keeping_never_overwrites_someone_elses_file() -> TestResult {
    let home = Home::new()?;
    let store = home.open()?;
    store.create(new("Clock", "ui_label(1)"), Utc::now())?;
    fs::create_dir_all(home.sprouts())?;
    let file = home.sprouts().join("clock.rhai");
    fs::write(&file, "mine")?;
    assert!(matches!(
        store.keep("clock"),
        Err(RhaiHostError::WidgetLimit(_))
    ));
    assert_eq!(fs::read_to_string(&file)?, "mine");
    assert!(
        !store.find("clock")?.kept,
        "the archive did not change either"
    );
    Ok(())
}

#[test]
fn temporary_widgets_are_put_away_after_a_day_without_a_change() -> TestResult {
    let home = Home::new()?;
    let store = home.open()?;
    let now = Utc::now();
    let hours = |h: i64| now + TimeDelta::hours(h);
    store.create(new("Old", "1"), now)?;
    store.create(new("Changed", "1"), now)?;
    store.create(new("Kept", "1"), now)?;
    store.keep("kept")?;
    store.set_script("changed", "2", hours(10))?;
    assert_eq!(store.put_away_expired(hours(23))?, Some(hours(24)));
    assert_eq!(slugs(&store)?.len(), 3);
    assert_eq!(store.put_away_expired(hours(24))?, Some(hours(34)));
    assert_eq!(slugs(&store)?, ["changed", "kept"]);
    assert_eq!(store.put_away_expired(hours(24 * 365))?, None);
    assert_eq!(slugs(&store)?, ["kept"]);
    Ok(())
}

#[test]
fn a_stored_widget_comes_back_with_its_memory_and_place() -> TestResult {
    let home = Home::new()?;
    let store = home.open()?;
    let now = Utc::now();
    let made = store.create(new("List", "ui_label(1)"), now)?;
    let mut storage = WidgetStorage::default();
    storage.set("milk", json!(true))?;
    store.set_storage(made.id, &storage)?;
    let place = Place { x: 40, y: -3 };
    store.set_place(made.id, "eDP-1", Place { x: 1, y: 1 })?;
    store.set_place(made.id, "eDP-1", place)?;
    store.keep("list")?;

    let stored = store.put_away("list")?;
    assert_eq!(home.files(), Vec::<String>::new());
    assert!(matches!(
        store.find("list"),
        Err(RhaiHostError::ToolNotFound(_))
    ));
    assert_eq!(store.stored(10)?.first().map(|s| s.id), Some(stored.id));

    // Its name is free, and taken by the time it returns.
    store.create(new("List", "ui_label(2)"), now)?;
    let back = store.restore(stored.id, now)?;
    assert_eq!(back.slug, "list-2");
    assert_eq!((back.script.as_str(), back.kept), ("ui_label(1)", false));
    assert_eq!(back.storage, storage);
    assert_eq!(store.place(back.id, "eDP-1")?, Some(place));
    assert_eq!(store.place(back.id, "DP-2")?, None);
    assert!(
        store.restore(stored.id, now).is_err(),
        "it is not stored any more"
    );
    assert!(store.restore(9999, now).is_err());
    Ok(())
}

#[test]
fn forgetting_deletes_the_script_for_good() -> TestResult {
    let home = Home::new()?;
    let store = home.open()?;
    store.create(new("Gone", "ui_label(state.power.battery_pct)"), Utc::now())?;
    store.keep("gone")?;
    store.forget("gone")?;
    assert!(store.active()?.is_empty() && store.stored(10)?.is_empty());
    assert_eq!(home.files(), Vec::<String>::new());
    let archive = trellis_rhai_host::ToolArchiveStore::open(&home.0.join("data/tools.db"))?;
    let cards = archive.search_reference_db("gone", false)?.concept_cards;
    assert_eq!(
        cards.first().map(|c| c.useful_feeds.clone()),
        Some(vec!["state.power.battery_pct".to_owned()])
    );
    Ok(())
}

#[test]
fn earlier_versions_can_be_gone_back_to() -> TestResult {
    let home = Home::new()?;
    let store = home.open()?;
    let now = Utc::now();
    store.create(new("V", "0"), now)?;
    assert!(store.undo("v", now).is_err());
    store.set_script("v", "0", now)?;
    assert!(store.undo("v", now).is_err(), "no change, no version");
    let last = MAX_VERSIONS + 5;
    for n in 1..=last {
        store.set_script("v", &n.to_string(), now)?;
    }
    for back in 1..=MAX_VERSIONS {
        store.undo("v", now)?;
        assert_eq!(store.find("v")?.script, (last - back).to_string());
    }
    assert!(
        store.undo("v", now).is_err(),
        "only the newest are remembered"
    );
    Ok(())
}

/// The AI may change a widget the user kept, but not quietly and not for good.
#[test]
fn what_the_ai_does_to_a_kept_widget_can_be_undone() -> TestResult {
    let home = Home::new()?;
    let store = home.open()?;
    let now = Utc::now();
    store.create(new("K", "mine"), now)?;
    store.set_script("k", "still temporary", now)?;
    store.set_script("k", "mine", now)?;
    store.keep("k")?;
    assert!(!store.find("k")?.changed_by_ai);
    assert!(store.undo_ai("k", now).is_err());
    // More changes than versions are remembered.
    for n in 0..MAX_VERSIONS + 5 {
        store.set_script("k", &format!("theirs {n}"), now)?;
    }
    assert!(store.find("k")?.changed_by_ai);
    store.sync_folder()?;
    assert!(store.find("k")?.changed_by_ai, "its own file is no edit");
    store.undo_ai("k", now)?;
    let widget = store.find("k")?;
    assert_eq!(
        (widget.script.as_str(), widget.changed_by_ai),
        ("mine", false)
    );
    assert_eq!(fs::read_to_string(home.sprouts().join("k.rhai"))?, "mine");

    // Back by itself, accepted by the user, or edited by them: nothing left to undo.
    store.set_script("k", "theirs", now)?;
    store.undo("k", now)?;
    assert!(!store.find("k")?.changed_by_ai);
    store.set_script("k", "theirs", now)?;
    store.keep("k")?;
    assert!(!store.find("k")?.changed_by_ai);
    store.set_script("k", "again", now)?;
    fs::write(home.sprouts().join("k.rhai"), "my edit")?;
    store.sync_folder()?;
    let widget = store.find("k")?;
    assert_eq!(
        (widget.script.as_str(), widget.changed_by_ai),
        ("my edit", false)
    );
    Ok(())
}

/// Putting widgets away and bringing them back is no way around the limits.
#[test]
fn a_widget_comes_back_behind_the_windows_and_within_the_limit() -> TestResult {
    let home = Home::new()?;
    let store = home.open()?;
    let now = Utc::now();
    let id = store.create(new("Old", "1"), now)?.id;
    store.set_on_top(id, true)?;
    store.put_away("old")?;
    for n in 0..MAX_AI_TEMPORARY {
        store.create(new(&format!("W {n}"), "1"), now)?;
    }
    let refused = store.restore(id, now);
    assert!(matches!(refused, Err(RhaiHostError::WidgetLimit(_))));
    store.put_away("w-0")?;
    assert!(!store.restore(id, now)?.on_top);
    Ok(())
}

#[test]
fn the_ai_cannot_flood_the_desktop_or_the_archive() -> TestResult {
    let home = Home::new()?;
    let store = home.open()?;
    let now = Utc::now();
    for n in 0..MAX_AI_TEMPORARY {
        store.create(new(&format!("W {n}"), "1"), now)?;
    }
    let refused = store.create(new("One more", "1"), now);
    assert!(matches!(refused, Err(RhaiHostError::WidgetLimit(_))));
    store.keep("w-0")?;
    store.create(new("One more", "1"), now)?;
    let again = store.create(new("one MORE", "1"), now);
    assert!(again.is_err());

    store.put_away("w-0")?;
    for _ in 0..MAX_STORED_TEMPORARY + 5 {
        store.put_away("one-more")?;
        store.create(new("One more", "1"), now)?;
    }
    let stored = store.stored(1000)?;
    assert_eq!(stored.len(), MAX_STORED_TEMPORARY + 1);
    assert!(
        stored.iter().any(|s| s.title == "W 0"),
        "one the user had kept is not dropped"
    );
    Ok(())
}

#[test]
fn names_are_one_clean_line() -> TestResult {
    let home = Home::new()?;
    let store = home.open()?;
    let now = Utc::now();
    let title = |t: &str| store.create(new(t, "1"), now).map(|w| w.title);
    assert_eq!(title("  A\n\u{202e}b\u{1b}  c ")?, "A b c");
    assert_eq!(title(&"x".repeat(200))?.len(), MAX_TITLE_CHARS);
    assert_eq!(title("時計")?, "時計");
    assert!(title(" \n ").is_err());
    Ok(())
}

#[test]
fn the_folder_is_the_users() -> TestResult {
    let home = Home::new()?;
    let store = home.open()?;
    fs::create_dir_all(home.sprouts())?;
    let write = |name: &str, text: &str| fs::write(home.sprouts().join(name), text);
    write("My CPU.rhai", "ui_label(1)")?;
    write("notes.txt", "no")?;
    write(".hidden.rhai", "no")?;
    write("huge.rhai", &"x".repeat(100 * 1024))?;
    fs::write(home.sprouts().join("binary.rhai"), [0xff, 0xfe])?;
    store.sync_folder()?;
    store.sync_folder()?;
    let widget = store.find("my-cpu")?;
    assert_eq!(slugs(&store)?, ["my-cpu"]);
    assert_eq!(
        (widget.title.as_str(), widget.kept, widget.origin),
        ("My CPU", true, Origin::User)
    );

    write("My CPU.rhai", "ui_label(2)")?;
    store.sync_folder()?;
    assert_eq!(store.find("my-cpu")?.script, "ui_label(2)");
    store.undo("my-cpu", Utc::now())?;
    let text = fs::read_to_string(home.sprouts().join("My CPU.rhai"))?;
    assert_eq!(text, "ui_label(1)", "undo writes the file it came from");

    // A file turning unreadable is not a deletion.
    write("My CPU.rhai", &"x".repeat(100 * 1024))?;
    store.sync_folder()?;
    assert_eq!(slugs(&store)?, ["my-cpu"]);

    fs::remove_file(home.sprouts().join("My CPU.rhai"))?;
    store.sync_folder()?;
    assert_eq!(store.active()?.len(), 0);
    assert_eq!(store.stored(10)?.len(), 1);
    Ok(())
}

#[test]
fn a_missing_folder_is_rebuilt_not_obeyed() -> TestResult {
    let home = Home::new()?;
    let store = home.open()?;
    store.sync_folder()?;
    store.create(new("Clock", "ui_label(1)"), Utc::now())?;
    store.keep("clock")?;
    fs::remove_dir_all(home.sprouts())?;
    store.sync_folder()?;
    assert_eq!(slugs(&store)?, ["clock"]);
    assert_eq!(home.files(), ["clock.rhai"]);
    Ok(())
}

#[test]
fn a_file_named_like_a_temporary_widget_gets_a_number() -> TestResult {
    let home = Home::new()?;
    let store = home.open()?;
    store.create(new("Clock", "ui_label(1)"), Utc::now())?;
    fs::create_dir_all(home.sprouts())?;
    fs::write(home.sprouts().join("clock.rhai"), "ui_label(2)")?;
    store.sync_folder()?;
    assert_eq!(slugs(&store)?, ["clock", "clock-2"]);
    // The same script means an interrupted "keep", not a second widget.
    store.create(new("Dup", "same"), Utc::now())?;
    fs::write(home.sprouts().join("dup.rhai"), "same")?;
    store.sync_folder()?;
    assert_eq!(slugs(&store)?, ["clock", "clock-2", "dup"]);
    assert!(store.find("dup")?.kept);
    Ok(())
}

#[test]
fn another_process_notices_changes() -> TestResult {
    let home = Home::new()?;
    let (ours, theirs) = (home.open()?, home.open()?);
    let before = ours.data_version()?;
    let made = ours.create(new("Mine", "1"), Utc::now())?;
    assert_eq!(ours.data_version()?, before, "own changes do not count");
    theirs.set_on_top(made.id, true)?;
    assert_ne!(ours.data_version()?, before);
    assert!(ours.find("mine")?.on_top);
    Ok(())
}

#[test]
fn a_failure_is_remembered_until_the_script_changes() -> TestResult {
    let home = Home::new()?;
    let store = home.open()?;
    let now: DateTime<Utc> = Utc::now();
    let made = store.create(new("E", "1"), now)?;
    store.set_error(made.id, Some("line 3: no"))?;
    assert_eq!(store.find("e")?.error.as_deref(), Some("line 3: no"));
    store.set_script("e", "2", now)?;
    assert_eq!(store.find("e")?.error, None);
    let long = format!("a\n\u{202e}{}", "b".repeat(100_000));
    store.set_error(made.id, Some(&long))?;
    let error = store.find("e")?.error.unwrap_or_default();
    assert_eq!(error.chars().count(), MAX_ERROR_CHARS);
    assert!(error.starts_with("a b"), "{error}");
    Ok(())
}
