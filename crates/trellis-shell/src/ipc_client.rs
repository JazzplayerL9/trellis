//! Reconnecting asynchronous supervisor IPC client for `trellis-shell`.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tracing::{info, warn};
use trellis_proto::{
    ClientRole, IpcRequest, IpcResponse, StateDelta, StateSnapshot, SupervisorEvent,
    ipc::{decode_frame, encode_frame},
};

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
            let mut backoff_ms: u64 = 250;
            loop {
                match run_connection(&socket_path, &shared, &notify).await {
                    Ok(()) => {
                        info!("supervisor IPC connection closed; reconnecting");
                        backoff_ms = 250;
                    }
                    Err(err) => {
                        warn!(error = %err, backoff_ms, "supervisor IPC error; retrying");
                    }
                }
                if let Ok(mut guard) = shared.lock() {
                    guard.connected = false;
                }
                notify();
                tokio::time::sleep(Duration::from_millis(backoff_ms)).await;
                backoff_ms = (backoff_ms.saturating_mul(2)).min(5_000);
            }
        });
    });
}

async fn run_connection<F: Fn() + Send + Sync>(
    socket_path: &PathBuf,
    shared: &Arc<Mutex<LiveShellState>>,
    notify: &Arc<F>,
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
        IpcRequest::GetSnapshot,
        IpcRequest::Subscribe,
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
        line.clear();
        let n = reader.read_line(&mut line).await?;
        if n == 0 {
            return Ok(());
        }
        if let Ok(event) = decode_frame::<SupervisorEvent>(&line) {
            match event {
                SupervisorEvent::Response(IpcResponse::Snapshot(snap)) => {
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
