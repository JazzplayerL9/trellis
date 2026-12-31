//! Interactive nested `winit` Wayland compositor window (`trellis-comp --nested`).
//!
//! Lets developers run a live, interactive Trellis Desktop compositor inside a normal
//! window on their existing Wayland or X11 session without leaving their current desktop:
//! - Binds a real Wayland socket (`WAYLAND_DISPLAY=wayland-trellis-nested` by default)
//!   backed by [`crate::HeadlessWaylandServer`].
//! - Translates live keyboard events through [`crate::actions::EvdevKeyTracker`] into
//!   immutable escape hatches (`Super+Shift+P` Privacy Blackout, `Super+Shift+E` clean
//!   exit) and classic `dwl` tiling bindings (`Super+1..9`, `Super+M`/`T`/`F`, `Super+H`/`L`).
//! - Renders the live desktop frame (status bar, SSD borders, Privacy Blackout border, and
//!   any connected client `wl_shm` surfaces such as `trellis-shell --layer-shell`) via
//!   Smithay's OpenGL ES (`GlesRenderer`) + `winit` backend.

use std::path::Path;
use std::time::Duration;

use smithay::backend::egl::EGLDevice;
use smithay::backend::input::{
    AbsolutePositionEvent as _, InputEvent, KeyState, KeyboardKeyEvent as _,
    PointerButtonEvent as _,
};
use smithay::backend::renderer::ImportDma as _;
use smithay::backend::renderer::gles::{GlesRenderer, GlesTexture};
use smithay::backend::winit::{self, WinitEvent};
use smithay::reexports::winit::dpi::LogicalSize;
use smithay::reexports::winit::window::WindowAttributes;
use smithay::utils::{Size, Transform};
use thiserror::Error;
use tracing::info;
use trellis_proto::config::RgbaColor;
use trellis_proto::{AiProviderMode, AiStatusState, TrellisConfig, VoiceState};

use crate::actions::{ActionOutcome, EvdevKeyTracker};
use crate::gles_composite::{ShmTextureCache, composite_frame_gles, upload_base_texture};
use crate::rules::WindowKind;
use crate::scroll::Scroll;
use crate::wayland_headless::{BaseFrame, HeadlessError, HeadlessWaylandServer};
use crate::workspace::NewWindowSpec;

/// Errors produced when initializing or running the nested `winit` compositor window.
#[derive(Debug, Error)]
pub enum NestedError {
    /// Failed to initialize the `winit` / EGL graphics backend.
    #[error("failed to initialize nested winit backend: {0}")]
    WinitInit(String),

    /// Failed to bind or pump the Wayland server socket.
    #[error(transparent)]
    Wayland(#[from] HeadlessError),

    /// OpenGL ES rendering or buffer swap error.
    #[error("nested renderer error: {0}")]
    Render(String),
}

/// Which host modifier key drives compositor bindings inside `--nested` dev mode.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum NestedModKey {
    /// Use `Alt` inside the nested window (default: avoids conflicting with host WM `Super`).
    #[default]
    Alt,
    /// Use `Super` directly inside the nested window.
    Super,
}

impl NestedModKey {
    const fn label(self) -> &'static str {
        match self {
            Self::Alt => "ALT",
            Self::Super => "SUPER",
        }
    }
}

/// What to show until a client connects: where to connect, and the main keys.
fn starter_windows(wayland_display: &str, mod_label: &str) -> Vec<NewWindowSpec> {
    vec![
        NewWindowSpec {
            app_id: "trellis-nested".to_owned(),
            title: format!("WAYLAND_DISPLAY={wayland_display}"),
            initial_size: (640, 480),
            kind: WindowKind::Normal,
            parent_terminal_id: None,
        },
        NewWindowSpec {
            app_id: "trellis-hints".to_owned(),
            title: format!(
                "{mod_label}+ENTER FOOT  {mod_label}+M/T/F  {mod_label}+SHIFT+P PRIVACY  {mod_label}+SHIFT+E EXIT"
            ),
            initial_size: (640, 480),
            kind: WindowKind::Normal,
            parent_terminal_id: None,
        },
    ]
}

