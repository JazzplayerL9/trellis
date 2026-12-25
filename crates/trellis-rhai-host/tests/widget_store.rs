//! The life of widgets in the archive and the folder: temporary, kept, stored, forgotten.

use std::error::Error;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};

use chrono::{DateTime, TimeDelta, Utc};
use serde_json::json;
use trellis_rhai_host::widgets::{
    MAX_AI_TEMPORARY, MAX_ERROR_CHARS, MAX_STORED_TEMPORARY, MAX_TITLE_CHARS, MAX_TOOLS,
    MAX_VERSIONS, MAX_WIDGETS, Place, TEMPORARY_LIFETIME,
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
fn a_closed_widget_comes_back_with_its_memory_and_place() -> TestResult {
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

    assert!(!store.close("list")?.kept);
    assert!(matches!(
        store.find("list"),
        Err(RhaiHostError::ToolNotFound(_))
    ));
    let closed = store.stored(10)?;
    assert_eq!(
        closed
            .iter()
            .map(|s| (s.id, s.was_kept))
            .collect::<Vec<_>>(),
        [(made.id, false)]
    );

    // Its name is free, and taken by the time it returns.
    store.create(new("List", "ui_label(2)"), now)?;
    let back = store.show(made.id, now)?;
    assert_eq!(back.slug, "list-2");
    assert_eq!((back.script.as_str(), back.kept), ("ui_label(1)", false));
    assert_eq!(back.storage, storage);
    assert_eq!(store.place(back.id, "eDP-1")?, Some(place));
    assert_eq!(store.place(back.id, "DP-2")?, None);
    assert!(
        store.restore(made.id, now).is_err(),
        "it is not closed any more"
    );
    assert!(store.restore(9999, now).is_err() && store.show(9999, now).is_err());
    Ok(())
}

/// The heart of the matter: off the screen is not out of the tools.
#[test]
fn taking_a_kept_widget_off_the_screen_never_deletes_it() -> TestResult {
    let home = Home::new()?;
    let store = home.open()?;
    let now = Utc::now();
    let id = store.create(new("Clock", "ui_label(1)"), now)?.id;
    store.keep("clock")?;
    store.set_on_top(id, true)?;
    let mut storage = WidgetStorage::default();
    storage.set("n", json!(3))?;
    store.set_storage(id, &storage)?;
    store.set_place(id, "eDP-1", Place { x: 7, y: 8 })?;
    let before = store.find("clock")?;

    for _ in 0..2 {
        store.close("clock")?;
        // Nothing that runs by itself takes it away either.
        store.sync_folder()?;
        store.put_away_expired(now + TimeDelta::days(4000))?;
        store.drop_deleted(now + TimeDelta::days(4000))?;
        let store = home.open()?;
        let off = store.find("clock")?;
        assert!(off.kept && !off.on_screen);
        assert_eq!(home.files(), ["clock.rhai"]);
        assert!(store.stored(10)?.is_empty() && store.deleted()?.is_empty());
    }
    // An edit while it is off the screen counts, and does not put it back.
    fs::write(home.sprouts().join("clock.rhai"), "ui_label(2)")?;
    store.sync_folder()?;
    let off = store.find("clock")?;
    assert_eq!((off.script.as_str(), off.on_screen), ("ui_label(2)", false));
    fs::write(home.sprouts().join("clock.rhai"), "ui_label(1)")?;
    store.sync_folder()?;

    assert_eq!(store.show(id, now)?, before, "exactly as it was");
    assert_eq!(store.place(id, "eDP-1")?, Some(Place { x: 7, y: 8 }));
    Ok(())
}

#[test]
fn a_closed_widget_can_be_kept_without_putting_it_on_the_screen() -> TestResult {
    let home = Home::new()?;
    let store = home.open()?;
    let id = store.create(new("Clock", "ui_label(1)"), Utc::now())?.id;
    store.close("clock")?;
    // The user has a file of that name by now.
    fs::create_dir_all(home.sprouts())?;
    fs::write(home.sprouts().join("clock.rhai"), "mine")?;
    let kept = store.keep_closed(id)?;
    assert!(kept.kept && !kept.on_screen && kept.expires_at.is_none());
    assert_eq!(home.files(), ["clock-2.rhai", "clock.rhai"]);
    assert_eq!(
        fs::read_to_string(home.sprouts().join("clock.rhai"))?,
        "mine"
    );
    assert!(store.keep_closed(id).is_err());
    store.sync_folder()?;
    assert_eq!(slugs(&store)?.len(), 2);
    Ok(())
}

#[test]
fn deleting_can_be_undone_for_a_day_and_is_final_after() -> TestResult {
    let home = Home::new()?;
    let store = home.open()?;
    let now = Utc::now();
    let id = store
        .create(new("Gone", "ui_label(state.power.battery_pct)"), now)?
        .id;
    store.keep("gone")?;
    store.set_on_top(id, true)?;
    let before = store.find("gone")?;
    assert_eq!(store.delete(id, now)?, "Gone");
    assert!(store.active()?.is_empty() && store.stored(10)?.is_empty());
    assert!(store.find_stored("gone").is_err() && store.restore(id, now).is_err());
    assert!(store.show(id, now).is_err() && store.keep_closed(id).is_err());
    assert!(store.delete(id, now).is_err());
    assert_eq!(home.files(), Vec::<String>::new());

    store.drop_deleted(now + TimeDelta::hours(23))?;
    store.undelete(id)?;
    assert_eq!(store.find("gone")?, before);
    assert_eq!(home.files(), ["gone.rhai"]);
    assert!(store.undelete(id).is_err(), "it is not deleted");

    // One that was off the screen returns there, with an edit nobody had read yet.
    store.close("gone")?;
    let edited = "ui_label(state.power.battery_pct + 1)";
    fs::write(home.sprouts().join("gone.rhai"), edited)?;
    store.delete(id, now)?;
    store.undelete(id)?;
    let back = store.find("gone")?;
    assert_eq!((back.script.as_str(), back.on_screen), (edited, false));

    // A recently closed one returns to the recently closed ones.
    let other = store.create(new("Other", "1"), now)?.id;
    store.close("other")?;
    store.delete(other, now)?;
    assert_eq!(store.deleted()?.len(), 1);
    store.undelete(other)?;
    assert_eq!(store.stored(10)?.len(), 1);

    store.delete(id, now)?;
    store.drop_deleted(now + TimeDelta::hours(24))?;
    assert!(store.undelete(id).is_err() && store.deleted()?.is_empty());
    let archive = trellis_rhai_host::ToolArchiveStore::open(&home.0.join("data/tools.db"))?;
    assert!(archive.get_by_id(id)?.is_none(), "the script is gone");
    let cards = archive.search_reference_db("gone", false)?.concept_cards;
    assert_eq!(
        cards.first().map(|c| c.useful_feeds.clone()),
        Some(vec!["state.power.battery_pct".to_owned()])
    );
    Ok(())
}

/// The tables as the first version made them, with what it could leave in them.
#[test]
fn widgets_of_the_first_version_carry_over() -> TestResult {
    let home = Home::new()?;
    let now = Utc::now();
    {
        let store = home.open()?;
        for title in ["Shown", "Dismissed", "Temporary", "Expired"] {
            store.create(new(title, title), now)?;
        }
        store.keep("shown")?;
        store.close("expired")?;
        store.close("dismissed")?;
        let db = rusqlite::Connection::open(home.0.join("data/tools.db"))?;
        // What dismissing a kept widget did: stored, its file gone, its file name still noted.
        db.execute_batch(
            "UPDATE widgets SET file_name = 'dismissed.rhai', expires_at = NULL WHERE tool_id =
                 (SELECT id FROM tools WHERE slug = 'dismissed');
             ALTER TABLE widgets DROP COLUMN on_screen;
             ALTER TABLE widgets DROP COLUMN deleted_at;
             ALTER TABLE widgets DROP COLUMN deleted_kept;
             ALTER TABLE widgets DROP COLUMN deleted_row;",
        )?;
    }
    let store = home.open()?;
    store.sync_folder()?;
    let now_shown: Vec<_> = store
        .active()?
        .into_iter()
        .map(|w| (w.title, w.kept, w.on_screen))
        .collect();
    assert_eq!(
        now_shown,
        [
            ("Shown".to_owned(), true, true),
            ("Temporary".to_owned(), false, true)
        ]
    );
    let dismissed = store.find_stored("dismissed")?;
    assert!(dismissed.was_kept && !store.find_stored("expired")?.was_kept);
    let kept = store.keep_closed(dismissed.id)?;
    assert_eq!((kept.script.as_str(), kept.kept), ("Dismissed", true));
    assert_eq!(home.files(), ["dismissed.rhai", "shown.rhai"]);
    Ok(())
}

/// The installer goes back to the version before by itself. That one lists a deleted widget as
/// put away and can bring it back; after the next upgrade it must not be removed for the old
/// deletion.
#[test]
fn what_an_older_version_brought_back_is_not_deleted_later() -> TestResult {
    let home = Home::new()?;
    let store = home.open()?;
    let now = Utc::now();
    let mut ids = Vec::new();
    for title in ["Used", "Put away", "Untouched"] {
        let widget = store.create(new(title, title), now)?;
        store.keep(&widget.slug)?;
        store.delete(widget.id, now)?;
        ids.push(widget.id);
    }
    let [used, put_away, untouched] = ids.as_slice() else {
        return Err("three".into());
    };
    // What the older version's `restore`, and then its `put_away`, write.
    let db = rusqlite::Connection::open(home.0.join("data/tools.db"))?;
    let later = (now + TimeDelta::minutes(5)).to_rfc3339();
    db.execute(
        "UPDATE tools SET stage_kind = 'ephemeral', updated_at = ?1 WHERE id IN (?2, ?3)",
        rusqlite::params![later, used, put_away],
    )?;
    db.execute(
        "UPDATE tools SET stage_kind = 'cold_storage', updated_at = ?1 WHERE id = ?2",
        rusqlite::params![(now + TimeDelta::minutes(6)).to_rfc3339(), put_away],
    )?;

    let store = home.open()?;
    let deleted: Vec<_> = store.deleted()?.into_iter().map(|w| w.id).collect();
    assert_eq!(deleted, [*untouched]);
    store.close("used")?;
    store.drop_deleted(now + TimeDelta::days(3))?;
    let mut closed: Vec<_> = store.stored(9)?.into_iter().map(|w| w.id).collect();
    closed.sort_unstable();
    assert_eq!(closed, [*used, *put_away]);
    Ok(())
}

#[test]
fn a_full_screen_hides_no_tool_and_loses_none() -> TestResult {
    let home = Home::new()?;
    let store = home.open()?;
    fs::create_dir_all(home.sprouts())?;
    for n in 0..MAX_WIDGETS + 3 {
        fs::write(home.sprouts().join(format!("w{n:02}.rhai")), "1")?;
    }
    store.sync_folder()?;
    store.sync_folder()?;
    let all = store.active()?;
    assert_eq!(all.len(), MAX_WIDGETS + 3);
    let off: Vec<_> = all.iter().filter(|w| !w.on_screen).collect();
    assert_eq!(off.len(), 3);
    let id = off.first().ok_or("none")?.id;
    let now = Utc::now();
    assert!(matches!(
        store.show(id, now),
        Err(RhaiHostError::WidgetLimit(_))
    ));
    assert!(store.create(new("More", "1"), now).is_err());
    // Undoing a deletion never fails for lack of room.
    let first = all.first().ok_or("none")?.id;
    store.delete(first, now)?;
    store.show(id, now)?;
    store.undelete(first)?;
    assert!(!store.get(first)?.on_screen);
    Ok(())
}

/// Only so many files are read. One beyond that is still there, so its widget is too.
#[test]
fn a_crowded_folder_deletes_no_tool() -> TestResult {
    let home = Home::new()?;
    let store = home.open()?;
    store.create(new("Zebra", "1"), Utc::now())?;
    store.keep("zebra")?;
    for n in 0..=MAX_TOOLS {
        fs::write(home.sprouts().join(format!("a{n:03}.rhai")), "1")?;
    }
    store.sync_folder()?;
    assert!(store.find("zebra")?.kept);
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
    store.close("old")?;
    for n in 0..MAX_AI_TEMPORARY {
        store.create(new(&format!("W {n}"), "1"), now)?;
    }
    let refused = store.restore(id, now);
    assert!(matches!(refused, Err(RhaiHostError::WidgetLimit(_))));
    store.close("w-0")?;
    assert!(!store.restore(id, now)?.on_top);
    // The user taking back their own click is another matter.
    store.set_on_top(id, true)?;
    store.close("old")?;
    assert!(store.unclose(id, now)?.on_top);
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

    // The user deletes the file of the one they kept.
    fs::remove_file(home.sprouts().join("w-0.rhai"))?;
    store.sync_folder()?;
    for _ in 0..MAX_STORED_TEMPORARY + 5 {
        store.close("one-more")?;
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

/// Also after it came back as a temporary widget and was closed again.
#[test]
fn a_widget_that_was_ever_kept_is_not_dropped_for_being_old() -> TestResult {
    let home = Home::new()?;
    let store = home.open()?;
    let now = Utc::now();
    let id = store.create(new("Dear", "1"), now)?.id;
    store.keep("dear")?;
    fs::remove_file(home.sprouts().join("dear.rhai"))?;
    store.sync_folder()?;
    assert!(!store.restore(id, now)?.kept);
    store.close("dear")?;
    for _ in 0..MAX_STORED_TEMPORARY + 5 {
        store.create(new("Other", "1"), now)?;
        store.close("other")?;
    }
    let stored = store.stored(1000)?;
    assert_eq!(stored.len(), MAX_STORED_TEMPORARY + 1);
    assert!(stored.iter().any(|s| s.id == id && s.was_kept));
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

#[test]
fn a_temporary_widget_stays_until_its_timer_was_told() -> TestResult {
    use trellis_rhai_host::storage::Alert;
    let home = Home::new()?;
    let store = home.open()?;
    let now = Utc::now();
    let made = store.create_off_screen(new("Tea", "1"), now)?;
    assert!(!made.on_screen);
    let alert = |at: chrono::DateTime<Utc>| -> Result<WidgetStorage, String> {
        let mut storage = WidgetStorage::default();
        storage.set_alert(Some(&Alert {
            at: at.timestamp(),
            text: "Tea".to_owned(),
        }))?;
        Ok(storage)
    };
    store.set_storage(made.id, &alert(now + TimeDelta::hours(30))?)?;
    // Also when it is over: until somebody has told the user.
    for hours in [25, 31, 300] {
        store.put_away_expired(now + TimeDelta::hours(hours))?;
        assert_eq!(slugs(&store)?, ["tea"]);
    }
    store.set_storage(made.id, &WidgetStorage::default())?;
    store.put_away_expired(now + TimeDelta::hours(31))?;
    assert_eq!(slugs(&store)?, Vec::<String>::new());

    // One that ended while the widget was closed is not brought up again.
    store.set_storage(made.id, &alert(now - TimeDelta::hours(1))?)?;
    assert_eq!(store.show(made.id, now)?.storage.alert(), None);
    Ok(())
}
