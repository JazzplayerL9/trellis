//! Reactive `PipeWire` audio graph parser and live streaming adapter.
//!
//! Parses the structured JSON graph produced by `PipeWire`'s `pw-dump` utility
//! (`PipeWire:Interface:Metadata` default sink/source selectors, `Audio/Sink`,
//! `Audio/Source`, cubic `channelVolumes` + `mute` props, and active
//! `Stream/Input/Audio` capture streams) into [`trellis_proto::AudioState`].
//!
//! # Architecture (Rule #6 — Swappable Contracts)
//! - [`parse_pw_dump_snapshot`] is a 100% pure, deterministic parser tested without a
//!   running `PipeWire` daemon.
//! - [`PwDumpJsonFramer`] extracts complete top-level JSON arrays from a streaming
//!   `pw-dump --monitor` byte stream with a hard byte ceiling ([`MAX_PW_DUMP_FRAME_BYTES`])
//!   so a runaway or corrupt stream can never exhaust memory.
//! - [`spawn_pipewire_bridge`] streams live updates into [`SupervisorBroker`] and
//!   degrades gracefully when `PipeWire` is absent (e.g., headless CI).

use std::collections::HashMap;
use std::process::Stdio;

use serde_json::Value;
use tokio::io::{AsyncBufReadExt as _, BufReader};
use tokio::process::Command;
use tracing::{debug, info};
use trellis_proto::{AudioState, ClientRole, HealthSeverity, IpcRequest, MAX_AUDIO_VOLUME_PCT};

use crate::broker::SupervisorBroker;

/// Hard maximum byte size buffered for a single `pw-dump` JSON snapshot (4 MiB).
pub const MAX_PW_DUMP_FRAME_BYTES: usize = 4 * 1024 * 1024;

/// Converts a `PipeWire` cubic linear gain factor (`0.0..=3.375+`) into a clamped
/// `0..=150` UI percentage (`cbrt(gain) * 100`, matching `WirePlumber`/`wpctl`).
#[must_use]
pub fn pipewire_cubic_to_pct(gain: f64) -> u16 {
    if !gain.is_finite() || gain <= 0.0 {
        return 0;
    }
    let pct = (gain.cbrt() * 100.0)
        .clamp(0.0, f64::from(MAX_AUDIO_VOLUME_PCT))
        .round();
    format!("{pct:.0}").parse::<u16>().unwrap_or(0)
}

#[derive(Debug, Clone)]
struct ParsedNode {
    name: String,
    description: String,
    media_class: String,
    running: bool,
    volume_pct: u16,
    muted: bool,
}

/// Parses a complete `pw-dump` JSON array into a clamped [`AudioState`].
///
/// Selects the sink and source designated by `PipeWire:Interface:Metadata`
/// (`default.audio.sink` / `default.audio.source`, falling back to
/// `default.configured.audio.*` and then the first matching node), converts cubic
/// channel volumes into `0..=150%`, and counts running `Stream/Input/Audio` nodes so
/// Privacy Blackout verification can detect hot microphones.
///
/// # Errors
///
/// Returns `serde_json::Error` if `raw_json` is not valid JSON.
pub fn parse_pw_dump_snapshot(raw_json: &str) -> Result<AudioState, serde_json::Error> {
    let root: Value = serde_json::from_str(raw_json)?;
    let Some(objects) = root.as_array() else {
        return Ok(AudioState::default());
    };

    let mut default_sink_key: Option<String> = None;
    let mut configured_sink_key: Option<String> = None;
    let mut default_source_key: Option<String> = None;
    let mut configured_source_key: Option<String> = None;
    let mut nodes: Vec<ParsedNode> = Vec::new();

    for obj in objects {
        let obj_type = obj.get("type").and_then(Value::as_str).unwrap_or_default();
        if obj_type == "PipeWire:Interface:Metadata" {
            extract_default_metadata(
                obj,
                &mut default_sink_key,
                &mut configured_sink_key,
                &mut default_source_key,
                &mut configured_source_key,
            );
        } else if obj_type == "PipeWire:Interface:Node"
            && let Some(node) = extract_node(obj)
        {
            nodes.push(node);
        }
    }

    let wanted_sink = default_sink_key.or(configured_sink_key);
    let wanted_source = default_source_key.or(configured_source_key);

    let sink = select_node(&nodes, "Audio/Sink", wanted_sink.as_deref());
    let source = select_node(&nodes, "Audio/Source", wanted_source.as_deref());

    let active_capture_streams = u32::try_from(
        nodes
            .iter()
            .filter(|n| n.media_class == "Stream/Input/Audio" && n.running)
            .count(),
    )
    .unwrap_or(u32::MAX);

    let mut state = AudioState {
        active_capture_streams,
        ..AudioState::default()
    };
    if let Some(s) = sink {
        state.default_sink_name = Some(s.description.clone());
        state.sink_volume_pct = s.volume_pct;
        state.sink_muted = s.muted;
    }
    if let Some(src) = source {
        state.default_source_name = Some(src.description.clone());
        state.source_volume_pct = src.volume_pct;
        state.source_muted = src.muted;
    }

    Ok(state.clamped())
}

