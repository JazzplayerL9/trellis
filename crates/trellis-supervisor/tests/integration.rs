//! End-to-end async Unix-socket integration tests for `trellis-supervisor`.

use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use trellis_proto::chat_presence::ChatPresence;
use trellis_proto::{
    AudioState, BatteryStatus, CURRENT_PROTOCOL_VERSION, ClientRole, IpcRequest, IpcResponse,
    MAX_AUDIO_VOLUME_PCT, MAX_BATTERY_PCT, MAX_IPC_FRAME_BYTES, PowerProfile, PowerState,
    PrivacyState, PrivacyTrigger, ProtocolVersion, SleepLockDirective, SleepLockEvent, StateDelta,
    SupervisorEvent, TrellisConfig, VoiceState,
    ipc::{decode_frame, encode_frame},
};
use trellis_supervisor::broker::SupervisorBroker;
use trellis_supervisor::role_verify::RoleVerifier;
use trellis_supervisor::server::{bind_socket, serve, serve_with_verifier};

/// Verifier that lets *this* test binary claim any role, while still exercising the real
/// `SO_PEERCRED` + `/proc/<pid>/exe` resolution path.
fn test_verifier() -> Result<RoleVerifier, std::io::Error> {
    let me = std::env::current_exe()?;
    Ok(RoleVerifier::with_exe_policy(move |_, exe| exe == me))
}

