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
    model.take(reply, Instant::now());
    model
}

#[allow(clippy::unnecessary_wraps)] // what it is compared with
fn told(id: i64, act: Act) -> Option<Effect> {
    Some(Effect::Tell(Request::Do { id, act }))
}

/// When nothing is held back any more.
fn later() -> Instant {
    Instant::now() + Duration::from_secs(60)
}

const fn on(id: i64, button: Button) -> Target {
    Target::Widget(id, button)
}

#[test]
fn a_timer_nobody_was_told_of_is_noted_by_the_user() {
    let missed = Tool {
        missed: Some(crate::gallery::wire::Missed {
            at: 5,
            ..Default::default()
        }),
        ..tool(1, false, false)
    };
    assert_eq!(
        tool_buttons(&missed, false).first(),
        Some(&vec![Button::Seen])
    );
    let mut model = open(reply(vec![missed, tool(2, false, false)]));
    let mut press = |id, button| model.activate(on(id, button), later());
    assert_eq!(press(1, Button::Seen), told(1, Act::AlertSeen { at: 5 }));
    assert_eq!(press(2, Button::Seen), None);
    assert_eq!(press(2, Button::Close), told(2, Act::Close));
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
    lists.deleted = vec![Closed {
        id: 8,
        ..Closed::default()
    }];
    let mut model = open(lists);
    let mut press = |id, button| model.activate(on(id, button), later());
    assert_eq!(press(1, Button::Screen), told(1, Act::Show));
    assert_eq!(press(2, Button::Screen), told(2, Act::Close));
    assert_eq!(press(2, Button::Keep), told(2, Act::Keep { seen: 77 }));
    assert_eq!(
        press(2, Button::ToolsOnly),
        told(2, Act::ToolsOnly { seen: 77 })
    );
    assert_eq!(press(3, Button::Float), told(3, Act::Float(false)));
    assert_eq!(press(3, Button::UndoChange), told(3, Act::UndoAi));
    assert_eq!(press(3, Button::Delete), told(3, Act::Delete));
    assert_eq!(press(9, Button::Screen), told(9, Act::Show));
    assert_eq!(press(9, Button::Keep), told(9, Act::Keep { seen: 0 }));
    assert_eq!(press(9, Button::Delete), told(9, Act::Delete));
    assert_eq!(press(9, Button::Float), None);
    assert_eq!(press(8, Button::Restore), told(8, Act::Undelete));
    assert_eq!(press(8, Button::Delete), None);
    assert_eq!(press(4, Button::Delete), None, "gone by now");
}

/// Deleting is offered for what is in the tools or closed; "Close" never deletes.
#[test]
fn each_widget_offers_what_applies() {
    let offered = |t: &Tool| tool_buttons(t, false).concat();
    assert_eq!(
        offered(&tool(1, true, false)),
        [Button::Open, Button::Screen, Button::Delete]
    );
    assert_eq!(
        offered(&tool(1, false, true)),
        [
            Button::Open,
            Button::Keep,
            Button::ToolsOnly,
            Button::Screen,
            Button::Place,
            Button::Float
        ]
    );
    let changed = Tool {
        changed_by_ai: true,
        ..tool(1, true, false)
    };
    assert_eq!(
        offered(&changed).get(..2),
        Some(&[Button::KeepChange, Button::UndoChange][..])
    );
    // Neither kept nor on the screen: it can be put away all the same.
    assert_eq!(
        offered(&tool(1, false, false)),
        [Button::Open, Button::Keep, Button::Screen, Button::Close]
    );
    assert_eq!(tool_buttons(&tool(1, true, true), true).len(), 4);
    assert_eq!(tool_buttons(&tool(1, true, false), true).len(), 1);
}

