//! The read-only `state` variable: a projection of the desktop's State Graph and of the
//! machine readings the host takes, both by way of the named values ([`trellis_values`]), which
//! know how old they are.
//!
//! Only what a widget can sensibly show is here. Window lists, health messages and
//! configuration are left out: a script has no use for them that would justify the exposure.
//! So are window titles: a web page chooses its own, and a widget could hand it to the AI.
//!
//! The names of running programs ([`BUSY_PROGRAMS`]) say what the user is doing. Only a script
//! that names them gets them, and the host lets nothing of such a script reach the AI: it cannot
//! store anything, its error messages are left out, and the picture of it that the AI gets is
//! made with [`SystemReadings::with_example_programs`].

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use rhai::{Dynamic, Map};
use trellis_proto::{BatteryStatus, PowerProfile, StateSnapshot};
use trellis_values::{Freshness, Lifetime, Value, Values};

/// Most samples kept in each of [`SystemReadings`]' histories.
pub const MAX_HISTORY: usize = 60;

/// Most programs in [`SystemReadings::busy_programs`].
pub const MAX_BUSY_PROGRAMS: usize = 5;

/// The field of `state.system` with the names of running programs.
pub const BUSY_PROGRAMS: &str = "busy_programs";

/// A program and what it takes, all its processes together.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct BusyProgram {
    /// Its name, as the kernel knows it.
    pub name: String,
    /// Its share of the whole processor, in percent.
    pub cpu_pct: f64,
    /// Memory it does not share with others, in GiB.
    pub memory_gb: f64,
}

impl BusyProgram {
    fn row(&self) -> BTreeMap<String, Value> {
        [
            ("name", Value::Text(self.name.clone())),
            ("cpu_pct", Value::Number(self.cpu_pct)),
            ("memory_gb", Value::Number(self.memory_gb)),
        ]
        .map(|(name, value)| (name.to_owned(), value))
        .into()
    }
}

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
    /// Room left for the user's files on the system's disk, in GiB.
    pub disk_free_gb: Option<f64>,
    /// Size of that disk, in GiB.
    pub disk_total_gb: Option<f64>,
    /// How full it is, in percent.
    pub disk_pct: Option<f64>,
    /// The programs that keep the processor busiest, the busiest first. `None` unless asked for.
    pub busy_programs: Option<Vec<BusyProgram>>,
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

impl SystemReadings {
    /// These readings with made-up programs, for a picture that leaves the machine.
    #[must_use]
    pub fn with_example_programs(mut self) -> Self {
        let example = |name: &str, cpu_pct, memory_gb| BusyProgram {
            name: name.to_owned(),
            cpu_pct,
            memory_gb,
        };
        self.busy_programs = Some(vec![
            example("example-browser", 12.5, 2.4),
            example("example-editor", 6.0, 0.8),
            example("example-player", 3.2, 0.3),
            example("example-mail", 1.1, 0.5),
            example("example-clock", 0.4, 0.1),
        ]);
        self
    }
}

/// How long a reading of the machine is good. They are taken every few seconds while somebody
/// wants them; one that is missing for this long comes from a sensor that no longer answers.
pub const READING_GOOD_FOR: Duration = Duration::from_secs(10);

const fn profile_name(profile: PowerProfile) -> &'static str {
    match profile {
        PowerProfile::PowerSaver => "PowerSaver",
        PowerProfile::Balanced => "Balanced",
        PowerProfile::Performance => "Performance",
    }
}

fn count(items: usize) -> Value {
    Value::Whole(i64::try_from(items).unwrap_or(i64::MAX))
}

/// Puts what scripts may know of the desktop into `values`, as of `now`. Each has the name that
/// scripts know it by, without `state.`.
pub fn publish_desktop(values: &mut Values, snapshot: &StateSnapshot, now: Instant) {
    let StateSnapshot { audio, power, .. } = snapshot;
    let tags = snapshot.wm.outputs.first().map_or(1, |o| o.selected_tags);
    let workspace = tags.trailing_zeros().saturating_add(1).min(9);
    let charging = power.battery_status == BatteryStatus::Charging;
    let battery = power
        .battery_pct
        .map_or(Value::Nothing, |pct| Value::Whole(i64::from(pct)));
    let sink = audio.default_sink_name.clone().unwrap_or_default();
    let volume = i64::from(audio.sink_volume_pct);
    for (name, value) in [
        ("audio.sink_name", Value::Text(sink)),
        ("audio.sink_volume_pct", Value::Whole(volume)),
        ("audio.sink_muted", Value::Flag(audio.sink_muted)),
        ("audio.mic_hot", Value::Flag(audio.is_mic_hot())),
        ("power.battery_pct", battery),
        ("power.charging", Value::Flag(charging)),
        ("power.on_ac_power", Value::Flag(power.on_ac_power)),
        ("power.lid_closed", Value::Flag(power.lid_closed)),
        (
            "power.profile",
            Value::Text(profile_name(power.profile).to_owned()),
        ),
        ("wm.output_count", count(snapshot.wm.outputs.len())),
        ("wm.window_count", count(snapshot.wm.windows.len())),
        ("wm.workspace", Value::Whole(i64::from(workspace))),
    ] {
        values.set(name, value, Lifetime::UntilChanged, now);
    }
}

