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
//! - [`spawn_pipewire_bridge`] streams live updates into [`SupervisorBroker`], reads the
//!   child's output in bounded chunks ([`MAX_PW_DUMP_CHUNK_BYTES`]), respawns `pw-dump`
//!   with capped exponential backoff when it exits (e.g. `PipeWire` restarts), and
//!   degrades gracefully when `pw-dump` is not installed (e.g., headless CI).

use std::collections::BTreeMap;
use std::process::Stdio;
use std::time::{Duration, Instant};

use serde_json::Value;
use tokio::io::{AsyncBufReadExt as _, AsyncRead, AsyncReadExt as _, BufReader};
use tokio::process::{Child, Command};
use tracing::{debug, info, warn};
use trellis_proto::{AudioState, ClientRole, HealthSeverity, IpcRequest, MAX_AUDIO_VOLUME_PCT};

use crate::broker::SupervisorBroker;

/// Hard maximum byte size buffered for a single `pw-dump` JSON snapshot (4 MiB).
pub const MAX_PW_DUMP_FRAME_BYTES: usize = 4 * 1024 * 1024;

/// Reading one piece of news should take no longer. The first one, with everything, does.
const MAX_NEWS_TIME: Duration = Duration::from_millis(5);

/// The two kinds of objects that [`AudioState`] is made of.
const METADATA: &str = "PipeWire:Interface:Metadata";
const NODE: &str = "PipeWire:Interface:Node";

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
    Ok(audio_state(objects))
}

/// What the sound system's `objects` say about the sink, the source and the microphones in use.
fn audio_state<'a>(objects: impl IntoIterator<Item = &'a Value>) -> AudioState {
    let mut default_sink_key: Option<String> = None;
    let mut configured_sink_key: Option<String> = None;
    let mut default_source_key: Option<String> = None;
    let mut configured_source_key: Option<String> = None;
    let mut nodes: Vec<ParsedNode> = Vec::new();

    for obj in objects {
        let obj_type = obj.get("type").and_then(Value::as_str).unwrap_or_default();
        if obj_type == METADATA {
            extract_default_metadata(
                obj,
                &mut default_sink_key,
                &mut configured_sink_key,
                &mut default_source_key,
                &mut configured_source_key,
            );
        } else if obj_type == NODE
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

    state.clamped()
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
/// Nodes and devices are resent whole, but a metadata object lists only the entries that
/// changed (none at all when a key was deleted), so those are merged entry by entry.
///
/// Every program that opens a sound connection causes a dozen of these arrays, most of them about
/// clients, ports and links. Only the objects that matter are kept, and the state is worked out
/// again only when one of them changed.
#[derive(Debug, Default)]
pub struct PwDumpGraphTracker {
    objects: BTreeMap<u64, Value>,
    state: AudioState,
}

impl PwDumpGraphTracker {
    /// Applies one `pw-dump` JSON array frame and returns the updated [`AudioState`].
    ///
    /// # Errors
    ///
    /// Returns `serde_json::Error` if `frame_json` is invalid JSON.
    pub fn apply_frame(&mut self, frame_json: &str) -> Result<AudioState, serde_json::Error> {
        let root: Value = serde_json::from_str(frame_json)?;
        let Value::Array(frame) = root else {
            return Ok(self.state.clone());
        };
        let mut changed = false;
        for object in frame {
            changed |= self.apply_object(object);
        }
        if changed {
            self.state = audio_state(self.objects.values());
        }
        Ok(self.state.clone())
    }

    /// Takes over one object. Returns whether it is, or was, one that matters.
    fn apply_object(&mut self, mut object: Value) -> bool {
        let Some(id) = object.get("id").and_then(Value::as_u64) else {
            return false;
        };
        let gone =
            object.get("info").is_some_and(Value::is_null) && object.get("metadata").is_none();
        let kind = object.get("type").and_then(Value::as_str);
        // Ids are used again, possibly for an object of another kind.
        if gone || !matches!(kind, Some(METADATA | NODE)) {
            return self.objects.remove(&id).is_some();
        }
        if let Some(previous) = self.objects.get(&id) {
            keep_unmentioned_metadata(previous, &mut object);
        }
        let _ = self.objects.insert(id, object);
        true
    }
}

/// Copies the metadata entries of `previous` that `updated` does not mention into `updated`.
///
/// Observed with `pw-dump --monitor` (`PipeWire` 1.6.12): setting any key on the `default`
/// metadata object sends that key alone. Replacing the object would forget
/// `default.audio.sink`, and the reported volume would come from some other sink.
fn keep_unmentioned_metadata(previous: &Value, updated: &mut Value) {
    let Some(old) = previous.get("metadata").and_then(Value::as_array) else {
        return;
    };
    let Some(new) = updated.get_mut("metadata").and_then(Value::as_array_mut) else {
        return;
    };
    let kept: Vec<Value> = old
        .iter()
        .filter(|entry| {
            !new.iter().any(|changed| {
                changed.get("subject") == entry.get("subject")
                    && changed.get("key") == entry.get("key")
            })
        })
        .cloned()
        .collect();
    new.extend(kept);
}

/// Maximum bytes read from `pw-dump` in one chunk before handing them to the framer.
///
/// Bounds the line buffer independently of the framer's [`MAX_PW_DUMP_FRAME_BYTES`]
/// ceiling: a stream that never emits `\n` is consumed in fixed-size chunks instead of
/// growing a single `String` without limit.
pub const MAX_PW_DUMP_CHUNK_BYTES: usize = 64 * 1024;

/// Capped exponential restart policy for the `pw-dump --monitor` child.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PwDumpRestartPolicy {
    /// First restart delay after `pw-dump` exits.
    pub initial: Duration,
    /// Maximum restart delay.
    pub max: Duration,
    /// A session that ran at least this long resets the delay to `initial`.
    pub stable_after: Duration,
}

impl Default for PwDumpRestartPolicy {
    fn default() -> Self {
        Self {
            initial: Duration::from_secs(1),
            max: Duration::from_secs(60),
            stable_after: Duration::from_secs(30),
        }
    }
}

/// A running `pw-dump --monitor` output stream (and the child that must stay alive).
pub struct PwDumpSource {
    /// JSON output of `pw-dump --monitor`.
    pub stdout: Box<dyn AsyncRead + Send + Unpin>,
    /// Child process kept alive (and killed on drop) for the lifetime of the stream.
    pub child: Option<Child>,
}

impl std::fmt::Debug for PwDumpSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PwDumpSource")
            .field("child", &self.child)
            .finish_non_exhaustive()
    }
}

