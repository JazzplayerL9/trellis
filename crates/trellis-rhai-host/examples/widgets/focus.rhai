// A focus timer that counts the rounds you finish.
fn start(minutes) {
    let end = now().unix + minutes * 60;
    save("ends", end);
    save("length", minutes * 60);
    // Said even if the widget is off the screen by then.
    alert_at(end, "Time is up. Take a break.");
}
fn stop() {
    save("ends", ());
    alert_at(());
}
fn finish() {
    save("ends", ());
    save("rounds", load("rounds", 0) + 1);
}

let ends = load("ends", 0);
let length = load("length", 1500);
let left = ends - now().unix;
let rounds = load("rounds", 0);
let tally = if rounds == 1 { "1 round done" } else { `${rounds} rounds done` };

if ends == 0 {
    refresh_every(3600);
    ui_column([
        ui_heading("Focus"),
        ui_big("Ready?"),
        ui_label(tally, "muted"),
        ui_row([ui_button("25 min", "start", 25), ui_button("50 min", "start", 50)]),
    ])
} else if left > 0 {
    ui_column([
        ui_heading("Focus"),
        ui_big(format_duration(left), "accent"),
        ui_progress("until " + clock_time(ends), 1.0 - left / length.to_float()),
        ui_button("Stop", "stop"),
    ])
} else {
    ui_column([
        ui_heading("Focus"),
        ui_big("Done", "success"),
        ui_label("Take a break.", "muted"),
        ui_button("Count it", "finish"),
    ])
}