fn extract_default_metadata(
    obj: &Value,
    default_sink: &mut Option<String>,
    configured_sink: &mut Option<String>,
    default_source: &mut Option<String>,
    configured_source: &mut Option<String>,
) {
    let meta_name = obj
        .get("props")
        .and_then(|p| p.get("metadata.name"))
        .and_then(Value::as_str)
        .unwrap_or_default();
    if meta_name != "default" {
        return;
    }
    let Some(entries) = obj.get("metadata").and_then(Value::as_array) else {
        return;
    };
    for entry in entries {
        let key = entry.get("key").and_then(Value::as_str).unwrap_or_default();
        let name = entry
            .get("value")
            .and_then(|v| v.get("name"))
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);
        let Some(node_name) = name else {
            continue;
        };
        match key {
            "default.audio.sink" => *default_sink = Some(node_name),
            "default.configured.audio.sink" => *configured_sink = Some(node_name),
            "default.audio.source" => *default_source = Some(node_name),
            "default.configured.audio.source" => *configured_source = Some(node_name),
            _ => {}
        }
    }
}

fn extract_node(obj: &Value) -> Option<ParsedNode> {
    let info = obj.get("info")?;
    let props = info.get("props")?;
    let media_class = props.get("media.class").and_then(Value::as_str)?.to_owned();
    let name = props
        .get("node.name")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let description = props
        .get("node.description")
        .and_then(Value::as_str)
        .or_else(|| props.get("node.nick").and_then(Value::as_str))
        .unwrap_or(&name)
        .to_owned();
    let running = info.get("state").and_then(Value::as_str) == Some("running");

    let (volume_pct, muted) = extract_node_props(info);

    Some(ParsedNode {
        name,
        description,
        media_class,
        running,
        volume_pct,
        muted,
    })
}

fn extract_node_props(info: &Value) -> (u16, bool) {
    let Some(props_arr) = info
        .get("params")
        .and_then(|p| p.get("Props"))
        .and_then(Value::as_array)
    else {
        return (100, false);
    };

    let mut muted = false;
    let mut volume_pct: Option<u16> = None;

    for prop in props_arr {
        if let Some(m) = prop.get("mute").and_then(Value::as_bool) {
            muted = m;
        }
        if let Some(channels) = prop.get("channelVolumes").and_then(Value::as_array)
            && !channels.is_empty()
        {
            let mut sum = 0.0_f64;
            let mut count = 0_u32;
            for ch in channels {
                if let Some(v) = ch.as_f64() {
                    sum += v;
                    count = count.saturating_add(1);
                }
            }
            if count > 0 {
                volume_pct = Some(pipewire_cubic_to_pct(sum / f64::from(count)));
            }
        } else if volume_pct.is_none()
            && let Some(v) = prop.get("volume").and_then(Value::as_f64)
        {
            volume_pct = Some(pipewire_cubic_to_pct(v));
        }
    }

    (volume_pct.unwrap_or(100), muted)
}

fn select_node<'a>(
    nodes: &'a [ParsedNode],
    media_class: &str,
    preferred_name: Option<&str>,
) -> Option<&'a ParsedNode> {
    if let Some(wanted) = preferred_name
        && let Some(exact) = nodes
            .iter()
            .find(|n| n.media_class == media_class && n.name == wanted)
    {
        return Some(exact);
    }
    nodes.iter().find(|n| n.media_class == media_class)
}

/// Incremental JSON-array framer for streaming `pw-dump --monitor` stdout lines.
///
/// Tracks `[` / `]` nesting depth while respecting JSON string literals and escapes,
/// enforcing a hard `max_bytes` buffer cap so oversized or malformed streams reset
/// safely without exhausting memory.
#[derive(Debug)]
pub struct PwDumpJsonFramer {
    max_bytes: usize,
    buf: String,
    depth: usize,
    in_string: bool,
    escaped: bool,
    overflowed: bool,
}

impl PwDumpJsonFramer {
    /// Creates a new framer capped at `max_bytes` per JSON document.
    #[must_use]
    pub const fn new(max_bytes: usize) -> Self {
        Self {
            max_bytes,
            buf: String::new(),
            depth: 0,
            in_string: false,
            escaped: false,
            overflowed: false,
        }
    }