/// Launches an interactive nested `winit` Trellis compositor window bound to
/// `runtime_dir/wayland_display`.
///
/// Press `<MOD>+Shift+E` or close the host window to exit cleanly.
///
/// # Errors
///
/// Returns [`NestedError`] if `winit`/EGL initialization, Wayland socket binding, or GL
/// rendering fails.
pub fn run_nested_winit(
    runtime_dir: &Path,
    wayland_display: &str,
    config: &TrellisConfig,
    mod_key: NestedModKey,
) -> Result<(), NestedError> {
    let attrs = WindowAttributes::default()
        .with_title("Trellis Desktop — Nested Dev Compositor")
        .with_inner_size(LogicalSize::new(1280_u32, 720_u32));

    let (mut backend, mut event_loop) = winit::init_from_attributes::<GlesRenderer>(attrs)
        .map_err(|err| NestedError::WinitInit(err.to_string()))?;

    let initial_size = backend.window_size();
    let init_w = u32::try_from(initial_size.w).unwrap_or(1280).max(320);
    let init_h = u32::try_from(initial_size.h).unwrap_or(720).max(240);

    let mut server = HeadlessWaylandServer::bind_in_dir(
        runtime_dir,
        wayland_display,
        config.clone(),
        init_w,
        init_h,
    )?;

    if let Some(dir) = crate::wayland_headless::user_layout_folder() {
        server.enable_layout_folder(dir);
    }

    let main_device = EGLDevice::device_for_display(backend.renderer().egl_context().display())
        .ok()
        .and_then(|dev| dev.try_get_render_node().ok().flatten())
        .map(|node| node.dev_id());
    let dmabuf_formats: Vec<_> = backend.renderer().dmabuf_formats().into_iter().collect();
    server.enable_dmabuf(main_device, &dmabuf_formats);
    let mut xwayland = server.start_xwayland(false, Duration::from_millis(600));

    // Seed two starter placeholders until real Wayland clients (`foot`, etc.) connect.
    let mod_label = mod_key.label();
    let hints = starter_windows(wayland_display, mod_label);
    server.state_mut().seed_starter_placeholders(hints);

    info!(
        socket = %server.socket_path().display(),
        wayland_display,
        nested_mod = mod_label,
        "started nested Trellis Desktop window ({mod_label}+Shift+E or close window to exit)"
    );

    let mut keys = EvdevKeyTracker::default();
    let mut shm_cache = ShmTextureCache::new();
    let mut base = None;
    let mut should_exit = false;
    let mut dirty = true;

    let alt = matches!(mod_key, NestedModKey::Alt);
    server.state_mut().use_alt_as_super(alt);
    while !should_exit {
        server.pump_once()?;
        if let Some(ref mut xwl) = xwayland {
            server.pump_xwayland(xwl)?;
        }
        should_exit |= server.take_log_out_request();
        dirty |= server.state_mut().take_surface_dirty() | server.state_mut().take_light_redraw();
        // Windows that are not on screen ask for no frame; they advance about once a second.
        let _ = server.send_overdue_frame_callbacks();

        let _ = event_loop.dispatch_new_events(|event| match event {
            WinitEvent::CloseRequested => {
                should_exit = true;
            }
            WinitEvent::Resized { size, .. } => {
                let w = u32::try_from(size.w).unwrap_or(init_w).max(1);
                let h = u32::try_from(size.h).unwrap_or(init_h).max(1);
                server.state_mut().resize_output(w, h);
                dirty = true;
            }
            WinitEvent::Redraw => {
                dirty = true;
            }
            WinitEvent::Focus(false) => {
                keys.reset();
                server.state_mut().release_all_pressed_keys();
                server.state_mut().drag_loses_input();
            }
            WinitEvent::Input(input) => {
                handle_nested_input(
                    input,
                    mod_key,
                    &mut keys,
                    &mut server,
                    &mut should_exit,
                    &mut dirty,
                );
            }
            WinitEvent::Focus(true) => {}
        });

        if should_exit {
            break;
        }

        if dirty {
            render_nested_frame(&mut backend, &mut server, &mut shm_cache, &mut base, config)?;
            dirty = false;
        } else {
            std::thread::sleep(Duration::from_millis(8));
        }
    }

    info!("nested Trellis compositor exited cleanly");
    Ok(())
}

