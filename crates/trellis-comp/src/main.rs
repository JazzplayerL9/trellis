//! Binary entrypoint for `trellis-comp`.
//!
//! - `--drm`: the desktop, on a screen of the computer.
//! - `--session`: what the login screen starts, through `trellis-session`. It keeps the Wayland
//!   socket and runs `--drm`, again after a reload.
//! - `--nested`: the same in a window of another desktop.
//! - `--headless`: the server without a screen (`HEADLESS-0`) in a runtime directory of its
//!   own, for tests and AI agents.
//! - `--render-preview <dir>`: writes pictures of the layout and of Privacy Blackout, drawn by
//!   [`trellis_comp::headless_render`].
//! - `--autostart-dry-run`: lists what would be started at login.
//! - None of them: publishes the state of an empty [`trellis_comp::CompositorCore`] to
//!   `trellis-supervisor` and ends.

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use clap::{Parser, ValueEnum};
use tokio::io::AsyncWriteExt;
use tokio::net::UnixStream;
use tracing::{info, warn};
use trellis_comp::headless_render::{render_desktop_over, render_desktop_snapshot};
use trellis_comp::look::backdrop::gradient;
use trellis_comp::runtime_config::{
    default_user_config_path, load_config_or_default, safe_mode_config,
};
use trellis_comp::{CompositorCore, HeadlessWaylandServer, NewWindowSpec, TagMask, WindowKind};
use trellis_proto::{
    AiProviderMode, AiStatusState, ClientRole, IpcRequest, PrivacyState, PrivacyTrigger, Rect,
    StateSnapshot, TrellisConfig, VoiceState, ipc::encode_frame,
};

/// Modifier key used inside `--nested` dev mode.
#[derive(Debug, Clone, Copy, ValueEnum)]
enum NestedModArg {
    /// Use `Alt` so bindings do not collide with the host desktop's `Super` shortcuts.
    Alt,
    /// Use `Super` directly.
    Super,
}

/// Command-line flags for `trellis-comp`.
#[derive(Debug, Parser)]
#[command(
    name = "trellis-comp",
    about = "Minimal dwl-style Rust Wayland compositor for Trellis Desktop",
    group(clap::ArgGroup::new("mode").args(["headless", "nested", "drm", "session", "autostart_dry_run"]).multiple(false))
)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "clap mode flags; mutually exclusive via the `mode` ArgGroup"
)]
struct Cli {
    /// Path to `trellis-supervisor` Unix socket.
    #[arg(long)]
    socket: Option<PathBuf>,

    /// Run an isolated headless Smithay Wayland server (never touches the host desktop).
    #[arg(long)]
    headless: bool,

    /// Run an interactive nested `winit` compositor window on the current desktop.
    #[arg(long)]
    nested: bool,

    /// Run bare-metal on physical monitors via DRM/KMS + `libseat` + `libinput`.
    #[arg(long)]
    drm: bool,

    /// Run the login session: hold the Wayland socket and run `--drm` children, restarting on
    /// live reload (exit 42) so reconnect-capable apps (Qt6) survive. Used by `trellis-session`.
    #[arg(long)]
    session: bool,

    /// Print what the session would autostart at login (polkit agent, XDG autostart,
    /// `[[autostart]]`) and why everything else is skipped, then exit. Reads desktop files
    /// only; starts nothing. `trellis-session autostart --dry-run` runs this.
    #[arg(long)]
    autostart_dry_run: bool,

    /// Internal: listening socket fd inherited from `--session` (requires `--drm`).
    #[arg(long, requires = "drm")]
    wayland_fd: Option<i32>,

    /// Internal: channel to the clipboard keeper, inherited from `--session` (requires `--drm`).
    #[arg(long, requires = "drm")]
    clip_fd: Option<i32>,

    /// Internal: where to tell `--session` whether the screen is locked (requires `--drm`).
    #[arg(long, requires = "drm")]
    guard_fd: Option<i32>,

    /// Internal: why this compositor follows another one, and what to put back.
    #[arg(long, requires = "guard_fd")]
    take_over: Option<trellis_comp::crash_recovery::TakeOver>,

    /// Modifier key for `--nested` mode (defaults to `alt` to avoid fighting host `Super`).
    #[arg(long, value_enum, default_value_t = NestedModArg::Alt)]
    nested_mod: NestedModArg,

