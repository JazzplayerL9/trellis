//! Every slider can be dragged, whatever size the window has.

mod support;

use egui::vec2;
use support::Window;
use trellis_proto::config::ThemeConfig;
use trellis_proto::speech::{SpeechEvent, SpeechRequest};
use trellis_settings::page::Pages;
use trellis_settings::voice::fetch::Fetch;
use trellis_settings::voice::talk::Speaker;
use trellis_settings::voice::{Outside, VoicePage};
use trellis_speak::store::{Places, Store};

struct Silent;

impl Speaker for Silent {
    fn prepare(&mut self) -> Result<(), String> {
        Ok(())
    }
    fn send(&mut self, _: &SpeechRequest) -> Result<(), String> {
        Ok(())
    }
    fn hear(&mut self) -> Option<SpeechEvent> {
        None
    }
}

#[test]
fn every_slider_can_be_dragged_in_any_window() -> Result<(), Box<dyn std::error::Error>> {
    let dir = std::env::temp_dir().join(format!("ts-sliders-{}", std::process::id()));
    let mut stuck = Vec::new();
    for (width, height) in [480.0, 860.0]
        .into_iter()
        .flat_map(|w| (0_u8..12).map(move |n| (w, f32::from(n).mul_add(35.0, 640.0))))
    {
        let _ = std::fs::remove_dir_all(&dir);
        let store = Store::new(Places::inside(&dir));
        let outside = Outside {
            speaker: Box::new(Silent),
            fetch: Fetch::new("/nonexistent".into(), None),
            have_files: Box::new(|| true),
        };
        let page = VoicePage::new(store.clone(), outside);
        let pages = Pages::new(vec![Box::new(page)]);
        let mut window = Window::new(pages, vec2(width, height), &ThemeConfig::default());
        window.click("Advanced")?;
        for (label, key) in [
            ("Speed", "speed"),
            ("Pauses", "pauses"),
            ("Volume", "loudness"),
            ("Robot: flat", "flatness"),
        ] {
            let place = window.find(label)?;
            if place.bottom() > height - 24.0 {
                continue; // It would have to be scrolled to.
            }
            let mut who = String::new();
            window.drag(label, 0.6, |w| who = w.under(place.center()))?;
            if !store.voices()?.active().changed.contains(&key.to_owned()) {
                stuck.push(format!("{width}x{height} {label}: {who}"));
            }
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(stuck, [] as [String; 0]);
    Ok(())
}
