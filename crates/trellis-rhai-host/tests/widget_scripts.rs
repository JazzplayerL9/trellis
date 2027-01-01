//! Widget scripts in the sandbox: what they can do, what they are told when they are wrong,
//! and what hostile ones cannot do.

use std::error::Error;
use std::time::{Duration, Instant};

use serde_json::json;
use trellis_proto::{PrivacyState, StateSnapshot};
use trellis_rhai_host::{
    MAX_UI_DEPTH, RhaiHost, RhaiHostError, SandboxLimits, SystemReadings, UiNode, WidgetInput,
    WidgetOutput, WidgetStorage,
};

type TestResult = Result<(), Box<dyn Error>>;

fn draw(script: &str) -> Result<WidgetOutput, RhaiHostError> {
    let host = RhaiHost::default();
    host.draw(&host.compile(script)?, &WidgetInput::default())
}

/// The message `script` fails with.
fn failure(script: &str) -> String {
    draw(script).map_or_else(|e| e.to_string(), |o| format!("it drew {o:?}"))
}

#[test]
fn a_handler_changes_the_widgets_own_state_and_only_that() -> TestResult {
    let host = RhaiHost::default();
    let script = host.compile(
        r#"fn add(n) { save("n", load("n", 0) + n); save("cpu", state.system.cpu_pct); }
           ui_row([ui_big(load("n", 0)), ui_button("+2", "add", 2)])"#,
    )?;
    let system = SystemReadings {
        cpu_pct: Some(12.5),
        ..SystemReadings::default()
    };
    let mut input = WidgetInput::new(&StateSnapshot::default(), &system);
    for _ in 0..3 {
        input.storage = host.act(&script, &input, "add", Some(&json!(2)))?;
    }
    assert_eq!(input.storage.get("n"), Some(&json!(6)));
    assert_eq!(
        input.storage.get("cpu"),
        Some(&json!(12.5)),
        "state works in functions"
    );
    let UiNode::Row { children } = host.draw(&script, &input)?.tree else {
        return Err("no row".into());
    };
    assert!(matches!(children.first(), Some(UiNode::Big { text, .. }) if text == "6"));
    // Only the script's own functions can be called, with the right number of arguments.
    for (action, arg) in [("add", None), ("print", Some(json!("x"))), ("", None)] {
        assert!(
            host.act(&script, &input, action, arg.as_ref()).is_err(),
            "{action}"
        );
    }
    Ok(())
}

#[test]
fn drawing_cannot_store() {
    let why = failure("save(\"a\", 1);\nui_label(\"x\")");
    assert!(
        why.contains("only a handler may save") && why.contains("line 1"),
        "{why}"
    );
}

#[test]
fn a_failed_handler_keeps_nothing() -> TestResult {
    let host = RhaiHost::default();
    let script = host.compile("fn act() { save(\"a\", 1); boom() }\nui_button(\"Go\", \"act\")")?;
    let input = WidgetInput::default();
    assert!(host.act(&script, &input, "act", None).is_err());
    // The next run starts from its own input, not from what the failed one left.
    let kept =
        host.compile("fn look() { save(\"b\", load(\"a\", 0)) }\nui_button(\"L\", \"look\")")?;
    let storage = host.act(&kept, &input, "look", None)?;
    assert_eq!(storage.get("a"), None);
    assert_eq!(storage.get("b"), Some(&json!(0)));
    Ok(())
}

