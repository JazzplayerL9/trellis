//! That controls are where they are drawn, stay out of the pictures, and that nothing is lost
//! or overlaps at any size.

use std::sync::Arc;
use std::time::Instant;

use super::super::wire::{Missed, Reply};
use super::*;
use crate::text::{TextError, test_renderer};
use crate::theme::ResolvedTheme;

const W: u32 = 440;

struct Rig {
    look: Look,
    model: Model,
    view: View,
    pixels: Vec<u8>,
    size: (u32, u32),
}

/// A picture that is all one glaring colour.
fn glaring(id: i64, scale: u32) -> Picture {
    let size = (PREVIEW.0 * scale, PREVIEW.1 * scale);
    let count = usize::try_from(size.0 * size.1).unwrap_or(0);
    Picture {
        id,
        version: 1,
        size,
        pixels: [255, 0, 255, 255].repeat(count),
    }
}

impl Rig {
    fn new(tools: usize, scale: u32, height: u32) -> Result<Self, TextError> {
        let look = Look {
            text: Arc::new(test_renderer()?),
            theme: ResolvedTheme::from_config(&trellis_proto::config::ThemeConfig::default()),
            scale,
        };
        let long = "A very long name that goes on and on and on";
        let tools_count = tools;
        let tools = (1..=tools)
            .map(|n| Tool {
                id: i64::try_from(n).unwrap_or(0),
                title: if n % 2 == 0 { long } else { "Tea" }.to_owned(),
                about: long.repeat(6),
                kept: n % 3 != 0,
                on_screen: n % 3 != 1,
                changed_by_ai: n % 4 == 2,
                hours_left: (n % 3 == 0).then_some(5),
                ..Tool::default()
            })
            .collect::<Vec<_>>();
        let mut model = Model::default();
        model.set_gate(Gate::Open);
        model.take(
            Reply {
                state: State::Ready,
                pictures: tools.iter().map(|t| glaring(t.id, scale)).collect(),
                tools,
                closed: vec![Closed {
                    id: 99,
                    title: long.to_owned(),
                    when: "5 min ago".to_owned(),
                    was_kept: true,
                }],
                ready: vec![Ready {
                    id: 1,
                    title: "Focus".to_owned(),
                    about: long.to_owned(),
                }],
                deleted: vec![Closed {
                    id: 98,
                    title: long.to_owned(),
                    when: "tomorrow, 2:05 PM".to_owned(),
                    was_kept: true,
                }],
                hidden: tools_count % 2 == 0,
                undo: Some(long.repeat(5)),
                ..Reply::default()
            },
            Instant::now(),
        );
        let size = (W * scale, height * scale);
        let mut rig = Self {
            look,
            model,
            view: View {
                focused: true,
                ..View::default()
            },
            pixels: vec![0; usize::try_from(size.0 * size.1 * 4).unwrap_or(0)],
            size,
        };
        rig.draw(None);
        Ok(rig)
    }

    fn draw(&mut self, reveal: Option<Target>) {
        render(
            &mut self.pixels,
            self.size,
            &self.look,
            &self.model,
            &mut self.view,
            reveal,
        );
    }

    fn pixel(&mut self, x: u32, y: u32) -> Option<[u8; 4]> {
        Canvas::new(&mut self.pixels, self.size.0, self.size.1).pixel(x, y)
    }
}

fn apart(a: Area, b: Area) -> bool {
    a.x + a.w <= b.x || b.x + b.w <= a.x || a.y + a.h <= b.y || b.y + b.h <= a.y
}

fn middle(area: Area) -> (f64, f64) {
    (
        f64::from(area.x) + f64::from(area.w) / 2.0,
        f64::from(area.y) + f64::from(area.h) / 2.0,
    )
}

