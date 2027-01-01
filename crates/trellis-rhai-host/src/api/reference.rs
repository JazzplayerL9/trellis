//! The widget API described for whoever writes a script: a person, or the desktop's AI
//! through its `widget_reference` tool.
//!
//! [`FUNCTIONS`] has one entry per callable name. The tests run every example in the real
//! sandbox and require the entries and the registered names to be the same set, so the text a
//! model works from always matches what this build accepts.

use std::fmt::Write as _;

use super::own::{REFRESH_RANGE, WIDTH_RANGE};
use super::state::STATE_FIELDS;
use crate::storage::{MAX_KEYS, MAX_STORAGE_BYTES};
use crate::ui_tree::{BadgeTone, MAX_SPARKLINE_POINTS, MAX_UI_NODES, MAX_UI_TREE_TEXT};

/// One documented function.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FunctionDoc {
    /// The name scripts call.
    pub name: &'static str,
    /// How it is called, optional arguments in brackets.
    pub usage: &'static str,
    /// What it does.
    pub about: &'static str,
    /// A whole script using it.
    pub example: &'static str,
}

const fn doc(
    name: &'static str,
    usage: &'static str,
    about: &'static str,
    example: &'static str,
) -> FunctionDoc {
    FunctionDoc {
        name,
        usage,
        about,
        example,
    }
}

