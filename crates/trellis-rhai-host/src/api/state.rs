//! The read-only `state` variable: a projection of the desktop's State Graph and of the
//! machine readings the host takes.
//!
//! Only what a widget can sensibly show is here. Window lists, health messages and
//! configuration are left out: a script has no use for them that would justify the exposure.
//! So are window titles: a web page chooses its own, and a widget could hand it to the AI.

use rhai::{Dynamic, Map};
use trellis_proto::{BatteryStatus, PowerProfile, StateSnapshot};

/// Most samples kept in each of [`SystemReadings`]' histories.
pub const MAX_HISTORY: usize = 60;

/// Machine readings, taken by the host (never by the script). A reading the machine does not
/// offer is `None` and reaches the script as `()`.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SystemReadings {
    /// Processor use over the last sampling interval, in percent.
    pub cpu_pct: Option<f64>,
    /// Memory in use, in percent.
    pub memory_pct: Option<f64>,
    /// Memory in use, in GiB.
    pub memory_used_gb: Option<f64>,
    /// Memory installed, in GiB.
    pub memory_total_gb: Option<f64>,
    /// Processor temperature in °C.
    pub temperature_c: Option<f64>,
    /// One-minute load average.
    pub load: Option<f64>,
    /// Seconds since boot.
    pub uptime_secs: Option<i64>,
    /// Recent [`Self::cpu_pct`] values, oldest first.
    pub cpu_history: Vec<f64>,
    /// Recent [`Self::memory_pct`] values, oldest first.
    pub memory_history: Vec<f64>,
    /// Recent [`Self::temperature_c`] values, oldest first.
    pub temperature_history: Vec<f64>,
}

fn optional<T: Into<Dynamic>>(value: Option<T>) -> Dynamic {
    value.map_or(Dynamic::UNIT, Into::into)
}

fn text(value: Option<&String>) -> Dynamic {
    value.cloned().unwrap_or_default().into()
}

fn history(values: &[f64]) -> Dynamic {
    let skip = values.len().saturating_sub(MAX_HISTORY);
    values
        .iter()
        .skip(skip)
        .map(|v| Dynamic::from(*v))
        .collect::<rhai::Array>()
        .into()
}

const fn profile_name(profile: PowerProfile) -> &'static str {
    match profile {
        PowerProfile::PowerSaver => "PowerSaver",
        PowerProfile::Balanced => "Balanced",
        PowerProfile::Performance => "Performance",
    }
}

fn count(items: usize) -> Dynamic {
    i64::try_from(items).unwrap_or(i64::MAX).into()
}

fn map<const N: usize>(entries: [(&str, Dynamic); N]) -> Dynamic {
    entries
        .into_iter()
        .map(|(key, value)| (key.into(), value))
        .collect::<Map>()
        .into()
}

fn audio(snapshot: &StateSnapshot) -> Dynamic {
    let audio = &snapshot.audio;
    map([
        ("sink_name", text(audio.default_sink_name.as_ref())),
        ("sink_volume_pct", i64::from(audio.sink_volume_pct).into()),
        ("sink_muted", audio.sink_muted.into()),
        ("mic_hot", audio.is_mic_hot().into()),
    ])
}

fn power(snapshot: &StateSnapshot) -> Dynamic {
    let power = &snapshot.power;
    let charging = power.battery_status == BatteryStatus::Charging;
    map([
        ("battery_pct", optional(power.battery_pct.map(i64::from))),
        ("charging", charging.into()),
        ("on_ac_power", power.on_ac_power.into()),
        ("lid_closed", power.lid_closed.into()),
        ("profile", profile_name(power.profile).into()),
    ])
}

fn wm(snapshot: &StateSnapshot) -> Dynamic {
    let tags = snapshot.wm.outputs.first().map_or(1, |o| o.selected_tags);
    let workspace = tags.trailing_zeros().saturating_add(1).min(9);
    map([
        ("output_count", count(snapshot.wm.outputs.len())),
        ("window_count", count(snapshot.wm.windows.len())),
        ("workspace", i64::from(workspace).into()),
    ])
}

/// What makes one part of `state`.
type Part = (&'static str, fn(&StateSnapshot) -> Dynamic);

/// The parts of `state` that come from the desktop, and so can change at any time.
const PARTS: [Part; 3] = [("audio", audio), ("power", power), ("wm", wm)];

/// The names of the parts of `state` in which a script sees `new` differ from `old`. Most of
/// what happens on a desktop, such as a window that changes its title, is not among them.
#[must_use]
pub fn changed_parts(old: &StateSnapshot, new: &StateSnapshot) -> Vec<&'static str> {
    // Values of a script cannot be compared, but what they print as can: maps are sorted.
    let differs = |part: fn(&StateSnapshot) -> Dynamic| {
        format!("{:?}", part(old)) != format!("{:?}", part(new))
    };
    let changed = PARTS.into_iter().filter(|(_, part)| differs(*part));
    changed.map(|(name, _)| name).collect()
}

/// The names of the parts of `state`, as [`changed_parts`] has them, that `script` may read.
/// When in doubt that is all of them: a script can go through `state` without naming a part.
#[must_use]
pub fn parts_read(script: &str) -> Vec<&'static str> {
    if !script.contains("state") {
        return Vec::new();
    }
    let all = || PARTS.into_iter().map(|(name, _)| name);
    let named: Vec<_> = all().filter(|name| script.contains(name)).collect();
    if named.is_empty() && !script.contains("system") {
        return all().collect();
    }
    named
}