    /// Optional integer `HiDPI` output scale override for `--drm` (`1`..=`4`; auto-detected by default).
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..=4))]
    scale: Option<u32>,

    /// Isolated directory where `--headless` or `--nested` binds its Wayland socket.
    #[arg(long)]
    runtime_dir: Option<PathBuf>,

    /// Wayland socket name for `--headless` or `--nested` (defaults to `wayland-trellis-0`).
    #[arg(long, default_value = "wayland-trellis-0")]
    wayland_display: String,

    /// With `--headless`: also serve screen capture on the trusted capture socket next to the
    /// Wayland socket, so `trellis-shot` can be checked without a real session. The same
    /// privacy gate applies as on `--drm`, where the socket is always on.
    #[arg(long, requires = "headless")]
    capture_socket: bool,

    /// Render PNG screenshots of a preview into the given directory and exit.
    #[arg(long)]
    render_preview: Option<PathBuf>,
}

/// Renders the tiled preview layout plus a floating note at scale 2, to show corners, the
/// shadow and the focused border at the resolution they are meant for.
fn write_look_preview(
    config: &TrellisConfig,
    tiled: &CompositorCore,
    path: &Path,
) -> Result<(), Box<dyn std::error::Error>> {
    const SCALE: u32 = 2;
    let mut wm = tiled.export_wm_state();
    let note = trellis_proto::WindowSummary {
        id: u64::MAX,
        app_id: "trellis-note".to_owned(),
        title: "FLOATING NOTE".to_owned(),
        output: "HEADLESS-0".to_owned(),
        tag_mask: 1,
        floating: true,
        fullscreen: false,
        urgent: false,
        pid: None,
        geometry: Rect {
            x: 430,
            y: 210,
            width: 420,
            height: 300,
        },
    };
    wm.focused_window_id = Some(note.id);
    wm.windows.push(note);
    let snapshot = StateSnapshot {
        config: config.clone(),
        wm,
        ..StateSnapshot::default()
    };
    let backdrop = gradient(1280 * SCALE, 720 * SCALE, &config.theme);
    render_desktop_over(backdrop, &snapshot, "SAT NOV 28  22:15", SCALE).write_png(path)?;
    Ok(())
}

fn render_previews(out_dir: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let config = TrellisConfig::default();
    let mut core = CompositorCore::new(config.clone())?;
    core.connect_output(
        "HEADLESS-0",
        Rect {
            x: 0,
            y: 0,
            width: 1280,
            height: 720,
        },
    );

    let term = core.map_window(NewWindowSpec {
        app_id: "foot-term".to_owned(),
        title: "CARGO TEST & MIRI".to_owned(),
        initial_size: (700, 600),
        kind: WindowKind::Normal,
        parent_terminal_id: None,
    });
    let _btop = core.map_window(NewWindowSpec {
        app_id: "trellis-btop2".to_owned(),
        title: "EPHEMERAL SYSTEM STATS".to_owned(),
        initial_size: (500, 340),
        kind: WindowKind::Normal,
        parent_terminal_id: None,
    });
    let _notes = core.map_window(NewWindowSpec {
        app_id: "trellis-info".to_owned(),
        title: "PHASE 1 CORE".to_owned(),
        initial_size: (500, 340),
        kind: WindowKind::Normal,
        parent_terminal_id: None,
    });
    // Put a background urgent window on tag 3 to showcase tag indicators!
    if let Some(tag3) = TagMask::from_tag(3) {
        core.view_tags(tag3);
        let bg = core.map_window(NewWindowSpec {
            app_id: "build-notify".to_owned(),
            title: "Build Complete".to_owned(),
            initial_size: (400, 300),
            kind: WindowKind::Normal,
            parent_terminal_id: None,
        });
        core.view_tags(TagMask::TAG_ONE);
        core.focus_window(Some(term));
        core.set_urgent(bg, true);
    }

    write_look_preview(&config, &core, &out_dir.join("trellis-look-floating.png"))?;

    let normal_snap = StateSnapshot {
        config,
        wm: core.export_wm_state(),
        privacy: PrivacyState::default(),
        ai: AiStatusState {
            provider_mode: AiProviderMode::Local,
            model_label: "local".to_owned(),
            voice_state: VoiceState::WakeWordArmed,
            quota_remaining_pct: None,
            chat: trellis_proto::chat_presence::ChatPresence::default(),
        },
        recent_health: Vec::new(),
        ..StateSnapshot::default()
    };
    let normal_fb = render_desktop_snapshot(&normal_snap, "SAT NOV 28  22:15");
    normal_fb.write_png(&out_dir.join("trellis-phase1-tiling.png"))?;

    let privacy_snap = StateSnapshot {
        privacy: PrivacyState {
            active: true,
            trigger: Some(PrivacyTrigger::UserHotkey),
            clipboard_masked: true,
            session_locked: false,
        },
        ai: AiStatusState {
            provider_mode: AiProviderMode::Local,
            model_label: "local".to_owned(),
            voice_state: VoiceState::BlackoutSevered,
            quota_remaining_pct: None,
            chat: trellis_proto::chat_presence::ChatPresence::default(),
        },
        ..normal_snap
    };
    let privacy_fb = render_desktop_snapshot(&privacy_snap, "SAT NOV 28  22:15");
    privacy_fb.write_png(&out_dir.join("trellis-phase1-privacy.png"))?;

    info!(dir = %out_dir.display(), "wrote preview screenshots");
    Ok(())
}

