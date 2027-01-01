//! What a widget's surface shows, brought up to date by painting only what changed.
//!
//! A clock used to paint its whole card every second and to report all of it as changed, so the
//! compositor copied and uploaded all of it too. A [`Picture`] keeps the marks and the pixels
//! of the last time, compares the marks, and paints anew only where they differ.
//!
//! # Invariant
//! After [`Picture::update`] the pixels are exactly those of the whole scene painted at once.
//! Every mark is cut off at its own bounds when drawn ([`Scene::draw`]), so nothing can be left
//! behind outside the places that are compared.
//!
//! # Research (Rule #5)
//! **wlroots** (`types/scene/wlr_scene.c`, `scene_node_update`, MIT): what changes damages the
//! place it had and the place it has, and a node that stays as it was damages nothing. No code
//! was copied.

use super::scene::{Area, Look, Scene};

/// Most places painted one by one. With more, one around all of them is.
const MOST_PLACES: usize = 8;

/// See the module docs.
#[derive(Debug, Default)]
pub struct Picture {
    scene: Scene,
    /// Empty while nothing is painted that could be built on.
    pixels: Vec<u8>,
    /// The version of the look it was painted with.
    look_version: u64,
}

impl Picture {
    /// A picture of `scene` that is still to be painted.
    #[must_use]
    pub fn unpainted(scene: Scene) -> Self {
        Self {
            scene,
            ..Self::default()
        }
    }

    /// What it shows.
    #[must_use]
    pub const fn scene(&self) -> &Scene {
        &self.scene
    }

    /// Its pixels, premultiplied `Argb8888`.
    #[must_use]
    pub fn pixels(&self) -> &[u8] {
        &self.pixels
    }

    /// Makes it show `scene` and returns the places that were painted: none if it looks as
    /// before. `look_version` changes whenever `look` does.
    pub fn update(&mut self, scene: Scene, look: &Look, look_version: u64) -> Vec<Area> {
        let len = usize::try_from(u64::from(scene.size.0) * u64::from(scene.size.1) * 4);
        let len = len.unwrap_or(0);
        let builds_on = self.pixels.len() == len
            && self.scene.size == scene.size
            && self.look_version == look_version;
        let places = if builds_on {
            merged(scene.changes(&self.scene))
        } else {
            self.pixels = vec![0; len];
            vec![scene.whole()]
        };
        for place in &places {
            scene.paint_in(*place, look, &mut self.pixels);
        }
        self.scene = scene;
        self.look_version = look_version;
        places
    }

    /// Paints everything the next time: what was painted did not reach the screen.
    pub fn forget(&mut self) {
        self.pixels = Vec::new();
    }
}