/// The `state` variable for `snapshot` and `system`.
pub fn state_map(snapshot: &StateSnapshot, system: &SystemReadings) -> Dynamic {
    map([
        ("audio", audio(snapshot)),
        ("power", power(snapshot)),
        ("wm", wm(snapshot)),
        (
            "system",
            map([
                ("cpu_pct", optional(system.cpu_pct)),
                ("memory_pct", optional(system.memory_pct)),
                ("memory_used_gb", optional(system.memory_used_gb)),
                ("memory_total_gb", optional(system.memory_total_gb)),
                ("temperature_c", optional(system.temperature_c)),
                ("load", optional(system.load)),
                ("uptime_secs", optional(system.uptime_secs)),
                ("cpu_history", history(&system.cpu_history)),
                ("memory_history", history(&system.memory_history)),
                ("temperature_history", history(&system.temperature_history)),
            ]),
        ),
    ])
}

/// Every field of `state` as `(path, what it is)`, for the reference.
pub const STATE_FIELDS: &[(&str, &str)] = &[
    (
        "state.power.battery_pct",
        "battery charge 0-100, or () on a machine without one",
    ),
    ("state.power.charging", "true while the battery charges"),
    ("state.power.on_ac_power", "true when plugged in"),
    ("state.power.lid_closed", "true when the lid is closed"),
    (
        "state.power.profile",
        "\"PowerSaver\", \"Balanced\" or \"Performance\"",
    ),
    (
        "state.audio.sink_volume_pct",
        "output volume in percent, up to 150",
    ),
    ("state.audio.sink_muted", "true when the output is muted"),
    ("state.audio.sink_name", "name of the output device"),
    (
        "state.audio.mic_hot",
        "true while something records the microphone",
    ),
    ("state.wm.window_count", "number of open windows"),
    ("state.wm.output_count", "number of screens"),
    ("state.wm.workspace", "workspace on display, 1-9"),
    ("state.system.cpu_pct", "processor use 0-100"),
    ("state.system.memory_pct", "memory use 0-100"),
    ("state.system.memory_used_gb", "memory in use, GiB"),
    ("state.system.memory_total_gb", "memory installed, GiB"),
    ("state.system.temperature_c", "processor temperature, °C"),
    ("state.system.load", "one-minute load average"),
    ("state.system.uptime_secs", "seconds since boot"),
    (
        "state.system.cpu_history",
        "array of the last 60 cpu_pct samples, oldest first",
    ),
    ("state.system.memory_history", "the same for memory_pct"),
    (
        "state.system.temperature_history",
        "the same for temperature_c",
    ),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_field_list_is_exactly_what_scripts_see() {
        let mut snapshot = StateSnapshot::default();
        snapshot.wm.outputs = vec![trellis_proto::OutputState {
            focused_title: Some("a page's own words".to_owned()),
            ..trellis_proto::OutputState::default()
        }];
        let state = state_map(&snapshot, &SystemReadings::default());
        assert!(!format!("{state:?}").contains("own words"), "window titles");
        let mut real = Vec::new();
        for (group, fields) in state.cast::<Map>() {
            for field in fields.cast::<Map>().keys() {
                real.push(format!("state.{group}.{field}"));
            }
        }
        let mut listed: Vec<String> = STATE_FIELDS.iter().map(|(p, _)| (*p).to_owned()).collect();
        real.sort();
        listed.sort();
        assert_eq!(real, listed);
    }

    #[test]
    fn only_what_a_script_sees_counts_as_changed() {
        let old = StateSnapshot {
            wm: trellis_proto::WmState {
                outputs: vec![trellis_proto::OutputState::default()],
                ..trellis_proto::WmState::default()
            },
            ..StateSnapshot::default()
        };
        assert_eq!(changed_parts(&old, &old), [""; 0]);
        let mut new = old.clone();
        for output in &mut new.wm.outputs {
            output.focused_title = Some("another title".to_owned());
        }
        assert_eq!(changed_parts(&old, &new), [""; 0], "a title");
        for output in &mut new.wm.outputs {
            output.selected_tags = 4;
        }
        assert_eq!(changed_parts(&old, &new), ["wm"]);
        new.audio.sink_volume_pct = 77;
        new.power.lid_closed = !old.power.lid_closed;
        assert_eq!(changed_parts(&old, &new), ["audio", "power", "wm"]);
    }

    #[test]
    fn a_script_reads_what_it_names_or_else_anything() {
        for (script, parts) in [
            ("ui_label(\"hi\")", &[][..]),
            ("state.system.load", &[]),
            ("let s = state; s.power.profile", &["power"]),
            ("state.wm.workspace + state.audio.mic_hot", &["audio", "wm"]),
            ("for part in state.keys() { }", &["audio", "power", "wm"]),
        ] {
            assert_eq!(parts_read(script), parts, "{script}");
        }
    }

    #[test]
    fn histories_are_bounded_to_the_newest() {
        let values: Vec<f64> = (0..100_u8).map(f64::from).collect();
        let kept = history(&values).cast::<rhai::Array>();
        assert_eq!(kept.len(), MAX_HISTORY);
        assert_eq!(kept.last().and_then(|v| v.as_float().ok()), Some(99.0));
    }
}
