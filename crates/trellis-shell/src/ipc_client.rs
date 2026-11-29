//! Reconnecting asynchronous supervisor IPC client for `trellis-shell`.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tracing::{info, warn};
use trellis_proto::{
    ClientRole, IpcRequest, IpcResponse, MAX_IPC_FRAME_BYTES, ProtoError, StateDelta,
    StateSnapshot, SupervisorEvent,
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

/// Reads one newline-terminated frame into `line`, refusing to buffer more than
/// `max_bytes` of payload (excluding `\n`) so a misbehaving server cannot exhaust memory.
///
/// Returns `Ok(0)` on EOF.
///
/// # Errors
/// Returns [`std::io::ErrorKind::InvalidData`] wrapping [`ProtoError::FrameTooLarge`] when
/// the frame exceeds `max_bytes`, and propagates I/O / UTF-8 errors.
pub async fn read_bounded_line<R: AsyncBufRead + Unpin>(
    reader: &mut R,
    line: &mut String,
    max_bytes: usize,
) -> Result<usize, std::io::Error> {
    line.clear();
    let limit = u64::try_from(max_bytes.saturating_add(1)).unwrap_or(u64::MAX);
    let n = (&mut *reader).take(limit).read_line(line).await?;
    if n > max_bytes && !line.ends_with('\n') {
        let size = line.len();
        line.clear();
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            ProtoError::FrameTooLarge {
                size,
                max: max_bytes,
            },
        ));
    }
    Ok(n)
}

/// Shared live state updated by the background IPC thread and read by the `egui` UI.
#[derive(Debug, Default)]
pub struct LiveShellState {
    /// Latest merged State Graph snapshot.
    pub snapshot: StateSnapshot,
    /// Whether the shell is currently connected to `trellis-supervisor`.
    pub connected: bool,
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

/// Spawns a background Tokio IPC client thread for `trellis-shell`.
///
/// Connects to `socket_path` as [`ClientRole::Shell`], fetches the initial snapshot,
/// subscribes to live deltas, and invokes `on_change` on every update so `egui` repaints
/// strictly event-driven.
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
    let mut reader = BufReader::new(read_half);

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

    let mut line = String::new();
    loop {
        let n = read_bounded_line(&mut reader, &mut line, MAX_IPC_FRAME_BYTES).await?;
        if n == 0 {
            return Ok(());
        }
        if let Ok(event) = decode_frame::<SupervisorEvent>(&line) {
            match event {
                SupervisorEvent::Response(IpcResponse::Snapshot(snap)) => {
                    if handshake_at.is_none() {
                        *handshake_at = Some(Instant::now());
                    }
                    if let Ok(mut guard) = shared.lock() {
                        guard.snapshot = *snap;
                    }
                    notify();
                }
                SupervisorEvent::Delta(delta) => {
                    if let Ok(mut guard) = shared.lock() {
                        apply_delta(&mut guard.snapshot, delta);
                    }
                    notify();
                }
                SupervisorEvent::Response(IpcResponse::Error { code, message }) => {
                    warn!(%code, %message, "supervisor rejected a shell request");
                }
                SupervisorEvent::Response(_) | SupervisorEvent::PrivacyBlackoutDisconnect => {}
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

    #[tokio::test]
    async fn bounded_line_rejects_oversized_server_frames() -> Result<(), Box<dyn std::error::Error>>
    {
        let (mut server, client) = tokio::io::duplex(256);
        let mut reader = BufReader::new(client);
        let mut line = String::new();
        server.write_all(b"12345678\n123456789\n").await?;
        drop(server);
        // Exactly at the cap: accepted.
        assert_eq!(read_bounded_line(&mut reader, &mut line, 8).await?, 9);
        assert_eq!(line, "12345678\n");
        // One byte over: rejected without buffering the rest.
        let err = read_bounded_line(&mut reader, &mut line, 8)
            .await
            .err()
            .ok_or("oversized frame must be rejected")?;
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
        assert_eq!(line, "");
        Ok(())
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
