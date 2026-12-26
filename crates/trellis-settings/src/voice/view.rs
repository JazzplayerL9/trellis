//! How the voice page looks, and which part of it does what.

use egui::{
    Align, Button, CollapsingHeader, Grid, Key, Layout, ProgressBar, RichText, TextEdit, TextStyle,
    Ui, UiBuilder, Vec2,
};
use serde_json::{Value, json};
use trellis_proto::settings_field::{Field, Kind};
use trellis_speak::cast::label;
use trellis_speak::profile::{MOST_MIXED, Mix, Profile, fields};
use trellis_speak::style::clean;
use trellis_speak::voices::{Origin, Voice};

use super::{Naming, VoicePage};
use crate::controls::{Edit, name, pick, reset_button, row, slide};

/// How wide the list of voices is.
const LIST: f32 = 290.0;

/// In a window narrower than this, the voice is below the list instead of beside it.
const BESIDE: f32 = 720.0;

/// Draws the page.
pub fn show(page: &mut VoicePage, ui: &mut Ui) {
    if ui.input(|i| i.key_pressed(Key::Escape)) {
        page.stop();
    }
    ui.horizontal(|ui| {
        ui.heading("Voice");
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let undo = ui.add_enabled(page.undo.is_some(), Button::new("Undo"));
            let undo = match &page.undo {
                Some(what) => undo.on_hover_text(format!("Takes back: {what}")),
                None => undo,
            };
            if undo.clicked() {
                page.undo();
            }
        });
    });
    notices(page, ui);
    if page.broken.is_some() {
        return;
    }
    ui.add_space(4.0);
    let all = ui.available_rect_before_wrap();
    if all.width() < BESIDE {
        // What was chosen comes first: the list is long.
        details(page, ui);
        ui.add_space(12.0);
        list(page, ui);
        return;
    }
    let mut left = all;
    left.set_width(LIST);
    let mut right = all;
    right.min.x = left.max.x + 24.0;
    let mut end = all.min.y;
    // Side by side; the page is as long as the longer of the two.
    for (rect, draw) in [
        (left, list as fn(&mut VoicePage, &mut Ui)),
        (right, details),
    ] {
        let mut part = ui.new_child(
            UiBuilder::new()
                .max_rect(rect)
                .layout(Layout::top_down(Align::Min)),
        );
        draw(page, &mut part);
        end = end.max(part.min_rect().max.y);
    }
    ui.allocate_space(Vec2::new(all.width(), end - all.min.y));
}

/// What there is to say or to do first.
fn notices(page: &mut VoicePage, ui: &mut Ui) {
    if let Some(why) = page.broken.clone() {
        ui.colored_label(
            ui.visuals().error_fg_color,
            "Your voices file has a mistake in it:",
        );
        ui.label(why.trim());
        ui.label("The voice stays as it was. You can correct the file, or begin a new one.");
        if ui.button("Begin a new one").clicked() {
            page.start_afresh();
        }
    }
    if let Some(done) = page.outside.fetch.progress() {
        ui.horizontal(|ui| {
            ui.label("Getting the voice");
            ui.add(
                ProgressBar::new(done)
                    .desired_width(260.0)
                    .show_percentage(),
            );
            if ui.button("Cancel").clicked() {
                page.stop_getting();
            }
        });
    } else if !page.have_files {
        ui.horizontal_wrapped(|ui| {
            if ui.button("Get the voice").clicked() {
                page.get_files();
            }
            ui.label(
                "Nothing can be heard yet: the voice needs its files, once. 120 MB from \
                 github.com, checked when they arrive. After that it works without the internet.",
            );
        });
    }
    // Keeps its line, so that nothing below it jumps.
    let height = ui.text_style_height(&TextStyle::Body);
    match &page.notice {
        Some(notice) if notice.bad => {
            ui.colored_label(ui.visuals().error_fg_color, &notice.text);
        }
        Some(notice) => {
            ui.weak(&notice.text);
        }
        None => ui.add_space(height + ui.spacing().item_spacing.y),
    }
}

/// All voices; a click chooses one.
fn list(page: &mut VoicePage, ui: &mut Ui) {
    let mut chosen = None;
    let voices = page.voices.all();
    let mut last = None;
    let some_are_mine = voices.iter().any(|v| v.origin != Origin::BuiltIn);
    for voice in &voices {
        let group = voice.origin == Origin::BuiltIn;
        if some_are_mine && last != Some(group) {
            ui.weak(if group { "Included" } else { "Yours" });
            last = Some(group);
        }
        if entry(ui, voice, voice.name == page.active.name) {
            chosen = Some(voice.name.clone());
        }
    }
    if let Some(name) = chosen {
        page.choose(&name);
    }
}

