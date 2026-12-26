//! A control for any setting.

use egui::{ComboBox, Slider, TextEdit, Ui};
use serde_json::Value;
use trellis_proto::settings_field::{Field, Kind};

/// What the user did to a control.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Edit {
    /// Moving it still: show this, but do not save it yet.
    Moving(Value),
    /// Done: this is the new value.
    Done(Value),
    /// Back to how it was in the beginning.
    Reset,
}

/// A number as it is saved: without the noise of a slider's position.
fn tidy(number: f64) -> f64 {
    (number * 100.0).round() / 100.0
}

/// One row: name, control for `value`, and a way back if it was `changed`.
pub fn row(ui: &mut Ui, field: &Field, value: &Value, changed: bool) -> Option<Edit> {
    let mut edit = None;
    name(ui, field);
    ui.horizontal(|ui| {
        edit = control(ui, field, value);
        if changed && reset_button(ui, &field.name) {
            edit = Some(Edit::Reset);
        }
    });
    ui.end_row();
    edit
}

/// The field's name; what it does appears when the pointer rests on it.
pub fn name(ui: &mut Ui, field: &Field) {
    ui.label(&field.name).on_hover_text(&field.about);
}

/// A button that sets `what` back; `true` when it was pressed.
pub fn reset_button(ui: &mut Ui, what: &str) -> bool {
    let button = ui.small_button("Reset");
    let about = format!("Set {what} back to how it was");
    // Several of them are on a page: say which one this is.
    button.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::Button, true, format!("Reset {what}"))
    });
    button.on_hover_text(about).clicked()
}

/// The control alone.
pub fn control(ui: &mut Ui, field: &Field, value: &Value) -> Option<Edit> {
    match &field.kind {
        Kind::Switch => {
            let mut on = value.as_bool().unwrap_or(false);
            let changed = ui.checkbox(&mut on, "").changed();
            changed.then(|| Edit::Done(on.into()))
        }
        Kind::Number { least, most, whole } => {
            let range = least.unwrap_or(0.0)..=most.unwrap_or(100.0);
            slide(
                ui,
                value.as_f64().unwrap_or(0.0),
                range,
                *whole,
                &field.name,
            )
        }
        Kind::Choice(all) => {
            let now = value.as_str().unwrap_or_default();
            pick(ui, &field.key, now, all).map(|new| Edit::Done(new.into()))
        }
        Kind::Text(most) => {
            let mut text = value.as_str().unwrap_or_default().to_owned();
            let most = most
                .and_then(|most| usize::try_from(most).ok())
                .unwrap_or(usize::MAX);
            let response = ui.add(TextEdit::singleline(&mut text).char_limit(most));
            if response.lost_focus() {
                Some(Edit::Done(text.into()))
            } else {
                response.changed().then(|| Edit::Moving(text.into()))
            }
        }
        Kind::Other => {
            ui.weak("This can only be changed in the file.");
            None
        }
    }
}

/// A slider that is done when it is let go of.
pub fn slide(
    ui: &mut Ui,
    now: f64,
    range: std::ops::RangeInclusive<f64>,
    whole: bool,
    name: &str,
) -> Option<Edit> {
    let mut number = now;
    let slider = Slider::new(&mut number, range)
        .max_decimals(if whole { 0 } else { 2 })
        .update_while_editing(false);
    let response = ui.add(slider);
    response.widget_info(|| egui::WidgetInfo::slider(true, now, name));
    let value: Value = if whole {
        #[allow(clippy::cast_possible_truncation)] // inside the range, which is that of the type
        let number = number.round() as i64;
        number.into()
    } else {
        tidy(number).into()
    };
    if response.drag_stopped() || (response.changed() && !response.dragged()) {
        Some(Edit::Done(value))
    } else {
        response.changed().then_some(Edit::Moving(value))
    }
}

/// A list to pick from; the value picked, if it is another than `now`.
pub fn pick(ui: &mut Ui, id: &str, now: &str, all: &[(String, String)]) -> Option<String> {
    let mut picked = None;
    let shown = all.iter().find(|(value, _)| value == now);
    ComboBox::from_id_salt(id)
        .width(200.0)
        .height(320.0)
        .selected_text(shown.map_or(now, |(_, name)| name.as_str()))
        .show_ui(ui, |ui| {
            for (value, name) in all {
                if ui.selectable_label(value == now, name).clicked() && value != now {
                    picked = Some(value.clone());
                }
            }
        });
    picked
}