/// The heart of the matter: a script's pixels never lie under a control, and a click on them
/// does nothing.
#[test]
fn nothing_in_a_picture_can_be_clicked_at_any_scroll_position() -> Result<(), TextError> {
    for scale in [1, 2] {
        let mut rig = Rig::new(7, scale, 700)?;
        let mut pictures = 0;
        for _ in 0..60 {
            for (well, _) in rig.view.wells().to_vec() {
                pictures += 1;
                assert_eq!(rig.view.target_at(middle(well)), None);
                for (hit, target) in rig.view.hits() {
                    assert!(apart(well, *hit), "{target:?} over a picture");
                }
            }
            // And the picture's colour is nowhere outside the frames.
            let wells = rig.view.wells().to_vec();
            for y in (0..rig.size.1).step_by(7) {
                for x in (0..rig.size.0).step_by(5) {
                    let at = (f64::from(x), f64::from(y));
                    if rig.pixel(x, y) == Some([205, 0, 205, 255]) {
                        assert!(wells.iter().any(|(w, _)| w.contains(at)), "{at:?}");
                    }
                }
            }
            rig.view.scroll_by(f64::from(37 * scale));
            rig.draw(None);
        }
        assert!(pictures > 60, "there was something to look at");
    }
    Ok(())
}

/// Whoever sent the picture, and whatever scale it was made for.
#[test]
fn a_picture_of_any_size_stays_in_its_frame() -> Result<(), TextError> {
    let mut rig = Rig::new(3, 1, 700)?;
    let plain = rig.pixels.clone();
    for scale in [2, 4] {
        for id in 1..=3 {
            rig.model.pictures.insert(id, glaring(id, scale));
        }
        rig.draw(None);
        let wells = rig.view.wells().to_vec();
        assert_ne!(wells, []);
        let mut now = rig.pixels.clone();
        let mut before = plain.clone();
        let (w, h) = rig.size;
        let (now, before) = (Canvas::new(&mut now, w, h), Canvas::new(&mut before, w, h));
        for y in 0..h {
            for x in 0..w {
                let at = (f64::from(x), f64::from(y));
                if !wells.iter().any(|(well, _)| well.contains(at)) {
                    assert_eq!(now.pixel(x, y), before.pixel(x, y), "{at:?}");
                }
            }
        }
    }
    Ok(())
}

/// A widget's button that is scrolled away must not take a click meant for the head or the foot.
#[test]
fn what_is_scrolled_away_takes_no_clicks() -> Result<(), TextError> {
    let mut rig = Rig::new(7, 1, 700)?;
    for _ in 0..80 {
        let hits = rig.view.hits();
        for (n, (area, target)) in hits.iter().enumerate() {
            for (other, name) in hits.iter().skip(n + 1) {
                let box_and_its_button = *name == Target::Ask && *target == Target::Send;
                assert!(
                    apart(*area, *other) || box_and_its_button,
                    "{target:?} and {name:?}"
                );
            }
        }
        rig.view.scroll_by(23.0);
        rig.draw(None);
    }
    Ok(())
}

#[test]
fn every_control_is_inside_and_apart_from_the_others() -> Result<(), TextError> {
    let mut rig = Rig::new(6, 1, 5000)?;
    rig.model.placing = Some(2);
    rig.draw(None);
    let hits = rig.view.hits().to_vec();
    for target in rig.model.rows().concat() {
        assert!(hits.iter().any(|(_, t)| *t == target), "{target:?} drawn");
    }
    for (n, (area, target)) in hits.iter().enumerate() {
        assert!(area.x + area.w <= W && area.w > 0, "{target:?} {area:?}");
        for (other, name) in hits.iter().skip(n + 1) {
            let box_and_its_button = *name == Target::Ask && *target == Target::Send;
            assert!(
                apart(*area, *other) || box_and_its_button,
                "{target:?} and {name:?}"
            );
        }
        assert_eq!(rig.view.target_at(middle(*area)), Some(*target));
    }
    Ok(())
}