fn entry(ui: &mut Ui, voice: &Voice, selected: bool) -> bool {
    let width = ui.available_width();
    let mut text = egui::text::LayoutJob::default();
    let visuals = ui.visuals();
    let (strong, weak) = (visuals.strong_text_color(), visuals.weak_text_color());
    let font = |style: TextStyle| style.resolve(ui.style());
    text.append(
        &format!("{}\n", voice.title()),
        0.0,
        egui::TextFormat::simple(font(TextStyle::Body), strong),
    );
    text.append(
        &voice.about,
        0.0,
        egui::TextFormat::simple(font(TextStyle::Small), weak),
    );
    text.wrap.max_width = width - 24.0;
    let button = Button::selectable(selected, text)
        .min_size(Vec2::new(width, 0.0))
        .wrap();
    let response = ui.add(button);
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::Button, true, selected, voice.title())
    });
    response.clicked()
}

/// The voice that was chosen: try it, change it, keep it.
fn details(page: &mut VoicePage, ui: &mut Ui) {
    ui.label(RichText::new(page.active.title()).size(20.0).strong());
    ui.weak(&page.active.about);
    ui.add_space(6.0);
    test_box(page, ui);
    ui.add_space(6.0);
    keep(page, ui);
    ui.add_space(6.0);
    talking(page, ui);
    ui.add_space(6.0);
    CollapsingHeader::new("Advanced")
        .default_open(false)
        .show_unindented(ui, |ui| advanced(page, ui));
}

fn test_box(page: &mut VoicePage, ui: &mut Ui) {
    ui.horizontal(|ui| {
        let button = 84.0;
        let width = ui.available_width() - button - ui.spacing().item_spacing.x;
        let edit = TextEdit::singleline(&mut page.text)
            .hint_text("Type something to hear")
            .desired_width(width - 8.0)
            .margin(egui::Margin::symmetric(8, 6));
        let response = ui.add(edit);
        if response.changed() {
            // An empty box asks for the voice's own sentence again.
            page.typed = !page.text.is_empty();
        }
        let enter = response.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
        if enter {
            // To press it again, or to go on typing.
            response.request_focus();
        }
        let label = if page.is_speaking() { "Stop" } else { "Test" };
        let pressed = ui
            .add_enabled_ui(page.have_files, |ui| {
                ui.add_sized([button, 32.0], Button::new(label)).clicked()
            })
            .inner;
        if pressed && page.is_speaking() {
            page.stop();
        } else if pressed || enter {
            page.test();
        }
    });
}

/// Saving under a name, renaming, deleting.
fn keep(page: &mut VoicePage, ui: &mut Ui) {
    if let Some((naming, name)) = &mut page.naming {
        let (mut done, mut cancelled) = (false, false);
        ui.horizontal(|ui| {
            ui.label("Name:");
            let response = ui.add(TextEdit::singleline(name).desired_width(200.0));
            if response.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                done = true;
            } else if name.is_empty() || *naming == Naming::Rename {
                response.request_focus();
            }
            done |= ui
                .add_enabled(!name.trim().is_empty(), Button::new("Save"))
                .clicked();
            cancelled = ui.button("Cancel").clicked();
            cancelled |= ui.input(|i| i.key_pressed(Key::Escape));
        });
        if cancelled {
            page.naming = None;
        } else if done {
            page.named();
        }
        return;
    }
    ui.horizontal(|ui| {
        if ui.button("Save as my own…").clicked() {
            page.ask_name(Naming::Save);
        }
        if page.active.origin == Origin::Own {
            if ui.button("Rename…").clicked() {
                page.ask_name(Naming::Rename);
            }
            if ui.button("Delete").clicked() {
                page.delete();
            }
        }
        if (!page.active.changed.is_empty() || page.active.style_changed)
            && page.active.origin != Origin::Own
            && ui
                .button("Reset all")
                .on_hover_text("Sets the voice back to how it came")
                .clicked()
        {
            page.reset(None);
        }
    });
}

/// The switch that lets the AI talk like the voice, with the very words it is told.
fn talking(page: &mut VoicePage, ui: &mut Ui) {
    let mut on = page.voices.ai_talks_this_way();
    if ui.checkbox(&mut on, "The AI talks this way, too").changed() {
        page.let_ai_talk(on);
    }
    let note = &page.active.style;
    let says = match (note.is_empty(), on) {
        (true, _) => "This voice has no way of talking. You can write one under Advanced.".into(),
        (false, true) => format!("The AI is told: \u{201c}{note}\u{201d}"),
        (false, false) => format!("The AI would be told: \u{201c}{note}\u{201d}"),
    };
    ui.label(RichText::new(says).small().weak());
    let limits = "It is told to keep facts, warnings and approvals plain. A change counts from \
                  your next message.";
    ui.label(RichText::new(limits).small().weak());
}