/// Resolves the runtime directory: `--runtime-dir` if given, else `$XDG_RUNTIME_DIR` (or the
/// private `/tmp/trellis-<uid>` fallback), optionally joined with `subdir`. Non-explicit
/// directories are created `0700` and verified to be private to this user.
fn resolve_runtime_dir(
    explicit: Option<PathBuf>,
    subdir: Option<&str>,
) -> Result<PathBuf, Box<dyn std::error::Error>> {
    if let Some(dir) = explicit {
        return Ok(dir);
    }
    let base = trellis_proto::runtime_paths::runtime_base_dir()?;
    trellis_proto::runtime_paths::ensure_private_dir(&base)?;
    let dir = subdir.map_or_else(|| base.clone(), |s| base.join(s));
    trellis_proto::runtime_paths::ensure_private_dir(&dir)?;
    Ok(dir)
}

async fn publish_default_demo_state(socket_path: &Path) -> Result<(), Box<dyn std::error::Error>> {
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
        title: "Trellis Phase 2 Core Ready".to_owned(),
        initial_size: (960, 600),
        kind: WindowKind::Normal,
        parent_terminal_id: None,
    });

    match UnixStream::connect(socket_path).await {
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

#[tokio::main]
async fn main() -> ExitCode {
    // Before clap: everything after the flag belongs to the program to run.
    let mut raw = std::env::args_os().skip(1);
    if raw
        .next()
        .is_some_and(|a| a == trellis_comp::terminal_app::RUN_IN_TERMINAL_FLAG)
    {
        let err = trellis_comp::terminal_app::exec(raw.collect());
        // Logging is not set up yet, and the launcher discards it anyway.
        let _ = std::io::Write::write_fmt(
            &mut std::io::stderr(),
            format_args!("trellis-comp: {err}\n"),
        );
        return ExitCode::FAILURE;
    }
    // Default to `info` (the session log is the only place compositor diagnostics end up);
    // `RUST_LOG` still overrides, e.g. `RUST_LOG=trellis_comp=debug`.
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    if std::env::args().any(|a| a == "--autostart-dry-run") {
        // The report is the output: keep log lines off stdout and quiet by default.
        let quiet = tracing_subscriber::EnvFilter::try_from_default_env()
            .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("warn"));
        tracing_subscriber::fmt()
            .with_env_filter(quiet)
            .with_writer(std::io::stderr)
            .init();
    } else {
        // Login managers keep what a session writes to stderr and often throw stdout away.
        tracing_subscriber::fmt()
            .with_env_filter(filter)
            .with_writer(std::io::stderr)
            .with_ansi(std::io::IsTerminal::is_terminal(&std::io::stderr()))
            .init();
    }
    match run_cli().await {
        Ok(code) => code,
        Err(err) => {
            warn!(error = %err, "trellis-comp exited with error");
            ExitCode::FAILURE
        }
    }
}

/// `--drm`: the compositor on real screens, until a logout or a reload.
#[cfg(feature = "drm-libseat")]
fn run_drm(cli: Cli) -> Result<ExitCode, Box<dyn std::error::Error>> {
    let runtime_dir = resolve_runtime_dir(cli.runtime_dir, None)?;
    let inherited = cli
        .wayland_fd
        .map(trellis_comp::session_wrapper::adopt_inherited_listener)
        .transpose()?;
    let clip_channel = cli
        .clip_fd
        .map(trellis_comp::session_wrapper::adopt_inherited_socket)
        .transpose()?;
    let guard_channel = cli
        .guard_fd
        .map(trellis_comp::session_wrapper::adopt_inherited_socket)
        .transpose()?;
    let user_cfg = if cli
        .take_over
        .is_some_and(trellis_comp::crash_recovery::TakeOver::safe_mode)
    {
        safe_mode_config(default_user_config_path().as_deref())
    } else {
        load_config_or_default(default_user_config_path().as_deref())
    };
    let exit = trellis_comp::wayland_drm::run_drm_session(
        &runtime_dir,
        &cli.wayland_display,
        &user_cfg,
        cli.scale,
        trellis_comp::wayland_drm::Inherited {
            listener: inherited,
            clip_channel,
            guard_channel,
            take_over: cli.take_over,
        },
    )?;
    Ok(match exit {
        trellis_comp::wayland_drm::SessionExit::Logout => ExitCode::SUCCESS,
        trellis_comp::wayland_drm::SessionExit::Reload => {
            ExitCode::from(trellis_comp::reload::EXIT_CODE_RELOAD)
        }
    })
}

