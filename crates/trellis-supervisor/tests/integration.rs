//! End-to-end async Unix-socket integration tests for `trellis-supervisor`.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use trellis_proto::{
    CURRENT_PROTOCOL_VERSION, ClientRole, IpcRequest, IpcResponse, MAX_IPC_FRAME_BYTES,
    PrivacyState, PrivacyTrigger, ProtocolVersion, StateDelta, SupervisorEvent, TrellisConfig,
    ipc::{decode_frame, encode_frame},
};
use trellis_supervisor::broker::SupervisorBroker;
use trellis_supervisor::server::{bind_socket, serve};

fn unique_socket_path(label: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    std::env::temp_dir().join(format!(
        "trellis-test-{label}-{}-{nanos}.sock",
        std::process::id()
    ))
}

async fn send_req(
    writer: &mut tokio::net::unix::OwnedWriteHalf,
    req: &IpcRequest,
) -> Result<(), Box<dyn std::error::Error>> {
    let frame = encode_frame(req)?;
    writer.write_all(frame.as_bytes()).await?;
    writer.flush().await?;
    Ok(())
}

async fn read_event(
    reader: &mut BufReader<tokio::net::unix::OwnedReadHalf>,
) -> Result<Option<SupervisorEvent>, Box<dyn std::error::Error>> {
    let mut line = String::new();
    let n = tokio::time::timeout(Duration::from_secs(2), reader.read_line(&mut line)).await??;
    if n == 0 {
        return Ok(None);
    }
    Ok(Some(decode_frame(&line)?))
}

#[tokio::test]
async fn config_hot_reload_broadcasts_valid_and_rejects_broken_toml()
-> Result<(), Box<dyn std::error::Error>> {
    let sock = unique_socket_path("hotreload");
    let broker = SupervisorBroker::new(TrellisConfig::default());
    let listener = bind_socket(&sock)?;
    let server_task = tokio::spawn(serve(listener, sock.clone(), broker.clone()));

    let stream = UnixStream::connect(&sock).await?;
    let (r, mut w) = stream.into_split();
    let mut reader = BufReader::new(r);

    send_req(
        &mut w,
        &IpcRequest::Hello {
            role: ClientRole::Shell,
            protocol_version: CURRENT_PROTOCOL_VERSION,
        },
    )
    .await?;
    assert_eq!(
        read_event(&mut reader).await?,
        Some(SupervisorEvent::Response(IpcResponse::Ok))
    );
    send_req(&mut w, &IpcRequest::Subscribe).await?;
    assert_eq!(
        read_event(&mut reader).await?,
        Some(SupervisorEvent::Response(IpcResponse::Ok))
    );

    // Valid hot-reload updates config and notifies subscribed shell.
    let updated = broker
        .apply_config_toml("[bar]\nheight_px = 36\n[tiling]\nmfact = 0.6\n")
        .await?;
    assert_eq!(updated.bar.height_px, 36);

    let first_delta = read_event(&mut reader).await?;
    assert!(matches!(
        first_delta,
        Some(SupervisorEvent::Delta(StateDelta::ConfigUpdated(cfg))) if cfg.bar.height_px == 36
    ));
    let info_health = read_event(&mut reader).await?;
    assert!(matches!(
        info_health,
        Some(SupervisorEvent::Delta(StateDelta::HealthRecorded(_)))
    ));

    // Malformed TOML is rejected, previous config is preserved, and warning health is emitted.
    let bad = broker.apply_config_toml("[bar]\nheight_px = 9999\n").await;
    assert!(bad.is_err());
    assert_eq!(broker.snapshot().await.config.bar.height_px, 36);

    let warn_health = read_event(&mut reader).await?;
    assert!(matches!(
        warn_health,
        Some(SupervisorEvent::Delta(StateDelta::HealthRecorded(ev))) if ev.source == "config"
    ));

    server_task.abort();
    let _ = std::fs::remove_file(&sock);
    Ok(())
}

async fn connect_role(
    sock: &PathBuf,
    role: ClientRole,
    subscribe: bool,
) -> Result<
    (
        BufReader<tokio::net::unix::OwnedReadHalf>,
        tokio::net::unix::OwnedWriteHalf,
    ),
    Box<dyn std::error::Error>,
> {
    let (r, mut w) = UnixStream::connect(sock).await?.into_split();
    let mut reader = BufReader::new(r);
    send_req(
        &mut w,
        &IpcRequest::Hello {
            role,
            protocol_version: CURRENT_PROTOCOL_VERSION,
        },
    )
    .await?;
    let _ = read_event(&mut reader).await?;
    if subscribe {
        send_req(&mut w, &IpcRequest::Subscribe).await?;
        let _ = read_event(&mut reader).await?;
    }
    Ok((reader, w))
}

