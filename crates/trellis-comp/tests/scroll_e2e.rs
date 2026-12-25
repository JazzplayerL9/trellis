//! What a client hears of touchpad and wheel scrolling, end to end. Without the stop after a
//! touchpad scroll, Firefox stopped scrolling at all after a while (seen on hardware).

mod scene_support;

use scene_support::{Scene, TestResult, check};
use smithay::backend::input::AxisSource;
use trellis_comp::scroll::{Scroll, ScrollStep};
use trellis_proto::TrellisConfig;

const fn vertical(source: AxisSource, pixels: f64, v120: Option<f64>) -> Scroll {
    Scroll {
        horizontal: ScrollStep {
            pixels: None,
            v120: None,
        },
        vertical: ScrollStep {
            pixels: Some(pixels),
            v120,
        },
        source,
    }
}

/// Square windows without motion, as the helpers expect.
fn still() -> TrellisConfig {
    let mut config = TrellisConfig::default();
    config.theme.animations = false;
    config.theme.corner_radius_px = 0;
    config
}

#[test]
fn a_touchpad_scroll_is_ended_and_a_wheel_reports_its_steps() -> TestResult {
    let mut scene = Scene::start("scroll", still())?;
    let _windows = scene.two_tiled()?;
    let on = scene.geometry("left")?;
    let (x, y) = (f64::from(on.x) + 50.0, f64::from(on.y) + 50.0);
    scene.server()?.handle_pointer_absolute(x, y)?;
    scene.roundtrip()?;

    let finger = |pixels| vertical(AxisSource::Finger, pixels, None);
    for scroll in [finger(12.0), finger(-4.0), finger(0.0)] {
        scene.server()?.handle_pointer_axis(&scroll)?;
    }
    scene.roundtrip()?;
    let heard = std::mem::take(&mut scene.client.scrolls).join(", ");
    let finger = "source Value(Finger)";
    let axis = "Value(VerticalScroll)";
    check(
        heard
            == format!("{finger}, {axis} 12, |, {finger}, {axis} -4, |, {finger}, {axis} stop, |"),
        format!("touchpad: {heard}"),
    )?;

    scene
        .server()?
        .handle_pointer_axis(&vertical(AxisSource::Wheel, 15.0, Some(120.0)))?;
    scene.roundtrip()?;
    let heard = std::mem::take(&mut scene.client.scrolls).join(", ");
    check(
        heard == format!("source Value(Wheel), {axis} step 120, {axis} 15, |"),
        format!("wheel: {heard}"),
    )
}
