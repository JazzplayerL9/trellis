//! Show desktop (`Super+Ctrl+D`) end to end: real clients against the headless compositor, the
//! keys through the same two calls the `--drm` loop makes for every key event.
//!
//! What must hold:
//! - a new press takes the windows out of view and the next new press brings them back; taps
//!   while `Super+Ctrl` stays held walk on (windows, widgets only, wallpaper only, windows);
//!   letting go changes nothing; a held letter repeating does nothing;
//! - coming back, the screen is pixel for pixel what it was, and the same window has the focus;
//! - windows out of view are not drawn, get no pointer and no keys, and no key acts on them;
//! - the bar stays; at the last step the widgets go too, and get no pointer;
//! - a new window, an accepted activation, a tag key and a focus key end it; a refused
//!   activation does not;
//! - a fullscreen window uncovers the bar and covers it again; a drag is let go of;
//! - the lock and Privacy Blackout work as always on top of it, and the lock ends the hold;
//! - a reload checkpoint taken meanwhile is the one taken before.

mod scene_support;

use std::time::{Duration, Instant};

use scene_support::{
    BLUE, GREEN, OUT_H, OUT_W, RED, SENTINEL, Scene, TestResult, Window, YELLOW, check,
    expect_absent, expect_fill, wrong_pixels,
};
use smithay::backend::input::{ButtonState, KeyState};
use trellis_comp::actions::{ActionOutcome, EvdevKeyTracker};
use trellis_comp::headless_render::Framebuffer;
use trellis_comp::{KeyModifiers, KeySymbol};
use trellis_proto::{Rect, ShowDesktop, TrellisConfig};
use wayland_client::protocol::wl_surface::WlSurface;
use wayland_protocols::xdg::shell::client::xdg_toplevel::State;
use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_shell_v1::Layer;
use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_surface_v1::{
    Anchor, KeyboardInteractivity, ZwlrLayerSurfaceV1,
};

type Res<T> = Result<T, Box<dyn std::error::Error>>;

const SCREEN: Rect = Rect {
    x: 0,
    y: 0,
    width: OUT_W,
    height: OUT_H,
};
const WHITE: u32 = 0xffff_ffff;
const CYAN: u32 = 0xff20_d0d0;
const LEFT_BUTTON: u32 = 0x110;
const SUPER: u32 = 125;
const CTRL: u32 = 29;
const SHIFT: u32 = 42;
const D: u32 = 32;
const KEY_A: u32 = 30;
/// The namespace of the widgets' layer surfaces.
const WIDGET: &str = trellis_proto::conjure::WIDGET_NAMESPACE;

fn still() -> TrellisConfig {
    let mut config = TrellisConfig::default();
    config.theme.animations = false;
    config.theme.corner_radius_px = 0;
    config
}

/// One key event, as the `--drm` loop handles it: a chord goes to the compositor, everything
/// else (modifiers and every release among it) is forwarded.
fn key(scene: &mut Scene, keys: &mut EvdevKeyTracker, code: u32, down: bool) -> TestResult {
    let chord = keys.handle_evdev(code, down);
    let mut server = scene.server()?;
    let taken = match chord {
        Some((mods, symbol)) => server.key_chord(mods, symbol, code + 8)?.is_some(),
        None => false,
    };
    if !taken {
        let state = if down {
            KeyState::Pressed
        } else {
            KeyState::Released
        };
        server.forward_key_event(code + 8, state)?;
    }
    drop(server);
    scene.roundtrip()
}

fn hold(scene: &mut Scene, keys: &mut EvdevKeyTracker) -> TestResult {
    key(scene, keys, SUPER, true)?;
    key(scene, keys, CTRL, true)
}

fn let_go(scene: &mut Scene, keys: &mut EvdevKeyTracker) -> TestResult {
    key(scene, keys, CTRL, false)?;
    key(scene, keys, SUPER, false)
}

/// `D` down and up again.
fn tap(scene: &mut Scene, keys: &mut EvdevKeyTracker) -> TestResult {
    key(scene, keys, D, true)?;
    key(scene, keys, D, false)
}

/// The whole shortcut, pressed and let go of: a new gesture every time.
fn press(scene: &mut Scene, keys: &mut EvdevKeyTracker) -> TestResult {
    hold(scene, keys)?;
    tap(scene, keys)?;
    let_go(scene, keys)
}

fn step(scene: &Scene) -> Res<ShowDesktop> {
    Ok(scene.server()?.state().shown_desktop())
}

fn expect_step(scene: &Scene, want: ShowDesktop, when: &str) -> TestResult {
    let got = step(scene)?;
    check(got == want, format!("{when}: at {got:?}, not {want:?}"))
}