#[test]
fn the_keyboard_reaches_every_control() {
    let mut lists = reply(vec![tool(1, true, true), tool(2, false, true)]);
    lists.ready = vec![super::super::wire::Ready {
        id: 7,
        title: "Focus".to_owned(),
        about: String::new(),
    }];
    lists.undo = Some("x".to_owned());
    lists.deleted = vec![Closed {
        id: 8,
        ..Closed::default()
    }];
    let mut model = open(lists);
    let all: Vec<Target> = model.rows().concat();
    assert!(all.contains(&on(8, Button::Restore)));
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
    model.move_column(true);
    assert_eq!(model.focus(), on(1, Button::Place));
    model.move_row(true);
    assert_eq!(model.focus(), on(2, Button::ToolsOnly));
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
    assert_eq!(model.activate(on(1, Button::Place), later()), None);
    assert_eq!(model.focus(), on(1, Button::Spot(0)));
    for _ in 0..2 {
        model.move_row(true);
        model.move_column(true);
    }
    let effect = model.activate(model.focus(), later());
    assert_eq!(effect, told(1, Act::Place("bottom-right".to_owned())));
    assert_eq!((model.placing, model.focus()), (None, on(1, Button::Place)));
    // Escape closes the choice first, then the drawer.
    model.activate(on(1, Button::Place), later());
    assert_eq!(model.escape(later()), None);
    assert_eq!(model.escape(later()), Some(Effect::Close));
}