/// Puts the readings of the machine taken at `now` into `values`. What could not be read keeps
/// its last value, which gets old.
pub fn publish_machine(values: &mut Values, system: &SystemReadings, now: Instant) {
    let number = |value: Option<f64>| value.map(Value::Number);
    let series = |samples: &[f64]| {
        let skip = samples.len().saturating_sub(MAX_HISTORY);
        Some(Value::Series(samples.iter().skip(skip).copied().collect()))
    };
    for (name, value) in [
        ("system.cpu_pct", number(system.cpu_pct)),
        ("system.memory_pct", number(system.memory_pct)),
        ("system.memory_used_gb", number(system.memory_used_gb)),
        ("system.memory_total_gb", number(system.memory_total_gb)),
        ("system.disk_free_gb", number(system.disk_free_gb)),
        ("system.disk_total_gb", number(system.disk_total_gb)),
        ("system.disk_pct", number(system.disk_pct)),
        (
            "system.busy_programs",
            system.busy_programs.as_ref().map(|programs| {
                let most = programs.iter().take(MAX_BUSY_PROGRAMS);
                Value::Rows(most.map(BusyProgram::row).collect())
            }),
        ),
        ("system.temperature_c", number(system.temperature_c)),
        ("system.load", number(system.load)),
        ("system.uptime_secs", system.uptime_secs.map(Value::Whole)),
        ("system.cpu_history", series(&system.cpu_history)),
        ("system.memory_history", series(&system.memory_history)),
        (
            "system.temperature_history",
            series(&system.temperature_history),
        ),
    ] {
        if let Some(value) = value {
            values.set(name, value, Lifetime::For(READING_GOOD_FOR), now);
        }
    }
}

fn to_script(value: &Value) -> Dynamic {
    match value {
        Value::Nothing => Dynamic::UNIT,
        Value::Flag(yes) => (*yes).into(),
        Value::Whole(number) => (*number).into(),
        Value::Number(number) => (*number).into(),
        Value::Text(text) => text.clone().into(),
        Value::Series(samples) => samples
            .iter()
            .map(|v| Dynamic::from(*v))
            .collect::<rhai::Array>()
            .into(),
        Value::Rows(rows) => rows
            .iter()
            .map(|row| {
                let fields = row.iter().map(|(name, v)| (name.into(), to_script(v)));
                Dynamic::from_map(fields.collect())
            })
            .collect::<rhai::Array>()
            .into(),
    }
}

/// The fields of [`STATE_FIELDS`] as `(group, field)`.
fn fields() -> impl Iterator<Item = (&'static str, &'static str)> {
    STATE_FIELDS
        .iter()
        .filter_map(|(path, _)| path.strip_prefix("state.")?.split_once('.'))
}

/// The groups of `state` that come from the desktop, and so can change at any time.
fn desktop_groups() -> Vec<&'static str> {
    let mut groups: Vec<_> = fields().map(|(group, _)| group).collect();
    groups.retain(|group| *group != "system");
    groups.sort_unstable();
    groups.dedup();
    groups
}

/// The groups of `state` that `script` may read, apart from `system`, which it gets whenever it
/// runs. When in doubt that is all of them: a script can go through `state` without naming a
/// group.
#[must_use]
pub fn groups_read(script: &str) -> Vec<&'static str> {
    if !script.contains("state") {
        return Vec::new();
    }
    let all = desktop_groups();
    let named: Vec<_> = all
        .iter()
        .copied()
        .filter(|name| script.contains(name))
        .collect();
    if named.is_empty() && !script.contains("system") {
        return all;
    }
    named
}

/// The `state` variable made of `values` at `now`. A value that is missing or too old to be
/// believed is `()`, and a history then empty: nobody should take it for the truth of now.
pub fn state_map(values: &Values, now: Instant) -> Dynamic {
    let mut state = Map::new();
    for (group, field) in fields() {
        let believed = values
            .get(&format!("{group}.{field}"))
            .filter(|entry| entry.freshness(now) == Freshness::Fresh);
        let value = match believed {
            Some(entry) => to_script(entry.value()),
            None if field.ends_with("_history") || field == BUSY_PROGRAMS => {
                rhai::Array::new().into()
            }
            None => Dynamic::UNIT,
        };
        let fields = state
            .entry(group.into())
            .or_insert_with(|| Dynamic::from_map(Map::new()));
        if let Some(mut fields) = fields.write_lock::<Map>() {
            fields.insert(field.into(), value);
        }
    }
    state.into()
}