    /// Feeds one line of `pw-dump` output and returns any completed JSON arrays.
    pub fn push_line(&mut self, line: &str) -> Vec<String> {
        let mut completed = Vec::new();
        for ch in line.chars() {
            if self.depth == 0 {
                if ch == '[' {
                    self.buf.clear();
                    self.depth = 1;
                    self.in_string = false;
                    self.escaped = false;
                    self.overflowed = false;
                    self.push_bounded(ch);
                }
                continue;
            }

            self.push_bounded(ch);

            if self.in_string {
                if self.escaped {
                    self.escaped = false;
                } else if ch == '\\' {
                    self.escaped = true;
                } else if ch == '"' {
                    self.in_string = false;
                }
                continue;
            }

            match ch {
                '"' => self.in_string = true,
                '[' => self.depth = self.depth.saturating_add(1),
                ']' => {
                    self.depth = self.depth.saturating_sub(1);
                    if self.depth == 0 {
                        if self.overflowed {
                            self.buf.clear();
                            self.overflowed = false;
                        } else {
                            completed.push(std::mem::take(&mut self.buf));
                        }
                    }
                }
                _ => {}
            }
        }
        completed
    }

    fn push_bounded(&mut self, ch: char) {
        if self.overflowed {
            return;
        }
        if self.buf.len().saturating_add(ch.len_utf8()) > self.max_bytes {
            self.buf.clear();
            self.overflowed = true;
            return;
        }
        self.buf.push(ch);
    }
}

/// Merges a `pw-dump --monitor` delta array into a retained object map by `id`, then
/// computes the full [`AudioState`].
///
/// `pw-dump --monitor` emits an initial full array followed by incremental arrays
/// containing only changed or removed objects (`info: null` indicates deletion).
#[derive(Debug, Default)]
pub struct PwDumpGraphTracker {
    objects: HashMap<u64, Value>,
}

impl PwDumpGraphTracker {
    /// Applies one `pw-dump` JSON array frame and returns the updated [`AudioState`].
    ///
    /// # Errors
    ///
    /// Returns `serde_json::Error` if `frame_json` is invalid JSON.
    pub fn apply_frame(&mut self, frame_json: &str) -> Result<AudioState, serde_json::Error> {
        let root: Value = serde_json::from_str(frame_json)?;
        if let Some(arr) = root.as_array() {
            for obj in arr {
                if let Some(id) = obj.get("id").and_then(Value::as_u64) {
                    if obj.get("info").is_some_and(Value::is_null) && obj.get("metadata").is_none()
                    {
                        let _ = self.objects.remove(&id);
                    } else {
                        let _ = self.objects.insert(id, obj.clone());
                    }
                }
            }
        }
        let merged = Value::Array(self.objects.values().cloned().collect());
        let serialized = serde_json::to_string(&merged)?;
        parse_pw_dump_snapshot(&serialized)
    }
}

