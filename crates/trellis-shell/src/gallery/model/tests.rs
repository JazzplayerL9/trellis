//! What every control does, that the keyboard reaches all of them, and that nothing is left
//! on view when it must not be.

use super::*;
use crate::gallery::wire::Closed;

fn tool(id: i64, kept: bool, on_screen: bool) -> Tool {
    Tool {
        id,
        title: format!("Widget {id}"),
        kept,
        on_screen,
        seen: 77,
        ..Tool::default()
    }
}

fn reply(tools: Vec<Tool>) -> Reply {
    Reply {
        state: State::Ready,
        tools,
        ..Reply::default()
    }
}

fn open(reply: Reply) -> Model {
    let mut model = Model::default();
    model.set_gate(Gate::Open);
    model.take(reply);
    model
}

#[allow(clippy::unnecessary_wraps)] // what it is compared with
fn told(id: i64, act: Act) -> Option<Effect> {
    Some(Effect::Tell(Request::Do { id, act }))
}

const fn on(id: i64, button: Button) -> Target {
    Target::Widget(id, button)
}

#[test]
fn every_button_asks_for_what_it_says() {
    let mut floating = tool(3, true, true);
    (floating.floats, floating.changed_by_ai) = (true, true);
    let mut lists = reply(vec![tool(1, true, false), tool(2, false, true), floating]);
    lists.closed = vec![Closed {
        id: 9,
        ..Closed::default()
    }];
    let mut model = open(lists);
    let mut press = |id, button| model.activate(on(id, button));
    assert_eq!(press(1, Button::Screen), told(1, Act::Show));
    assert_eq!(press(2, Button::Screen), told(2, Act::Close));
    assert_eq!(press(2, Button::Keep), told(2, Act::Keep { seen: 77 }));
    assert_eq!(press(3, Button::Float), told(3, Act::Float(false)));
    assert_eq!(press(3, Button::UndoChange), told(3, Act::UndoAi));
    assert_eq!(press(3, Button::Delete), told(3, Act::Delete));
    assert_eq!(press(9, Button::Screen), told(9, Act::Show));
    assert_eq!(press(9, Button::Keep), told(9, Act::Keep { seen: 0 }));
    assert_eq!(press(9, Button::Delete), told(9, Act::Delete));
    assert_eq!(press(9, Button::Float), None);
    assert_eq!(press(4, Button::Delete), None, "gone by now");
}

/// Deleting is offered for what is in the tools or closed; "Close" never deletes.
#[test]
fn each_widget_offers_what_applies() {
    let offered = |t: &Tool| tool_buttons(t, false).concat();
    assert_eq!(
        offered(&tool(1, true, false)),
        [Button::Screen, Button::Delete]
    );
    assert_eq!(
        offered(&tool(1, false, true)),
        [Button::Keep, Button::Screen, Button::Place, Button::Float]
    );
    let changed = Tool {
        changed_by_ai: true,
        ..tool(1, true, false)
    };
    assert_eq!(
        offered(&changed).get(..2),
        Some(&[Button::KeepChange, Button::UndoChange][..])
    );
    assert_eq!(tool_buttons(&tool(1, true, true), true).len(), 4);
    assert_eq!(tool_buttons(&tool(1, true, false), true).len(), 1);
}

#[test]
fn the_keyboard_reaches_every_control() {
    let mut lists = reply(vec![tool(1, true, true), tool(2, false, true)]);
    lists.ready = vec![super::super::wire::Ready {
        title: "Focus".to_owned(),
        about: String::new(),
    }];
    lists.undo = Some("x".to_owned());
    let mut model = open(lists);
    let all: Vec<Target> = model.rows().concat();
    let mut seen = vec![model.focus()];
    for _ in 1..all.len() {
        model.move_next(true);
        seen.push(model.focus());
    }
    assert_eq!(seen, all);
    model.move_next(true);
    assert_eq!(model.focus(), Target::Ask, "around the end");
    model.move_next(false);
    assert_eq!(model.focus(), Target::Undo);

    // Up and down go by rows, left and right within them.
    model.focus_on(Target::Ask);
    model.move_row(true);
    model.move_column(true);
    assert_eq!(model.focus(), on(1, Button::Place));
    model.move_row(true);
    assert_eq!(model.focus(), on(2, Button::Screen));
    model.move_column(false);
    model.move_column(false);
    assert_eq!(model.focus(), on(2, Button::Keep));
    for _ in 0..9 {
        model.move_row(true);
    }
    assert_eq!(model.focus(), Target::Undo);
    for _ in 0..9 {
        model.move_row(false);
    }
    assert_eq!(model.focus(), Target::Ask);
}