fn focused(scene: &Scene) -> Res<Option<String>> {
    let wm = scene.server()?.wm_state();
    let window = wm
        .windows
        .iter()
        .find(|w| Some(w.id) == wm.focused_window_id);
    Ok(window.map(|w| w.app_id.clone()))
}

fn activated(scene: &Scene, win: &Window) -> bool {
    let states = scene.client.states.get(&win.tag);
    states.is_some_and(|states| states.contains(&u32::from(State::Activated)))
}

fn same(a: &Framebuffer, b: &Framebuffer, what: &str) -> TestResult {
    let differing = a
        .as_rgba()
        .iter()
        .zip(b.as_rgba())
        .filter(|(a, b)| a != b)
        .count();
    check(differing == 0, format!("{what}: {differing} bytes differ"))
}

fn point(scene: &mut Scene, x: i32, y: i32) -> TestResult {
    scene
        .server()?
        .handle_pointer_absolute(f64::from(x), f64::from(y))?;
    scene.roundtrip()
}

fn click(scene: &mut Scene) -> TestResult {
    let mut server = scene.server()?;
    server.handle_pointer_button(LEFT_BUTTON, ButtonState::Pressed)?;
    server.handle_pointer_button(LEFT_BUTTON, ButtonState::Released)?;
    drop(server);
    scene.roundtrip()
}

struct Panel {
    surface: WlSurface,
    _layer: ZwlrLayerSurfaceV1,
    at: Rect,
}

/// A layer surface drawn in `argb`: the bar across the top, or a square of `side` in the
/// top-left or top-right corner below where the bar is.
fn panel(scene: &mut Scene, namespace: &str, layer: Layer, right: bool, argb: u32) -> Res<Panel> {
    let bar_height = i32::from(TrellisConfig::default().bar.height_px);
    let side = 120;
    let qh = scene.queue.handle();
    let compositor = scene.client.compositor.clone().ok_or("no wl_compositor")?;
    let shell = scene.client.layer_shell.clone().ok_or("no layer shell")?;
    let surface = compositor.create_surface(&qh, ());
    let role = shell.get_layer_surface(&surface, None, layer, namespace.to_owned(), &qh, ());
    let bar = namespace == "trellis-bar";
    let width = i32::try_from(OUT_W)?;
    let (extent, at) = if bar {
        role.set_anchor(Anchor::Top | Anchor::Left | Anchor::Right);
        role.set_size(0, u32::try_from(bar_height)?);
        role.set_exclusive_zone(bar_height);
        ((width, bar_height), (0, 0))
    } else {
        let edge = if right { Anchor::Right } else { Anchor::Left };
        role.set_anchor(Anchor::Top | edge);
        role.set_size(u32::try_from(side)?, u32::try_from(side)?);
        role.set_exclusive_zone(-1);
        role.set_margin(bar_height + 40, 40, 0, 40);
        let x = if right { width - side - 40 } else { 40 };
        ((side, side), (x, bar_height + 40))
    };
    role.set_keyboard_interactivity(KeyboardInteractivity::None);
    surface.commit();
    scene.roundtrip()?;
    scene.fill(&surface, extent, argb)?;
    Ok(Panel {
        surface,
        _layer: role,
        at: Rect {
            x: at.0,
            y: at.1,
            width: u32::try_from(extent.0)?,
            height: u32::try_from(extent.1)?,
        },
    })
}

/// A desktop in use: the bar (yellow), a widget on the desktop under the left window (white),
/// a floating widget over the right one (cyan), and two tiled windows (red, blue). The right
/// one has the focus.
struct Desk {
    scene: Scene,
    keys: EvdevKeyTracker,
    bar: Panel,
    behind: Panel,
    above: Panel,
    left: Window,
    right: Window,
}

fn desk(name: &str, config: TrellisConfig) -> Res<Desk> {
    let mut scene = Scene::start(name, config)?;
    let bar = panel(&mut scene, "trellis-bar", Layer::Top, false, YELLOW)?;
    let behind = panel(&mut scene, WIDGET, Layer::Bottom, false, WHITE)?;
    let above = panel(&mut scene, WIDGET, Layer::Top, true, CYAN)?;
    let (left, right) = scene.two_tiled_plain()?;
    check(
        focused(&scene)?.as_deref() == Some("right"),
        "setup: the right window is not focused",
    )?;
    Ok(Desk {
        scene,
        keys: EvdevKeyTracker::default(),
        bar,
        behind,
        above,
        left,
        right,
    })
}

impl Desk {
    fn press(&mut self) -> TestResult {
        press(&mut self.scene, &mut self.keys)
    }

    /// The frame, checked for what every state of this desktop has: the bar.
    fn frame(&self, when: &str) -> Res<Framebuffer> {
        let fb = self.scene.frame()?;
        expect_fill(&fb, self.bar.at, YELLOW, when)?;
        Ok(fb)
    }