#[test]
fn the_focus_stays_on_its_widget_or_goes_back_to_the_box() {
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
    model.take(off.clone(), Instant::now());
    assert_eq!(model.focus(), on(2, Button::Screen), "the same widget");
    off.tools.remove(1);
    model.take(off, Instant::now());
    assert_eq!(model.focus(), Target::Ask, "never what took its place");
    model.take(reply(Vec::new()), Instant::now());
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
    model.take(
        reply(vec![tool(1, true, true), tool(2, false, true)]),
        Instant::now(),
    );
    assert_eq!(model.reveal, Some(on(2, Button::Screen)));
    assert!(
        !model.take(
            reply(vec![tool(1, true, true), tool(2, false, true)]),
            Instant::now()
        ),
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
    assert_eq!(model.activate(on(1, Button::Delete), later()), None);
    // A lock without a blackout leaves as little.
    model.set_gate(Gate::Open);
    model.asking = Asking::Answered("about you".to_owned());
    model.set_gate(Gate::Locked);
    assert_eq!(model.asking, Asking::Idle);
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

#[test]
fn no_text_of_the_widget_process_is_drawn_as_it_comes() {
    let bad = format!("a\u{202e}b\n{}", "x".repeat(5000));
    let mut lists = reply(Vec::new());
    let closed = Closed {
        id: 1,
        title: bad.clone(),
        when: bad.clone(),
        was_kept: false,
    };
    (lists.closed, lists.deleted) = (vec![closed.clone()], vec![closed]);
    lists.ready = vec![super::super::wire::Ready {
        id: 1,
        title: bad.clone(),
        about: bad.clone(),
    }];
    (lists.undo, lists.said) = (Some(bad.clone()), Some(bad));
    let model = open(lists);
    let mut texts: Vec<&str> = Vec::new();
    texts.extend(model.said.iter().map(|(text, _)| text.as_str()));
    if let Some(lists) = model.lists() {
        texts.extend(lists.undo.as_deref());
        for closed in lists.closed.iter().chain(&lists.deleted) {
            texts.extend([closed.title.as_str(), closed.when.as_str()]);
        }
        for ready in &lists.ready {
            texts.extend([ready.title.as_str(), ready.about.as_str()]);
        }
    }
    assert_eq!(texts.len(), 8);
    for text in texts {
        assert!(text.starts_with("ab x") && text.len() < 1000, "{text}");
    }
}

#[test]
fn an_undo_right_after_a_change_is_not_lost() {
    let mut model = open(reply(vec![tool(1, true, true)]));
    assert_eq!(model.lists().and_then(|l| l.undo.clone()), None);
    let undo = Some(Effect::Tell(Request::Undo));
    assert_eq!(model.activate(Target::Undo, Instant::now()), undo);
    model.set_gate(Gate::Blackout);
    assert_eq!(model.activate(Target::Undo, later()), None);
}

/// A click or key meant for what was there a moment ago must not hit what is there now.
#[test]
fn nothing_is_changed_just_after_the_lists_moved() {
    let first = reply(vec![tool(1, true, true), tool(2, true, true)]);
    let mut model = open(first.clone());
    let now = Instant::now();
    let delete = on(2, Button::Delete);
    let press = |model: &mut Model, ms| model.activate(delete, now + Duration::from_millis(ms));
    model.take(first, now);
    assert_eq!(press(&mut model, 0), told(2, Act::Delete), "nothing moved");

    // One above goes away.
    model.take(reply(vec![tool(2, true, true)]), now);
    assert_eq!(press(&mut model, 299), None);
    assert_eq!(press(&mut model, 300), told(2, Act::Delete));
    assert_eq!(
        model.activate(Target::Close, now),
        Some(Effect::Close),
        "closing always works"
    );
    // The same buttons, but another script behind them.
    let mut other = tool(2, true, true);
    other.seen = 78;
    model.take(reply(vec![other]), now + Duration::from_secs(1));
    assert_eq!(press(&mut model, 1299), None);
    assert_eq!(press(&mut model, 1300), told(2, Act::Delete));
}

#[test]
fn a_click_that_came_too_early_is_answered() {
    let mut model = open(reply(vec![tool(1, true, true), tool(2, true, true)]));
    let now = Instant::now();
    model.take(reply(vec![tool(2, true, true)]), now);
    assert_eq!(model.activate(on(2, Button::Delete), now), None);
    assert!(
        model
            .not_yet
            .is_some_and(|(why, _)| why.contains("Not yet"))
    );
    assert_eq!(model.forget_not_yet(now), (false, Some(NOT_YET)));
    assert_eq!(model.forget_not_yet(now + NOT_YET), (true, None));
    assert_eq!(model.not_yet, None);
}

/// The undo at the bottom and the pictures come and go without moving the lists.
#[test]
fn only_a_change_of_the_lists_makes_clicks_wait() {
    let first = reply(vec![tool(1, true, true)]);
    let mut model = open(first.clone());
    let now = Instant::now();
    let with_undo = Reply {
        undo: Some("Took it off".to_owned()),
        ..first
    };
    model.take(with_undo, now);
    let delete = on(1, Button::Delete);
    assert_eq!(model.activate(delete, now), told(1, Act::Delete));
}

#[test]
fn a_change_without_an_answer_says_what_happened() {
    let mut model = open(reply(vec![tool(1, true, true)]));
    let said = |model: &Model| model.said.clone().map(|(text, _)| text).unwrap_or_default();
    model.change_failed(Silence::NotSent);
    assert!(said(&model).contains("Not done"));
    model.change_failed(Silence::Late);
    assert!(said(&model).contains("whether it was done"));
    assert!(model.lists().is_some() && model.missing.is_none());
    model.change_failed(Silence::NotRunning);
    assert_eq!(
        (model.lists(), model.missing),
        (None, Some(Silence::NotRunning))
    );
}

fn large(id: i64, version: u64) -> Picture {
    Picture {
        id,
        version,
        size: (1, 1),
        pixels: vec![0; 4],
    }
}

/// `lists` with the widget 1 open and its picture there, and when it was opened.
fn opened(lists: &Reply) -> (Model, Instant) {
    let mut model = open(lists.clone());
    let now = Instant::now();
    assert_eq!(model.activate(on(1, Button::Open), now), Some(Effect::Look));
    let mut answer = lists.clone();
    answer.large = Some(large(1, 5));
    assert!(model.take(answer, now));
    (model, now)
}

#[test]
fn a_ready_made_one_goes_on_the_screen_or_in_the_tools() {
    let mut lists = reply(Vec::new());
    lists.ready = vec![super::super::wire::Ready {
        id: 7,
        title: "Focus".to_owned(),
        about: String::new(),
    }];
    let mut model = open(lists);
    for on_screen in [true, false] {
        let add = Effect::Tell(Request::Add {
            title: "Focus".to_owned(),
            on_screen,
        });
        assert_eq!(
            model.activate(Target::Add(7, on_screen), later()),
            Some(add)
        );
    }
}

#[test]
fn an_open_widget_takes_the_place_of_the_lists_until_back() {
    let lists = reply(vec![tool(1, true, false), tool(2, true, true)]);
    let (mut model, now) = opened(&lists);
    assert_eq!(model.focus(), Target::Back);
    assert_eq!(
        model.rows().concat(),
        [Target::Back, on(1, Button::Screen), on(1, Button::Delete)]
    );
    assert!(!model.takes_text(), "nothing is typed into a widget");
    model.editor.insert("x");
    assert_eq!(model.send(), None);
    // What the pointer hits after the change is not what it aimed at.
    assert_eq!(model.activate(on(1, Button::Delete), now), None);
    assert_eq!(model.escape(now), Some(Effect::Look));
    assert_eq!((model.open, &model.large), (None, &None));
    assert_eq!(model.focus(), on(1, Button::Open));
    assert_eq!(model.activate(on(2, Button::Delete), now), None);

    // It goes away: back to the lists.
    let (mut model, now) = opened(&lists);
    model.take(reply(vec![tool(2, true, true)]), now);
    assert_eq!((model.open, model.focus()), (None, Target::Ask));
    // So do a blackout and the lock.
    for gate in [Gate::Blackout, Gate::Locked, Gate::Alone] {
        let (mut model, _) = opened(&lists);
        model.set_gate(gate);
        assert_eq!((model.open, &model.large), (None, &None));
    }
    // A late picture of another one is not taken for it.
    let (mut model, now) = opened(&lists);
    let mut other = lists;
    other.large = Some(large(2, 9));
    model.take(other, now);
    assert_eq!(model.large.map(|p| p.version), Some(5));
}

#[test]
fn a_click_on_the_open_widget_says_where_and_on_what() {
    let (mut model, opened_at) = opened(&reply(vec![tool(1, true, false)]));
    let ms = |n| opened_at + Duration::from_millis(n);
    assert_eq!(model.touch((3, 4), ms(299)), None, "it has just opened");
    assert!(model.not_yet.is_some());
    let touch = model.touch((3, 4), ms(300));
    let click = touch.and_then(|t| model.click(t, (5, 6), 2, ms(301)));
    let expected = Effect::Tell(Request::Click {
        id: 1,
        version: 5,
        from: (3, 4),
        to: (5, 6),
        scale: 2,
    });
    assert_eq!(click, Some(expected));
}

/// The AI may swap the script while the user is about to click.
#[test]
fn another_script_in_the_open_widget_is_announced_and_takes_no_click_yet() {
    let lists = reply(vec![tool(1, true, false)]);
    let (mut model, _) = opened(&lists);
    assert!(!model.changed_since);
    let down = later();
    let touch = model.touch((0, 0), down);
    let mut swapped = lists;
    if let Some(tool) = swapped.tools.first_mut() {
        tool.seen = 78;
    }
    model.take(swapped.clone(), down);
    assert!(model.changed_since, "the user is told");
    let ms = |n| down + Duration::from_millis(n);
    assert!(touch.is_some_and(|t| model.click(t, (0, 0), 1, ms(900)).is_none()));
    assert_eq!(model.touch((0, 0), ms(299)), None);
    assert!(model.touch((0, 0), ms(300)).is_some());
    // The notice stays until the widget is opened again.
    model.take(swapped, ms(5000));
    assert!(model.changed_since);
    model.activate(Target::Back, ms(5000));
    model.activate(on(1, Button::Open), ms(9000));
    assert!(!model.changed_since);
}

#[test]
fn hidden_widgets_can_be_brought_back_from_the_drawer() {
    let mut lists = reply(vec![tool(1, true, true)]);
    let shown = open(lists.clone());
    assert!(!shown.rows().concat().contains(&Target::BringBack));
    lists.hidden = true;
    let mut model = open(lists);
    model.move_row(true);
    assert_eq!(model.focus(), Target::BringBack);
    let back = Effect::Tell(Request::HideAll(Some(false)));
    assert_eq!(
        model.activate(Target::BringBack, Instant::now()),
        Some(back)
    );
}
