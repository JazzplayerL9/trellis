//! What a program puts over the screen is in every capture, whatever it calls itself.
//!
//! The clipboard list is left out of captures. That is for the window the compositor started
//! for it (`trellis-shell/tests/clipboard_list_e2e.rs`), not for a name: otherwise any program
//! could show people something that no screenshot, screen share or AI ever sees.

mod scene_support;

use scene_support::{GREEN, OUT_H, OUT_W, Scene, TestResult, check};
use trellis_comp::{CaptureTarget, KeyModifiers, KeySymbol};
use trellis_proto::TrellisConfig;
use trellis_proto::clipboard_list::CLIPBOARD_LIST_NAMESPACE;
use trellis_test_support::install_executable;
use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_shell_v1::Layer;
use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_surface_v1::KeyboardInteractivity;

#[test]
fn an_overlay_with_the_name_of_the_clipboard_list_is_captured() -> TestResult {
    let mut config = TrellisConfig::default();
    config.theme.animations = false;
    let mut scene = Scene::start("overlay", config)?;
    let qh = scene.queue.handle();
    let compositor = scene.client.compositor.clone().ok_or("no wl_compositor")?;
    let shell = scene.client.layer_shell.clone().ok_or("no layer shell")?;
    let surface = compositor.create_surface(&qh, ());
    let name = CLIPBOARD_LIST_NAMESPACE.to_owned();
    let role = shell.get_layer_surface(&surface, None, Layer::Overlay, name, &qh, ());
    role.set_size(OUT_W, OUT_H);
    role.set_exclusive_zone(-1);
    role.set_keyboard_interactivity(KeyboardInteractivity::Exclusive);
    surface.commit();
    scene.roundtrip()?;
    let size = (i32::try_from(OUT_W)?, i32::try_from(OUT_H)?);
    scene.fill(&surface, size, GREEN)?;
    scene.roundtrip()?;

    let green = [
        u8::try_from(GREEN >> 16 & 0xff)?,
        u8::try_from(GREEN >> 8 & 0xff)?,
        u8::try_from(GREEN & 0xff)?,
        255,
    ];
    let program = scene.dir.join("list");
    install_executable(&program, b"#!/bin/sh\nexec sleep 20\n")?;
    let mut server = scene.server()?;
    let image = server
        .state()
        .render_capture_cpu(CaptureTarget::Output, false)
        .map_err(|err| format!("{err:?}"))?;
    let seen = image
        .rgba()
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|pixel| **pixel == green)
        .count();
    let all = usize::try_from(OUT_W * OUT_H)?;
    check(seen == all, format!("{seen} of {all} pixels are captured"))?;

    // Nor is it taken for the list otherwise.
    check(
        server.clipboard_list_buffer().is_none(),
        "taken for the list",
    )?;
    server.set_clipboard_list_program(program);
    let _ = server.simulate_key(KeyModifiers::SUPER, KeySymbol::Letter('v'))?;
    check(server.clipboard_list_open(), "the list did not open")?;
    let taken = server.simulate_key(KeyModifiers::NONE, KeySymbol::Down)?;
    drop(server);
    check(taken.is_some(), "the overlay got a key meant for the list")
}
