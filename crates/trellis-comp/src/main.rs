//! Binary entrypoint for `trellis-comp`.
//!
//! In Phase 1.3a, this binary boots the pure-Rust [`trellis_comp::CompositorCore`] and
//! connects to `trellis-supervisor` as [`trellis_proto::ClientRole::Compositor`] to publish
//! authoritative `WmState` snapshots. Phase 1.3b wires the Smithay Wayland display server
//! (`winit` nested dev backend + DRM/KMS) directly onto this core.

use std::path::PathBuf;

use clap::Parser;
use tokio::io::AsyncWriteExt;
use tokio::net::UnixStream;
use tracing::{info, warn};
use trellis_comp::{CompositorCore, NewWindowSpec, WindowKind};
use trellis_proto::{ClientRole, IpcRequest, Rect, TrellisConfig, ipc::encode_frame};

/// Command-line flags for `trellis-comp`.
#[derive(Debug, Parser)]
#[command(
    name = "trellis-comp",
    about = "Minimal dwl-style Rust compositor core for Trellis Desktop"
)]
struct Cli {
    /// Path to `trellis-supervisor` Unix socket.
    #[arg(long)]
    socket: Option<PathBuf>,
}

fn default_socket_path() -> PathBuf {
    if let Ok(runtime) = std::env::var("XDG_RUNTIME_DIR")
        && !runtime.trim().is_empty()
    {
        return PathBuf::from(runtime)
            .join("trellis")
            .join("supervisor.sock");
    }
    PathBuf::from("/tmp/trellis-supervisor.sock")
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt::init();
    let cli = Cli::parse();
    let socket_path = cli.socket.unwrap_or_else(default_socket_path);

    let mut core = CompositorCore::new(TrellisConfig::default())?;
    core.connect_output(
        "eDP-1",
        Rect {
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
        },
    );
    let _ = core.map_window(NewWindowSpec {
        app_id: "trellis-welcome".to_owned(),
        title: "Trellis Phase 1 Core Ready".to_owned(),
        initial_size: (960, 600),
        kind: WindowKind::Normal,
        parent_terminal_id: None,
    });

    info!(
        socket = %socket_path.display(),
        "trellis-comp core initialized (Smithay backend wiring queued in Phase 1.3b)"
    );

    match UnixStream::connect(&socket_path).await {
        Ok(mut stream) => {
            let hello = encode_frame(&IpcRequest::Hello {
                role: ClientRole::Compositor,
                protocol_version: trellis_proto::CURRENT_PROTOCOL_VERSION,
            })?;
            stream.write_all(hello.as_bytes()).await?;
            let publish = encode_frame(&IpcRequest::PublishWmState(core.export_wm_state()))?;
            stream.write_all(publish.as_bytes()).await?;
            stream.flush().await?;
            info!("published initial WmState to trellis-supervisor");
        }
        Err(err) => {
            warn!(
                socket = %socket_path.display(),
                error = %err,
                "trellis-supervisor not reachable; exiting cleanly"
            );
        }
    }

    Ok(())
}
