//! What a click in the drawer does: what the user saw there, or nothing.

use std::path::PathBuf;
use std::sync::Arc;

use chrono::{Local, Utc};
use trellis_rhai_host::{NewWidget, WidgetStore};

use super::*;
use crate::text::TextRenderer;
use crate::theme::ResolvedTheme;
use crate::widgets::desk::Desk;
use crate::widgets::system::Sampler;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// The button is Start, then Stop, at the same place.
const TIMER: &str = "fn start() { save(\"on\", true); } fn stop() { save(\"on\", false); }\n\
    if load(\"on\", false) { ui_button(\"Stop it\", \"stop\") } else { ui_button(\"Start\", \"start\") }";

struct Fixture {
    dir: PathBuf,
    desk: Desk,
    opened: Opened,
    look: Look,
    start: Instant,
    id: i64,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl Fixture {
    fn new(label: &str, script: &str) -> Result<Self, Box<dyn std::error::Error>> {
        let dir = std::env::temp_dir().join(format!("trellis-open-{label}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = WidgetStore::open(&dir.join("tools.db"), &dir.join("sprouts"))?;
        let new = NewWidget {
            title: "Timer",
            description: "",
            script,
        };
        let id = store.create_off_screen(new, Utc::now())?.id;
        let mut desk = Desk::new(store, Sampler::new(&dir));
        let start = Instant::now();
        desk.reload(start)?;
        desk.watch(vec![id], start + Duration::from_secs(3600));
        let theme = ResolvedTheme::from_config(&trellis_proto::config::ThemeConfig::default());
        Ok(Self {
            dir,
            desk,
            opened: Opened::default(),
            look: Look {
                text: Arc::new(TextRenderer::pixel_fallback()),
                theme,
                scale: 2,
            },
            start,
            id,
        })
    }

    fn at(&self, ms: u64) -> Instant {
        self.start + Duration::from_millis(ms)
    }

    /// The picture `ms` after the start: its version, and the middle of its one button.
    fn see(&mut self, ms: u64) -> Result<(u64, (u32, u32)), &'static str> {
        let now = self.at(ms);
        self.desk.run_due(now, Local::now());
        let item = self.desk.items().first().ok_or("no widget")?;
        let script = self.desk.fingerprint(&item.widget.script);
        let picture = self.opened.picture(item, script, &self.look, 1, now);
        let version = picture.ok_or("no picture")?.version;
        let sent = self.opened.sent.back().ok_or("nothing sent")?;
        let (area, _) = sent.scene.hits.first().ok_or("no button")?;
        let scaled = |v: u32, full: u32, shown: u32| v * shown / full.max(1);
        let middle = (
            scaled(area.x + area.w / 2, sent.scene.size.0, sent.size.0),
            scaled(area.y + area.h / 2, sent.scene.size.1, sent.size.1),
        );
        Ok((version, middle))
    }

    fn click(&mut self, ms: u64, click: &Click) -> Result<Option<Control>, &'static str> {
        let item = self.desk.items().first().ok_or("no widget")?;
        let script = self.desk.fingerprint(&item.widget.script);
        let now = self.at(ms);
        let control = self.opened.control(item, script, click, &self.look, now)?;
        if let Some(control) = &control {
            self.desk.press(self.id, control, now, Local::now());
        }
        Ok(control)
    }
}

const fn on((version, at): (u64, (u32, u32))) -> Click {
    Click {
        version,
        from: at,
        to: at,
    }
}

#[test]
fn a_click_presses_the_button_that_was_there() -> TestResult {
    let mut f = Fixture::new("press", TIMER)?;
    let seen = f.see(0)?;
    assert_eq!(f.click(299, &on(seen)), Err(CHANGED), "just opened");
    let pressed = f.click(300, &on(seen))?;
    let start = Control::Button {
        action: "start".to_owned(),
        arg: None,
    };
    assert_eq!(pressed, Some(start));
    // The second click of a double click was meant for Start, which is gone. Stop is not pressed.
    assert_eq!(f.click(301, &on(seen)), Err(CHANGED));
    let now = f.see(400)?;
    assert_ne!(now.0, seen.0);
    assert!(f.click(700, &on(now))?.is_some());
    // Beside the button, or down on it and up elsewhere, is no click.
    let again = f.see(800)?;
    let corner = Click {
        from: (0, 0),
        ..on(again)
    };
    assert_eq!(f.click(900, &corner), Ok(None));
    let away = Click {
        to: (0, 0),
        ..on(again)
    };
    assert_eq!(f.click(900, &away), Ok(None));
    let far = Click {
        from: (u32::MAX, u32::MAX),
        to: (u32::MAX, u32::MAX),
        version: again.0,
    };
    assert_eq!(f.click(900, &far), Ok(None));
    Ok(())
}

#[test]
fn a_script_swapped_under_the_pointer_gets_no_click() -> TestResult {
    let mut f = Fixture::new("swap", TIMER)?;
    let seen = f.see(0)?;
    let other = TIMER.replace("save(\"on\", true)", "save(\"on\", 666)");
    f.desk.store().set_script("timer", &other, Utc::now())?;
    f.desk.reload(f.at(1000))?;
    assert_eq!(f.click(1000, &on(seen)), Err(CHANGED), "not seen yet");
    let new = f.see(1100)?;
    assert_eq!(f.click(1399, &on(new)), Err(CHANGED), "hardly seen");
    assert_eq!(f.click(1400, &on(seen)), Err(CHANGED), "the old picture");
    assert!(f.click(1400, &on(new))?.is_some());
    Ok(())
}

#[test]
fn a_wide_widget_is_made_smaller_and_still_clicked_right() -> TestResult {
    let mut f = Fixture::new("wide", &format!("widget_width(480);\n{TIMER}"))?;
    let seen = f.see(0)?;
    let sent = f.opened.sent.back().ok_or("nothing sent")?;
    assert_eq!((sent.size.0, sent.scene.size.0), (LARGE.0 * 2, 960));
    assert!(f.click(300, &on(seen))?.is_some());
    Ok(())
}

#[test]
fn nothing_is_drawn_twice_and_everything_forgotten_when_the_drawer_closes() -> TestResult {
    let mut f = Fixture::new("tidy", TIMER)?;
    let first = f.see(0)?;
    assert_eq!(f.see(1000)?.0, first.0);
    let due = f.opened.due().ok_or("nothing to tidy")?;
    f.opened.tidy(due);
    assert!(f.opened.sent.is_empty() && f.opened.picture.is_none());
    assert_eq!(f.opened.due(), None);
    Ok(())
}
