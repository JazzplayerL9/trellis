// Processor, memory and temperature at a glance.
fn or_zero(v) { if v == () { 0.0 } else { v } }
fn tone(v, warm, hot) {
    if v >= hot { "danger" } else if v >= warm { "warning" } else { "accent" }
}

let s = state.system;
let cpu = or_zero(s.cpu_pct);
let memory = or_zero(s.memory_pct);
let heat = or_zero(s.temperature_c);
widget_width(300);

ui_column([
    ui_row([
        ui_ring(cpu / 100.0, fmt(cpu, 0) + "%", "CPU", tone(cpu, 70, 90)),
        ui_ring(memory / 100.0, fmt(memory, 0) + "%", "memory", tone(memory, 75, 90)),
        if s.temperature_c != () {
            ui_ring(heat / 100.0, fmt(heat, 0) + "°", "heat", tone(heat, 75, 90))
        },
    ]),
    ui_sparkline("CPU, last 2 minutes", s.cpu_history),
    ui_label("up " + describe_duration(or_zero(s.uptime_secs).to_int()), "muted"),
])
