//! When floating widgets step aside: while a window covers the whole screen they are on.
//!
//! Which window that is only follows from its size and state, never from its name or title. A
//! video that enters and leaves full screen quickly must not make widgets flicker, so they leave
//! after [`LEAVE_AFTER`] and come back after [`RETURN_AFTER`] of the same.
//!
//! The widget process only ever takes down surfaces of its own, each of which is a widget. So
//! nothing else on the screen has to be known here, or excepted.

use std::time::{Duration, Instant};

use trellis_proto::{OutputState, Rect, ShowDesktop, WindowSummary, WmState};

/// How long the screen must be covered before they leave.
pub const LEAVE_AFTER: Duration = Duration::from_millis(200);

/// How long it must be free again before they return.
pub const RETURN_AFTER: Duration = Duration::from_millis(700);

/// Whether a window on view covers the whole output `name`.
///
/// Either it says it is fullscreen, or it is a floating window at least as large as the output,
/// as games make them. A tiled one is not meant: where there is no bar, every single window is as
/// large as the screen.
///
/// None does while the output shows its desktop instead of its windows.
#[must_use]
pub fn is_covered(wm: &WmState, name: &str) -> bool {
    output_named(wm, name)
        .is_some_and(|output| wm.windows.iter().any(|window| covers(window, output)))
}

/// How far the output `name` is showing its desktop instead of its windows (`Super+Ctrl+D`).
#[must_use]
pub fn desktop_shown(wm: &WmState, name: &str) -> ShowDesktop {
    output_named(wm, name).map_or(ShowDesktop::Off, |output| output.show_desktop)
}

fn output_named<'a>(wm: &'a WmState, name: &str) -> Option<&'a OutputState> {
    // A lone output is the one the widgets are on, whatever it is called.
    match wm.outputs.as_slice() {
        [only] => Some(only),
        several => several.iter().find(|o| o.name == name),
    }
}

fn covers(window: &WindowSummary, output: &OutputState) -> bool {
    let on_view = window.output == output.name && window.tag_mask & output.window_tags() != 0;
    let state = (window.fullscreen, window.floating);
    on_view && fills(window.geometry, state, output.geometry)
}

/// Whether a window at `window` that is `fullscreen` or `floating` takes up all of `screen`.
/// This alone decides what counts as covering the screen.
fn fills(window: Rect, (fullscreen, floating): (bool, bool), screen: Rect) -> bool {
    let end = |at: i32, size: u32| i64::from(at) + i64::from(size);
    let all_of_it = window.x <= screen.x
        && window.y <= screen.y
        && end(window.x, window.width) >= end(screen.x, screen.width)
        && end(window.y, window.height) >= end(screen.y, screen.height);
    fullscreen || (floating && all_of_it)
}

/// Whether they are aside, following [`is_covered`] with patience.
#[derive(Debug, Default)]
pub struct Aside {
    aside: bool,
    /// Since when it has been the other way round.
    other_since: Option<Instant>,
}

impl Aside {
    const fn patience(&self) -> Duration {
        if self.aside {
            RETURN_AFTER
        } else {
            LEAVE_AFTER
        }
    }

    /// Takes what is so at `now`; returns whether they are to be aside.
    pub fn update(&mut self, covered: bool, now: Instant) -> bool {
        if covered == self.aside {
            self.other_since = None;
            return self.aside;
        }
        let since = *self.other_since.get_or_insert(now);
        if now.saturating_duration_since(since) >= self.patience() {
            self.aside = covered;
            self.other_since = None;
        }
        self.aside
    }

    /// The windows are out of view at the user's wish: nothing to make way for, and no reason
    /// to wait and see whether that lasts.
    pub const fn stand_down(&mut self) {
        self.aside = false;
        self.other_since = None;
    }