#[test]
fn the_focus_is_scrolled_into_view() -> Result<(), TextError> {
    let mut rig = Rig::new(9, 1, 600)?;
    for target in rig.model.rows().concat() {
        rig.draw(Some(target));
        let shown = rig.view.hits().iter().find(|(_, t)| *t == target);
        assert!(shown.is_some_and(|(area, _)| area.h >= 20), "{target:?}");
    }
    rig.view.scroll_by(-1e9);
    rig.draw(None);
    assert!(rig.view.wells().iter().any(|(_, id)| *id == 1));
    Ok(())
}

#[test]
fn a_blackout_shows_no_name_no_picture_and_no_control() -> Result<(), TextError> {
    let mut rig = Rig::new(3, 1, 700)?;
    rig.model.set_gate(Gate::Blackout);
    rig.draw(None);
    let targets: Vec<Target> = rig.view.hits().iter().map(|(_, t)| *t).collect();
    assert_eq!(targets, [Target::Close]);
    assert_eq!(rig.view.wells(), []);
    let clean = rig.pixels.clone();
    // Exactly what it looks like without any widget.
    let mut empty = Rig::new(0, 1, 700)?;
    empty.model.set_gate(Gate::Blackout);
    empty.draw(None);
    assert!(clean == empty.pixels);
    Ok(())
}

#[test]
fn odd_sizes_do_not_panic() -> Result<(), TextError> {
    let mut rig = Rig::new(3, 2, 700)?;
    for size in [(1, 1), (30, 4000), (880, 40), (60, 60)] {
        rig.size = size;
        rig.pixels = vec![0; usize::try_from(size.0 * size.1 * 4).unwrap_or(0)];
        rig.draw(Some(Target::Undo));
    }
    Ok(())
}

#[test]
fn text_wraps_at_words_and_ends_with_an_ellipsis() -> Result<(), TextError> {
    let rig = Rig::new(0, 1, 100)?;
    let lines = wrapped(&rig.look, "one two three four five six seven", 16.0, 70, 2);
    assert_eq!(lines.len(), 2);
    assert!(lines.iter().all(|l| rig.look.text.measure(l, 16.0) <= 70));
    assert_eq!(wrapped(&rig.look, "  ", 16.0, 70, 2), Vec::<String>::new());
    assert_eq!(wrapped(&rig.look, "one", 16.0, 70, 1), ["one"]);
    Ok(())
}

/// What the AI says pushes the lists down only when it takes another line.
#[test]
fn a_frame_knows_whether_it_moved_the_lists() -> Result<(), TextError> {
    let mut rig = Rig::new(3, 1, 700)?;
    rig.draw(None);
    assert!(!rig.view.has_moved(), "the first");
    rig.model.asking = Asking::Running("Thinking".to_owned());
    rig.draw(None);
    assert!(rig.view.has_moved(), "a button came");
    rig.model.asking = Asking::Running("Writing".to_owned());
    rig.draw(None);
    assert!(!rig.view.has_moved(), "other words in the same place");
    rig.view.scroll_by(60.0);
    rig.draw(None);
    assert!(!rig.view.has_moved(), "the user scrolled");
    rig.model.placing = Some(2);
    rig.draw(None);
    assert!(!rig.view.has_moved(), "the user opened it");
    rig.model.asking = Asking::Answered("long ".repeat(60));
    rig.draw(None);
    assert!(rig.view.has_moved());
    Ok(())
}

/// The first widget open, as large as one gets.
fn with_open(scale: u32, height: u32) -> Result<Rig, TextError> {
    let mut rig = Rig::new(3, scale, height)?;
    rig.model.activate(
        Target::Widget(1, Button::Open),
        Instant::now() + std::time::Duration::from_secs(9),
    );
    let size = (LARGE.0 * scale, LARGE.1 * scale);
    let count = usize::try_from(size.0 * size.1).unwrap_or(0);
    rig.model.large = Some(Picture {
        id: 1,
        version: 1,
        size,
        pixels: [255, 0, 255, 255].repeat(count),
    });
    rig.draw(None);
    Ok(rig)
}

