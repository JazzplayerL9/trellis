//! Reconnecting asynchronous supervisor IPC client for `trellis-shell`.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::io::AsyncWriteExt;
use tokio::net::UnixStream;
use tracing::{info, warn};
use trellis_proto::line_reader::BoundedLineReader;
use trellis_proto::{
    ClientRole, IpcRequest, IpcResponse, MAX_IPC_FRAME_BYTES, StateDelta, StateSnapshot,
    SupervisorEvent,
    ipc::{decode_frame, encode_frame},
};

/// First reconnect delay after a failure.
pub const INITIAL_BACKOFF: Duration = Duration::from_millis(250);
/// Upper bound for the exponential reconnect delay.
pub const MAX_BACKOFF: Duration = Duration::from_secs(30);
/// Minimum post-handshake uptime before the reconnect backoff resets.
///
/// Otherwise a server that accepts and immediately closes (e.g. an
/// incompatible or role-rejecting supervisor) would cause a tight reconnect loop.
pub const STABLE_SESSION: Duration = Duration::from_secs(5);

/// Capped exponential reconnect backoff for the supervisor connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReconnectBackoff {
    next: Duration,
}

impl Default for ReconnectBackoff {
    fn default() -> Self {
        Self {
            next: INITIAL_BACKOFF,
        }
    }
}

impl ReconnectBackoff {
    /// Returns the delay before the next reconnect attempt.
    ///
    /// `stable_session` must be `true` only if the previous connection completed its
    /// handshake and stayed up for at least [`STABLE_SESSION`]; that resets the delay to
    /// [`INITIAL_BACKOFF`]. Every call doubles the following delay up to [`MAX_BACKOFF`].
    pub fn next_delay(&mut self, stable_session: bool) -> Duration {
        if stable_session {
            self.next = INITIAL_BACKOFF;
        }
        let delay = self.next;
        self.next = self.next.saturating_mul(2).min(MAX_BACKOFF);
        delay
    }
}

/// Shared live state updated by the background IPC thread and read by the `egui` UI.
#[derive(Debug, Default)]
pub struct LiveShellState {
    /// Latest merged State Graph snapshot.
    pub snapshot: StateSnapshot,
    /// Whether the shell is currently connected to `trellis-supervisor`.
    pub connected: bool,
    /// Whether `snapshot` has come from the supervisor at least once (before that it is the
    /// built-in default, not the user's config).
    pub synced: bool,
    /// The compositor's stay-awake status, from its file
    /// ([`crate::layer_shell::stay_awake_from_file`]); `None` when there is none.
    pub stay_awake: Option<trellis_proto::stay_awake::AwakeStatus>,
    /// What the night light does, by the compositor's file; `None` without one.
    pub night: Option<crate::night_light::NightMark>,
    /// What the source of `snapshot` can tell; the bar leaves out the rest.
    pub caps: crate::desktop_source::Caps,
}

/// Applies an incoming [`StateDelta`] onto `snapshot` in place.
pub fn apply_delta(snapshot: &mut StateSnapshot, delta: StateDelta) {
    match delta {
        StateDelta::ConfigUpdated(cfg) => snapshot.config = *cfg,
        StateDelta::WmUpdated(wm) => snapshot.wm = wm,
        StateDelta::PrivacyUpdated(p) => snapshot.privacy = p,
        StateDelta::AiStatusUpdated(ai) => snapshot.ai = ai,
        StateDelta::AudioUpdated(audio) => snapshot.audio = audio,
        StateDelta::PowerUpdated(power) => snapshot.power = power,
        StateDelta::HealthRecorded(ev) => {
            if snapshot.recent_health.len() >= 256 {
                let _ = snapshot.recent_health.remove(0);
            }
            snapshot.recent_health.push(ev);
        }
    }
}