fn handle_nested_input(
    input: InputEvent<winit::WinitInput>,
    mod_key: NestedModKey,
    keys: &mut EvdevKeyTracker,
    server: &mut HeadlessWaylandServer,
    should_exit: &mut bool,
    dirty: &mut bool,
) {
    match input {
        InputEvent::Keyboard { event } => {
            let xkb_keycode = event.key_code().raw();
            let evdev = xkb_keycode.saturating_sub(8);
            let key_state = event.state();
            let pressed = key_state == KeyState::Pressed;
            if let Some((raw_mods, sym)) = keys.handle_evdev(evdev, pressed) {
                let effective_mods = match mod_key {
                    NestedModKey::Alt => raw_mods.map_alt_to_super(),
                    NestedModKey::Super => raw_mods,
                };
                if let Ok(Some(outcome)) = server.key_chord(effective_mods, sym, xkb_keycode) {
                    if outcome == ActionOutcome::ExitRequested {
                        *should_exit = true;
                    }
                    *dirty = true;
                    return;
                }
            }
            let _ = server.forward_key_event(xkb_keycode, key_state);
        }
        InputEvent::PointerMotionAbsolute { event } => {
            let (out_w, out_h) = server.state().output_size();
            let pos = event.position_transformed(Size::from((
                i32::try_from(out_w).unwrap_or(1280),
                i32::try_from(out_h).unwrap_or(720),
            )));
            let _ = server.handle_pointer_absolute(pos.x, pos.y);
            *dirty = true;
        }
        InputEvent::PointerButton { event } => {
            let _ = server.handle_pointer_button(event.button_code(), event.state());
            *dirty = true;
        }
        InputEvent::PointerAxis { event } => {
            let _ = server.handle_pointer_axis(&Scroll::from_event(&event));
        }
        _ => {}
    }
}

fn render_nested_frame(
    backend: &mut winit::WinitGraphicsBackend<GlesRenderer>,
    server: &mut HeadlessWaylandServer,
    shm_cache: &mut ShmTextureCache,
    base: &mut Option<(BaseFrame, GlesTexture)>,
    config: &TrellisConfig,
) -> Result<(), NestedError> {
    // Animations are drawn for the moment of this frame, not of the last pump.
    server.state_mut().tick_look();
    let privacy = server.state().core.privacy_gate().state();
    let ai = AiStatusState {
        provider_mode: AiProviderMode::Local,
        model_label: "nested".to_owned(),
        voice_state: if privacy.active {
            VoiceState::BlackoutSevered
        } else {
            VoiceState::Off
        },
        quota_remaining_pct: None,
        chat: trellis_proto::chat_presence::ChatPresence::default(),
    };
    let wanted = server.state().base_frame(privacy.clone(), ai);

    let privacy_col = RgbaColor::parse_hex("privacy_indicator", &config.theme.privacy_indicator)
        .unwrap_or(RgbaColor {
            r: 0xc4,
            g: 0x5c,
            b: 0x5c,
            a: 255,
        });
    let privacy_border = (u32::from(config.privacy.indicator_border_px), privacy_col);
    let win_size = backend.window_size();

    {
        let (renderer, mut target) = backend
            .bind()
            .map_err(|err| NestedError::Render(err.to_string()))?;
        // OpenGL / EGL winit swapchains have origin at bottom-left, while Smithay and our
        // RGBA framebuffer use top-left origin (`Transform::Flipped180` inverts Y only).
        if base.as_ref().is_none_or(|(shown, _)| *shown != wanted) {
            let texture =
                upload_base_texture(renderer, &wanted.render()).map_err(NestedError::Render)?;
            *base = Some((wanted, texture));
        }
        let _ = composite_frame_gles(
            renderer,
            &mut target,
            win_size,
            Transform::Flipped180,
            base.as_ref().map(|(_, texture)| texture),
            shm_cache,
            server.state(),
            privacy.active,
            privacy_border,
            true,
        )
        .map_err(NestedError::Render)?;
    }

    backend
        .submit(None)
        .map_err(|err| NestedError::Render(err.to_string()))?;
    let _ = server.send_frame_callbacks();
    Ok(())
}