fn unique_socket_path(label: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    // Each socket lives in its own directory: `bind_socket` (correctly) refuses to place a
    // socket directly in the world-writable `/tmp`.
    std::env::temp_dir()
        .join(format!(
            "trellis-test-{label}-{}-{nanos}",
            std::process::id()
        ))
        .join("supervisor.sock")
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
    let server_task = tokio::spawn(serve_with_verifier(
        listener,
        sock.clone(),
        broker.clone(),
        test_verifier()?,
    ));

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

/// Reads events until the client is severed (`PrivacyBlackoutDisconnect` or EOF).
async fn expect_severed(
    reader: &mut BufReader<tokio::net::unix::OwnedReadHalf>,
    label: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    for _ in 0..6 {
        match read_event(reader).await? {
            Some(SupervisorEvent::PrivacyBlackoutDisconnect) | None => return Ok(()),
            Some(_) => {}
        }
    }
    Err(format!("{label} client must be severed on Privacy Blackout").into())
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
    let server_task = tokio::spawn(serve_with_verifier(
        listener,
        sock.clone(),
        broker.clone(),
        test_verifier()?,
    ));

    let (mut sh_reader, mut sh_w) = connect_role(&sock, ClientRole::Shell, true).await?;
    let (mut ai_reader, mut ai_w) = connect_role(&sock, ClientRole::AiAgent, true).await?;
    // Unverifiable roles: a client that claims `Cli`, and one that never sends `Hello` at all.
    let (mut cli_reader, _cli_w) = connect_role(&sock, ClientRole::Cli, true).await?;
    let (anon_r, mut anon_w) = UnixStream::connect(&sock).await?.into_split();
    let mut anon_reader = BufReader::new(anon_r);
    send_req(&mut anon_w, &IpcRequest::Subscribe).await?;
    let _ = read_event(&mut anon_reader).await?;

    // AI attempts to spoof Privacy Mode -> rejected with permission_denied!
    send_req(
        &mut ai_w,
        &IpcRequest::SetPrivacyState(PrivacyState {
            active: false,
            trigger: None,
            clipboard_masked: false,
            session_locked: false,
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
            session_locked: false,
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
    assert!(
        saw_disconnect,
        "AI agent must be severed on Privacy Blackout"
    );
    assert_eq!(read_event(&mut ai_reader).await?, None);

    // Fail-closed: `Cli` and no-`Hello` clients are unverified, so they are severed too and can
    // never keep watching window titles through a blackout.
    expect_severed(&mut cli_reader, "cli").await?;
    expect_severed(&mut anon_reader, "no-hello").await?;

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
    assert!(
        saw_pong,
        "local shell must stay alive during Privacy Blackout"
    );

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
    let server_task = tokio::spawn(serve_with_verifier(
        listener,
        sock.clone(),
        broker,
        test_verifier()?,
    ));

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
    let server_task = tokio::spawn(serve_with_verifier(
        listener,
        sock.clone(),
        broker,
        test_verifier()?,
    ));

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

#[tokio::test]
async fn system_telemetry_enforces_role_and_clamps_bounds() -> Result<(), Box<dyn std::error::Error>>
{
    let sock = unique_socket_path("telemetry");
    let broker = SupervisorBroker::new(TrellisConfig::default());
    let listener = bind_socket(&sock)?;
    let server_task = tokio::spawn(serve_with_verifier(
        listener,
        sock.clone(),
        broker,
        test_verifier()?,
    ));

    let (mut sh_reader, _sh_w) = connect_role(&sock, ClientRole::Shell, true).await?;
    let (mut sys_reader, mut sys_w) = connect_role(&sock, ClientRole::SystemDaemon, false).await?;
    let (mut ai_reader, mut ai_w) = connect_role(&sock, ClientRole::AiAgent, false).await?;

    // AI cannot spoof audio or power telemetry.
    send_req(
        &mut ai_w,
        &IpcRequest::PublishAudioState(AudioState::default()),
    )
    .await?;
    assert!(matches!(
        read_event(&mut ai_reader).await?,
        Some(SupervisorEvent::Response(IpcResponse::Error { code, .. })) if code == "permission_denied"
    ));
    send_req(
        &mut ai_w,
        &IpcRequest::PublishPowerState(PowerState::default()),
    )
    .await?;
    assert!(matches!(
        read_event(&mut ai_reader).await?,
        Some(SupervisorEvent::Response(IpcResponse::Error { code, .. })) if code == "permission_denied"
    ));

    // SystemDaemon publishes Audio + Power with out-of-range values -> clamped & broadcast!
    send_req(
        &mut sys_w,
        &IpcRequest::PublishAudioState(AudioState {
            default_sink_name: Some("Speakers".to_owned()),
            sink_volume_pct: 500,
            sink_muted: false,
            default_source_name: Some("Mic".to_owned()),
            source_volume_pct: 250,
            source_muted: false,
            active_capture_streams: 1,
        }),
    )
    .await?;
    assert_eq!(
        read_event(&mut sys_reader).await?,
        Some(SupervisorEvent::Response(IpcResponse::Ok))
    );
    assert!(matches!(
        read_event(&mut sh_reader).await?,
        Some(SupervisorEvent::Delta(StateDelta::AudioUpdated(a)))
            if a.sink_volume_pct == MAX_AUDIO_VOLUME_PCT && a.source_volume_pct == MAX_AUDIO_VOLUME_PCT
    ));

    send_req(
        &mut sys_w,
        &IpcRequest::PublishPowerState(PowerState {
            battery_pct: Some(250),
            battery_status: BatteryStatus::Discharging,
            on_ac_power: false,
            lid_closed: false,
            profile: PowerProfile::PowerSaver,
        }),
    )
    .await?;
    assert_eq!(
        read_event(&mut sys_reader).await?,
        Some(SupervisorEvent::Response(IpcResponse::Ok))
    );
    assert!(matches!(
        read_event(&mut sh_reader).await?,
        Some(SupervisorEvent::Delta(StateDelta::PowerUpdated(p)))
            if p.battery_pct == Some(MAX_BATTERY_PCT) && p.profile == PowerProfile::PowerSaver
    ));

    server_task.abort();
    let _ = std::fs::remove_file(&sock);
    Ok(())
}

#[tokio::test]
async fn sleep_lock_severs_ai_until_unlock_and_masks_clipboard()
-> Result<(), Box<dyn std::error::Error>> {
    let sock = unique_socket_path("sleep-lock");
    let broker = SupervisorBroker::new(TrellisConfig::default());
    let listener = bind_socket(&sock)?;
    let server_task = tokio::spawn(serve_with_verifier(
        listener,
        sock.clone(),
        broker.clone(),
        test_verifier()?,
    ));

    let (mut ai_reader, _ai_w) = connect_role(&sock, ClientRole::AiAgent, true).await?;

    // Arm sleep delay inhibitor, then trigger PrepareForSleep(true) -> immediately severs AI!
    assert_eq!(
        broker
            .handle_sleep_lock_event(SleepLockEvent::InhibitorAcquired)
            .await,
        Vec::<SleepLockDirective>::new()
    );
    let enter_dirs = broker
        .handle_sleep_lock_event(SleepLockEvent::PrepareForSleep {
            going_to_sleep: true,
        })
        .await;
    assert_eq!(
        enter_dirs,
        vec![
            SleepLockDirective::EngageScreenLockPrivacy,
            SleepLockDirective::ActivateSessionLock,
        ]
    );
    assert!(broker.is_privacy_active().await);

    let mut ai_severed = false;
    for _ in 0..6 {
        match read_event(&mut ai_reader).await? {
            Some(SupervisorEvent::PrivacyBlackoutDisconnect) => {
                ai_severed = true;
                break;
            }
            Some(_) => {}
            None => break,
        }
    }
    assert!(ai_severed, "PrepareForSleep(true) must sever AI sockets");

    // Lock surface commits -> release sleep inhibitor; resume -> still strictly locked & blacked out!
    assert_eq!(
        broker
            .handle_sleep_lock_event(SleepLockEvent::LockSurfaceCommitted)
            .await,
        vec![SleepLockDirective::ReleaseSleepInhibitor]
    );
    assert_eq!(
        broker
            .handle_sleep_lock_event(SleepLockEvent::PrepareForSleep {
                going_to_sleep: false,
            })
            .await,
        vec![SleepLockDirective::AcquireSleepInhibitor]
    );
    assert!(broker.is_privacy_active().await);

    // PAM/fprintd unlock clears ScreenLock privacy while keeping clipboard_masked = true!
    let unlock_dirs = broker
        .handle_sleep_lock_event(SleepLockEvent::UnlockSucceeded)
        .await;
    assert!(unlock_dirs.contains(&SleepLockDirective::DeactivateSessionLock));
    assert!(unlock_dirs.contains(&SleepLockDirective::ReleaseScreenLockPrivacy));
    let snap = broker.snapshot().await;
    assert!(!snap.privacy.active);
    assert!(snap.privacy.clipboard_masked);

    server_task.abort();
    let _ = std::fs::remove_file(&sock);
    Ok(())
}

#[tokio::test]
async fn large_request_split_around_a_delta_is_not_corrupted()
-> Result<(), Box<dyn std::error::Error>> {
    let sock = unique_socket_path("split-frame");
    let broker = SupervisorBroker::new(TrellisConfig::default());
    let listener = bind_socket(&sock)?;
    let server_task = tokio::spawn(serve_with_verifier(
        listener,
        sock.clone(),
        broker.clone(),
        test_verifier()?,
    ));

    let (mut reader, mut w) = connect_role(&sock, ClientRole::AiAgent, true).await?;

    // A >8 KiB request (larger than the BufReader capacity) arrives in two pieces...
    let frame = encode_frame(&IpcRequest::ValidateConfigToml {
        toml: format!("# {}\n", "x".repeat(20_000)),
    })?;
    let (head, tail) = frame.split_at(12_000);
    w.write_all(head.as_bytes()).await?;
    w.flush().await?;
    tokio::time::sleep(Duration::from_millis(50)).await;

    // ...and a delta wins the server's `select!` in between.
    let _ = broker
        .record_health(
            "test",
            trellis_proto::HealthSeverity::Info,
            "between halves",
        )
        .await;
    assert!(matches!(
        read_event(&mut reader).await?,
        Some(SupervisorEvent::Delta(StateDelta::HealthRecorded(_)))
    ));

    w.write_all(tail.as_bytes()).await?;
    w.flush().await?;
    assert_eq!(
        read_event(&mut reader).await?,
        Some(SupervisorEvent::Response(IpcResponse::Ok)),
        "the full request must be decoded, not a truncated tail"
    );

    server_task.abort();
    let _ = std::fs::remove_file(&sock);
    Ok(())
}

#[tokio::test]
async fn production_verifier_rejects_spoofed_privileged_roles_and_disconnects()
-> Result<(), Box<dyn std::error::Error>> {
    let sock = unique_socket_path("spoof-role");
    let broker = SupervisorBroker::new(TrellisConfig::default());
    let listener = bind_socket(&sock)?;
    // Production default: only real `trellis-comp` / `trellis-shell` / `trellis-supervisor`
    // executables may claim privileged roles; this cargo test binary is none of them.
    let server_task = tokio::spawn(serve(listener, sock.clone(), broker.clone()));

    for role in [
        ClientRole::Compositor,
        ClientRole::Shell,
        ClientRole::SystemDaemon,
    ] {
        let (r, mut w) = UnixStream::connect(&sock).await?.into_split();
        let mut reader = BufReader::new(r);
        send_req(
            &mut w,
            &IpcRequest::Hello {
                role,
                protocol_version: CURRENT_PROTOCOL_VERSION,
            },
        )
        .await?;
        assert!(
            matches!(
                read_event(&mut reader).await?,
                Some(SupervisorEvent::Response(IpcResponse::Error { code, .. })) if code == "role_unverified"
            ),
            "spoofed {role:?} claim must be rejected"
        );
        assert_eq!(
            read_event(&mut reader).await?,
            None,
            "{role:?} spoofer must be disconnected"
        );
    }

    // Unprivileged roles need no verification.
    let (r, mut w) = UnixStream::connect(&sock).await?.into_split();
    let mut reader = BufReader::new(r);
    send_req(
        &mut w,
        &IpcRequest::Hello {
            role: ClientRole::AiAgent,
            protocol_version: CURRENT_PROTOCOL_VERSION,
        },
    )
    .await?;
    assert_eq!(
        read_event(&mut reader).await?,
        Some(SupervisorEvent::Response(IpcResponse::Ok))
    );
    assert!(!broker.is_privacy_active().await);

    server_task.abort();
    let _ = std::fs::remove_file(&sock);
    Ok(())
}

#[tokio::test]
async fn second_hello_is_rejected_and_role_stays_fixed() -> Result<(), Box<dyn std::error::Error>> {
    let sock = unique_socket_path("second-hello");
    let broker = SupervisorBroker::new(TrellisConfig::default());
    let listener = bind_socket(&sock)?;
    let server_task = tokio::spawn(serve_with_verifier(
        listener,
        sock.clone(),
        broker.clone(),
        test_verifier()?,
    ));

    let (mut ai_reader, mut ai_w) = connect_role(&sock, ClientRole::AiAgent, true).await?;
    send_req(
        &mut ai_w,
        &IpcRequest::Hello {
            role: ClientRole::Compositor,
            protocol_version: CURRENT_PROTOCOL_VERSION,
        },
    )
    .await?;
    assert!(matches!(
        read_event(&mut ai_reader).await?,
        Some(SupervisorEvent::Response(IpcResponse::Error { code, .. })) if code == "duplicate_hello"
    ));

    // Still an AI agent: privacy control is denied...
    send_req(
        &mut ai_w,
        &IpcRequest::SetPrivacyState(PrivacyState {
            active: false,
            trigger: None,
            clipboard_masked: false,
            session_locked: false,
        }),
    )
    .await?;
    let mut denied = false;
    for _ in 0..4 {
        match read_event(&mut ai_reader).await? {
            Some(SupervisorEvent::Response(IpcResponse::Error { code, .. })) => {
                denied = code == "permission_denied";
                break;
            }
            Some(_) => {}
            None => break,
        }
    }
    assert!(denied, "role must not have changed to Compositor");

    // ...and Privacy Blackout still severs it.
    broker
        .handle_sleep_lock_event(SleepLockEvent::PrepareForSleep {
            going_to_sleep: true,
        })
        .await;
    let mut severed = false;
    for _ in 0..8 {
        match read_event(&mut ai_reader).await? {
            Some(SupervisorEvent::PrivacyBlackoutDisconnect) => {
                severed = true;
                break;
            }
            Some(_) => {}
            None => break,
        }
    }
    assert!(
        severed,
        "AI must still be severed after a rejected second Hello"
    );

    server_task.abort();
    let _ = std::fs::remove_file(&sock);
    Ok(())
}

#[tokio::test]
async fn compositor_privacy_clear_unsticks_screen_lock_and_rearms_next_suspend()
-> Result<(), Box<dyn std::error::Error>> {
    let broker = SupervisorBroker::new(TrellisConfig::default());
    let off = PrivacyState {
        active: false,
        trigger: None,
        clipboard_masked: true,
        session_locked: false,
    };
    let _ = broker
        .handle_sleep_lock_event(SleepLockEvent::InhibitorAcquired)
        .await;
    let _ = broker
        .handle_sleep_lock_event(SleepLockEvent::PrepareForSleep {
            going_to_sleep: true,
        })
        .await;

    // Mid-suspend, a (stale) compositor clear is refused: blackout stays.
    assert!(matches!(
        broker.handle_request(ClientRole::Compositor, IpcRequest::SetPrivacyState(off.clone())).await,
        IpcResponse::Error { code, .. } if code == "sleep_lock_in_progress"
    ));
    assert!(broker.is_privacy_active().await);

    // No lock commit ever arrives (trellis-comp does not send one yet): fail closed.
    let _ = broker
        .handle_sleep_lock_event(SleepLockEvent::DelayTimeoutExpired)
        .await;
    let _ = broker
        .handle_sleep_lock_event(SleepLockEvent::PrepareForSleep {
            going_to_sleep: false,
        })
        .await;
    assert!(broker.is_privacy_active().await);
    assert_eq!(
        broker.sleep_lock_status().phase,
        trellis_proto::SleepLockPhase::Locked
    );

    // Non-compositor roles cannot clear it.
    assert!(matches!(
        broker.handle_request(ClientRole::Shell, IpcRequest::SetPrivacyState(off.clone())).await,
        IpcResponse::Error { code, .. } if code == "permission_denied"
    ));
    assert!(broker.is_privacy_active().await);

    // The compositor's explicit clear lifts the blackout AND unlocks the machine...
    assert_eq!(
        broker
            .handle_request(ClientRole::Compositor, IpcRequest::SetPrivacyState(off))
            .await,
        IpcResponse::Ok
    );
    assert!(!broker.is_privacy_active().await);
    assert_eq!(
        broker.sleep_lock_status().phase,
        trellis_proto::SleepLockPhase::Unlocked
    );

    // ...so the NEXT suspend re-engages Privacy Blackout instead of silently skipping it.
    let next = broker
        .handle_sleep_lock_event(SleepLockEvent::PrepareForSleep {
            going_to_sleep: true,
        })
        .await;
    assert!(next.contains(&SleepLockDirective::EngageScreenLockPrivacy));
    assert!(broker.is_privacy_active().await);
    Ok(())
}

#[test]
fn a_blackout_that_already_ended_still_severs_blocked_roles() {
    use trellis_supervisor::server::{blackout_started_since, must_sever_before_delta};
    let quiet = trellis_proto::StateDelta::PrivacyUpdated(PrivacyState::default());
    let loud = trellis_proto::StateDelta::PrivacyUpdated(PrivacyState {
        active: true,
        trigger: Some(PrivacyTrigger::UserHotkey),
        clipboard_masked: true,
        session_locked: false,
    });
    // No blackout since connect: deliver.
    assert!(!blackout_started_since(3, 3));
    assert!(!must_sever_before_delta(&quiet, 3, 3));
    // A blackout started and ENDED since connect (privacy is inactive now): still sever.
    assert!(blackout_started_since(3, 4));
    assert!(must_sever_before_delta(&quiet, 3, 4));
    // The delta itself announces a blackout: sever even before the epoch is observed.
    assert!(must_sever_before_delta(&loud, 3, 3));
}

/// Push to talk: only the shell may say that it listens, never during a blackout, and the
/// state goes back to `Off` when it leaves without a word.
#[tokio::test]
async fn the_voice_state_follows_the_shell_that_listens() -> Result<(), Box<dyn std::error::Error>>
{
    let broker = SupervisorBroker::new(TrellisConfig::default());
    let listening = || IpcRequest::PublishVoiceState(VoiceState::Listening);
    for role in [ClientRole::Compositor, ClientRole::AiAgent, ClientRole::Cli] {
        let answer = broker.handle_request(role, listening()).await;
        assert!(
            matches!(&answer, IpcResponse::Error { code, .. } if code == "permission_denied"),
            "{role:?}: {answer:?}"
        );
    }
    let armed = IpcRequest::PublishVoiceState(VoiceState::WakeWordArmed);
    assert!(matches!(
        broker.handle_request(ClientRole::Shell, armed).await,
        IpcResponse::Error { code, .. } if code == "invalid_state"
    ));

    // Over the socket: a panel that dies without a word.
    let sock = unique_socket_path("voice");
    let server_task = tokio::spawn(serve_with_verifier(
        bind_socket(&sock)?,
        sock.clone(),
        broker.clone(),
        test_verifier()?,
    ));
    let hello = IpcRequest::Hello {
        role: ClientRole::Shell,
        protocol_version: CURRENT_PROTOCOL_VERSION,
    };
    let mut panels = Vec::new();
    for _ in 0..2 {
        let (r, mut w) = UnixStream::connect(&sock).await?.into_split();
        let mut reader = BufReader::new(r);
        // Said twice, it still counts once.
        for request in [hello.clone(), listening(), listening()] {
            send_req(&mut w, &request).await?;
            assert_eq!(
                read_event(&mut reader).await?,
                Some(SupervisorEvent::Response(IpcResponse::Ok))
            );
        }
        panels.push((w, reader));
    }
    assert_eq!(
        broker.snapshot().await.ai.voice_state,
        VoiceState::Listening
    );
    drop(panels.pop());
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(
        broker.snapshot().await.ai.voice_state,
        VoiceState::Listening,
        "the other one still listens"
    );
    drop(panels);
    for _ in 0..200 {
        if broker.snapshot().await.ai.voice_state == VoiceState::Off {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(broker.snapshot().await.ai.voice_state, VoiceState::Off);
    server_task.abort();
    let _ = std::fs::remove_file(&sock);

    // Locked without a blackout: it may end, not begin.
    let locked = IpcRequest::SetPrivacyState(PrivacyState {
        session_locked: true,
        ..PrivacyState::default()
    });
    broker.handle_request(ClientRole::Compositor, locked).await;
    assert!(matches!(
        broker.handle_request(ClientRole::Shell, listening()).await,
        IpcResponse::Error { code, .. } if code == "session_locked"
    ));
    let off = IpcRequest::PublishVoiceState(VoiceState::Off);
    assert_eq!(
        broker.handle_request(ClientRole::Shell, off).await,
        IpcResponse::Ok
    );

    let blackout = |active| {
        IpcRequest::SetPrivacyState(PrivacyState {
            active,
            trigger: active.then_some(PrivacyTrigger::UserHotkey),
            clipboard_masked: active,
            ..PrivacyState::default()
        })
    };
    broker.handle_request(ClientRole::Shell, listening()).await;
    broker
        .handle_request(ClientRole::Compositor, blackout(true))
        .await;
    assert_eq!(
        broker.snapshot().await.ai.voice_state,
        VoiceState::BlackoutSevered
    );
    assert!(matches!(
        broker.handle_request(ClientRole::Shell, listening()).await,
        IpcResponse::Error { code, .. } if code == "privacy_blackout"
    ));
    broker.voice_publisher_gone().await;
    assert_eq!(
        broker.snapshot().await.ai.voice_state,
        VoiceState::BlackoutSevered
    );
    Ok(())
}

/// What the user said to the chat goes to the shell's connections and to no other one, and ends
/// with the connection that told it.
#[tokio::test]
async fn the_chats_words_go_to_the_shell_alone() -> Result<(), Box<dyn std::error::Error>> {
    let broker = SupervisorBroker::new(TrellisConfig::default());
    let sock = unique_socket_path("chat");
    let server_task = tokio::spawn(serve_with_verifier(
        bind_socket(&sock)?,
        sock.clone(),
        broker.clone(),
        test_verifier()?,
    ));
    let mut clients = Vec::new();
    for role in [ClientRole::Shell, ClientRole::Cli, ClientRole::Shell] {
        let (r, mut w) = UnixStream::connect(&sock).await?.into_split();
        let mut reader = BufReader::new(r);
        let hello = IpcRequest::Hello {
            role,
            protocol_version: CURRENT_PROTOCOL_VERSION,
        };
        for request in [hello, IpcRequest::Subscribe] {
            send_req(&mut w, &request).await?;
            let answer = read_event(&mut reader).await?;
            assert_eq!(answer, Some(SupervisorEvent::Response(IpcResponse::Ok)));
        }
        clients.push((w, reader));
    }
    let (mut panel, panel_reader) = clients.pop().ok_or("three clients")?;
    let chat = ChatPresence {
        unseen: true,
        caption: Some("my words".to_owned()),
        ..ChatPresence::default()
    };
    send_req(&mut panel, &IpcRequest::PublishChatPresence(chat)).await?;
    for (words, (_, reader)) in [Some("my words"), None].into_iter().zip(&mut clients) {
        let Some(SupervisorEvent::Delta(StateDelta::AiStatusUpdated(ai))) =
            read_event(reader).await?
        else {
            return Err("no news of the chat".into());
        };
        assert!(ai.chat.unseen);
        assert_eq!(ai.chat.caption.as_deref(), words);
    }
    drop((panel, panel_reader));
    for (_, reader) in &mut clients {
        let Some(SupervisorEvent::Delta(StateDelta::AiStatusUpdated(ai))) =
            read_event(reader).await?
        else {
            return Err("no news of the end".into());
        };
        assert_eq!(ai.chat, ChatPresence::default());
    }
    server_task.abort();
    let _ = std::fs::remove_file(&sock);
    Ok(())
}

/// With `blackout_on_screen_lock = false` the compositor reports a lock as "locked, not blacked
/// out". Arriving after a suspend that must not lift the suspend blackout; the unlock does.
#[tokio::test]
async fn a_plain_lock_notice_keeps_the_suspend_blackout() -> Result<(), Box<dyn std::error::Error>>
{
    let broker = SupervisorBroker::new(TrellisConfig::default());
    let update = |session_locked| {
        IpcRequest::SetPrivacyState(PrivacyState {
            session_locked,
            ..PrivacyState::default()
        })
    };
    // Awake: passed through as it is.
    let _ = broker
        .handle_request(ClientRole::Compositor, update(true))
        .await;
    let awake = broker.snapshot().await.privacy;
    assert!(awake.session_locked && !awake.active);

    let _ = broker
        .handle_sleep_lock_event(SleepLockEvent::InhibitorAcquired)
        .await;
    let _ = broker
        .handle_sleep_lock_event(SleepLockEvent::PrepareForSleep {
            going_to_sleep: true,
        })
        .await;
    assert!(broker.snapshot().await.privacy.session_locked);
    for event in [
        SleepLockEvent::DelayTimeoutExpired,
        SleepLockEvent::PrepareForSleep {
            going_to_sleep: false,
        },
    ] {
        assert_eq!(
            broker
                .handle_request(ClientRole::Compositor, update(true))
                .await,
            IpcResponse::Ok
        );
        assert!(broker.is_privacy_active().await, "before {event:?}");
        let _ = broker.handle_sleep_lock_event(event).await;
    }
    let _ = broker
        .handle_request(ClientRole::Compositor, update(true))
        .await;
    assert!(broker.is_privacy_active().await, "resumed, still locked");
    let _ = broker
        .handle_request(ClientRole::Compositor, update(false))
        .await;
    let unlocked = broker.snapshot().await.privacy;
    assert!(!unlocked.active && !unlocked.session_locked);
    Ok(())
}