    /// The windows are in view, over the widget on the desktop and under the floating one.
    fn expect_windows(&self, when: &str) -> TestResult {
        let fb = self.frame(when)?;
        expect_absent(&fb, WHITE, when)?;
        expect_fill(&fb, self.above.at, CYAN, when)?;
        let (wrong, at) = wrong_pixels(&fb, self.behind.at, RED)?;
        check(wrong == 0, format!("{when}: no window there: {at:?}"))
    }

    /// No window is in view; the widgets are, or are not.
    fn expect_desktop(&self, widgets: bool, when: &str) -> TestResult {
        let fb = self.frame(when)?;
        expect_absent(&fb, RED, when)?;
        expect_absent(&fb, BLUE, when)?;
        if widgets {
            expect_fill(&fb, self.behind.at, WHITE, when)?;
            expect_fill(&fb, self.above.at, CYAN, when)
        } else {
            expect_absent(&fb, WHITE, when)?;
            expect_absent(&fb, CYAN, when)
        }
    }
}

#[test]
fn held_it_walks_through_and_pressed_anew_it_goes_back() -> TestResult {
    let mut d = desk("desk-walk", still())?;
    d.expect_windows("at first")?;
    let before = d.scene.frame()?;
    check(activated(&d.scene, &d.right), "right is not activated")?;
    check(
        d.scene.client.keyboard_on.as_ref() == Some(&d.right.surface),
        "right does not have the keyboard",
    )?;

    // Held: every tap of D goes one step on, all the way round.
    hold(&mut d.scene, &mut d.keys)?;
    tap(&mut d.scene, &mut d.keys)?;
    expect_step(&d.scene, ShowDesktop::Widgets, "first tap")?;
    d.expect_desktop(true, "first tap")?;
    check(focused(&d.scene)?.is_none(), "a hidden window is focused")?;
    check(!activated(&d.scene, &d.right), "right still activated")?;
    check(
        d.scene.client.keyboard_on.is_none(),
        "a surface has the keyboard",
    )?;
    check(
        d.scene.server()?.state().shortcut_is_held(),
        "the hold is not tracked",
    )?;
    tap(&mut d.scene, &mut d.keys)?;
    expect_step(&d.scene, ShowDesktop::Wallpaper, "second tap")?;
    d.expect_desktop(false, "second tap")?;
    tap(&mut d.scene, &mut d.keys)?;
    expect_step(&d.scene, ShowDesktop::Off, "third tap")?;
    same(&before, &d.scene.frame()?, "all the way round")?;
    check(
        focused(&d.scene)?.as_deref() == Some("right"),
        "the focus is lost",
    )?;
    check(
        activated(&d.scene, &d.right),
        "right is not activated again",
    )?;
    check(
        d.scene.client.keyboard_on.as_ref() == Some(&d.right.surface),
        "right does not have the keyboard again",
    )?;
    check(!d.scene.pending()?, "coming back waits for a client")?;
    tap(&mut d.scene, &mut d.keys)?;
    expect_step(&d.scene, ShowDesktop::Widgets, "round again")?;

    // Letting go changes nothing on screen.
    let shown = d.scene.frame()?;
    let_go(&mut d.scene, &mut d.keys)?;
    expect_step(&d.scene, ShowDesktop::Widgets, "let go")?;
    same(&shown, &d.scene.frame()?, "let go")?;
    check(
        !d.scene.server()?.state().shortcut_is_held(),
        "still held after letting go",
    )?;

    // A new press from the widgets: back to the windows.
    d.press()?;
    expect_step(&d.scene, ShowDesktop::Off, "pressed anew at the widgets")?;
    same(&before, &d.scene.frame()?, "pressed anew at the widgets")?;

    // Tap, let go, tap: to and fro between the two.
    for _ in 0..2 {
        d.press()?;
        expect_step(&d.scene, ShowDesktop::Widgets, "to")?;
        d.press()?;
        expect_step(&d.scene, ShowDesktop::Off, "fro")?;
    }

    // Held to the bare wallpaper, let go there; a new press goes straight back, not on.
    hold(&mut d.scene, &mut d.keys)?;
    tap(&mut d.scene, &mut d.keys)?;
    tap(&mut d.scene, &mut d.keys)?;
    let_go(&mut d.scene, &mut d.keys)?;
    expect_step(&d.scene, ShowDesktop::Wallpaper, "held twice")?;
    d.expect_desktop(false, "held twice")?;
    d.press()?;
    expect_step(&d.scene, ShowDesktop::Off, "pressed anew at the wallpaper")?;
    same(&before, &d.scene.frame()?, "pressed anew at the wallpaper")?;
    check(
        focused(&d.scene)?.as_deref() == Some("right"),
        "the focus is lost at the end",
    )
}