fn spawn_pw_dump() -> std::io::Result<PwDumpSource> {
    let mut child = Command::new("pw-dump")
        .arg("--monitor")
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| std::io::Error::other("pw-dump stdout was not captured"))?;
    Ok(PwDumpSource {
        stdout: Box::new(stdout),
        child: Some(child),
    })
}

/// Spawns a background task streaming live `PipeWire` audio state via `pw-dump --monitor`
/// into `broker` under [`ClientRole::SystemDaemon`].
///
/// Degrades gracefully if `pw-dump` is not installed, and respawns it with capped
/// exponential backoff whenever it exits (e.g. when the `PipeWire` daemon restarts).
#[must_use]
pub fn spawn_pipewire_bridge(broker: SupervisorBroker) -> tokio::task::JoinHandle<()> {
    tokio::spawn(run_pipewire_bridge(
        broker,
        spawn_pw_dump,
        PwDumpRestartPolicy::default(),
    ))
}

/// Supervises `pw-dump` sessions produced by `open`, restarting with `policy` backoff.
///
/// Returns only if `open` fails with [`std::io::ErrorKind::NotFound`] (no `pw-dump`
/// binary); every other failure or stream end triggers a delayed restart. `open` is
/// injectable so tests can feed in-memory streams instead of spawning `pw-dump`.
pub async fn run_pipewire_bridge<F>(
    broker: SupervisorBroker,
    mut open: F,
    policy: PwDumpRestartPolicy,
) where
    F: FnMut() -> std::io::Result<PwDumpSource>,
{
    let mut delay = policy.initial;
    let mut last_published: Option<AudioState> = None;
    loop {
        let started = Instant::now();
        match open() {
            Ok(source) => {
                info!("started live PipeWire pw-dump --monitor audio bridge");
                stream_pw_dump(
                    source.stdout,
                    &broker,
                    &mut last_published,
                    MAX_PW_DUMP_CHUNK_BYTES,
                )
                .await;
                drop(source.child);
                if started.elapsed() >= policy.stable_after {
                    delay = policy.initial;
                }
                warn!(?delay, "pw-dump exited; restarting PipeWire bridge");
                let _ = broker
                    .record_health(
                        "pipewire",
                        HealthSeverity::Warning,
                        format!("pw-dump exited; restarting in {} ms", delay.as_millis()),
                    )
                    .await;
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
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
            Err(err) => {
                warn!(error = %err, ?delay, "failed to start pw-dump; retrying");
            }
        }
        tokio::time::sleep(delay).await;
        delay = delay.saturating_mul(2).min(policy.max);
    }
}

/// Streams one `pw-dump` session into `broker` until EOF or a read error.
///
/// Input is consumed in chunks of at most `chunk_max` bytes (split at `\n` when one occurs
/// sooner), so memory stays bounded even if the stream never emits a newline. Multi-byte
/// UTF-8 sequences split across chunk boundaries are carried over intact.
pub async fn stream_pw_dump<R: AsyncRead + Unpin>(
    stdout: R,
    broker: &SupervisorBroker,
    last_published: &mut Option<AudioState>,
    chunk_max: usize,
) {
    let mut reader = BufReader::new(stdout);
    let mut chunk = Vec::new();
    let mut carry = Vec::new();
    let mut framer = PwDumpJsonFramer::new(MAX_PW_DUMP_FRAME_BYTES);
    let mut tracker = PwDumpGraphTracker::default();
    let limit = u64::try_from(chunk_max.max(1)).unwrap_or(u64::MAX);

    loop {
        chunk.clear();
        match (&mut reader)
            .take(limit)
            .read_until(b'\n', &mut chunk)
            .await
        {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        let text = decode_utf8_chunk(&mut carry, &chunk);
        for frame in framer.push_line(&text) {
            let started = Instant::now();
            let applied = tracker.apply_frame(&frame);
            broker.note("sound news", started, MAX_NEWS_TIME);
            match applied {
                Ok(state) if last_published.as_ref() != Some(&state) => {
                    debug!(?state, "publishing updated PipeWire AudioState");
                    let _ = broker
                        .handle_request(
                            ClientRole::SystemDaemon,
                            IpcRequest::PublishAudioState(state.clone()),
                        )
                        .await;
                    *last_published = Some(state);
                }
                Ok(_) | Err(_) => {}
            }
        }
    }
}

/// Decodes `chunk` (prefixed by any incomplete UTF-8 tail left in `carry`) and stores a
/// new incomplete trailing sequence (at most 3 bytes) back into `carry`.
fn decode_utf8_chunk(carry: &mut Vec<u8>, chunk: &[u8]) -> String {
    carry.extend_from_slice(chunk);
    let complete_len = match std::str::from_utf8(carry) {
        Err(err) if err.error_len().is_none() => err.valid_up_to(),
        Ok(_) | Err(_) => carry.len(),
    };
    let tail = carry.split_off(complete_len);
    let text = String::from_utf8_lossy(carry).into_owned();
    *carry = tail;
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A sink node as `pw-dump` prints it, at the given (cubic) channel volume.
    fn sink(id: u64, name: &str, volume: f64) -> Value {
        serde_json::json!({
            "id": id,
            "type": "PipeWire:Interface:Node",
            "info": {
                "state": "idle",
                "props": { "media.class": "Audio/Sink", "node.name": name },
                "params": { "Props": [{ "mute": false, "channelVolumes": [volume, volume] }] }
            }
        })
    }

    /// The `default` metadata object carrying only `entries`.
    fn default_metadata(entries: &Value) -> Value {
        serde_json::json!({
            "id": 39,
            "type": "PipeWire:Interface:Metadata",
            "props": { "metadata.name": "default" },
            "metadata": entries
        })
    }

    #[test]
    fn partial_metadata_updates_keep_the_default_sink() -> Result<(), serde_json::Error> {
        let mut tracker = PwDumpGraphTracker::default();
        let mut apply =
            |objects: Vec<Value>| tracker.apply_frame(&Value::Array(objects).to_string());
        // Several other sinks at 100%, so falling back to any of them shows.
        let mut objects: Vec<Value> = (50..58)
            .map(|id| sink(id, &format!("hdmi{id}"), 1.0))
            .collect();
        objects.push(sink(60, "speaker", 0.125));
        objects.push(default_metadata(&serde_json::json!([
            { "subject": 0, "key": "default.audio.sink", "value": { "name": "speaker" } }
        ])));
        assert_eq!(apply(objects)?.sink_volume_pct, 50);

        // Another key alone, then the empty list sent when a key is deleted.
        for entries in [
            serde_json::json!([{ "subject": 0, "key": "trellis.probe", "value": 1 }]),
            serde_json::json!([]),
        ] {
            assert_eq!(apply(vec![default_metadata(&entries)])?.sink_volume_pct, 50);
        }
        assert_eq!(apply(vec![sink(60, "speaker", 0.0)])?.sink_volume_pct, 0);

        // A changed default still replaces the old one.
        let hdmi = serde_json::json!([
            { "subject": 0, "key": "default.audio.sink", "value": { "name": "hdmi50" } }
        ]);
        assert_eq!(apply(vec![default_metadata(&hdmi)])?.sink_volume_pct, 100);
        Ok(())
    }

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

    fn source_from(bytes: Vec<u8>) -> PwDumpSource {
        PwDumpSource {
            stdout: Box::new(std::io::Cursor::new(bytes)),
            child: None,
        }
    }

    #[tokio::test]
    async fn bridge_respawns_pw_dump_after_exit_with_backoff()
    -> Result<(), Box<dyn std::error::Error>> {
        let broker = SupervisorBroker::new(trellis_proto::TrellisConfig::default());
        let second = SAMPLE_PW_DUMP.replace("\"alsa_output.hdmi\" }", "\"alsa_output.analog\" }");
        let first_state = parse_pw_dump_snapshot(SAMPLE_PW_DUMP)?;
        let second_state = parse_pw_dump_snapshot(&second)?;
        assert_ne!(first_state, second_state);

        let sessions = [SAMPLE_PW_DUMP.to_owned(), second];
        let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let calls_in = std::sync::Arc::clone(&calls);
        let policy = PwDumpRestartPolicy {
            initial: Duration::from_millis(5),
            max: Duration::from_millis(20),
            stable_after: Duration::from_secs(60),
        };
        let task = tokio::spawn(run_pipewire_bridge(
            broker.clone(),
            move || {
                let n = calls_in.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                sessions.get(n).map_or_else(
                    // Later attempts fail transiently (PipeWire still down): keep retrying.
                    || Err(std::io::Error::other("connection refused")),
                    |s| Ok(source_from(format!("{s}\n").into_bytes())),
                )
            },
            policy,
        ));

        let mut saw_second = false;
        for _ in 0..200 {
            if broker.snapshot().await.audio == second_state {
                saw_second = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert!(
            saw_second,
            "bridge must respawn pw-dump and publish the new graph"
        );
        tokio::time::sleep(Duration::from_millis(60)).await;
        // Retries continued after the second session ended (not a one-shot bridge).
        assert!(calls.load(std::sync::atomic::Ordering::SeqCst) >= 3);
        assert!(!task.is_finished());
        task.abort();
        Ok(())
    }

    #[tokio::test]
    async fn bridge_gives_up_only_when_pw_dump_is_not_installed()
    -> Result<(), Box<dyn std::error::Error>> {
        let broker = SupervisorBroker::new(trellis_proto::TrellisConfig::default());
        let mut calls = 0_u32;
        tokio::time::timeout(
            Duration::from_secs(2),
            run_pipewire_bridge(
                broker,
                || {
                    calls += 1;
                    Err(std::io::Error::from(std::io::ErrorKind::NotFound))
                },
                PwDumpRestartPolicy::default(),
            ),
        )
        .await?;
        assert_eq!(calls, 1);
        Ok(())
    }

    #[tokio::test]
    async fn stream_reads_newline_free_input_in_bounded_chunks_and_keeps_utf8_intact()
    -> Result<(), Box<dyn std::error::Error>> {
        let broker = SupervisorBroker::new(trellis_proto::TrellisConfig::default());
        // Whole frame on ONE line with multi-byte characters; 7-byte chunks split them.
        let frame = SAMPLE_PW_DUMP
            .replace('\n', " ")
            .replace("HDMI Monitor Audio", "HDMI Moniteur é Audio ✓");
        let expected = parse_pw_dump_snapshot(&frame)?;
        let mut last = None;
        stream_pw_dump(frame.as_bytes(), &broker, &mut last, 7).await;
        assert_eq!(last.as_ref(), Some(&expected));
        assert_eq!(
            expected.default_sink_name.as_deref(),
            Some("HDMI Moniteur é Audio ✓")
        );

        let mut carry = Vec::new();
        let check = "é✓".as_bytes();
        let (a, b) = check.split_at(1);
        assert_eq!(decode_utf8_chunk(&mut carry, a), "");
        assert_eq!(carry.len(), 1);
        assert_eq!(decode_utf8_chunk(&mut carry, b), "é✓");
        assert_eq!(carry, Vec::<u8>::new());
        Ok(())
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

    /// A dozen programs coming and going send hundreds of these, and none is about the volume.
    #[test]
    fn objects_that_do_not_matter_are_not_kept_and_a_reused_id_replaces_the_old_one()
    -> Result<(), serde_json::Error> {
        let mut tracker = PwDumpGraphTracker::default();
        let initial = tracker.apply_frame(SAMPLE_PW_DUMP)?;
        let kept = tracker.objects.len();
        let client = r#"[{"id": 900, "type": "PipeWire:Interface:Client", "info": {"props": {}}}]"#;
        assert_eq!(tracker.apply_frame(client)?, initial);
        assert_eq!(tracker.objects.len(), kept);
        assert!(initial.is_mic_hot());
        let reused = r#"[{"id": 77, "type": "PipeWire:Interface:Link", "info": {"props": {}}}]"#;
        assert!(!tracker.apply_frame(reused)?.is_mic_hot());
        Ok(())
    }
}