/// Every function a script can call.
pub const FUNCTIONS: &[FunctionDoc] = &[
    doc(
        "ui_column",
        "ui_column([items])",
        "Stacks items downwards. Items that are () are skipped.",
        r#"ui_column([ui_heading("Hi"), if state.audio.sink_muted { ui_badge("MUTED") }])"#,
    ),
    doc(
        "ui_row",
        "ui_row([items])",
        "Places items side by side, sharing the width.",
        r#"ui_row([ui_metric("A", 1), ui_metric("B", 2)])"#,
    ),
    doc(
        "ui_heading",
        "ui_heading(text)",
        "A section title.",
        r#"ui_heading("Today")"#,
    ),
    doc(
        "ui_label",
        "ui_label(text[, tone])",
        "Body text; long text wraps.",
        r#"ui_label("Nothing planned", "muted")"#,
    ),
    doc(
        "ui_big",
        "ui_big(text[, tone])",
        "Large display text for the one thing that matters: a clock, a countdown.",
        r#"ui_big(clock_time(), "accent")"#,
    ),
    doc(
        "ui_metric",
        "ui_metric(label, value[, unit])",
        "A tile with a small caption and a value.",
        r#"ui_metric("Windows", state.wm.window_count, "open")"#,
    ),
    doc(
        "ui_progress",
        "ui_progress(label, fraction[, tone])",
        "A bar; fraction is 0.0 to 1.0.",
        r#"ui_progress("Volume", state.audio.sink_volume_pct / 100.0)"#,
    ),
    doc(
        "ui_ring",
        "ui_ring(fraction, text, caption[, tone])",
        "A round gauge with short text inside and a caption below. Several fit in a ui_row.",
        r#"ui_ring(0.82, "82%", "Battery", "success")"#,
    ),
    doc(
        "ui_sparkline",
        "ui_sparkline(label, [numbers])",
        "A small line chart.",
        r#"ui_sparkline("CPU", state.system.cpu_history)"#,
    ),
    doc(
        "ui_badge",
        "ui_badge(text[, tone])",
        "A small coloured pill.",
        r#"ui_badge("ON AC", "accent")"#,
    ),
    doc(
        "ui_separator",
        "ui_separator()",
        "A thin line.",
        "ui_column([1, ui_separator(), 2])",
    ),
    doc(
        "ui_button",
        "ui_button(label, \"handler\"[, argument])",
        "A button. Clicking it calls the function of that name in this script, with the argument if given.",
        r#"fn add(n) { save("n", load("n", 0) + n); }
ui_row([ui_big(load("n", 0)), ui_button("+1", "add", 1)])"#,
    ),
    doc(
        "ui_checkbox",
        "ui_checkbox(label, \"key\")",
        "A checkbox stored under that key; clicking flips it, no handler needed. load(key, false) reads it.",
        r#"ui_checkbox("Water the plants", "plants")"#,
    ),
    doc(
        "now",
        "now()",
        "The time now, with fields year, month, day, hour, minute, second, weekday (1 = Monday) and unix (seconds).",
        r#"ui_label(if now().hour < 12 { "Good morning" } else { "Good day" })"#,
    ),
    doc(
        "clock_time",
        "clock_time([unix])",
        "The time of day now, or of a unix time, as the user's clock shows it: \"14:30\" or \"2:30 PM\". Use this rather than format_time for a time of day.",
        r"ui_big(clock_time())",
    ),
    doc(
        "format_time",
        "format_time([unix, ]pattern)",
        "The time now, or a unix time, as text, for dates and seconds. strftime patterns: %A %-d %B, %S.",
        r#"ui_label(format_time("%A %-d %B"))"#,
    ),
    doc(
        "time_at",
        "time_at(when)",
        "Unix seconds of \"17:00\" or \"5:00 PM\" today, \"2026-12-31\" or \"2026-12-31 18:00\".",
        r#"ui_label("until " + clock_time(time_at("17:00")))"#,
    ),
    doc(
        "seconds_until",
        "seconds_until(when)",
        "Seconds until then. A time of day means its next occurrence; a past date gives a negative number.",
        r#"ui_big(format_duration(seconds_until("5:00 PM")))"#,
    ),
    doc(
        "format_duration",
        "format_duration(seconds)",
        "Like \"2:05:09\" or \"4:59\".",
        r"ui_big(format_duration(299))",
    ),
    doc(
        "describe_duration",
        "describe_duration(seconds)",
        "Like \"2h 5m\" or \"3 days\".",
        r#"ui_label("up " + describe_duration(7509))"#,
    ),
    doc(
        "fmt",
        "fmt(number, decimals)",
        "A number with that many decimals, as text.",
        r"ui_label(fmt(3.14159, 2))",
    ),
    doc(
        "load",
        "load(\"key\", default)",
        "This widget's stored value, or the default if nothing is stored.",
        r#"ui_label(load("note", "nothing yet"))"#,
    ),
    doc(
        "save",
        "save(\"key\", value)",
        "Stores text, a number, a boolean, an array or a map; save(key, ()) removes it. Only inside a handler.",
        r#"fn reset() { save("count", 0); }
ui_button("Reset", "reset")"#,
    ),
    doc(
        "alert_at",
        "alert_at(unix, text)",
        "Has the desktop tell the user text at that time, in a notification with the widget's name, even if the widget is off the screen then. For timers: store the end time, and set this beside it. One per widget; alert_at(()) takes it back. Only inside a handler.",
        r#"fn start() { let end = now().unix + 300; save("ends", end); alert_at(end, "Tea is ready"); }
fn stop() { save("ends", ()); alert_at(()); }
ui_row([ui_button("5 min", "start"), ui_button("Stop", "stop")])"#,
    ),
    doc(
        "refresh_every",
        "refresh_every(seconds)",
        "How often to run again. Rarely needed: a script that reads the clock already runs whenever what it shows of it changes (every second, or every minute if it shows no seconds), one that reads state.system every 2 seconds, any other when a part of state that it names changes.",
        "refresh_every(60); ui_label(clock_time())",
    ),
    doc(
        "widget_width",
        "widget_width(pixels)",
        "The widget's width; the default is 260. The height follows the contents.",
        r#"widget_width(180); ui_label("narrow")"#,
    ),
];

/// A complete widget shown at the end of the reference.
pub const FULL_EXAMPLE: &str = r#"// A focus timer: 25 minutes, with start and stop.
fn start() { save("ends", now().unix + 25 * 60); }
fn stop() { save("ends", ()); }

let ends = load("ends", 0);
let left = ends - now().unix;
if ends == 0 {
    ui_column([ui_heading("Focus"), ui_big("25:00", "muted"), ui_button("Start", "start")])
} else if left > 0 {
    ui_column([
        ui_heading("Focus"),
        ui_big(format_duration(left), "accent"),
        ui_progress("", 1.0 - left / 1500.0),
        ui_button("Stop", "stop"),
    ])
} else {
    ui_column([ui_heading("Focus"), ui_big("Done", "success"), ui_button("Again", "start")])
}
"#;

