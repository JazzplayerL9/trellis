//! A whole widget as it appears: the frame, its contents or its problem, and, under the
//! pointer, its name and menu.
//!
//! The frame and the name are the shell's, not the script's, so no widget can pass for a system
//! dialog: it is always a bordered card of limited size, and pointing at it always says
//! "widget" and what it is called. They appear below the contents, so nothing moves under the
//! pointer.

use egui::Color32;
use trellis_rhai_host::UiNode;

use super::scene::{Area, Control, Layout, Look, Mark, Scene, mix};
use crate::canvas::Canvas;

/// Width of a widget whose script asks for none, in logical pixels.
pub const DEFAULT_WIDTH: u32 = 260;

/// Tallest contents shown, in logical pixels; anything below is cut off.
pub const MAX_CONTENT_HEIGHT: u32 = 560;

const PADDING: u32 = 14;
const RADIUS: u32 = 14;
const FOOTER_HEIGHT: u32 = 32;
const MENU_ROW_HEIGHT: u32 = 28;

/// What a card shows inside its frame.
#[derive(Debug, Clone, PartialEq)]
pub enum Contents {
    /// The script's elements.
    Tree(UiNode),
    /// Why the script failed.
    Problem(String),
}

/// The state of the widget's menu.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Menu {
    /// Not shown.
    #[default]
    Closed,
    /// Shown.
    Open,
}

/// How a widget stands with the user.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Standing {
    /// Goes away unless it is kept.
    #[default]
    Temporary,
    /// Kept.
    Kept,
    /// Kept, and changed by the AI since.
    ChangedByAi,
}

/// Everything that decides how a widget looks, so two equal cards need no redraw.
#[derive(Debug, Clone, PartialEq)]
pub struct Card {
    /// The widget's name.
    pub title: String,
    /// What is inside.
    pub contents: Contents,
    /// Width in logical pixels.
    pub width: u32,
    /// Whether it is kept.
    pub standing: Standing,
    /// Whether it floats above windows.
    pub on_top: bool,
    /// The pointer is on it (or its menu is open).
    pub hovered: bool,
    /// Its menu.
    pub menu: Menu,
    /// The control under the pointer.
    pub hot: Option<Control>,
    /// Why the menu's last row did nothing.
    pub refusal: Option<String>,
}

impl Card {
    /// A card as it looks with the pointer elsewhere.
    #[must_use]
    pub fn at_rest(title: &str, contents: Contents, width: Option<u32>) -> Self {
        Self {
            title: title.to_owned(),
            contents,
            width: width.unwrap_or(DEFAULT_WIDTH),
            standing: Standing::Temporary,
            on_top: false,
            hovered: false,
            menu: Menu::Closed,
            hot: None,
            refusal: None,
        }
    }

    /// The logical height of the contents if it is more than a card shows, or as much of it as
    /// was laid out before that was clear.
    #[must_use]
    pub fn too_tall(&self, look: &Look) -> Option<u32> {
        let height = self.contents(look).size.1 / look.scale.max(1);
        (height > MAX_CONTENT_HEIGHT).then_some(height)
    }

    fn contents(&self, look: &Look) -> Scene {
        let inner = look.px(self.width.saturating_sub(PADDING * 2));
        let layout = Layout::new(look, self.hot.as_ref());
        match &self.contents {
            Contents::Tree(tree) => layout.node(tree, inner),
            Contents::Problem(why) => {
                let head = "This widget has a problem";
                let mut scene = layout.text(head, look.size(1.0), look.theme.urgent, inner);
                let y = scene.size.1 + look.px(6);
                let detail = layout.text(why, look.size(0.82), look.theme.muted, inner);
                let height = y + detail.size.1;
                scene.place(detail, 0, y);
                scene.size = (inner, height);
                scene
            }
        }
    }