#[test]
fn trying_a_script_out_presses_every_control() {
    let host = RhaiHost::default();
    let input = WidgetInput::default();
    let check = |text: &str| {
        host.compile(text)
            .and_then(|script| host.check(&script, &input))
            .map_or_else(|e| e.to_string(), |_| "fine".to_owned())
    };
    assert_eq!(
        check(r#"fn act() { save("a", 1); } ui_button("Go", "act")"#),
        "fine"
    );
    let why = check("fn act() {\n  save(\"a\", nope);\n}\nui_button(\"Go\", \"act\")");
    assert!(
        why.contains("pressing \"Go\"") && why.contains("nope") && why.contains("line 2"),
        "{why}"
    );
    // It draws, but not once the box is ticked.
    let why = check("if load(\"on\", false) { oops() }\nui_checkbox(\"On\", \"on\")");
    assert!(
        why.contains("pressing \"On\"") && why.contains("oops"),
        "{why}"
    );
    let why = check("ui_button(\"Go\", \"gone\")");
    assert!(why.contains("fn gone()"), "{why}");
}

#[test]
fn mistakes_are_explained_with_their_line() {
    for (script, line, says) in [
        ("let x = 1;\nui_labl(\"a\")", "line 2", "ui_labl"),
        ("let x = ;\nui_label(1)", "line 1", ""),
        (
            "ui_column([\n  ui_label(\"a\"),\n  ui_badge(\"b\", \"red\")\n])",
            "line 3",
            "unknown tone \"red\"",
        ),
        ("\nui_column([1, [2]])", "line 2", "item 2"),
        ("let x = ui_label(\"a\");", "", "semicolon"),
        ("ui_progress(\"x\", ())", "line 1", "expected a number"),
        (
            "ui_label(format_time(\"%Q\"))",
            "line 1",
            "not a valid pattern",
        ),
        ("let b = ();\nui_progress(\"x\", b / 100.0)", "line 2", ""),
        ("ui_label(\"x\".sleep())", "line 1", ""),
    ] {
        let why = failure(script);
        assert!(
            why.contains(line) && why.contains(says),
            "{script:?} gave {why:?}"
        );
        assert!(!why.starts_with("it drew"), "{why}");
    }
}

#[test]
fn a_timer_is_set_only_for_what_needs_one() -> TestResult {
    let refresh = |script: &str| draw(script).map(|o| o.refresh.map(|r| r.as_secs()));
    assert_eq!(refresh("ui_label(state.power.profile)")?, None);
    // A clock runs as often as what it shows changes.
    assert_eq!(refresh("ui_label(format_time(\"%H:%M\"))")?, Some(60));
    assert_eq!(refresh("ui_label(clock_time())")?, Some(60));
    assert_eq!(refresh("ui_label(format_time(\"%H:%M:%S\"))")?, Some(1));
    assert_eq!(refresh("clock_time(); ui_label(now().hour)")?, Some(1));
    let both = "ui_label(`${clock_time()} ${state.system.load}`)";
    assert_eq!(refresh(both)?, Some(2), "the faster of the two");
    assert_eq!(
        refresh("ui_sparkline(\"\", state.system.cpu_history)")?,
        Some(2)
    );
    assert_eq!(
        refresh("refresh_every(30); ui_label(now().hour)")?,
        Some(30)
    );
    assert_eq!(
        refresh("refresh_every(0.001); ui_label(1)")?,
        Some(1),
        "never faster"
    );
    assert_eq!(refresh("refresh_every(1e30); ui_label(1)")?, Some(3600));
    assert_eq!(draw("widget_width(9999); ui_label(1)")?.width, Some(480));
    Ok(())
}

#[test]
fn hostile_scripts_end_quickly_with_an_error() {
    let deep = "let n = 1; loop { n = ui_column([n]); }";
    let maps = "let n = #{ kind: \"label\", text: \"x\" }; \
                for i in 0..5000 { n = #{ kind: \"column\", children: [n] }; } n";
    for script in [
        "loop { }",
        "fn f(n) { f(n + 1) } f(0)",
        "let a = []; loop { a.push(a); }",
        "let s = \"x\"; loop { s += s; }",
        "let a = []; loop { a.push(\"xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx\"); }",
        "let a = []; a.pad(1000000000, 1); ui_label(1)",
        "let b = blob(1000000000); ui_label(1)",
        "let s = \"x\"; s.pad(1000000000, 'x'); ui_label(1)",
        "let a = []; let f = || a; a.push(f); a.push(a); a",
        "sleep(60); ui_label(1)",
        "sleep(60.0); ui_label(1)",
        "eval(\"ui_label(1)\")",
        "import \"/etc/passwd\" as p; ui_label(1)",
        "throw ui_label(1)",
        "refresh_every(0.0 / 0.0); ui_label(1)",
        // From the security review: other ways to what is switched off.
        "Fn(\"sleep\").call(60); ui_label(1)",
        "[60].map(\"sleep\"); ui_label(1)",
        "Fn(\"eval\").call(\"ui_label(1)\")",
        "let p = \"/etc/hostname\"; import p as f; ui_label(1)",
        "open_file(\"/etc/hostname\"); ui_label(1)",
        "ui_label(env(\"HOME\"))",
        "ui_label(state.wm.focused_title)",
        "ui_label(\"y\".to_upper().pad(600, 'z'))",
        deep,
        maps,
    ] {
        let started = Instant::now();
        assert!(draw(script).is_err(), "{script}");
        assert!(started.elapsed() < Duration::from_secs(3), "{script}");
    }
}

/// Scripts that work a parser or its constant folding hard, or lock a shared value twice, from
/// the security review: whatever they come to, they come to an end and take no memory for it.
#[test]
fn compiler_bombs_and_shared_closures_end() -> TestResult {
    use std::fmt::Write as _;
    let mut folded = format!("const C0 = \"{}\";\n", "x".repeat(64));
    for i in 1..=20 {
        writeln!(folded, "const C{i} = C{0} + C{0};", i - 1)?;
    }
    folded.push_str("ui_label(C20.len)");
    let nested = |open: &str, close: &str| {
        let (open, close) = (open.repeat(10_000), close.repeat(10_000));
        format!("let a = {open}1{close}; ui_label(1)")
    };
    let refused = [folded, nested("(", ")"), nested("[", "]"), nested("-", "")];
    let shared = [
        "let x = 1; let f = || { x += 1; x }; x += f.call(); ui_label(x)",
        "let x = [1]; let f = || { x.push(1); 1 }; x.push(f.call()); ui_label(x.len)",
        "let x = [3,2,1]; x.sort(|a, b| { x.push(1); a - b }); ui_label(x.len)",
        "let x = #{}; let f = || x; x.me = x; x.f = f; ui_label(x.to_string())",
    ]
    .map(str::to_owned);
    let (send, ended) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .stack_size(8 * 1024 * 1024)
        .spawn(move || {
            for script in refused {
                let _ = send.send(draw(&script).is_err());
            }
            for script in shared {
                let _ = draw(&script);
                let _ = send.send(true);
            }
        })?;
    for n in 0..8 {
        let fine = ended.recv_timeout(Duration::from_secs(60))?;
        assert!(fine, "script {n} was not refused");
    }
    Ok(())
}

#[test]
fn work_that_is_cheap_to_count_but_slow_to_do_hits_the_time_limit() -> TestResult {
    let host = RhaiHost::new(SandboxLimits {
        max_operations: 0,
        max_time: Duration::from_millis(60),
        ..SandboxLimits::default()
    });
    let started = Instant::now();
    let script = host.compile("loop { }")?;
    let result = host.draw(&script, &WidgetInput::default());
    assert!(
        matches!(result, Err(RhaiHostError::TimeLimitExceeded { .. })),
        "{result:?}"
    );
    assert!(started.elapsed() < Duration::from_secs(2));
    // Inside a function the limit is still recognised for what it is.
    let script = host.compile("fn spin() { loop { } } ui_button(\"S\", \"spin\")")?;
    let result = host.act(&script, &WidgetInput::default(), "spin", None);
    assert!(
        matches!(result, Err(RhaiHostError::TimeLimitExceeded { .. })),
        "{result:?}"
    );
    Ok(())
}

#[test]
fn nesting_is_limited_exactly() {
    let nested = |columns: usize| {
        let script = format!("{}1{}", "ui_column([".repeat(columns), "])".repeat(columns));
        let host = RhaiHost::new(SandboxLimits {
            max_expr_depth: 0,
            ..SandboxLimits::default()
        });
        host.compile(&script)
            .and_then(|s| host.draw(&s, &WidgetInput::default()))
    };
    assert!(nested(MAX_UI_DEPTH - 1).is_ok());
    let over = nested(MAX_UI_DEPTH);
    assert!(over.is_err(), "{over:?}");
}

#[test]
fn nothing_runs_in_a_blackout_or_behind_the_lock() -> TestResult {
    let host = RhaiHost::default();
    let script = host.compile("fn act() { } ui_button(\"Go\", \"act\")")?;
    let blocked = |r: Result<(), RhaiHostError>| {
        assert!(
            matches!(r, Err(RhaiHostError::BlockedByPrivacyBlackout)),
            "{r:?}"
        );
    };
    for (active, session_locked) in [(true, false), (false, true)] {
        let snapshot = StateSnapshot {
            privacy: PrivacyState {
                active,
                session_locked,
                ..PrivacyState::default()
            },
            ..StateSnapshot::default()
        };
        let input = WidgetInput::new(&snapshot, &SystemReadings::default());
        blocked(host.draw(&script, &input).map(drop));
        blocked(host.act(&script, &input, "act", None).map(drop));
        blocked(host.check(&script, &input).map(drop));
        blocked(host.render_sprout("ui_label(1)", &snapshot).map(drop));
    }
    Ok(())
}

#[test]
fn stored_values_reach_the_script_and_a_checkbox_shows_its_key() -> TestResult {
    let host = RhaiHost::default();
    let script = host.compile(
        r#"ui_column([ui_checkbox("Milk", "milk"), ui_label(load("list", ["none"])[0])])"#,
    )?;
    let mut storage = WidgetStorage::default();
    storage.set("milk", json!(true))?;
    storage.set("list", json!(["first", "second"]))?;
    let input = WidgetInput {
        storage,
        ..WidgetInput::default()
    };
    let UiNode::Column { children } = host.draw(&script, &input)?.tree else {
        return Err("no column".into());
    };
    assert!(matches!(
        children.first(),
        Some(UiNode::Checkbox { checked: true, .. })
    ));
    assert!(matches!(children.get(1), Some(UiNode::Label { text, .. }) if text == "first"));
    Ok(())
}

#[test]
fn an_alert_is_set_by_a_handler_for_a_time_to_come() -> TestResult {
    let host = RhaiHost::default();
    let script = host.compile(
        r#"fn at(s) { alert_at(now().unix + s, "Tea\nis <b>ready</b>"); } fn off() { alert_at(()); }
           fn mute() { alert_at(now().unix + 5, " "); }
           ui_label("x")"#,
    )?;
    let mut input = WidgetInput::default();
    let now = input.now.timestamp();
    input.storage = host.act(&script, &input, "at", Some(&json!(60)))?;
    let alert = input.storage.alert().ok_or("no alert")?;
    assert_eq!(
        (alert.at, alert.text.as_str()),
        (now + 60, "Tea is <b>ready</b>")
    );
    for bad in [0, -5, 8 * 24 * 3600] {
        assert!(host.act(&script, &input, "at", Some(&json!(bad))).is_err());
    }
    assert!(host.act(&script, &input, "mute", None).is_err());
    let off = host.act(&script, &input, "off", None)?;
    assert_eq!(off.alert(), None);
    assert!(failure("alert_at(now().unix + 60, \"x\"); ui_label(1)").contains("handler"));
    Ok(())
}