/// The whole reference as Markdown.
#[must_use]
pub fn reference() -> String {
    let mut out = String::from(
        "# Desktop widgets\n\n\
         A widget is a short Rhai script. It runs from top to bottom each time the widget may \
         have changed, and its last expression, without a semicolon, is what is shown: one ui_ \
         element, usually a ui_column. The desktop draws the frame, the name, the colours and \
         the fonts.\n\n\
         ## Functions\n",
    );
    for f in FUNCTIONS {
        let _ = write!(out, "\n`{}`: {}\n", f.usage, f.about);
        let _ = writeln!(out, "```\n{}\n```", f.example);
    }
    let tones: Vec<&str> = BadgeTone::NAMES.iter().map(|(name, _)| *name).collect();
    let _ = write!(out, "\nTones: {}.\n\n## Readings\n\n", tones.join(", "));
    for (path, about) in STATE_FIELDS {
        let _ = writeln!(out, "- `{path}`: {about}");
    }
    let _ = write!(
        out,
        "\nAny reading may be () when the machine does not have it, so check before doing \
         arithmetic: `if b == () {{ 0 }} else {{ b }}`.\n\n\
         ## Rhai in brief\n\n\
         `let x = 1;` `if a {{ b }} else {{ c }}` gives a value. Text with values: `` `${{x}}%` ``. \
         Arrays `[1, 2]`, maps `#{{ a: 1 }}`, `for x in list {{ }}`, `list.map(|x| x * 2)`, \
         `list.push(x)`. Dividing whole numbers drops the rest: write `x / 100.0`. A `fn` sees \
         only its arguments, `state` and the functions above, not the script's `let` \
         variables.\n\n\
         ## Limits\n\n\
         No files, network, processes, text input or `eval`. At most {MAX_UI_NODES} elements, \
         {MAX_UI_TREE_TEXT} bytes of text, \
         {MAX_SPARKLINE_POINTS} points in a sparkline, {MAX_KEYS} stored keys and \
         {MAX_STORAGE_BYTES} bytes stored; width {} to {} pixels; refresh {} to {} seconds.\n\n\
         ## A complete widget\n\n```\n{FULL_EXAMPLE}```\n",
        WIDTH_RANGE.start(),
        WIDTH_RANGE.end(),
        REFRESH_RANGE.start(),
        REFRESH_RANGE.end(),
    );
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sandbox::{RhaiHost, WidgetInput};

    #[test]
    fn every_function_is_documented_and_every_entry_exists() {
        let host = RhaiHost::default();
        let mut real: Vec<&str> = host.function_names().to_vec();
        let mut listed: Vec<&str> = FUNCTIONS.iter().map(|f| f.name).collect();
        real.sort_unstable();
        listed.sort_unstable();
        assert_eq!(real, listed);
    }

    #[test]
    fn every_example_runs_and_uses_its_function() -> Result<(), String> {
        let host = RhaiHost::default();
        let input = WidgetInput::default();
        let examples = FUNCTIONS
            .iter()
            .map(|f| (f.name, f.example))
            .chain(std::iter::once(("load", FULL_EXAMPLE)));
        for (name, example) in examples {
            assert!(example.contains(&format!("{name}(")), "{name}");
            let script = host.compile(example).map_err(|e| format!("{name}: {e}"))?;
            host.check(&script, &input)
                .map_err(|e| format!("{name}: {e}"))?;
        }
        Ok(())
    }

    #[test]
    fn the_text_covers_everything_and_stays_short_enough_for_a_small_model() {
        let text = reference();
        for f in FUNCTIONS {
            assert!(text.contains(f.usage), "{}", f.name);
        }
        for (path, _) in STATE_FIELDS {
            assert!(text.contains(path), "{path}");
        }
        assert!(text.len() < 12_000, "{} bytes", text.len());
    }
}