/// Whether applying `delta` would change `snapshot`. The supervisor also repeats values.
fn is_news(snapshot: &StateSnapshot, delta: &StateDelta) -> bool {
    match delta {
        StateDelta::ConfigUpdated(cfg) => snapshot.config != **cfg,
        StateDelta::WmUpdated(wm) => snapshot.wm != *wm,
        StateDelta::PrivacyUpdated(p) => snapshot.privacy != *p,
        StateDelta::AiStatusUpdated(ai) => snapshot.ai != *ai,
        StateDelta::AudioUpdated(audio) => snapshot.audio != *audio,
        StateDelta::PowerUpdated(power) => snapshot.power != *power,
        StateDelta::HealthRecorded(_) => true,
    }
}

/// Spawns a background Tokio IPC client thread for `trellis-shell`.
///
/// Connects to `socket_path` as [`ClientRole::Shell`], fetches the initial snapshot,
/// subscribes to live deltas, and invokes `on_change` on every update that changes something,
/// so surfaces repaint strictly event-driven.
pub fn spawn_ipc_thread<F>(socket_path: PathBuf, shared: Arc<Mutex<LiveShellState>>, on_change: F)
where
    F: Fn() + Send + Sync + 'static,
{
    let notify = Arc::new(on_change);
    std::thread::spawn(move || {
        let Ok(rt) = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        else {
            return;
        };

        rt.block_on(async move {
            let mut backoff = ReconnectBackoff::default();
            loop {
                let mut handshake_at = None;
                let result =
                    run_connection(&socket_path, &shared, &notify, &mut handshake_at).await;
                let stable = handshake_at.is_some_and(|t: Instant| t.elapsed() >= STABLE_SESSION);
                let delay = backoff.next_delay(stable);
                match result {
                    Ok(()) => {
                        info!(
                            ?delay,
                            stable, "supervisor IPC connection closed; reconnecting"
                        );
                    }
                    Err(err) => {
                        warn!(error = %err, ?delay, "supervisor IPC error; retrying");
                    }
                }
                if let Ok(mut guard) = shared.lock() {
                    guard.connected = false;
                }
                notify();
                tokio::time::sleep(delay).await;
            }
        });
    });
}