    /// Lays the whole card out.
    #[must_use]
    pub fn compose(&self, look: &Look) -> Scene {
        let pad = look.px(PADDING);
        let width = look.px(self.width);
        let contents = self.contents(look);
        let content_h = contents.size.1.min(look.px(MAX_CONTENT_HEIGHT));
        let body_h = pad * 2 + content_h.max(look.px(8));
        let mut chrome = Scene::default();
        let mut height = body_h;
        if self.hovered || self.refusal.is_some() {
            self.footer(
                look,
                &mut chrome,
                Area {
                    x: pad,
                    y: height,
                    w: width - pad * 2,
                    h: look.px(FOOTER_HEIGHT),
                },
            );
            height += look.px(FOOTER_HEIGHT);
            if self.menu != Menu::Closed {
                height = self.menu_rows(look, &mut chrome, width, height) + look.px(6);
            }
            if let Some(why) = &self.refusal {
                let layout = Layout::new(look, None);
                let text = layout.text(why, look.size(0.82), look.theme.urgent, width - pad * 2);
                let tall = text.size.1;
                chrome.place(text, pad, height);
                height += tall + look.px(8);
            }
        }
        let mut scene = Scene {
            size: (width, height),
            ..Scene::default()
        };
        self.frame(look, &mut scene);
        scene.place(cut(contents, content_h), pad, pad);
        scene.place(chrome, 0, 0);
        scene
    }

    fn frame(&self, look: &Look, scene: &mut Scene) {
        let edge = match (&self.contents, self.hovered) {
            (Contents::Problem(_), _) => look.theme.urgent,
            (Contents::Tree(_), true) => look.theme.accent,
            (Contents::Tree(_), false) => mix(look.theme.background, look.theme.muted, 110),
        };
        let line = look.px(1);
        let (w, h) = scene.size;
        for (inset, color) in [(0, edge), (line, look.theme.background)] {
            scene.marks.push(Mark::Rounded {
                area: Area {
                    x: inset,
                    y: inset,
                    w: w.saturating_sub(inset * 2),
                    h: h.saturating_sub(inset * 2),
                },
                radius: look.px(RADIUS).saturating_sub(inset),
                color,
            });
        }
    }

    /// The name, "widget" and the menu button, in `area`.
    fn footer(&self, look: &Look, scene: &mut Scene, area: Area) {
        let layout = Layout::new(look, None);
        scene.marks.push(Mark::Rounded {
            area: Area {
                h: look.px(1),
                ..area
            },
            radius: 0,
            color: look.raised(),
        });
        let button = Area {
            x: area.x + area.w - look.px(24),
            y: area.y + look.px(4),
            w: look.px(24),
            h: area.h - look.px(8),
        };
        let kind = match self.standing {
            Standing::Temporary => "temporary widget",
            Standing::Kept => "widget",
            Standing::ChangedByAi => "changed by the AI",
        };
        let small = look.size(0.82);
        let kind_w = look.text.measure(kind, small);
        let names = Area {
            w: area.w.saturating_sub(button.w + look.px(6)),
            ..area
        };
        let title = Area {
            w: names.w.saturating_sub(kind_w + look.px(8)),
            ..names
        };
        scene
            .marks
            .push(layout.line(&self.title, small, look.theme.foreground, title, 0));
        scene
            .marks
            .push(layout.line(kind, small, look.theme.muted, names, 2));
        if self.menu != Menu::Closed || self.hot == Some(Control::Menu) {
            scene.marks.push(Mark::Rounded {
                area: button,
                radius: look.px(6),
                color: look.raised(),
            });
        }
        let y = f64::from(button.y) + f64::from(button.h) / 2.0;
        let middle = f64::from(button.x) + f64::from(button.w) / 2.0;
        for step in [-1.0, 0.0, 1.0] {
            let dot = (f64::from(look.px(5)).mul_add(step, middle), y);
            scene.marks.push(Mark::Line {
                points: vec![dot, dot],
                width: f64::from(look.px(3)),
                color: look.theme.foreground,
            });
        }
        scene.hits.push((button, Control::Menu));
    }