#[test]
fn a_place_is_chosen_like_a_corner_of_the_screen() {
    let mut model = open(reply(vec![tool(1, true, true)]));
    assert_eq!(model.activate(on(1, Button::Place)), None);
    assert_eq!(model.focus(), on(1, Button::Spot(0)));
    for _ in 0..2 {
        model.move_row(true);
        model.move_column(true);
    }
    let effect = model.activate(model.focus());
    assert_eq!(effect, told(1, Act::Place("bottom-right".to_owned())));
    assert_eq!((model.placing, model.focus()), (None, on(1, Button::Place)));
    // Escape closes the choice first, then the drawer.
    model.activate(on(1, Button::Place));
    assert_eq!(model.escape(), None);
    assert_eq!(model.escape(), Some(Effect::Close));
}

#[test]
fn the_focus_stays_close_when_its_control_goes_away() {
    let mut model = open(reply(vec![
        tool(1, true, true),
        tool(2, true, true),
        tool(3, true, true),
    ]));
    model.focus_on(on(2, Button::Float));
    let mut off = reply(vec![
        tool(1, true, true),
        tool(2, true, false),
        tool(3, true, true),
    ]);
    model.take(off.clone());
    assert_eq!(model.focus(), on(2, Button::Screen), "the same widget");
    off.tools.remove(1);
    model.take(off);
    assert_eq!(model.focus(), on(3, Button::Screen), "what took its place");
    model.take(reply(Vec::new()));
    assert_eq!(model.focus(), Target::Ask);
}

#[test]
fn one_wish_at_a_time_and_its_answer_is_shown() {
    let mut model = open(reply(Vec::new()));
    assert_eq!(model.send(), None, "nothing typed");
    model.editor.insert("a tea timer");
    assert_eq!(model.send(), Some(Effect::Ask("a tea timer".to_owned())));
    model.editor.insert("another");
    assert_eq!(model.send(), None);
    assert_eq!(model.editor.text(), "another", "not lost");
    model.hear(AiEvent::Tool {
        name: "create_widget".to_owned(),
        label: "conjuring\n\u{202e}\"Tea\"".to_owned(),
    });
    assert_eq!(
        model.asking,
        Asking::Running("conjuring \"Tea\"".to_owned())
    );
    assert!(model.rows().concat().contains(&Target::Stop));
    model.stopped();
    model.run_ended("killed");
    assert_eq!(model.asking, Asking::Failed("Stopped.".to_owned()));
}

#[test]
fn a_widget_that_appears_is_scrolled_to_but_not_on_opening() {
    let mut model = open(reply(vec![tool(1, true, true)]));
    assert_eq!(model.reveal, None);
    model.take(reply(vec![tool(1, true, true), tool(2, false, true)]));
    assert_eq!(model.reveal, Some(on(2, Button::Screen)));
    assert!(
        !model.take(reply(vec![tool(1, true, true), tool(2, false, true)])),
        "the same again needs no drawing"
    );
}

#[test]
fn a_blackout_leaves_nothing_behind() {
    let mut lists = reply(vec![tool(1, true, true)]);
    lists.said = Some("Took it off".to_owned());
    lists.pictures = vec![Picture {
        id: 1,
        version: 5,
        size: (1, 1),
        pixels: vec![0; 4],
    }];
    let mut model = open(lists);
    model.asking = Asking::Answered("about you".to_owned());
    assert!(!model.pictures.is_empty());
    assert!(model.set_gate(Gate::Blackout));
    assert_eq!((&model.reply, &model.said), (&None, &None));
    assert!(model.pictures.is_empty() && model.rows().is_empty());
    assert_eq!(model.asking, Asking::Idle);
    model.editor.insert("x");
    assert_eq!(model.send(), None);
    assert_eq!(model.activate(on(1, Button::Delete)), None);
    // Without the supervisor nobody would say that a blackout began.
    model.set_gate(Gate::Alone);
    assert!(!model.may_ask());
}

#[test]
fn names_cannot_reorder_or_fill_the_drawer() {
    let mut odd = tool(1, true, true);
    odd.title = format!("a\u{202e}b\n{}", "x".repeat(900));
    let model = open(reply(vec![odd]));
    let title = model
        .lists()
        .and_then(|l| l.tools.first())
        .map(|t| &t.title);
    assert!(title.is_some_and(|t| t.starts_with("ab x") && t.len() <= MAX_TITLE_CHARS));
}