/// Takes the names of running programs out of `state`, for a script that does not name them.
pub fn without_programs(state: &mut Dynamic) {
    if let Some(mut state) = state.write_lock::<Map>()
        && let Some(mut system) = state.get_mut("system").and_then(Dynamic::write_lock::<Map>)
    {
        system.insert(BUSY_PROGRAMS.into(), rhai::Array::new().into());
    }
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
    (
        "state.system.disk_free_gb",
        "room left on the system's disk, GiB",
    ),
    ("state.system.disk_total_gb", "size of that disk, GiB"),
    ("state.system.disk_pct", "how full it is 0-100"),
    (
        "state.system.busy_programs",
        "array of up to 5 programs, the busiest first, each #{ name, cpu_pct (of the whole \
         processor), memory_gb }; empty at first. Private: a script that names this cannot store \
         anything, and you see example programs in its picture, not the user's",
    ),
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
        let (mut values, now) = (Values::default(), Instant::now());
        publish_desktop(&mut values, &snapshot, now);
        publish_machine(&mut values, &SystemReadings::default(), now);
        for (name, _) in values.below("") {
            let path = format!("state.{name}");
            assert!(STATE_FIELDS.iter().any(|(p, _)| *p == path), "{path}");
        }
        let state = state_map(&values, now);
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

    /// The groups that differ for a script once `new` follows `old`.
    fn changed(old: &StateSnapshot, new: &StateSnapshot) -> Vec<&'static str> {
        let (mut values, now) = (Values::default(), Instant::now());
        publish_desktop(&mut values, old, now);
        let before = values.version();
        publish_desktop(&mut values, new, now);
        let mut groups = desktop_groups();
        groups.retain(|group| values.changed(group, before));
        groups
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
        assert_eq!(changed(&old, &old), [""; 0]);
        let mut new = old.clone();
        for output in &mut new.wm.outputs {
            output.focused_title = Some("another title".to_owned());
        }
        assert_eq!(changed(&old, &new), [""; 0], "a title");
        for output in &mut new.wm.outputs {
            output.selected_tags = 4;
        }
        assert_eq!(changed(&old, &new), ["wm"]);
        new.audio.sink_volume_pct = 77;
        new.power.lid_closed = !old.power.lid_closed;
        assert_eq!(changed(&old, &new), ["audio", "power", "wm"]);
    }

    /// A sensor that no longer answers must not leave a number that looks like one of now.
    #[test]
    fn a_reading_that_is_not_renewed_disappears_and_the_others_stay() {
        let start = Instant::now();
        let mut values = Values::default();
        let mut readings = SystemReadings {
            temperature_c: Some(61.0),
            load: Some(0.5),
            temperature_history: vec![60.0, 61.0],
            ..SystemReadings::default()
        };
        publish_machine(&mut values, &readings, start);
        readings.temperature_c = None;
        let field = |values: &Values, name: &str, at| {
            let system = state_map(values, at).cast::<Map>().remove("system");
            system.and_then(|s| s.cast::<Map>().remove(name))
        };
        let soon = start + Duration::from_secs(2);
        publish_machine(&mut values, &readings, soon);
        let temperature = |at| field(&values, "temperature_c", at).and_then(|v| v.as_float().ok());
        assert_eq!(temperature(soon), Some(61.0), "once may happen");
        let later = start + READING_GOOD_FOR + Duration::from_secs(1);
        assert_eq!(temperature(later), None);
        let load = field(&values, "load", later).and_then(|v| v.as_float().ok());
        assert_eq!(load, Some(0.5));
        // Nobody measured for a long time: no old curve either.
        let history = field(&values, "temperature_history", later + READING_GOOD_FOR);
        assert!(history.is_some_and(|h| h.cast::<rhai::Array>().is_empty()));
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
            assert_eq!(groups_read(script), parts, "{script}");
        }
    }

    #[test]
    fn programs_are_rows_and_can_be_taken_out() {
        let readings = SystemReadings::default().with_example_programs();
        let (mut values, now) = (Values::default(), Instant::now());
        publish_machine(&mut values, &readings, now);
        let mut state = state_map(&values, now);
        assert!(format!("{state:?}").contains("example-browser"));
        without_programs(&mut state);
        assert!(!format!("{state:?}").contains("example"), "{state:?}");
    }

    #[test]
    fn histories_are_bounded_to_the_newest() {
        let readings = SystemReadings {
            cpu_history: (0..100_u8).map(f64::from).collect(),
            ..SystemReadings::default()
        };
        let mut values = Values::default();
        publish_machine(&mut values, &readings, Instant::now());
        let newest: Vec<f64> = (40..100_u8).map(f64::from).collect();
        assert_eq!(newest.len(), MAX_HISTORY);
        let kept = values
            .get("system.cpu_history")
            .map(trellis_values::Entry::value);
        assert_eq!(kept, Some(&Value::Series(newest)));
    }
}