    /// The menu from `top` down; returns where it ends.
    fn menu_rows(&self, look: &Look, scene: &mut Scene, width: u32, top: u32) -> u32 {
        let foreground = look.theme.foreground;
        let mut rows: Vec<(&str, Control, Color32)> = Vec::new();
        match self.standing {
            Standing::Temporary => {
                rows.push(("Keep in my tools", Control::Keep, look.theme.accent));
                rows.push(("Tools only", Control::ToolsOnly, foreground));
            }
            Standing::Kept => {}
            Standing::ChangedByAi => {
                rows.push(("Keep the AI's change", Control::Keep, look.theme.accent));
                rows.push(("Undo the AI's change", Control::UndoAi, foreground));
            }
        }
        let float = if self.on_top {
            "Put behind windows"
        } else {
            "Float above windows"
        };
        rows.push((float, Control::Float(!self.on_top), foreground));
        let close = match self.standing {
            // It stays in the tools. Deleting it is a matter for the drawer.
            Standing::Kept | Standing::ChangedByAi => "Take off screen",
            Standing::Temporary => "Close",
        };
        rows.push((close, Control::Close, foreground));
        let layout = Layout::new(look, None);
        let mut y = top;
        for (label, control, color) in rows {
            let area = Area {
                x: look.px(6),
                y,
                w: width - look.px(12),
                h: look.px(MENU_ROW_HEIGHT),
            };
            if self.hot.as_ref() == Some(&control) {
                scene.marks.push(Mark::Rounded {
                    area,
                    radius: look.px(8),
                    color: look.raised(),
                });
            }
            let text = Area {
                x: look.px(PADDING),
                w: width - look.px(PADDING * 2),
                ..area
            };
            scene
                .marks
                .push(layout.line(label, look.size(0.92), color, text, 0));
            scene.hits.push((area, control));
            y += area.h;
        }
        y
    }

    /// Draws the card into a buffer of the scene's size. Everything outside its rounded frame
    /// is transparent.
    pub fn paint(scene: &Scene, look: &Look, pixels: &mut [u8]) {
        pixels.fill(0);
        let mut canvas = Canvas::new(pixels, scene.size.0, scene.size.1);
        scene.draw(&mut canvas, look);
    }
}