#[test]
fn one_modifier_let_go_is_enough_and_a_held_letter_does_not_walk() -> TestResult {
    let mut d = desk("desk-hold", still())?;
    // Only Ctrl goes up and down again in between: a new gesture all the same.
    hold(&mut d.scene, &mut d.keys)?;
    tap(&mut d.scene, &mut d.keys)?;
    key(&mut d.scene, &mut d.keys, CTRL, false)?;
    key(&mut d.scene, &mut d.keys, CTRL, true)?;
    tap(&mut d.scene, &mut d.keys)?;
    expect_step(&d.scene, ShowDesktop::Off, "Ctrl was let go")?;
    // And only Super.
    tap(&mut d.scene, &mut d.keys)?;
    expect_step(&d.scene, ShowDesktop::Widgets, "held on")?;
    key(&mut d.scene, &mut d.keys, SUPER, false)?;
    key(&mut d.scene, &mut d.keys, SUPER, true)?;
    tap(&mut d.scene, &mut d.keys)?;
    expect_step(&d.scene, ShowDesktop::Off, "Super was let go")?;
    // Shift is not part of the shortcut: pressing and releasing it ends nothing.
    tap(&mut d.scene, &mut d.keys)?;
    key(&mut d.scene, &mut d.keys, SHIFT, true)?;
    key(&mut d.scene, &mut d.keys, SHIFT, false)?;
    tap(&mut d.scene, &mut d.keys)?;
    expect_step(&d.scene, ShowDesktop::Wallpaper, "Shift came and went")?;
    let_go(&mut d.scene, &mut d.keys)?;
    d.press()?;
    expect_step(&d.scene, ShowDesktop::Off, "back")?;

    // The whole chord held down: the keyboard repeats D, and nothing walks.
    hold(&mut d.scene, &mut d.keys)?;
    key(&mut d.scene, &mut d.keys, D, true)?;
    expect_step(&d.scene, ShowDesktop::Widgets, "D down")?;
    let keys_before = d.scene.client.keys.len();
    for _ in 0..5 {
        let done = d
            .scene
            .server()?
            .simulate_key(KeyModifiers::SUPER_CTRL, KeySymbol::Letter('d'))?;
        check(
            done == Some(ActionOutcome::NoOp),
            format!("a repeat did {done:?}"),
        )?;
    }
    d.scene.roundtrip()?;
    expect_step(&d.scene, ShowDesktop::Widgets, "D repeating")?;
    check(
        d.scene.client.keys.len() == keys_before,
        "a repeat reached a client",
    )?;
    key(&mut d.scene, &mut d.keys, D, false)?;
    let_go(&mut d.scene, &mut d.keys)
}