    /// When [`Self::update`] may turn without anything else happening.
    #[must_use]
    pub fn due(&self) -> Option<Instant> {
        self.other_since.map(|since| since + self.patience())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn window(change: &serde_json::Value) -> Result<WindowSummary, serde_json::Error> {
        let mut window = json!({
            "id": 1, "app_id": "", "title": "", "output": "default", "tag_mask": 1,
            "floating": true, "fullscreen": false, "urgent": false, "pid": null,
            "geometry": { "x": 0, "y": 0, "width": 1920, "height": 1080 },
        });
        if let (Some(window), Some(change)) = (window.as_object_mut(), change.as_object()) {
            window.extend(change.clone());
        }
        serde_json::from_value(window)
    }

    #[test]
    fn only_a_window_on_view_over_the_whole_screen_counts() -> TestResult {
        let size = |w: u32, h: u32| json!({ "x": 0, "y": 0, "width": w, "height": h });
        for (change, covered) in [
            (json!({}), true),
            (json!({ "floating": false }), false),
            (json!({ "floating": false, "fullscreen": true }), true),
            (json!({ "geometry": size(1920, 1052) }), false),
            (json!({ "geometry": size(4000, 3000) }), true),
            (json!({ "tag_mask": 2 }), false),
            (json!({ "tag_mask": 3 }), true),
            (json!({ "output": "HDMI-A-1", "fullscreen": true }), false),
        ] {
            let wm = WmState {
                outputs: vec![OutputState::default()],
                windows: vec![window(&change)?],
                ..WmState::default()
            };
            assert_eq!(is_covered(&wm, "eDP-1"), covered, "{change}");
        }
        // With two, only the one the widgets are on.
        let other = OutputState {
            name: "HDMI-A-1".to_owned(),
            ..OutputState::default()
        };
        let wm = WmState {
            outputs: vec![OutputState::default(), other],
            windows: vec![window(&json!({ "output": "HDMI-A-1" }))?],
            ..WmState::default()
        };
        assert!(is_covered(&wm, "HDMI-A-1") && !is_covered(&wm, "default"));
        assert!(!is_covered(&wm, "gone"));
        Ok(())
    }

    #[test]
    fn nothing_covers_an_output_that_shows_its_desktop() -> TestResult {
        let showing = |step| OutputState {
            name: "HDMI-A-1".to_owned(),
            show_desktop: step,
            ..OutputState::default()
        };
        for step in [ShowDesktop::Widgets, ShowDesktop::Wallpaper] {
            let wm = WmState {
                outputs: vec![showing(step)],
                windows: vec![window(
                    &json!({ "output": "HDMI-A-1", "fullscreen": true }),
                )?],
                ..WmState::default()
            };
            assert!(!is_covered(&wm, "HDMI-A-1"), "{step:?}");
            // A lone output is the widgets' one under any name.
            assert_eq!(desktop_shown(&wm, "eDP-1"), step);
        }
        let wm = WmState {
            outputs: vec![showing(ShowDesktop::Off)],
            windows: vec![window(
                &json!({ "output": "HDMI-A-1", "fullscreen": true }),
            )?],
            ..WmState::default()
        };
        assert!(is_covered(&wm, "HDMI-A-1"));
        // With two outputs, each answers for itself; one that is gone shows nothing special.
        let wm = WmState {
            outputs: vec![OutputState::default(), showing(ShowDesktop::Wallpaper)],
            windows: vec![window(&json!({}))?],
            ..WmState::default()
        };
        assert_eq!(desktop_shown(&wm, "HDMI-A-1"), ShowDesktop::Wallpaper);
        assert_eq!(desktop_shown(&wm, "default"), ShowDesktop::Off);
        assert_eq!(desktop_shown(&wm, "gone"), ShowDesktop::Off);
        assert!(is_covered(&wm, "default"));
        assert_eq!(
            desktop_shown(&WmState::default(), "default"),
            ShowDesktop::Off
        );
        Ok(())
    }

    #[test]
    fn standing_down_is_at_once_and_waits_for_nothing() {
        let start = Instant::now();
        let ms = |n| start + Duration::from_millis(n);
        let mut aside = Aside::default();
        assert!(!aside.update(true, ms(0)));
        assert!(aside.update(true, ms(200)));
        // Halfway back when the user asks for the desktop.
        assert!(aside.update(false, ms(300)));
        aside.stand_down();
        assert_eq!(aside.due(), None);
        assert!(!aside.update(false, ms(301)));
        // The window is back: they leave after the usual patience, counted from then.
        assert!(!aside.update(true, ms(400)));
        assert!(!aside.update(true, ms(599)));
        assert!(aside.update(true, ms(600)));
    }

    #[test]
    fn short_changes_move_nothing() {
        let start = Instant::now();
        let ms = |n| start + Duration::from_millis(n);
        let mut aside = Aside::default();
        assert!(!aside.update(true, ms(0)));
        assert_eq!(aside.due(), Some(ms(200)));
        assert!(!aside.update(false, ms(199)), "a flash");
        assert_eq!(aside.due(), None);
        assert!(!aside.update(true, ms(300)));
        assert!(!aside.update(true, ms(499)));
        assert!(aside.update(true, ms(500)));
        // Left and entered again: they stay away throughout.
        assert!(aside.update(false, ms(1000)));
        assert!(aside.update(true, ms(1600)));
        assert!(aside.update(false, ms(2000)));
        assert!(aside.update(false, ms(2699)));
        assert!(!aside.update(false, ms(2700)));
    }
}