/// However it is scrolled, the widget's pixels stay in the frame, below no control, and a place
/// on them is known to the pixel.
#[test]
fn an_open_widget_stays_in_its_frame_and_knows_where_it_is_clicked() -> Result<(), TextError> {
    for scale in [1, 2] {
        let mut rig = with_open(scale, 400)?;
        assert!(rig.view.wells().is_empty(), "no list behind it");
        let mut seen = 0;
        for _ in 0..30 {
            for (hit, target) in rig.view.hits().to_vec() {
                assert_eq!(rig.view.picture_at(middle(hit)), None, "{target:?}");
            }
            for y in (0..rig.size.1).step_by(3) {
                for x in (0..rig.size.0).step_by(11) {
                    let at = (f64::from(x) + 0.5, f64::from(y) + 0.5);
                    let glares = rig.pixel(x, y) == Some([255, 0, 255, 255]);
                    assert_eq!(rig.view.picture_at(at).is_some(), glares, "{at:?}");
                    seen += u32::from(glares);
                }
            }
            rig.view.scroll_by(f64::from(29 * scale));
            rig.draw(None);
        }
        assert!(seen > 500);
    }
    Ok(())
}

#[test]
fn places_in_the_open_widget_count_from_its_own_corner() -> Result<(), TextError> {
    let mut rig = with_open(1, 900)?;
    let first = (0..rig.size.1)
        .flat_map(|y| (0..W).map(move |x| (x, y)))
        .find(|(x, y)| {
            rig.view
                .picture_at((f64::from(*x), f64::from(*y)))
                .is_some()
        });
    let (x, y) = first.map_or((0.0, 0.0), |(x, y)| (f64::from(x), f64::from(y)));
    assert_eq!(rig.view.picture_at((x, y)), Some((0, 0)));
    assert_eq!(rig.view.picture_at((x + 20.9, y + 100.0)), Some((20, 100)));
    // Saying that it has changed does not move it under the pointer.
    rig.model.changed_since = true;
    rig.draw(None);
    assert_eq!(rig.view.picture_at((x, y)), Some((0, 0)));
    // Scrolled, the same place is the same pixel.
    rig.size = (W, 500);
    rig.pixels
        .truncate(usize::try_from(W * 500 * 4).unwrap_or(0));
    rig.draw(None);
    rig.view.scroll_by(60.0);
    rig.draw(None);
    assert_eq!(rig.view.picture_at((x + 20.0, y + 100.0)), Some((20, 160)));
    // One that is larger than allowed is cut, not let out.
    if let Some(large) = &mut rig.model.large {
        large.size = (2000, 1000);
        large.pixels = [255, 0, 255, 255].repeat(2_000_000);
    }
    rig.draw(None);
    let right = (0..rig.size.1).any(|y| rig.pixel(W - 6, y) == Some([255, 0, 255, 255]));
    assert!(!right);
    Ok(())
}

#[test]
fn a_timer_nobody_was_told_of_is_said_in_the_list_and_in_the_open_widget() -> Result<(), TextError>
{
    let mut seen = Vec::new();
    for text in ["Tea", "Cake"] {
        let mut rig = Rig::new(1, 1, 900)?;
        let mut lists = rig.model.lists().cloned().unwrap_or_default();
        for tool in &mut lists.tools {
            tool.missed = Some(Missed {
                at: 1,
                when: "2:05 PM".to_owned(),
                text: text.to_owned(),
            });
        }
        rig.model.take(lists, Instant::now());
        rig.draw(None);
        let listed = rig.pixels.clone();
        let later = Instant::now() + std::time::Duration::from_secs(9);
        let open = Target::Widget(1, Button::Open);
        rig.model.activate(open, later);
        rig.draw(None);
        for (area, target) in rig.view.hits() {
            assert!(area.x + area.w <= W, "{target:?}");
        }
        seen.push((listed, rig.pixels.clone()));
    }
    let (Some(tea), Some(cake)) = (seen.first(), seen.get(1)) else {
        return Ok(());
    };
    assert!(tea.0 != cake.0, "in the list");
    assert!(tea.1 != cake.1, "in the open one");
    Ok(())
}