#[test]
#[allow(clippy::too_many_lines)]
fn windows_out_of_view_get_no_pointer_and_no_keys_and_no_key_acts_on_them() -> TestResult {
    let mut d = desk("desk-input", still())?;
    let right = d.scene.geometry("right")?;
    let (x, y) = (right.x + 200, right.y + 300);
    point(&mut d.scene, x, y)?;
    check(
        d.scene
            .client
            .pointer_at
            .as_ref()
            .is_some_and(|(s, ..)| *s == d.right.surface),
        "setup: the pointer is not on the right window",
    )?;

    d.press()?;
    expect_step(&d.scene, ShowDesktop::Widgets, "pressed")?;
    check(
        d.scene.client.pointer_at.is_none(),
        "the pointer stayed on a window that is out of view",
    )?;
    let buttons = d.scene.client.buttons.len();
    click(&mut d.scene)?;
    check(
        d.scene.client.buttons.len() == buttons,
        "a click reached a hidden window",
    )?;
    check(focused(&d.scene)?.is_none(), "a click focused a hidden one")?;
    expect_step(&d.scene, ShowDesktop::Widgets, "clicked on the desktop")?;

    // Typing goes nowhere.
    let keys = d.scene.client.keys.len();
    key(&mut d.scene, &mut d.keys, KEY_A, true)?;
    key(&mut d.scene, &mut d.keys, KEY_A, false)?;
    check(d.scene.client.keys.len() == keys, "a key reached a client")?;
    // Keys that act on the focused window find none.
    for (mods, symbol) in [
        (KeyModifiers::SUPER_SHIFT, KeySymbol::Letter('c')),
        (KeyModifiers::SUPER_SHIFT, KeySymbol::Letter('f')),
        (KeyModifiers::SUPER_SHIFT, KeySymbol::Space),
    ] {
        let done = d.scene.server()?.simulate_key(mods, symbol)?;
        check(
            done == Some(ActionOutcome::NoOp),
            format!("{symbol:?} did {done:?} to a hidden window"),
        )?;
    }
    let _ = d
        .scene
        .server()?
        .simulate_key(KeyModifiers::SUPER_SHIFT, KeySymbol::Digit(5))?;
    d.scene.roundtrip()?;
    let wm = d.scene.server()?.wm_state();
    check(
        wm.windows.len() == 2 && wm.windows.iter().all(|w| w.tag_mask == 1 && !w.fullscreen),
        format!("a key changed a hidden window: {:?}", wm.windows),
    )?;

    // The widgets are what the pointer finds now: the one on the desktop where a window was.
    let widget = d.behind.at;
    point(&mut d.scene, widget.x + 10, widget.y + 10)?;
    check(
        d.scene
            .client
            .pointer_at
            .as_ref()
            .is_some_and(|(s, ..)| *s == d.behind.surface),
        "the widget on the desktop does not get the pointer",
    )?;
    click(&mut d.scene)?;
    check(
        d.scene.client.buttons.len() == buttons + 2,
        "the widget did not get the click",
    )?;
    expect_step(&d.scene, ShowDesktop::Widgets, "a click on a widget")?;

    // At the last step the widgets are out of view, and out of reach.
    hold(&mut d.scene, &mut d.keys)?;
    tap(&mut d.scene, &mut d.keys)?;
    expect_step(&d.scene, ShowDesktop::Off, "a new press")?;
    tap(&mut d.scene, &mut d.keys)?;
    tap(&mut d.scene, &mut d.keys)?;
    let_go(&mut d.scene, &mut d.keys)?;
    expect_step(&d.scene, ShowDesktop::Wallpaper, "walked on")?;
    check(
        d.scene.client.pointer_at.is_none(),
        "a widget out of view kept the pointer",
    )?;
    let above = d.above.at;
    point(&mut d.scene, above.x + 10, above.y + 10)?;
    check(
        d.scene.client.pointer_at.is_none(),
        "a floating widget out of view got the pointer",
    )?;
    // The bar is there and takes the pointer as always.
    point(&mut d.scene, 600, 5)?;
    check(
        d.scene
            .client
            .pointer_at
            .as_ref()
            .is_some_and(|(s, ..)| *s == d.bar.surface),
        "the bar does not get the pointer",
    )?;
    d.press()?;
    point(&mut d.scene, x, y)?;
    check(
        d.scene
            .client
            .pointer_at
            .as_ref()
            .is_some_and(|(s, ..)| *s == d.right.surface),
        "the window does not get the pointer back",
    )
}

#[test]
fn a_new_window_ends_it_and_is_seen_among_the_others() -> TestResult {
    for presses in [1, 2] {
        let mut d = desk(&format!("desk-new-{presses}"), still())?;
        hold(&mut d.scene, &mut d.keys)?;
        for _ in 0..presses {
            tap(&mut d.scene, &mut d.keys)?;
        }
        let_go(&mut d.scene, &mut d.keys)?;
        d.expect_desktop(presses == 1, "before it opens")?;

        let configures =
            |scene: &Scene, win: &Window| scene.client.configures.get(&win.tag).map_or(0, Vec::len);
        let had = (
            configures(&d.scene, &d.left),
            configures(&d.scene, &d.right),
        );
        let third = d.scene.open("third")?;
        expect_step(&d.scene, ShowDesktop::Off, "a window opened")?;
        d.scene.answer(&third, GREEN)?;
        // Whoever was given a new size draws it.
        if configures(&d.scene, &d.left) > had.0 {
            d.scene.answer(&d.left, RED)?;
        }
        if configures(&d.scene, &d.right) > had.1 {
            d.scene.answer(&d.right, BLUE)?;
        }
        check(!d.scene.pending()?, "the new layout is still pending")?;
        let fb = d.frame("a window opened")?;
        for (app, argb) in [("left", RED), ("right", BLUE), ("third", GREEN)] {
            let rect = scene_support::inner(d.scene.geometry(app)?)?;
            // The floating widget lies over the right-hand windows.
            let (wrong, at) = wrong_pixels(&fb, rect, argb)?;
            let covered = d.above.at.width * d.above.at.height;
            check(wrong <= covered, format!("{app}: {wrong} wrong, {at:?}"))?;
        }
        expect_fill(
            &fb,
            d.above.at,
            CYAN,
            "the widgets are back with the windows",
        )?;
        check(
            focused(&d.scene)?.as_deref() == Some("third"),
            "the new window does not have the focus",
        )?;
        // And the next press is a first one: to the widgets.
        d.press()?;
        expect_step(&d.scene, ShowDesktop::Widgets, "pressed after it ended")?;
    }
    Ok(())
}

fn token(scene: &mut Scene, serial: Option<u32>) -> Res<String> {
    let qh = scene.queue.handle();
    let seat = scene.client.seat.clone().ok_or("no seat")?;
    let manager = scene.client.activation.as_ref().ok_or("no activation")?;
    let token = manager.get_activation_token(&qh, ());
    if let Some(serial) = serial {
        token.set_serial(serial, &seat);
    }
    token.commit();
    scene.roundtrip()?;
    token.destroy();
    Ok(scene.client.tokens.pop().ok_or("no token")?)
}