/// `places` with those that overlap made one, and all of them if they are too many.
fn merged(places: Vec<Area>) -> Vec<Area> {
    let mut out: Vec<Area> = Vec::new();
    for mut place in places {
        // What it grows over may overlap others in turn.
        while let Some(at) = out.iter().position(|other| other.overlaps(&place)) {
            place = place.around(&out.swap_remove(at));
        }
        out.push(place);
    }
    if out.len() > MOST_PLACES {
        out = out
            .into_iter()
            .reduce(|a, b| a.around(&b))
            .into_iter()
            .collect();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::super::card::{Card, Contents, Menu};
    use super::*;
    use crate::text::TextRenderer;
    use crate::theme::ResolvedTheme;
    use serde_json::json;
    use std::sync::Arc;
    use trellis_rhai_host::UiNode;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn looks() -> Result<Vec<Look>, Box<dyn std::error::Error>> {
        let theme = ResolvedTheme::from_config(&trellis_proto::config::ThemeConfig::default());
        let font = std::fs::read(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fonts/NotoSans-TestSubset.ttf"
        ))?;
        let outline = Arc::new(TextRenderer::from_font_data(vec![(
            font.into(),
            0,
            "test".to_owned(),
        )])?);
        let pixel = Arc::new(TextRenderer::pixel_fallback());
        Ok([(pixel, 1), (outline.clone(), 1), (outline, 2)]
            .map(|(text, scale)| Look { text, theme, scale })
            .into())
    }

    /// A widget with every kind of mark, at step `i`.
    fn busy(i: u32) -> Result<Card, serde_json::Error> {
        let share = f64::from(i % 7) / 7.0;
        let values: Vec<f64> = (0..20).map(|n| f64::from((n * 7 + i) % 11)).collect();
        let tree: UiNode = serde_json::from_value(json!({ "kind": "column", "children": [
            { "kind": "heading", "text": format!("12:{:02}", i * 7 % 60) },
            { "kind": "label", "text": "gjpqy \u{c5}\u{c9} always the same", "tone": "muted" },
            { "kind": "row", "children": [
                { "kind": "ring", "fraction": share, "text": format!("{i} %"), "label": "cpu", "tone": "accent" },
                { "kind": "metric", "label": "Load", "value": format!("{}", i * 13 % 1000), "unit": "W" },
            ]},
            { "kind": "progress_bar", "label": "disk", "fraction": 0.4, "tone": "neutral" },
            { "kind": "sparkline", "label": "net", "values": values },
        ]}))?;
        let mut card = Card::at_rest("Busy", Contents::Tree(tree), None);
        card.hovered = i % 5 == 3;
        card.menu = if i % 10 == 8 {
            Menu::Open
        } else {
            Menu::Closed
        };
        Ok(card)
    }

    #[test]
    fn piece_by_piece_looks_exactly_as_painted_at_once() -> TestResult {
        for look in looks()? {
            let mut picture = Picture::default();
            for i in 0..40 {
                let scene = busy(i)?.compose(&look);
                let mut whole = vec![0x55; picture_len(&scene)];
                Card::paint(&scene, &look, &mut whole);
                picture.update(scene, &look, 1);
                assert!(picture.pixels() == whole, "step {i} at {}", look.scale);
            }
        }
        Ok(())
    }

    /// How long the steps of showing a widget with two full charts take.
    #[test]
    #[ignore = "a measurement, not a check"]
    #[allow(clippy::print_stdout)]
    fn what_a_widget_with_charts_costs() -> TestResult {
        let card = |i: u32| -> Result<Card, serde_json::Error> {
            let values =
                |by: u32| -> Vec<f64> { (0..60).map(|n| f64::from((n + i) * by % 37)).collect() };
            let ring = |n: u32| {
                json!({ "kind": "ring", "fraction": f64::from((i + n) % 9) / 9.0,
                                        "text": format!("{}%", i + n), "label": "CPU" })
            };
            let tree = json!({ "kind": "column", "children": [
                { "kind": "heading", "text": "System" },
                { "kind": "row", "children": [ring(1), ring(3), ring(5)] },
                { "kind": "sparkline", "label": "CPU use", "values": values(11) },
                { "kind": "sparkline", "label": "Temperature", "values": values(17) },
                { "kind": "label", "text": "RAM 9.1 of 15.3 GiB, 6.2 free", "tone": "muted" },
            ]});
            let tree = Contents::Tree(serde_json::from_value(tree)?);
            Ok(Card::at_rest("System", tree, Some(320)))
        };
        let times: u32 = 100;
        for look in looks()? {
            let mut picture = Picture::default();
            let (mut compose, mut paint) = (std::time::Duration::ZERO, std::time::Duration::ZERO);
            for i in 0..times {
                let card = card(i)?;
                let start = std::time::Instant::now();
                let scene = card.compose(&look);
                compose += start.elapsed();
                let start = std::time::Instant::now();
                picture.update(scene, &look, 1);
                paint += start.elapsed();
            }
            println!("compose {:?}, paint {:?}", compose / times, paint / times);
        }
        Ok(())
    }

    fn picture_len(scene: &Scene) -> usize {
        usize::try_from(scene.size.0 * scene.size.1 * 4).unwrap_or(0)
    }

    #[test]
    fn only_what_changed_is_painted() -> TestResult {
        let clock = |time: &str| -> Result<Card, serde_json::Error> {
            let tree = json!({ "kind": "column", "children": [
                { "kind": "heading", "text": time },
                { "kind": "label", "text": "Thursday", "tone": "muted" },
                { "kind": "sparkline", "label": "", "values": [1.0, 4.0, 2.0] },
            ]});
            Ok(Card::at_rest(
                "Clock",
                Contents::Tree(serde_json::from_value(tree)?),
                None,
            ))
        };
        for look in looks()? {
            let mut picture = Picture::default();
            let scene = clock("12:00")?.compose(&look);
            let all = scene.whole();
            assert_eq!(picture.update(scene.clone(), &look, 1), [all]);
            assert_eq!(picture.update(scene.clone(), &look, 1), [], "the same");
            let places = picture.update(clock("12:01")?.compose(&look), &look, 1);
            let painted: u32 = places.iter().map(|p| p.w * p.h).sum();
            assert!(
                painted > 0 && painted * 2 < all.w * all.h,
                "{places:?} of {all:?}"
            );
            let again = picture.update(scene.clone(), &look, 2);
            assert_eq!(again, [all], "another look");
            picture.forget();
            assert_eq!(picture.update(scene, &look, 2), [all], "after a failure");
        }
        Ok(())
    }

    #[test]
    fn overlapping_places_become_one_and_many_do_too() {
        let at = |x, y, w, h| Area { x, y, w, h };
        let apart = vec![at(0, 0, 5, 5), at(5, 0, 5, 5)];
        assert_eq!(merged(apart.clone()), apart, "touching is not overlapping");
        let chain = vec![at(0, 0, 4, 4), at(6, 0, 4, 4), at(3, 1, 4, 1)];
        assert_eq!(merged(chain), [at(0, 0, 10, 4)]);
        let many = (0..9).map(|i| at(i * 10, i, 5, 1)).collect();
        assert_eq!(merged(many), [at(0, 0, 85, 9)]);
        assert_eq!(merged(Vec::new()), []);
    }
}