async fn run_cli() -> Result<ExitCode, Box<dyn std::error::Error>> {
    let cli = Cli::parse();

    if let Some(out_dir) = cli.render_preview {
        render_previews(&out_dir)?;
        return Ok(ExitCode::SUCCESS);
    }

    if cli.autostart_dry_run {
        let config = load_config_or_default(default_user_config_path().as_deref());
        let report = trellis_comp::autostart::live::dry_run_report(&config);
        std::io::Write::write_all(&mut std::io::stdout(), report.as_bytes())?;
        return Ok(ExitCode::SUCCESS);
    }

    if cli.session {
        #[cfg(feature = "drm-libseat")]
        {
            let runtime_dir = resolve_runtime_dir(cli.runtime_dir, None)?;
            let extra: Vec<String> = cli
                .scale
                .map(|s| vec!["--scale".to_owned(), s.to_string()])
                .unwrap_or_default();
            let code = trellis_comp::session_wrapper::run_session(
                &runtime_dir,
                &cli.wayland_display,
                &extra,
            )?;
            return Ok(ExitCode::from(u8::try_from(code).unwrap_or(1)));
        }
        #[cfg(not(feature = "drm-libseat"))]
        {
            return Err("trellis-comp was compiled without the `drm-libseat` feature".into());
        }
    }

    if cli.drm {
        #[cfg(feature = "drm-libseat")]
        {
            return run_drm(cli);
        }
        #[cfg(not(feature = "drm-libseat"))]
        {
            return Err("trellis-comp was compiled without the `drm-libseat` feature".into());
        }
    }

    if cli.nested {
        #[cfg(feature = "nested")]
        {
            let runtime_dir = resolve_runtime_dir(cli.runtime_dir, Some("trellis-nested"))?;
            let user_cfg = load_config_or_default(default_user_config_path().as_deref());
            let mod_key = match cli.nested_mod {
                NestedModArg::Alt => trellis_comp::wayland_nested::NestedModKey::Alt,
                NestedModArg::Super => trellis_comp::wayland_nested::NestedModKey::Super,
            };
            trellis_comp::wayland_nested::run_nested_winit(
                &runtime_dir,
                &cli.wayland_display,
                &user_cfg,
                mod_key,
            )?;
            return Ok(ExitCode::SUCCESS);
        }
        #[cfg(not(feature = "nested"))]
        {
            return Err("trellis-comp was compiled without the `nested` feature".into());
        }
    }

    if cli.headless {
        return run_headless(cli.runtime_dir, &cli.wayland_display, cli.capture_socket);
    }

    let socket_path = match cli.socket {
        Some(path) => path,
        None => trellis_proto::runtime_paths::default_supervisor_socket_path()?,
    };
    publish_default_demo_state(&socket_path).await?;
    Ok(ExitCode::SUCCESS)
}

/// `--headless`: an isolated Smithay Wayland server, optionally serving screen capture.
fn run_headless(
    runtime_dir: Option<PathBuf>,
    wayland_display: &str,
    capture_socket: bool,
) -> Result<ExitCode, Box<dyn std::error::Error>> {
    let runtime_dir = resolve_runtime_dir(runtime_dir, Some("trellis-headless"))?;
    let user_cfg = load_config_or_default(default_user_config_path().as_deref());
    let mut server =
        HeadlessWaylandServer::bind_in_dir(&runtime_dir, wayland_display, user_cfg, 1920, 1080)?;
    if capture_socket {
        server.enable_capture_socket()?;
    }
    info!(
        socket = %server.socket_path().display(),
        "running headless Smithay Wayland server (Ctrl-C to stop)"
    );
    // Nothing is drawn, but programs draw their next picture only once they are told to.
    loop {
        server.pump_once()?;
        server.send_frame_callbacks()?;
        std::thread::sleep(Duration::from_millis(16));
    }
}