fn activate(scene: &mut Scene, window: &Window, token: String) -> TestResult {
    let manager = scene.client.activation.as_ref().ok_or("no activation")?;
    manager.activate(token, &window.surface);
    scene.roundtrip()
}

#[test]
fn an_activation_the_user_asked_for_ends_it_and_one_nobody_asked_for_does_not() -> TestResult {
    let mut d = desk("desk-activate", still())?;
    let before = d.scene.frame()?;
    d.press()?;

    // A program asks out of the blue: the window is marked, the desktop stays.
    let unasked = token(&mut d.scene, None)?;
    activate(&mut d.scene, &d.left, unasked)?;
    expect_step(&d.scene, ShowDesktop::Widgets, "an unasked activation")?;
    d.expect_desktop(true, "an unasked activation")?;
    let wm = d.scene.server()?.wm_state();
    check(
        wm.windows.iter().any(|w| w.app_id == "left" && w.urgent),
        "the window that asked is not marked",
    )?;
    check(wm.focused_window_id.is_none(), "it got the focus")?;

    // The user clicks something on a widget (a notification's action comes the same way), and
    // the program that got the click passes it on.
    let widget = d.behind.at;
    point(&mut d.scene, widget.x + 10, widget.y + 10)?;
    click(&mut d.scene)?;
    let press = d.scene.client.buttons.iter().rfind(|(_, _, down)| *down);
    let serial = press.ok_or("the click did not arrive")?.0;
    let asked = token(&mut d.scene, Some(serial))?;
    activate(&mut d.scene, &d.left, asked)?;
    expect_step(&d.scene, ShowDesktop::Off, "an activation after a click")?;
    check(
        focused(&d.scene)?.as_deref() == Some("left"),
        "the activated window does not have the focus",
    )?;
    d.expect_windows("an activation after a click")?;
    let wm = d.scene.server()?.wm_state();
    check(
        wm.outputs.first().map(|o| o.selected_tags) == Some(1),
        "the tag in view changed",
    )?;
    // All of it is as before but for who has the focus.
    for app in ["left", "right"] {
        let rect = trellis_comp::look::shape::shrink(d.scene.geometry(app)?, 12);
        let fb = d.scene.frame()?;
        for y in [rect.y + 300, rect.y + 500] {
            let at = (u32::try_from(rect.x + 20)?, u32::try_from(y)?);
            check(
                fb.get_pixel(at.0, at.1) == before.get_pixel(at.0, at.1),
                format!("{app} looks different at {at:?}"),
            )?;
        }
    }
    Ok(())
}

#[test]
fn a_tag_key_and_a_focus_key_end_it() -> TestResult {
    let mut d = desk("desk-keys", still())?;
    let before = d.scene.frame()?;

    // The key of the tag that is in view: its windows, as they were.
    d.press()?;
    let _ = d
        .scene
        .server()?
        .simulate_key(KeyModifiers::SUPER, KeySymbol::Digit(1))?;
    d.scene.roundtrip()?;
    expect_step(&d.scene, ShowDesktop::Off, "the same tag")?;
    same(&before, &d.scene.frame()?, "the same tag")?;

    // Another tag: that tag, and no desktop is waiting on the way back.
    d.press()?;
    let _ = d
        .scene
        .server()?
        .simulate_key(KeyModifiers::SUPER, KeySymbol::Digit(2))?;
    d.scene.roundtrip()?;
    expect_step(&d.scene, ShowDesktop::Off, "another tag")?;
    let _ = d
        .scene
        .server()?
        .simulate_key(KeyModifiers::SUPER, KeySymbol::Digit(1))?;
    d.scene.roundtrip()?;
    same(&before, &d.scene.frame()?, "and back")?;

    // A focus key: the windows, with the focus where it was.
    d.press()?;
    let _ = d
        .scene
        .server()?
        .simulate_key(KeyModifiers::SUPER, KeySymbol::Letter('j'))?;
    d.scene.roundtrip()?;
    expect_step(&d.scene, ShowDesktop::Off, "a focus key")?;
    same(&before, &d.scene.frame()?, "a focus key")?;
    check(
        focused(&d.scene)?.as_deref() == Some("right"),
        "the focus key moved the focus as well",
    )
}

