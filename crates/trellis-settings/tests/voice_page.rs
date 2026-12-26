//! The voice page as a user meets it: found by its words, used with clicks and keys, and counted.
//!
//! Nothing is played: requests to the voice end in a list. With `TRELLIS_SHOTS=DIR` the pictures
//! of the page are saved there.

mod support;

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::rc::Rc;

use egui::{Key, Modifiers, vec2};
use support::Window;
use trellis_proto::config::ThemeConfig;
use trellis_proto::speech::{SpeechEvent, SpeechRequest};
use trellis_settings::page::Pages;
use trellis_settings::voice::fetch::Fetch;
use trellis_settings::voice::talk::Speaker;
use trellis_settings::voice::{Outside, VoicePage};
use trellis_speak::store::{Places, Store};

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// No samples at all.
const SILENCE: [(String, f64); 0] = [];

/// A private folder, removed even when the test fails.
struct Dir(PathBuf);

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[derive(Clone, Default)]
struct Heard {
    asked: Rc<RefCell<Vec<SpeechRequest>>>,
    says: Rc<RefCell<VecDeque<SpeechEvent>>>,
}

impl Speaker for Heard {
    fn prepare(&mut self) -> Result<(), String> {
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

impl Heard {
    fn first(&self) -> Result<(String, f64), String> {
        self.samples()
            .into_iter()
            .next()
            .ok_or_else(|| "silence".to_owned())
    }

    /// Texts and speeds of all samples; a stop is an empty text.
    fn samples(&self) -> Vec<(String, f64)> {
        let asked = self.asked.borrow();
        let one = |request: &SpeechRequest| match request {
            SpeechRequest::Sample { text, voice, .. } => {
                let speed = voice.get("speed").and_then(serde_json::Value::as_f64);
                (text.clone(), speed.unwrap_or(0.0))
            }
            _ => (String::new(), 0.0),
        };
        asked.iter().map(one).collect()
    }
}

struct Rig {
    dir: Dir,
    heard: Heard,
    have: Rc<Cell<bool>>,
}

impl Rig {
    fn new(name: &str) -> std::io::Result<Self> {
        let dir = std::env::temp_dir().join(format!("ts-page-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir)?;
        Ok(Self {
            dir: Dir(dir),
            heard: Heard::default(),
            have: Rc::new(Cell::new(true)),
        })
    }

    fn store(&self) -> Store {
        Store::new(Places::inside(&self.dir.0))
    }

    fn open_with(&self, setup: &str, theme: &ThemeConfig) -> Window {
        self.open_sized(setup, theme, vec2(860.0, 700.0))
    }

    fn open_sized(&self, setup: &str, theme: &ThemeConfig, size: egui::Vec2) -> Window {
        let have = Rc::clone(&self.have);
        let outside = Outside {
            speaker: Box::new(self.heard.clone()),
            fetch: Fetch::new(setup.into(), Some(self.dir.0.clone())),
            have_files: Box::new(move || have.get()),
        };
        let page = VoicePage::new(self.store(), outside);
        Window::new(Pages::new(vec![Box::new(page)]), size, theme)
    }

    fn open(&self) -> Window {
        self.open_with("/nonexistent/setup", &ThemeConfig::default())
    }
}

#[test]
fn a_voice_is_chosen_and_heard_with_one_click() -> TestResult {
    let rig = Rig::new("choose")?;
    let mut window = rig.open();
    assert!(window.shot("1-first-look")? > 50);
    assert!(
        !window.reads("Speed"),
        "what few people need is out of the way"
    );
    assert!(!window.reads("Yours"), "no heading for what is not there");
    window.click("Peppy Cheerleader")?;
    assert_eq!(window.steps, 1);
    assert_eq!(rig.store().voices()?.active().name, "PeppyCheerleader");
    assert_eq!(rig.heard.samples().len(), 1);
    window.shot("2-chosen-and-speaking")?;
    window.click("Stop")?;
    assert_eq!(rig.heard.samples().last(), Some(&(String::new(), 0.0)));
    window.click("Undo")?;
    assert_eq!(rig.store().voices()?.active().name, "WarmAssistant");
    Ok(())
}

#[test]
fn a_sentence_of_ones_own_is_tried_with_a_click_and_enter() -> TestResult {
    let rig = Rig::new("test")?;
    let mut window = rig.open();
    let sample = rig.store().voices()?.active().sample;
    window.click(&sample)?;
    window.key(Key::A, Modifiers::COMMAND);
    window.write("The kettle is on.");
    window.key(Key::Enter, Modifiers::NONE);
    assert_eq!(window.steps, 3, "click, select all, Enter");
    assert_eq!(rig.heard.samples(), [("The kettle is on.".to_owned(), 1.0)]);
    window.shot("3-own-sentence")?;
    // Enter again: silence. The cursor is still in the box.
    window.key(Key::Enter, Modifiers::NONE);
    window.key(Key::Enter, Modifiers::NONE);
    window.key(Key::Escape, Modifiers::NONE);
    let texts: Vec<bool> = rig
        .heard
        .samples()
        .iter()
        .map(|(t, _)| t.is_empty())
        .collect();
    assert_eq!(texts, [false, true, false, true]);
    // Another voice says it, too.
    window.click("Teatime Brit")?;
    let said = rig.heard.samples();
    assert_eq!(
        said.last().map(|(t, _)| t.as_str()),
        Some("The kettle is on.")
    );
    Ok(())
}

#[test]
fn a_value_is_dragged_heard_once_and_set_back() -> TestResult {
    let rig = Rig::new("adjust")?;
    let mut window = rig.open();
    window.click("Advanced")?;
    window.shot("4-advanced")?;
    window.drag("Speed", 0.6, |_| {
        assert_eq!(rig.heard.samples(), SILENCE, "not while it moves");
        let saved = rig.store().voices().map(|v| v.active().changed);
        assert_eq!(saved, Ok(Vec::new()));
    })?;
    assert_eq!(window.steps, 2);
    let speed = rig.store().voices()?.active().profile.speed;
    assert!(speed > 1.4 && speed < 1.9, "{speed}");
    assert_eq!(rig.heard.samples().len(), 1);
    assert!((rig.heard.first()?.1 - speed).abs() < 1e-9);
    window.shot("5-changed")?;
    window.click("Reset Speed")?;
    assert_eq!(rig.store().voices()?.active().changed, [] as [String; 0]);
    assert!(window.find("Reset Speed").is_err());
    window.click("Undo")?;
    assert!((rig.store().voices()?.active().profile.speed - speed).abs() < 1e-9);
    Ok(())
}

#[test]
fn the_ai_talks_like_the_voice_only_when_that_is_switched_on() -> TestResult {
    let rig = Rig::new("tone")?;
    let size = vec2(860.0, 1000.0);
    let mut window = rig.open_sized("/nonexistent/setup", &ThemeConfig::default(), size);
    let told = || {
        rig.store()
            .voices()
            .map(|v| trellis_speak::style::for_ai(&v))
    };
    window.click("British Mate")?;
    assert_eq!(told()?, None);
    assert!(
        window.reads("The AI would be told: \u{201c}Relaxed"),
        "read before it is switched on"
    );
    window.click("The AI talks this way, too")?;
    assert!(told()?.is_some_and(|t| t.contains("Relaxed")));
    assert!(window.reads("The AI is told: \u{201c}Relaxed"));
    window.shot("13-the-ai-too")?;
    // Words of one's own, kept when another voice is clicked, and with the right voice.
    window.click("Advanced")?;
    let note = rig.store().voices()?.active().style;
    window.click(&note)?;
    window.key(Key::A, Modifiers::COMMAND);
    window.write("Brief and \"dry\".");
    window.shot("14-own-words")?;
    window.click("Teatime Brit")?;
    let voices = rig.store().voices()?;
    assert_eq!(
        voices.get("BritishMate").map(|v| v.style).as_deref(),
        Some("Brief and 'dry'.")
    );
    assert!(told()?.is_some_and(|t| t.contains("understatement")));
    window.click("The AI talks this way, too")?;
    assert_eq!(told()?, None);
    Ok(())
}

#[test]
fn every_value_has_a_control_and_an_explanation() -> TestResult {
    let rig = Rig::new("fields")?;
    let mut window = rig.open();
    window.click("Dry Lab Computer")?;
    window.click("Advanced")?;
    for field in trellis_speak::profile::fields() {
        assert!(window.reads(&field.name), "{}", field.name);
    }
    assert!(!window.reads("only be changed in the file"));
    window.shot("6-robot")?;
    Ok(())
}

#[test]
fn a_voice_is_saved_under_a_name() -> TestResult {
    let rig = Rig::new("save")?;
    let mut window = rig.open();
    window.click("Late Night Radio")?;
    window.click("Save as my own…")?;
    window.write("Evening");
    window.shot("7-naming")?;
    window.key(Key::Enter, Modifiers::NONE);
    assert_eq!(rig.store().voices()?.active().name, "Evening");
    assert!(window.reads("Saved as Evening.") && window.reads("Yours"));
    window.click("Delete")?;
    assert_eq!(rig.store().voices()?.active().name, "LateNightRadio");
    window.click("Undo")?;
    window.shot("8-own-voice")?;
    assert_eq!(rig.store().voices()?.active().name, "Evening");
    Ok(())
}

#[test]
fn missing_files_are_one_click_away_and_said_beforehand() -> TestResult {
    let rig = Rig::new("files")?;
    rig.have.set(false);
    let script = rig.dir.0.join("setup");
    // Waits until the test lets it go on.
    let go = rig.dir.0.join("go");
    let text = format!(
        "#!/bin/sh\nuntil [ -e '{}' ]; do sleep 0.02; done\n",
        go.display()
    );
    std::fs::write(&script, text)?;
    std::fs::set_permissions(&script, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
    let mut window = rig.open_with(&script.display().to_string(), &ThemeConfig::default());
    assert!(
        window.reads("120 MB from github.com"),
        "{:?}",
        window.words()
    );
    window.shot("9-no-files")?;
    window.click("Teatime Brit")?;
    assert_eq!(rig.heard.samples(), SILENCE);
    window.click("Get the voice")?;
    assert!(window.reads("Getting the voice") && window.find("Get the voice").is_err());
    window.shot("10-getting")?;
    rig.have.set(true);
    std::fs::write(&go, "")?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while rig.heard.samples().is_empty() {
        assert!(std::time::Instant::now() < deadline, "{:?}", window.words());
        window.settle();
    }
    assert!(
        rig.heard.first()?.0.starts_with("Oh, that's coming along"),
        "it is heard by itself"
    );
    assert!(!window.reads("120 MB"));
    Ok(())
}

#[test]
fn a_mistake_in_the_file_is_explained_with_a_way_out() -> TestResult {
    let rig = Rig::new("broken")?;
    let file = rig.store().places().voices.clone();
    std::fs::create_dir_all(file.parent().ok_or("folder")?)?;
    std::fs::write(
        &file,
        "active = \"TeatimeBrit\"\n[voices.TeatimeBrit]\nspeed = 12\n",
    )?;
    let mut window = rig.open();
    assert!(
        window.reads("Speed goes from 0.5 to 2"),
        "{:?}",
        window.words()
    );
    window.shot("11-mistake")?;
    window.click("Begin a new one")?;
    assert!(window.reads("kept beside it") && window.find("Teatime Brit").is_ok());
    Ok(())
}

#[test]
fn it_can_be_read_in_a_light_theme_too() -> TestResult {
    let rig = Rig::new("light")?;
    let theme = ThemeConfig {
        background: "#f4f3ee".into(),
        foreground: "#22261f".into(),
        accent: "#4c7a49".into(),
        ..ThemeConfig::default()
    };
    let mut window = rig.open_with("/nonexistent/setup", &theme);
    window.click("Advanced")?;
    assert!(window.shot("12-light")? > 50);
    Ok(())
}

#[test]
fn everything_fits_into_a_narrow_window_and_a_wide_one() -> TestResult {
    for (width, shot) in [
        (480.0, "15-narrow"),
        (860.0, "16-wide"),
        (1600.0, "17-wider"),
    ] {
        let rig = Rig::new(shot)?;
        let size = vec2(width, 1000.0);
        let mut window = rig.open_sized("/nonexistent/setup", &ThemeConfig::default(), size);
        window.click("Advanced")?;
        window.shot(shot)?;
        for (word, place) in window.places() {
            assert!(
                place.left() >= 0.0 && place.right() <= width,
                "{width}: {word} {place}"
            );
        }
    }
    Ok(())
}