/// Runs one supervisor session. `handshake_at` is set when the initial snapshot arrives
/// (i.e. `Hello` was accepted), so the caller can tell a healthy session from an
/// immediate rejection.
async fn run_connection<F: Fn() + Send + Sync>(
    socket_path: &PathBuf,
    shared: &Arc<Mutex<LiveShellState>>,
    notify: &Arc<F>,
    handshake_at: &mut Option<Instant>,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    // Never talk to a socket in a directory another user could have planted (e.g. /tmp).
    if let Some(parent) = socket_path.parent() {
        trellis_proto::runtime_paths::verify_private_dir(parent)?;
    }
    let stream = UnixStream::connect(socket_path).await?;
    let (read_half, mut write_half) = stream.into_split();
    let mut reader = BoundedLineReader::new(read_half, MAX_IPC_FRAME_BYTES);

    for req in [
        IpcRequest::Hello {
            role: ClientRole::Shell,
            protocol_version: trellis_proto::CURRENT_PROTOCOL_VERSION,
        },
        // Subscribe BEFORE the snapshot: a delta broadcast in between then arrives before the
        // (newer) snapshot instead of rolling the shell back after it.
        IpcRequest::Subscribe,
        IpcRequest::GetSnapshot,
    ] {
        let frame = encode_frame(&req)?;
        write_half.write_all(frame.as_bytes()).await?;
    }
    write_half.flush().await?;

    if let Ok(mut guard) = shared.lock() {
        guard.connected = true;
    }
    notify();

    loop {
        let Some(line) = reader.read_line().await? else {
            return Ok(());
        };
        if let Ok(event) = decode_frame::<SupervisorEvent>(&line) {
            match event {
                SupervisorEvent::Response(IpcResponse::Snapshot(snap)) => {
                    if handshake_at.is_none() {
                        *handshake_at = Some(Instant::now());
                    }
                    if let Ok(mut guard) = shared.lock() {
                        guard.snapshot = *snap;
                        guard.synced = true;
                    }
                    notify();
                }
                SupervisorEvent::Delta(delta) => {
                    let news = shared.lock().is_ok_and(|mut guard| {
                        let news = is_news(&guard.snapshot, &delta);
                        if news {
                            apply_delta(&mut guard.snapshot, delta);
                        }
                        news
                    });
                    if news {
                        notify();
                    }
                }
                SupervisorEvent::Response(IpcResponse::Error { code, message }) => {
                    warn!(%code, %message, "supervisor rejected a shell request");
                }
                // Actions only ever go to the compositor.
                SupervisorEvent::Response(_)
                | SupervisorEvent::PrivacyBlackoutDisconnect
                | SupervisorEvent::Action(_)
                | SupervisorEvent::RunCommand(_)
                | SupervisorEvent::Document(_)
                | SupervisorEvent::Scene(_)
                | SupervisorEvent::Offer(_)
                | SupervisorEvent::OfferGone(_)
                | SupervisorEvent::DocumentOpened { .. }
                | SupervisorEvent::Web(_) => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use trellis_proto::{PrivacyState, PrivacyTrigger};

    use super::*;

    #[test]
    fn backoff_only_resets_after_a_stable_session() {
        let mut backoff = ReconnectBackoff::default();
        // A server that accepts then closes immediately (no stable session) must not
        // reset the delay: it grows exponentially up to the 30 s cap.
        let delays: Vec<u128> = (0..10)
            .map(|_| backoff.next_delay(false).as_millis())
            .collect();
        assert_eq!(
            delays,
            vec![
                250, 500, 1_000, 2_000, 4_000, 8_000, 16_000, 30_000, 30_000, 30_000
            ]
        );
        // After a session that stayed up past STABLE_SESSION, start over.
        assert_eq!(backoff.next_delay(true), INITIAL_BACKOFF);
        assert_eq!(backoff.next_delay(false), Duration::from_millis(500));
    }

    #[test]
    fn a_repeated_value_is_no_news() {
        let mut snap = StateSnapshot::default();
        let mut wm = snap.wm.clone();
        wm.focused_output = Some("eDP-1".to_owned());
        let power = trellis_proto::PowerState {
            battery_pct: Some(50),
            ..snap.power.clone()
        };
        let audio = trellis_proto::AudioState {
            sink_muted: true,
            ..snap.audio.clone()
        };
        for delta in [
            StateDelta::WmUpdated(wm),
            StateDelta::PowerUpdated(power),
            StateDelta::AudioUpdated(audio),
        ] {
            assert!(is_news(&snap, &delta), "{delta:?}");
            apply_delta(&mut snap, delta.clone());
            assert!(!is_news(&snap, &delta), "{delta:?}");
        }
        let same = StateDelta::ConfigUpdated(Box::new(snap.config.clone()));
        assert!(!is_news(&snap, &same));
    }

    #[test]
    fn apply_delta_updates_snapshot_fields_cleanly() {
        let mut snap = StateSnapshot::default();
        let mut new_cfg = snap.config.clone();
        new_cfg.bar.height_px = 40;
        apply_delta(&mut snap, StateDelta::ConfigUpdated(Box::new(new_cfg)));
        assert_eq!(snap.config.bar.height_px, 40);

        apply_delta(
            &mut snap,
            StateDelta::PrivacyUpdated(PrivacyState {
                active: true,
                trigger: Some(PrivacyTrigger::UserHotkey),
                clipboard_masked: true,
                session_locked: false,
            }),
        );
        assert!(snap.privacy.active);

        apply_delta(
            &mut snap,
            StateDelta::AudioUpdated(trellis_proto::AudioState {
                sink_volume_pct: 75,
                ..trellis_proto::AudioState::default()
            }),
        );
        assert_eq!(snap.audio.sink_volume_pct, 75);

        apply_delta(
            &mut snap,
            StateDelta::PowerUpdated(trellis_proto::PowerState {
                battery_pct: Some(88),
                on_ac_power: true,
                ..trellis_proto::PowerState::default()
            }),
        );
        assert_eq!(snap.power.battery_pct, Some(88));
        assert!(snap.power.on_ac_power);
    }
}