#[test]
fn a_fullscreen_window_uncovers_the_bar_and_covers_it_again() -> TestResult {
    let mut d = desk("desk-full", still())?;
    d.right.toplevel.set_fullscreen(None);
    d.scene.roundtrip()?;
    d.scene.answer(&d.right, GREEN)?;
    check(!d.scene.pending()?, "fullscreen is still pending")?;
    let before = d.scene.frame()?;
    expect_fill(&before, SCREEN, GREEN, "fullscreen")?;
    let cover = |scene: &Scene| -> Res<bool> {
        let wm = scene.server()?.wm_state();
        Ok(wm.fullscreen_window_on("HEADLESS-0").is_some())
    };
    check(cover(&d.scene)?, "nothing covers the screen")?;

    d.press()?;
    check(!cover(&d.scene)?, "a hidden window covers the screen")?;
    let fb = d.frame("the desktop of a fullscreen window")?;
    expect_absent(&fb, GREEN, "the desktop of a fullscreen window")?;
    expect_absent(&fb, RED, "the desktop of a fullscreen window")?;
    expect_fill(&fb, d.behind.at, WHITE, "the widget on the desktop")?;
    expect_fill(&fb, d.above.at, CYAN, "the floating widget")?;
    // The bar takes the pointer where the window did a moment ago.
    point(&mut d.scene, 600, 5)?;
    check(
        d.scene
            .client
            .pointer_at
            .as_ref()
            .is_some_and(|(s, ..)| *s == d.bar.surface),
        "the bar does not get the pointer",
    )?;

    d.press()?;
    check(!d.scene.pending()?, "coming back waits for a client")?;
    same(&before, &d.scene.frame()?, "fullscreen again")?;
    check(cover(&d.scene)?, "it does not cover the screen again")?;
    let wm = d.scene.server()?.wm_state();
    check(
        wm.windows
            .iter()
            .any(|w| w.app_id == "right" && w.fullscreen),
        "it is no longer fullscreen",
    )?;
    check(
        focused(&d.scene)?.as_deref() == Some("right"),
        "it lost the focus",
    )
}

#[test]
fn a_drag_is_let_go_of_when_its_window_goes_out_of_view() -> TestResult {
    let mut d = desk("desk-drag", still())?;
    let right = d.scene.geometry("right")?;
    point(&mut d.scene, right.x + 200, right.y + 300)?;
    key(&mut d.scene, &mut d.keys, SUPER, true)?;
    d.scene
        .server()?
        .handle_pointer_button(LEFT_BUTTON, ButtonState::Pressed)?;
    d.scene.roundtrip()?;
    check(d.scene.server()?.state().is_dragging(), "no drag began")?;

    key(&mut d.scene, &mut d.keys, CTRL, true)?;
    tap(&mut d.scene, &mut d.keys)?;
    expect_step(&d.scene, ShowDesktop::Widgets, "pressed in a drag")?;
    check(
        !d.scene.server()?.state().is_dragging(),
        "the drag holds on to a window that is out of view",
    )?;
    // The pointer is free at once, without having moved: the widget below it has it.
    let widget = d.behind.at;
    let_go(&mut d.scene, &mut d.keys)?;
    d.scene
        .server()?
        .handle_pointer_button(LEFT_BUTTON, ButtonState::Released)?;
    point(&mut d.scene, widget.x + 10, widget.y + 10)?;
    check(
        d.scene
            .client
            .pointer_at
            .as_ref()
            .is_some_and(|(s, ..)| *s == d.behind.surface),
        "the pointer is still taken",
    )?;
    d.press()?;
    check(
        d.scene.geometry("right")? == right,
        "the window is not where it was",
    )?;
    d.expect_windows("after the drag")
}

#[test]
fn the_lock_and_blackout_are_above_it_and_the_lock_ends_the_hold() -> TestResult {
    let mut d = desk("desk-lock", still())?;
    let before = d.scene.frame()?;

    // Privacy Blackout goes on and off at either step, and changes nothing about it.
    hold(&mut d.scene, &mut d.keys)?;
    for step in [ShowDesktop::Widgets, ShowDesktop::Wallpaper] {
        tap(&mut d.scene, &mut d.keys)?;
        for on in [true, false] {
            let _ = d
                .scene
                .server()?
                .simulate_key(KeyModifiers::SUPER_SHIFT, KeySymbol::Letter('p'))?;
            d.scene.roundtrip()?;
            let active = d.scene.server()?.state().core.privacy_gate().is_active();
            check(active == on, format!("blackout is {active} at {step:?}"))?;
            expect_step(&d.scene, step, "blackout toggled")?;
        }
    }
    tap(&mut d.scene, &mut d.keys)?;
    tap(&mut d.scene, &mut d.keys)?;
    expect_step(&d.scene, ShowDesktop::Widgets, "held on to the widgets")?;

    // Locked with the keys still down: only the lock is drawn, and the key does nothing.
    let qh = d.scene.queue.handle();
    let manager = d.scene.client.lock_manager.clone().ok_or("no lock")?;
    let lock = manager.lock(&qh, ());
    d.scene.roundtrip()?;
    check(d.scene.client.locked, "not locked")?;
    check(
        !d.scene.server()?.state().shortcut_is_held(),
        "the hold outlives the lock, which takes the keys",
    )?;
    let locked = d.scene.frame()?;
    for argb in [YELLOW, WHITE, CYAN, RED, BLUE] {
        expect_absent(&locked, argb, "while locked")?;
    }
    check(
        d.scene.server()?.state().core.privacy_gate().is_active(),
        "the lock did not black out",
    )?;
    tap(&mut d.scene, &mut d.keys)?;
    expect_step(&d.scene, ShowDesktop::Widgets, "tapped while locked")?;
    lock.unlock_and_destroy();
    d.scene.roundtrip()?;
    d.expect_desktop(true, "unlocked")?;

    // The keys were never seen going up, yet this tap is a new press: back to the windows,
    // not on to the wallpaper.
    tap(&mut d.scene, &mut d.keys)?;
    expect_step(&d.scene, ShowDesktop::Off, "the first tap after the lock")?;
    let_go(&mut d.scene, &mut d.keys)?;
    same(&before, &d.scene.frame()?, "after the lock")
}