/// `scene` without what starts below `height`, so long contents never reach the footer.
fn cut(mut scene: Scene, height: u32) -> Scene {
    if scene.size.1 <= height {
        return scene;
    }
    scene.marks.retain(|mark| mark.bottom() <= height);
    scene
        .hits
        .retain(|(area, _)| area.y.saturating_add(area.h) <= height);
    scene.size.1 = height;
    scene
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text::TextRenderer;
    use crate::theme::ResolvedTheme;
    use std::sync::Arc;
    use trellis_rhai_host::BadgeTone;

    fn look(scale: u32) -> Look {
        Look {
            text: Arc::new(TextRenderer::pixel_fallback()),
            theme: ResolvedTheme::from_config(&trellis_proto::config::ThemeConfig::default()),
            scale,
        }
    }

    fn label(text: &str) -> UiNode {
        UiNode::Label {
            text: text.to_owned(),
            tone: BadgeTone::Neutral,
        }
    }

    fn card(tree: UiNode) -> Card {
        Card::at_rest("Clock", Contents::Tree(tree), None)
    }

    fn pixels(card: &Card, look: &Look) -> (Scene, Vec<u8>) {
        let scene = card.compose(look);
        let len = usize::try_from(scene.size.0 * scene.size.1 * 4).unwrap_or(0);
        let mut out = vec![0x55; len];
        Card::paint(&scene, look, &mut out);
        (scene, out)
    }

    fn texts(scene: &Scene) -> Vec<&str> {
        scene
            .marks
            .iter()
            .filter_map(|m| match m {
                Mark::Text { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn the_frame_is_drawn_and_the_corners_are_clear() {
        for scale in [1, 2, 3] {
            let look = look(scale);
            let (scene, mut out) = pixels(&card(label("hi")), &look);
            let (w, h) = scene.size;
            assert_eq!(w, DEFAULT_WIDTH * scale);
            let canvas = Canvas::new(&mut out, w, h);
            let bg = look.theme.background;
            assert_eq!(canvas.pixel(0, 0), Some([0; 4]));
            assert_eq!(canvas.pixel(w - 1, h - 1), Some([0; 4]));
            assert_eq!(
                canvas.pixel(w / 2, 3 * scale),
                Some([bg.b(), bg.g(), bg.r(), 255])
            );
            assert_ne!(canvas.pixel(w / 2, 0), canvas.pixel(w / 2, 3 * scale));
        }
    }

    #[test]
    fn pointing_at_it_names_it_without_moving_the_contents() {
        let look = look(1);
        let resting = card(label("hi"));
        let hovered = Card {
            hovered: true,
            ..resting.clone()
        };
        let (before, after) = (resting.compose(&look), hovered.compose(&look));
        assert!(!texts(&before).contains(&"Clock"));
        assert!(texts(&after).contains(&"Clock"));
        assert!(texts(&after).contains(&"temporary widget"));
        assert!(after.size.1 > before.size.1);
        let at = |s: &Scene| {
            s.marks
                .iter()
                .find(|m| matches!(m, Mark::Text { text, .. } if text == "hi"))
                .cloned()
        };
        assert_eq!(at(&before), at(&after));
        // A script cannot take the name's place away or draw over it.
        let tall = UiNode::Column {
            children: vec![label("x"); 200],
        };
        let scene = Card {
            hovered: true,
            ..card(tall)
        }
        .compose(&look);
        assert!(texts(&scene).contains(&"Clock"));
        assert!(scene.size.1 <= MAX_CONTENT_HEIGHT + PADDING * 2 + FOOTER_HEIGHT);
    }

    #[test]
    fn the_menu_offers_what_applies_and_every_row_answers() {
        let look = look(2);
        let open = Card {
            hovered: true,
            menu: Menu::Open,
            ..card(label("hi"))
        };
        let controls = |card: &Card| -> Vec<Control> {
            let scene = card.compose(&look);
            for (area, control) in &scene.hits {
                let middle = (
                    f64::from(area.x + area.w / 2),
                    f64::from(area.y + area.h / 2),
                );
                assert_eq!(scene.control_at(middle), Some(control));
                assert!(area.y + area.h <= scene.size.1);
            }
            scene.hits.into_iter().map(|(_, c)| c).collect()
        };
        assert_eq!(
            controls(&open),
            [
                Control::Menu,
                Control::Keep,
                Control::ToolsOnly,
                Control::Float(true),
                Control::Close
            ]
        );
        let kept = Card {
            standing: Standing::Kept,
            on_top: true,
            ..open
        };
        assert_eq!(
            controls(&kept),
            [Control::Menu, Control::Float(false), Control::Close]
        );
        let changed = Card {
            standing: Standing::ChangedByAi,
            ..kept
        };
        assert_eq!(
            controls(&changed).get(1..3),
            Some(&[Control::Keep, Control::UndoAi][..])
        );
        assert_eq!(controls(&card(label("hi"))), []);
    }

    #[test]
    fn rows_share_wrap_and_stay_inside() {
        let look = look(1);
        let button = |label: &str| UiNode::Button {
            label: label.to_owned(),
            action: label.to_owned(),
            arg: None,
        };
        let row = |children| card(UiNode::Row { children }).compose(&look);
        let scene = row(vec![button("a"), button("b")]);
        let areas: Vec<Area> = scene.hits.iter().map(|(a, _)| *a).collect();
        let [a, b] = areas.as_slice() else {
            return assert_eq!(areas.len(), 2);
        };
        assert!(b.x > a.x + a.w && a.y == b.y);
        let many = row((0..8).map(|n| button(&format!("button {n}"))).collect());
        let right = DEFAULT_WIDTH - PADDING;
        assert_eq!(many.hits.len(), 8);
        assert!(many.size.1 > scene.size.1);
        assert!(many.hits.iter().all(|(a, _)| a.x + a.w <= right));
        let huge = row(vec![button(&"wide ".repeat(100)), label(&"y".repeat(500))]);
        assert!(huge.hits.iter().all(|(a, _)| a.x + a.w <= right));
        for mark in &huge.marks {
            if let Mark::Text { x, text, size, .. } = mark {
                assert!(x + look.text.measure(text, *size) <= right, "{text}");
            }
        }
    }

    #[test]
    fn odd_trees_never_panic() {
        let look = look(4);
        let ring = UiNode::Ring {
            fraction: 1.0,
            text: "\u{1b}[31m\u{202e}x".to_owned(),
            label: String::new(),
            tone: BadgeTone::Danger,
        };
        let mut nested = ring;
        for _ in 0..14 {
            nested = UiNode::Row {
                children: vec![nested.clone(), UiNode::Separator],
            };
        }
        let spark = |values: Vec<f64>| UiNode::Sparkline {
            label: String::new(),
            values,
        };
        for tree in [
            nested,
            UiNode::Column { children: vec![] },
            UiNode::Row { children: vec![] },
            label(""),
            spark(vec![]),
            spark(vec![0.0, 0.0]),
            spark(vec![f64::MAX, f64::MIN]),
            spark(vec![5.0; 128]),
        ] {
            let mut card = card(tree);
            card.width = 120;
            pixels(&card, &look);
        }
        let long = Card::at_rest("T", Contents::Problem("why ".repeat(2000)), None);
        assert!(long.too_tall(&look).is_none());
        pixels(&long, &look);
    }

    /// The look with a real font, whose shaping is what costs time.
    fn outline() -> Result<Look, Box<dyn std::error::Error>> {
        let font = std::fs::read(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fonts/NotoSans-TestSubset.ttf"
        ))?;
        let faces = vec![(Arc::from(font), 0, "test".to_owned())];
        Ok(Look {
            text: Arc::new(TextRenderer::from_font_data(faces)?),
            ..look(1)
        })
    }

    /// Bytes shaped while `work` runs.
    fn shaped(work: impl FnOnce()) -> usize {
        let before = crate::text::SHAPED.get();
        work();
        crate::text::SHAPED.get() - before
    }

    fn lines(scene: &Scene) -> Vec<&str> {
        let marks = scene.marks.iter();
        marks
            .filter_map(|mark| match mark {
                Mark::Text { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn wrapping_shapes_a_text_once_however_long_its_words_are()
    -> Result<(), Box<dyn std::error::Error>> {
        let look = outline()?;
        let layout = Layout::new(&look, None);
        for text in ["n".repeat(512), "no ".repeat(170), "n\n".repeat(256)] {
            let cost = shaped(|| {
                let scene = layout.node(&label(&text), 200);
                assert_eq!(lines(&scene).len(), 12, "cut, with an ellipsis");
            });
            // Once in full, and a search for where the last line's ellipsis goes.
            assert!(cost > 0 && cost < 1500, "{cost} bytes shaped");
        }

        let text = "one two nnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnn three  four\nfive";
        let scene = layout.node(&label(text), 120);
        let lines = lines(&scene);
        for line in &lines {
            assert!(look.text.measure(line, look.size(1.0)) <= 121, "{line}");
            assert_eq!(line.trim(), *line);
        }
        assert_eq!(lines.first(), Some(&"one two"));
        assert_eq!(lines.last(), Some(&"five"));
        let kept: String = lines.concat().split_whitespace().collect();
        let all: String = text.split_whitespace().collect();
        assert_eq!(kept, all, "nothing is lost");
        Ok(())
    }

    #[test]
    fn layout_stops_where_the_card_ends() {
        let look = look(1);
        let children = vec![label("some words"); 200];
        let wide = vec![label(&"n".repeat(60)); 200];
        for tree in [UiNode::Column { children }, UiNode::Row { children: wide }] {
            let scene = Layout::new(&look, None).node(&tree, 200);
            let shown = lines(&scene).len();
            assert!((10..150).contains(&shown), "{shown} lines laid out");
            assert!(card(tree).too_tall(&look).is_some());
        }
    }

    #[test]
    fn a_refusal_is_shown_below_the_contents() {
        let look = look(1);
        let mut card = card(label("hello"));
        card.hovered = true;
        let (plain, _) = pixels(&card, &look);
        card.refusal = Some("It changed a moment ago; look at it, then keep it".to_owned());
        let (told, _) = pixels(&card, &look);
        assert!(told.size.1 > plain.size.1);
        assert_eq!(told.size.0, plain.size.0);
    }
}
