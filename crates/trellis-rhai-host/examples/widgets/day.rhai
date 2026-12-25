// The clock, the battery and a countdown to the end of the working day.
let battery = state.power.battery_pct;
let left = seconds_until("5:00 PM");
let working = left <= 8 * 3600;

ui_column([
    ui_label(format_time("%A %-d %B"), "muted"),
    ui_big(clock_time()),
    ui_separator(),
    ui_row([
        if battery != () {
            ui_ring(battery / 100.0, `${battery}%`,
                if state.power.charging { "charging" } else { "battery" },
                if battery <= 20 { "danger" } else { "success" })
        },
        ui_ring(if working { 1.0 - left / 28800.0 } else { 0.0 },
            describe_duration(left), "until " + clock_time(time_at("5:00 PM")), "accent"),
    ]),
])