#[test]
fn a_reload_meanwhile_saves_every_window_and_who_had_the_focus() -> TestResult {
    let mut d = desk("desk-reload", still())?;
    let saved = |scene: &Scene| -> Res<trellis_comp::reload::ReloadCheckpoint> {
        let mut checkpoint = scene.server()?.build_reload_checkpoint();
        checkpoint.created_unix_secs = 0;
        Ok(checkpoint)
    };
    let before = saved(&d.scene)?;
    check(
        before.apps.len() + before.terminals.len() == 2,
        format!("setup: the checkpoint has not both windows: {before:?}"),
    )?;
    check(
        before.apps.iter().filter(|app| app.focused).count()
            + before.terminals.iter().filter(|t| t.focused).count()
            == 1,
        format!("setup: no window is saved as focused: {before:?}"),
    )?;
    hold(&mut d.scene, &mut d.keys)?;
    for step in [ShowDesktop::Widgets, ShowDesktop::Wallpaper] {
        tap(&mut d.scene, &mut d.keys)?;
        expect_step(&d.scene, step, "walking")?;
        check(saved(&d.scene)? == before, format!("at {step:?}"))?;
    }
    let_go(&mut d.scene, &mut d.keys)
}

#[test]
fn the_windows_leave_and_return_with_the_animation_of_a_tag_switch() -> TestResult {
    const LENGTH: Duration = Duration::from_millis(160);
    let mut d = desk("desk-motion", TrellisConfig::default())?;
    let start = Instant::now();
    let set_time = |scene: &Scene, now: Instant| -> TestResult {
        let mut server = scene.server()?;
        server.state_mut().set_motion_clock(Some(now));
        server.pump_once()?;
        drop(server);
        Ok(())
    };
    let settle = |scene: &Scene, from: Instant| -> Res<Instant> {
        let mut now = from;
        for _ in 0..3 {
            now += LENGTH;
            set_time(scene, now)?;
        }
        check(
            !scene.server()?.state().motion_active(),
            "animations did not settle",
        )?;
        Ok(now)
    };
    set_time(&d.scene, start)?;
    let now = settle(&d.scene, start)?;
    let before = d.scene.frame()?;
    let middle = trellis_comp::look::shape::shrink(d.scene.geometry("left")?, 12);
    // Away from the widget below it.
    let middle = Rect {
        y: middle.y + 300,
        height: 200,
        ..middle
    };
    check(wrong_pixels(&before, middle, RED)?.0 == 0, "setup")?;

    d.press()?;
    set_time(&d.scene, now)?;
    check(
        d.scene.server()?.state().motion_active(),
        "nothing moves when the windows leave",
    )?;
    check(
        wrong_pixels(&d.scene.frame()?, middle, RED)?.0 == 0,
        "the first frame is not the one that was on screen",
    )?;
    set_time(&d.scene, now + LENGTH / 2)?;
    let (fading, _) = wrong_pixels(&d.scene.frame()?, middle, RED)?;
    check(fading > 0, "the windows do not fade")?;
    let bare = u32::from_le_bytes([SENTINEL.b, SENTINEL.g, SENTINEL.r, SENTINEL.a]);
    check(
        wrong_pixels(&d.scene.frame()?, middle, bare)?.0 > 0,
        "the windows are gone at once",
    )?;
    let now = settle(&d.scene, now)?;
    d.expect_desktop(true, "once they have left")?;

    d.press()?;
    check(!d.scene.pending()?, "waiting for windows that are ready")?;
    set_time(&d.scene, now)?;
    check(
        d.scene.server()?.state().motion_active(),
        "nothing moves when the windows return",
    )?;
    let _ = settle(&d.scene, now)?;
    same(&before, &d.scene.frame()?, "back at rest")
}