/// Spawns a background task streaming live `PipeWire` audio state via `pw-dump --monitor`
/// into `broker` under [`ClientRole::SystemDaemon`].
///
/// Degrades gracefully if `pw-dump` or the `PipeWire` daemon is unavailable.
#[must_use]
pub fn spawn_pipewire_bridge(broker: SupervisorBroker) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut child = match Command::new("pw-dump")
            .arg("--monitor")
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
        {
            Ok(c) => c,
            Err(err) => {
                info!(error = %err, "pw-dump unavailable; running without live PipeWire bridge");
                let _ = broker
                    .record_health(
                        "pipewire",
                        HealthSeverity::Info,
                        format!("PipeWire pw-dump unavailable (audio bridge disabled): {err}"),
                    )
                    .await;
                return;
            }
        };

        let Some(stdout) = child.stdout.take() else {
            return;
        };

        info!("started live PipeWire pw-dump --monitor audio bridge");
        let mut reader = BufReader::new(stdout);
        let mut line = String::new();
        let mut framer = PwDumpJsonFramer::new(MAX_PW_DUMP_FRAME_BYTES);
        let mut tracker = PwDumpGraphTracker::default();
        let mut last_published: Option<AudioState> = None;

        loop {
            line.clear();
            match reader.read_line(&mut line).await {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    for frame in framer.push_line(&line) {
                        match tracker.apply_frame(&frame) {
                            Ok(state) if last_published.as_ref() != Some(&state) => {
                                debug!(?state, "publishing updated PipeWire AudioState");
                                let _ = broker
                                    .handle_request(
                                        ClientRole::SystemDaemon,
                                        IpcRequest::PublishAudioState(state.clone()),
                                    )
                                    .await;
                                last_published = Some(state);
                            }
                            Ok(_) | Err(_) => {}
                        }
                    }
                }
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_PW_DUMP: &str = r#"[
      {
        "id": 10,
        "type": "PipeWire:Interface:Metadata",
        "props": { "metadata.name": "default" },
        "metadata": [
          { "key": "default.audio.sink", "value": { "name": "alsa_output.hdmi" } },
          { "key": "default.audio.source", "value": { "name": "alsa_input.usb_mic" } }
        ]
      },
      {
        "id": 41,
        "type": "PipeWire:Interface:Node",
        "info": {
          "state": "idle",
          "props": {
            "media.class": "Audio/Sink",
            "node.name": "alsa_output.analog",
            "node.description": "Analog Line Out"
          },
          "params": { "Props": [{ "mute": true, "channelVolumes": [0.0, 0.0] }] }
        }
      },
      {
        "id": 42,
        "type": "PipeWire:Interface:Node",
        "info": {
          "state": "running",
          "props": {
            "media.class": "Audio/Sink",
            "node.name": "alsa_output.hdmi",
            "node.description": "HDMI Monitor Audio"
          },
          "params": { "Props": [{ "mute": false, "channelVolumes": [0.125, 0.125] }] }
        }
      },
      {
        "id": 55,
        "type": "PipeWire:Interface:Node",
        "info": {
          "state": "running",
          "props": {
            "media.class": "Audio/Source",
            "node.name": "alsa_input.usb_mic",
            "node.description": "USB Podcast Mic"
          },
          "params": { "Props": [{ "mute": false, "volume": 1.0 }] }
        }
      },
      {
        "id": 77,
        "type": "PipeWire:Interface:Node",
        "info": {
          "state": "running",
          "props": {
            "media.class": "Stream/Input/Audio",
            "node.name": "trellis-voice"
          }
        }
      },
      {
        "id": 78,
        "type": "PipeWire:Interface:Node",
        "info": {
          "state": "suspended",
          "props": {
            "media.class": "Stream/Input/Audio",
            "node.name": "idle-recorder"
          }
        }
      }
    ]"#;

    #[test]
    fn cubic_volume_conversion_clamps_and_handles_edge_values() {
        assert_eq!(pipewire_cubic_to_pct(0.0), 0);
        assert_eq!(pipewire_cubic_to_pct(-0.5), 0);
        assert_eq!(pipewire_cubic_to_pct(f64::NAN), 0);
        assert_eq!(pipewire_cubic_to_pct(0.125), 50); // cbrt(0.125) == 0.5 -> 50%
        assert_eq!(pipewire_cubic_to_pct(1.0), 100);
        assert_eq!(pipewire_cubic_to_pct(10.0), MAX_AUDIO_VOLUME_PCT);
    }

    #[test]
    fn parses_default_sink_source_cubic_volume_and_active_capture_streams()
    -> Result<(), serde_json::Error> {
        let state = parse_pw_dump_snapshot(SAMPLE_PW_DUMP)?;
        assert_eq!(
            state.default_sink_name.as_deref(),
            Some("HDMI Monitor Audio")
        );
        assert_eq!(state.sink_volume_pct, 50);
        assert!(!state.sink_muted);
        assert_eq!(
            state.default_source_name.as_deref(),
            Some("USB Podcast Mic")
        );
        assert_eq!(state.source_volume_pct, 100);
        assert!(!state.source_muted);
        assert_eq!(state.active_capture_streams, 1);
        assert!(state.is_mic_hot());
        Ok(())
    }

    #[test]
    fn json_framer_handles_nested_brackets_strings_and_overflow_protection() {
        let mut framer = PwDumpJsonFramer::new(128);
        assert_eq!(framer.push_line("[\n"), Vec::<String>::new());
        assert_eq!(
            framer.push_line("  {\"text\": \"escaped \\\" ] [ bracket\"}\n"),
            Vec::<String>::new()
        );
        let done = framer.push_line("]\n");
        assert_eq!(done.len(), 1);

        // Oversized array is silently dropped without OOM, and framer recovers for next array.
        let mut small = PwDumpJsonFramer::new(8);
        assert_eq!(
            small.push_line("[1, 2, 3, 4, 5, 6, 7]\n"),
            Vec::<String>::new()
        );
        assert_eq!(small.push_line("[1,2]\n"), vec!["[1,2]".to_owned()]);
    }

    #[test]
    fn graph_tracker_applies_incremental_updates_and_node_removals() -> Result<(), serde_json::Error>
    {
        let mut tracker = PwDumpGraphTracker::default();
        let initial = tracker.apply_frame(SAMPLE_PW_DUMP)?;
        assert_eq!(initial.active_capture_streams, 1);
        assert!(initial.is_mic_hot());

        // Incremental delta removes capture stream id 77 -> mic is no longer hot!
        let after_stop = tracker.apply_frame(r#"[{"id": 77, "info": null}]"#)?;
        assert_eq!(after_stop.active_capture_streams, 0);
        assert!(!after_stop.is_mic_hot());
        Ok(())
    }
}