#[tokio::test]
async fn privacy_blackout_severs_ai_while_keeping_shell_alive_and_blocks_ai_override()
-> Result<(), Box<dyn std::error::Error>> {
    let sock = unique_socket_path("privacy");
    let broker = SupervisorBroker::new(TrellisConfig::default());
    let listener = bind_socket(&sock)?;
    let server_task = tokio::spawn(serve(listener, sock.clone(), broker.clone()));

    let (mut sh_reader, mut sh_w) = connect_role(&sock, ClientRole::Shell, true).await?;
    let (mut ai_reader, mut ai_w) = connect_role(&sock, ClientRole::AiAgent, true).await?;

    // AI attempts to spoof Privacy Mode -> rejected with permission_denied!
    send_req(
        &mut ai_w,
        &IpcRequest::SetPrivacyState(PrivacyState {
            active: false,
            trigger: None,
            clipboard_masked: false,
        }),
    )
    .await?;
    let spoof_reply = read_event(&mut ai_reader).await?;
    assert!(matches!(
        spoof_reply,
        Some(SupervisorEvent::Response(IpcResponse::Error { code, .. })) if code == "permission_denied"
    ));

    // Compositor authoritatively engages Privacy Blackout!
    let (mut co_reader, mut co_w) = connect_role(&sock, ClientRole::Compositor, false).await?;
    send_req(
        &mut co_w,
        &IpcRequest::SetPrivacyState(PrivacyState {
            active: true,
            trigger: Some(PrivacyTrigger::UserHotkey),
            clipboard_masked: true,
        }),
    )
    .await?;
    assert_eq!(
        read_event(&mut co_reader).await?,
        Some(SupervisorEvent::Response(IpcResponse::Ok))
    );

    // Connected AI socket receives PrivacyBlackoutDisconnect and then EOF.
    let mut saw_disconnect = false;
    for _ in 0..4 {
        match read_event(&mut ai_reader).await? {
            Some(SupervisorEvent::PrivacyBlackoutDisconnect) => {
                saw_disconnect = true;
                break;
            }
            Some(_) => {}
            None => break,
        }
    }
    assert!(saw_disconnect, "AI agent must be severed on Privacy Blackout");
    assert_eq!(read_event(&mut ai_reader).await?, None);

    // A brand-new AI connection is immediately rejected while Privacy Mode is active.
    let (late_r, mut late_w) = UnixStream::connect(&sock).await?.into_split();
    let mut late_reader = BufReader::new(late_r);
    send_req(
        &mut late_w,
        &IpcRequest::Hello {
            role: ClientRole::AiAgent,
            protocol_version: CURRENT_PROTOCOL_VERSION,
        },
    )
    .await?;
    let rej = read_event(&mut late_reader).await?;
    assert!(matches!(
        rej,
        Some(SupervisorEvent::Response(IpcResponse::Error { code, .. })) if code == "privacy_blackout"
    ));

    // Meanwhile, Shell stays alive and responsive!
    send_req(&mut sh_w, &IpcRequest::Ping).await?;
    let mut saw_pong = false;
    for _ in 0..5 {
        if read_event(&mut sh_reader).await? == Some(SupervisorEvent::Response(IpcResponse::Pong)) {
            saw_pong = true;
            break;
        }
    }
    assert!(saw_pong, "local shell must stay alive during Privacy Blackout");

    server_task.abort();
    let _ = std::fs::remove_file(&sock);
    Ok(())
}

#[tokio::test]
async fn oversized_frame_disconnects_attacker_without_affecting_other_clients()
-> Result<(), Box<dyn std::error::Error>> {
    let sock = unique_socket_path("oversized");
    let broker = SupervisorBroker::new(TrellisConfig::default());
    let listener = bind_socket(&sock)?;
    let server_task = tokio::spawn(serve(listener, sock.clone(), broker));

    // Attacker streams > 1 MiB without a newline.
    let (att_r, mut att_w) = UnixStream::connect(&sock).await?.into_split();
    let mut att_reader = BufReader::new(att_r);
    let chunk = vec![b'A'; 65_536];
    let chunks_needed = (MAX_IPC_FRAME_BYTES / chunk.len()) + 2;
    for _ in 0..chunks_needed {
        if att_w.write_all(&chunk).await.is_err() {
            break;
        }
    }
    let _ = att_w.flush().await;
    let reply = read_event(&mut att_reader).await?;
    assert!(matches!(
        reply,
        Some(SupervisorEvent::Response(IpcResponse::Error { code, .. })) if code == "frame_error"
    ));

    // Legitimate client connects right after and gets Pong cleanly.
    let (ok_r, mut ok_w) = UnixStream::connect(&sock).await?.into_split();
    let mut ok_reader = BufReader::new(ok_r);
    send_req(&mut ok_w, &IpcRequest::Ping).await?;
    assert_eq!(
        read_event(&mut ok_reader).await?,
        Some(SupervisorEvent::Response(IpcResponse::Pong))
    );

    server_task.abort();
    let _ = std::fs::remove_file(&sock);
    Ok(())
}

#[tokio::test]
async fn incompatible_protocol_version_is_rejected_and_disconnected()
-> Result<(), Box<dyn std::error::Error>> {
    let sock = unique_socket_path("badproto");
    let broker = SupervisorBroker::new(TrellisConfig::default());
    let listener = bind_socket(&sock)?;
    let server_task = tokio::spawn(serve(listener, sock.clone(), broker));

    let (r, mut w) = UnixStream::connect(&sock).await?.into_split();
    let mut reader = BufReader::new(r);
    send_req(
        &mut w,
        &IpcRequest::Hello {
            role: ClientRole::Shell,
            protocol_version: ProtocolVersion {
                major: 99,
                minor: 0,
                patch: 0,
            },
        },
    )
    .await?;
    let reply = read_event(&mut reader).await?;
    assert!(matches!(
        reply,
        Some(SupervisorEvent::Response(IpcResponse::Error { code, .. })) if code == "incompatible_protocol"
    ));
    assert_eq!(read_event(&mut reader).await?, None);

    server_task.abort();
    let _ = std::fs::remove_file(&sock);
    Ok(())
}