/// The way of talking as text to change.
fn note(page: &mut VoicePage, ui: &mut Ui) {
    ui.add_space(6.0);
    ui.label("Way of talking").on_hover_text(
        "What the AI is told about its tone, if you let it talk this way. It changes nothing \
         about the sound.",
    );
    let name = page.active.name.clone();
    let typed = page.note.as_ref().filter(|(of, _)| *of == name);
    let mut text = typed.map_or_else(|| page.active.style.clone(), |(_, text)| text.clone());
    let edit = TextEdit::multiline(&mut text)
        .hint_text("For example: Calm and brief, with a dry joke now and then.")
        .desired_rows(2)
        .return_key(None)
        .desired_width(f32::INFINITY);
    let response = ui.add(edit);
    if response.changed() {
        page.note = Some((name, clean(&text)));
    }
    ui.horizontal(|ui| {
        let waiting = page.note.is_some();
        let save = ui.add_enabled(waiting, Button::new("Save way of talking"));
        if save.clicked() || (waiting && response.lost_focus()) {
            page.save_note();
        }
        if page.active.style_changed && reset_button(ui, "Way of talking") {
            page.reset_note();
        }
    });
}

/// Every value of the voice.
fn advanced(page: &mut VoicePage, ui: &mut Ui) {
    let profile = page.profile();
    let values = profile.values();
    let mut edit = None;
    Grid::new("values")
        .num_columns(2)
        .spacing([18.0, 10.0])
        .show(ui, |ui| {
            for field in fields() {
                let changed = page.active.changed.contains(&field.key);
                let did = if field.key == "mix" {
                    mix(ui, field, &profile, changed)
                } else {
                    let value = values.get(&field.key).unwrap_or(&Value::Null);
                    row(ui, field, value, changed)
                };
                if let Some(did) = did {
                    edit = Some((field.key.as_str(), did));
                }
            }
        });
    match edit {
        Some((key, Edit::Moving(value))) => page.moved(key, value),
        Some((key, Edit::Done(value))) => page.set(key, value),
        Some((key, Edit::Reset)) => page.reset(Some(key)),
        None => {}
    }
    note(page, ui);
}

/// The voices mixed in: who and how much, and an empty place for one more.
fn mix(ui: &mut Ui, field: &Field, profile: &Profile, changed: bool) -> Option<Edit> {
    let mut edit = None;
    name(ui, field);
    ui.vertical(|ui| {
        let nobody = (String::new(), "Nobody".to_owned());
        let all = voices_but(profile);
        let places = profile.mix.len().saturating_add(1).min(MOST_MIXED);
        for n in 0..places.max(profile.mix.len()) {
            let here = profile.mix.get(n);
            ui.vertical(|ui| {
                let mut choices = vec![nobody.clone()];
                choices.extend(
                    all.iter()
                        .filter(|(voice, _)| {
                            let elsewhere = |m: &Mix| m.voice == *voice;
                            here.is_some_and(elsewhere) || !profile.mix.iter().any(elsewhere)
                        })
                        .cloned(),
                );
                let now = here.map_or("", |m| m.voice.as_str());
                if let Some(new) = pick(ui, &format!("mix-{n}"), now, &choices) {
                    let mut mixed = profile.mix.clone();
                    let amount = here.map_or(0.3, |m| m.amount);
                    if new.is_empty() {
                        mixed.remove(n);
                    } else if let Some(one) = mixed.get_mut(n) {
                        *one = Mix::new(&new, amount);
                    } else {
                        mixed.push(Mix::new(&new, amount));
                    }
                    edit = Some(Edit::Done(json!(mixed)));
                }
                if let Some(here) = here {
                    let what = format!("Amount of {}", label(&here.voice));
                    let moved = slide(ui, here.amount, 0.0..=1.0, false, &what);
                    let with = |amount: &Value| {
                        let mut mixed = profile.mix.clone();
                        if let (Some(one), Some(amount)) = (mixed.get_mut(n), amount.as_f64()) {
                            one.amount = amount;
                        }
                        json!(mixed)
                    };
                    match moved {
                        Some(Edit::Moving(amount)) => edit = Some(Edit::Moving(with(&amount))),
                        Some(Edit::Done(amount)) => edit = Some(Edit::Done(with(&amount))),
                        _ => {}
                    }
                }
            });
        }
        if changed && reset_button(ui, &field.name) {
            edit = Some(Edit::Reset);
        }
    });
    ui.end_row();
    edit
}

/// Every voice of the model except the main one.
fn voices_but(profile: &Profile) -> Vec<(String, String)> {
    let voice = fields().iter().find(|field| field.key == "voice");
    match voice.map(|field| &field.kind) {
        Some(Kind::Choice(all)) => {
            let others = all.iter().filter(|(voice, _)| *voice != profile.voice);
            others.cloned().collect()
        }
        _ => Vec::new(),
    }
}
