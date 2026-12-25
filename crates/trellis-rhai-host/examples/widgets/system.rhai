// The system at a glance: sound, power, windows and whether the microphone is listening.
let battery = state.power.battery_pct;
let volume = state.audio.sink_volume_pct;
let profile = state.power.profile;
widget_width(280);

ui_column([
    ui_progress(if state.audio.sink_muted { "Volume (muted)" } else { "Volume" },
        volume / 100.0),
    if battery != () {
        ui_progress(if state.power.charging { "Battery, charging" } else { "Battery" },
            battery / 100.0)
    },
    ui_row([
        ui_metric("Workspace", `${state.wm.workspace}`),
        ui_metric("Windows", `${state.wm.window_count}`),
    ]),
    ui_label("Power: " + if profile == "PowerSaver" { "saver" } else { profile.to_lower() }, "muted"),
    if state.audio.mic_hot { ui_badge("Microphone in use", "danger") },
])
