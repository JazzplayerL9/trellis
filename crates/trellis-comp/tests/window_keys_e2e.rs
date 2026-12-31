//! The window keys end to end: a real client with a keyboard against the headless compositor,
//! with keys fed in as the `--drm` backend feeds them (evdev codes through
//! `EvdevKeyTracker`, then `key_chord` or `forward_key_event`).
//!
//! What must hold:
//! - `Super+arrows` move the keyboard to the window on that side, `Super+Shift+arrows` swap
//!   tiles on screen, and the client never sees those arrow keys;
//! - a key Trellis does not use reaches the client, and every release a client gets belongs to
//!   a press it got;
//! - `Super+Tab`: a tap goes to the window before and back; held, it goes on through the
//!   windows and only the one stopped on counts as used; `Shift` reverses and may come and go;
//!   `Escape` goes back; the lock ends it;
//! - nothing moves while the session is locked or a menu of the desktop has the keyboard;
//!   Privacy Blackout does not stop the keys and they do not end it; open menus of a window
//!   close when the focus leaves by key;
//! - `tiling.new_window` puts a new window where it says.

mod scene_support;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use scene_support::{
    BLUE, Client, GREEN, RED, Scene, TestResult, Window, YELLOW, check, expect_fill,
};
use smithay::backend::input::KeyState;
use trellis_comp::{ActionOutcome, EvdevKeyTracker, KeyModifiers, KeySymbol};
use trellis_proto::TrellisConfig;
use trellis_proto::config::NewWindowPlacement;
use wayland_client::protocol::{wl_keyboard, wl_surface};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, WEnum};
use wayland_protocols::xdg::shell::client::{xdg_popup, xdg_positioner};
use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_shell_v1::Layer;
use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_surface_v1::{
    Anchor, KeyboardInteractivity,
};

const SUPER: u32 = 125;
const SHIFT: u32 = 42;
const CTRL: u32 = 29;
const ALT: u32 = 56;
const TAB: u32 = 15;
const ESCAPE: u32 = 1;
const LEFT: u32 = 105;
const RIGHT: u32 = 106;
const UP: u32 = 103;
const DOWN: u32 = 108;
const PAGE_UP: u32 = 104;
const PAGE_DOWN: u32 = 109;
const J: u32 = 36;
/// The tag of the menu's `xdg_surface` in the client's records.
const MENU: u32 = 9000;

/// What the client's keyboard was told.
#[derive(Default)]
struct Heard {
    /// The surface that has the keyboard.
    focus: Option<wl_surface::WlSurface>,
    /// Every key event: `(evdev code, pressed)`.
    keys: Vec<(u32, bool)>,
}

type Ear = Arc<Mutex<Heard>>;

impl Dispatch<wl_keyboard::WlKeyboard, Ear> for Client {
    fn event(
        _: &mut Self,
        _: &wl_keyboard::WlKeyboard,
        event: wl_keyboard::Event,
        ear: &Ear,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let Ok(mut heard) = ear.lock() else {
            return;
        };
        match event {
            wl_keyboard::Event::Enter { surface, .. } => heard.focus = Some(surface),
            wl_keyboard::Event::Leave { .. } => heard.focus = None,
            wl_keyboard::Event::Key { key, state, .. } => {
                let pressed = state == WEnum::Value(wl_keyboard::KeyState::Pressed);
                heard.keys.push((key, pressed));
            }
            _ => {}
        }
    }
}

impl Dispatch<xdg_popup::XdgPopup, Arc<AtomicBool>> for Client {
    fn event(
        _: &mut Self,
        _: &xdg_popup::XdgPopup,
        event: xdg_popup::Event,
        done: &Arc<AtomicBool>,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if matches!(event, xdg_popup::Event::PopupDone) {
            done.store(true, Ordering::Relaxed);
        }
    }
}

impl Dispatch<xdg_positioner::XdgPositioner, ()> for Client {
    fn event(
        _: &mut Self,
        _: &xdg_positioner::XdgPositioner,
        _: xdg_positioner::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

fn still() -> TrellisConfig {
    let mut config = TrellisConfig::default();
    config.theme.animations = false;
    config.theme.corner_radius_px = 0;
    config
}

/// A scene with a keyboard at the client and one at the compositor.
struct Desk {
    scene: Scene,
    ear: Ear,
    tracker: EvdevKeyTracker,
    _keyboard: wl_keyboard::WlKeyboard,
}

impl Desk {
    fn start(name: &str, config: TrellisConfig) -> Result<Self, Box<dyn std::error::Error>> {
        let mut scene = Scene::start(name, config)?;
        let ear = Ear::default();
        let seat = scene.client.seat.clone().ok_or("no wl_seat")?;
        let keyboard = seat.get_keyboard(&scene.queue.handle(), Arc::clone(&ear));
        scene.roundtrip()?;
        Ok(Self {
            scene,
            ear,
            tracker: EvdevKeyTracker::default(),
            _keyboard: keyboard,
        })
    }

    /// A key of the keyboard goes down or up, handled as `wayland_drm` handles it. Returns what
    /// a shortcut did, if the key was one.
    fn key(
        &mut self,
        evdev: u32,
        pressed: bool,
    ) -> Result<Option<ActionOutcome>, Box<dyn std::error::Error>> {
        let xkb = evdev + 8;
        let mut outcome = None;
        {
            let mut server = self.scene.server()?;
            if let Some((mods, key)) = self.tracker.handle_evdev(evdev, pressed) {
                outcome = server.key_chord(mods, key, xkb)?;
            }
            if outcome.is_none() {
                let state = if pressed {
                    KeyState::Pressed
                } else {
                    KeyState::Released
                };
                server.forward_key_event(xkb, state)?;
            }
        }
        self.scene.roundtrip()?;
        Ok(outcome)
    }

    fn down(&mut self, evdev: u32) -> Result<Option<ActionOutcome>, Box<dyn std::error::Error>> {
        self.key(evdev, true)
    }

    fn up(&mut self, evdev: u32) -> TestResult {
        self.key(evdev, false).map(|_| ())
    }

    /// A key goes down and up; what the press did.
    fn tap(&mut self, evdev: u32) -> Result<Option<ActionOutcome>, Box<dyn std::error::Error>> {
        let outcome = self.down(evdev)?;
        self.up(evdev)?;
        Ok(outcome)
    }

    /// Opens a window and draws it; the others answer their new sizes.
    fn open(&mut self, app_id: &str, argb: u32) -> Result<Window, Box<dyn std::error::Error>> {
        let win = self.scene.open(app_id)?;
        self.scene.answer(&win, argb)?;
        Ok(win)
    }

    /// The `app_id` of the focused window, as the compositor has it.
    fn focused(&self) -> Result<Option<String>, Box<dyn std::error::Error>> {
        let wm = self.scene.server()?.wm_state();
        Ok(wm
            .windows
            .iter()
            .find(|w| Some(w.id) == wm.focused_window_id)
            .map(|w| w.app_id.clone()))
    }

    /// The focused window is `app_id`, and the client's keyboard is on `win`.
    fn expect_focus(&self, app_id: &str, win: &Window, when: &str) -> TestResult {
        let focused = self.focused()?;
        check(
            focused.as_deref() == Some(app_id),
            format!("{when}: the focus is on {focused:?}, not {app_id}"),
        )?;
        let heard = self.ear.lock().map_err(|_| "ear poisoned")?;
        check(
            heard.focus.as_ref().map(Proxy::id) == Some(win.surface.id()),
            format!("{when}: the client's keyboard is not on {app_id}"),
        )
    }

    /// The key events the client got since the last call.
    fn heard_keys(&self) -> Result<Vec<(u32, bool)>, Box<dyn std::error::Error>> {
        let mut heard = self.ear.lock().map_err(|_| "ear poisoned")?;
        Ok(std::mem::take(&mut heard.keys))
    }

    fn switching(&self) -> Result<bool, Box<dyn std::error::Error>> {
        Ok(self.scene.server()?.state().window_switch().is_some())
    }

    /// Three tiles: `a` the master on the left, `b` above `c` on the right; `c` has the focus.
    fn three(&mut self) -> Result<(Window, Window, Window), Box<dyn std::error::Error>> {
        let a = self.open("a", RED)?;
        let b = self.open("b", BLUE)?;
        self.scene.answer(&a, RED)?;
        let c = self.open("c", GREEN)?;
        self.scene.answer(&b, BLUE)?;
        check(!self.scene.pending()?, "setup still pending")?;
        Ok((a, b, c))
    }
}

#[test]
fn super_arrows_move_the_keyboard_to_the_window_on_that_side() -> TestResult {
    let mut desk = Desk::start("wk-arrows", still())?;
    let (a, b, c) = desk.three()?;
    desk.expect_focus("c", &c, "at the start")?;
    desk.down(SUPER)?;
    for (arrow, app, win) in [
        (UP, "b", &b),
        (LEFT, "a", &a),
        // Both on the right share the edge: the one used last.
        (RIGHT, "b", &b),
        (DOWN, "c", &c),
    ] {
        let outcome = desk.tap(arrow)?;
        check(
            outcome == Some(ActionOutcome::RelayoutRequired),
            format!("arrow {arrow} to {app} gave {outcome:?}"),
        )?;
        desk.expect_focus(app, win, &format!("after arrow {arrow}"))?;
    }
    // At the edge of the screen: used up, nothing moves.
    let outcome = desk.tap(DOWN)?;
    check(outcome == Some(ActionOutcome::NoOp), "down at the bottom")?;
    desk.expect_focus("c", &c, "at the bottom edge")?;
    desk.up(SUPER)?;
    // The client saw the Super key and none of the arrows.
    let keys = desk.heard_keys()?;
    check(
        keys.iter().all(|&(code, _)| code == SUPER),
        format!("the client was sent {keys:?}"),
    )
}

#[test]
fn super_shift_arrows_swap_the_tiles_on_screen() -> TestResult {
    let mut desk = Desk::start("wk-swap", still())?;
    let (a, b, c) = desk.three()?;
    let place = |desk: &Desk, app: &str| desk.scene.geometry(app);
    let (at_a, at_b, at_c) = (place(&desk, "a")?, place(&desk, "b")?, place(&desk, "c")?);
    desk.down(SUPER)?;
    desk.down(SHIFT)?;
    check(
        desk.tap(LEFT)? == Some(ActionOutcome::RelayoutRequired),
        "swap left",
    )?;
    check(
        (place(&desk, "c")?, place(&desk, "a")?, place(&desk, "b")?) == (at_a, at_c, at_b),
        "c and a did not trade places",
    )?;
    desk.expect_focus("c", &c, "the focus stays on the window")?;
    // Both clients are told their new sizes; drawn, the picture shows the swap.
    desk.scene.answer(&c, GREEN)?;
    desk.scene.answer(&a, RED)?;
    check(!desk.scene.pending()?, "the swap is still pending")?;
    let fb = desk.scene.frame()?;
    expect_fill(&fb, at_a, GREEN, "c in the master's place")?;
    expect_fill(&fb, at_c, RED, "a in c's place")?;
    expect_fill(&fb, at_b, BLUE, "b where it was")?;
    // With the next in order (Super+Shift+J): c, the first, trades with b, the second.
    check(
        desk.tap(J)? == Some(ActionOutcome::RelayoutRequired),
        "swap with the next",
    )?;
    check(place(&desk, "b")? == at_a, "b is not the master")?;
    check(place(&desk, "c")? == at_b, "c is not where b was")?;
    desk.up(SHIFT)?;
    desk.up(SUPER)?;
    let keys = desk.heard_keys()?;
    check(
        keys.iter().all(|&(code, _)| code == SUPER || code == SHIFT),
        format!("the client was sent {keys:?}"),
    )?;
    let _ = b;
    Ok(())
}

#[test]
fn keys_trellis_does_not_use_reach_the_client_and_releases_match_presses() -> TestResult {
    let mut desk = Desk::start("wk-free", still())?;
    let _a = desk.open("a", RED)?;
    let _ = desk.heard_keys()?;
    // Plain, and with modifiers that are not Trellis's.
    for (modifier, key) in [
        (None, TAB),
        (None, LEFT),
        (None, DOWN),
        (None, PAGE_UP),
        (None, PAGE_DOWN),
        (Some(CTRL), PAGE_DOWN),
        (Some(ALT), TAB),
        (Some(CTRL), TAB),
        (Some(SHIFT), RIGHT),
        (Some(CTRL), UP),
    ] {
        if let Some(modifier) = modifier {
            desk.down(modifier)?;
        }
        check(
            desk.tap(key)?.is_none(),
            format!("{modifier:?}+{key} was used up"),
        )?;
        if let Some(modifier) = modifier {
            desk.up(modifier)?;
        }
        let mut want = vec![(key, true), (key, false)];
        if let Some(modifier) = modifier {
            want.insert(0, (modifier, true));
            want.push((modifier, false));
        }
        let keys = desk.heard_keys()?;
        check(
            keys == want,
            format!("{modifier:?}+{key}: the client got {keys:?}"),
        )?;
    }
    // Super+Ctrl+Shift+Tab is no shortcut either.
    desk.down(SUPER)?;
    desk.down(CTRL)?;
    desk.down(SHIFT)?;
    check(desk.tap(TAB)?.is_none(), "Super+Ctrl+Shift+Tab was used up")?;
    desk.up(SHIFT)?;
    desk.up(CTRL)?;
    let keys = desk.heard_keys()?;
    check(
        keys == [
            (SUPER, true),
            (CTRL, true),
            (SHIFT, true),
            (TAB, true),
            (TAB, false),
            (SHIFT, false),
            (CTRL, false),
        ],
        format!("Super+Ctrl+Shift+Tab: the client got {keys:?}"),
    )?;
    // A shortcut: neither its press nor its release, whichever goes up first.
    check(desk.down(TAB)?.is_some(), "Super+Tab is a shortcut")?;
    check(desk.down(J)?.is_some(), "Super+J is a shortcut")?;
    desk.up(SUPER)?;
    desk.up(J)?;
    desk.up(TAB)?;
    let keys = desk.heard_keys()?;
    check(
        keys == [(SUPER, false)],
        format!("shortcuts: the client got {keys:?}"),
    )?;
    // A release that never came (another virtual terminal) must not eat a later one.
    desk.down(SUPER)?;
    check(desk.down(TAB)?.is_some(), "Super+Tab again")?;
    desk.tracker.reset();
    desk.scene.server()?.state_mut().release_all_pressed_keys();
    desk.scene.roundtrip()?;
    let _ = desk.heard_keys()?;
    check(desk.tap(TAB)?.is_none(), "Tab alone was used up")?;
    let keys = desk.heard_keys()?;
    check(
        keys == [(TAB, true), (TAB, false)],
        format!("Tab after a lost release: the client got {keys:?}"),
    )
}

#[test]
fn a_tap_of_super_tab_goes_to_the_window_before_and_held_it_goes_on() -> TestResult {
    let mut desk = Desk::start("wk-tab", still())?;
    let (a, b, c) = desk.three()?;
    // Tap and let go, three times: b, c, b. The windows used last are c, then b, then a.
    for (app, win) in [("b", &b), ("c", &c), ("b", &b)] {
        desk.down(SUPER)?;
        check(
            desk.tap(TAB)? == Some(ActionOutcome::RelayoutRequired),
            "a tap",
        )?;
        check(desk.switching()?, "no cycle while Super is down")?;
        desk.expect_focus(app, win, "after a tap")?;
        desk.up(SUPER)?;
        check(!desk.switching()?, "the cycle outlives Super")?;
        desk.expect_focus(app, win, "after letting go")?;
    }
    // Held: on through all three, most recently used first (b now, then c, then a), around.
    desk.down(SUPER)?;
    for (app, win) in [("c", &c), ("a", &a), ("b", &b), ("c", &c), ("a", &a)] {
        desk.tap(TAB)?;
        desk.expect_focus(app, win, "held")?;
    }
    // Shift goes the other way, and may go up again without ending it.
    desk.down(SHIFT)?;
    desk.tap(TAB)?;
    desk.expect_focus("c", &c, "backwards")?;
    desk.up(SHIFT)?;
    check(desk.switching()?, "Shift going up ended the cycle")?;
    desk.tap(TAB)?;
    desk.expect_focus("a", &a, "forwards again")?;
    desk.up(SUPER)?;
    check(!desk.switching()?, "the cycle outlives Super")?;
    // Only a, where it stopped, counts as used: a tap goes to b, where it started, not to c,
    // which was passed last.
    desk.down(SUPER)?;
    desk.tap(TAB)?;
    desk.up(SUPER)?;
    desk.expect_focus("b", &b, "the window it started on")?;
    // The client never saw a Tab.
    let keys = desk.heard_keys()?;
    check(
        keys.iter().all(|&(code, _)| code != TAB),
        format!("the client was sent {keys:?}"),
    )
}

#[test]
fn escape_goes_back_to_the_first_window_and_a_closed_one_is_passed() -> TestResult {
    let mut desk = Desk::start("wk-escape", still())?;
    let (a, b, c) = desk.three()?;
    desk.down(SUPER)?;
    desk.tap(TAB)?;
    desk.tap(TAB)?;
    desk.expect_focus("a", &a, "two taps")?;
    let outcome = desk.tap(ESCAPE)?;
    check(outcome == Some(ActionOutcome::RelayoutRequired), "Escape")?;
    check(!desk.switching()?, "Escape did not end the cycle")?;
    desk.expect_focus("c", &c, "after Escape")?;
    desk.up(SUPER)?;
    // Nothing was used meanwhile: a tap still goes to b.
    desk.down(SUPER)?;
    desk.tap(TAB)?;
    desk.expect_focus("b", &b, "the window before c")?;
    // a, next in the list (c, b, a), closes while Super is held: the next tap passes it and
    // comes around to c.
    desk.scene.close(&a)?;
    desk.tap(TAB)?;
    desk.expect_focus("c", &c, "past the closed window")?;
    desk.up(SUPER)?;
    let keys = desk.heard_keys()?;
    check(
        keys.iter().all(|&(code, _)| code == SUPER),
        format!("the client was sent {keys:?}"),
    )
}

#[test]
fn the_lock_ends_a_held_cycle_and_no_window_key_works_while_locked() -> TestResult {
    let mut desk = Desk::start("wk-lock", still())?;
    let (_a, b, _c) = desk.three()?;
    desk.down(SUPER)?;
    desk.tap(TAB)?;
    check(desk.switching()?, "no cycle")?;
    let qh = desk.scene.queue.handle();
    let manager = desk.scene.client.lock_manager.clone();
    let lock = manager.ok_or("no lock manager")?.lock(&qh, ());
    desk.scene.roundtrip()?;
    check(desk.scene.client.locked, "lock not confirmed")?;
    check(!desk.switching()?, "the lock did not end the cycle")?;
    // Super is still down as far as the keyboard goes; no key does anything.
    for key in [TAB, LEFT, RIGHT, UP, DOWN, J] {
        check(
            desk.tap(key)?.is_none(),
            format!("key {key} ran while locked"),
        )?;
    }
    desk.down(SHIFT)?;
    check(desk.tap(LEFT)?.is_none(), "a swap ran while locked")?;
    desk.up(SHIFT)?;
    desk.up(SUPER)?;
    check(desk.focused()?.as_deref() == Some("b"), "the focus moved")?;
    check(!desk.switching()?, "a cycle started while locked")?;
    lock.unlock_and_destroy();
    desk.scene.roundtrip()?;
    desk.expect_focus("b", &b, "unlocked")
}

#[test]
fn window_keys_are_held_back_exactly_while_the_menu_is_open() -> TestResult {
    let mut desk = Desk::start("wk-menu-exact", still())?;
    let (a, _b, c) = desk.three()?;
    let qh = desk.scene.queue.handle();
    let compositor = desk
        .scene
        .client
        .compositor
        .clone()
        .ok_or("no compositor")?;
    let shell = desk
        .scene
        .client
        .layer_shell
        .clone()
        .ok_or("no layer shell")?;
    let surface = compositor.create_surface(&qh, ());
    let role = shell.get_layer_surface(&surface, None, Layer::Top, "menu".to_owned(), &qh, ());
    role.set_anchor(Anchor::Top | Anchor::Left);
    role.set_size(100, 100);
    role.set_keyboard_interactivity(KeyboardInteractivity::Exclusive);
    surface.commit();
    desk.scene.roundtrip()?;
    desk.scene.fill(&surface, (100, 100), YELLOW)?;
    desk.down(SUPER)?;
    check(
        desk.tap(LEFT)? == Some(ActionOutcome::NoOp),
        "below the menu",
    )?;
    check(desk.focused()?.as_deref() == Some("c"), "the focus moved")?;
    desk.down(SHIFT)?;
    let at_c = desk.scene.geometry("c")?;
    check(desk.tap(LEFT)? == Some(ActionOutcome::NoOp), "a swap below")?;
    check(desk.scene.geometry("c")? == at_c, "c moved below the menu")?;
    desk.up(SHIFT)?;
    surface.destroy();
    desk.scene.roundtrip()?;
    check(
        desk.tap(LEFT)? == Some(ActionOutcome::RelayoutRequired),
        "the menu is gone",
    )?;
    desk.up(SUPER)?;
    desk.expect_focus("a", &a, "after the menu")?;
    let _ = c;
    Ok(())
}

#[test]
fn a_focus_key_closes_the_menus_of_the_window_it_leaves() -> TestResult {
    let mut desk = Desk::start("wk-popup", still())?;
    let (a, _b, c) = desk.three()?;
    let qh = desk.scene.queue.handle();
    let compositor = desk
        .scene
        .client
        .compositor
        .clone()
        .ok_or("no compositor")?;
    let wm_base = desk.scene.client.wm_base.clone().ok_or("no xdg_wm_base")?;
    let positioner = wm_base.create_positioner(&qh, ());
    positioner.set_size(40, 30);
    positioner.set_anchor_rect(10, 10, 1, 1);
    let menu = compositor.create_surface(&qh, ());
    let menu_xdg = wm_base.get_xdg_surface(&menu, &qh, MENU);
    let done = Arc::new(AtomicBool::new(false));
    let _popup = menu_xdg.get_popup(Some(&c.xdg), &positioner, &qh, Arc::clone(&done));
    menu.commit();
    desk.scene.roundtrip()?;
    let serial = desk
        .scene
        .client
        .configures
        .get(&MENU)
        .and_then(|list| list.last());
    menu_xdg.ack_configure(serial.ok_or("the menu was not configured")?.0);
    desk.scene.fill(&menu, (40, 30), YELLOW)?;

    // A key that moves nothing leaves the menu open.
    desk.down(SUPER)?;
    check(
        desk.tap(DOWN)? == Some(ActionOutcome::NoOp),
        "down at the edge",
    )?;
    check(!done.load(Ordering::Relaxed), "the menu closed for nothing")?;
    desk.tap(LEFT)?;
    desk.up(SUPER)?;
    desk.expect_focus("a", &a, "after the arrow")?;
    check(done.load(Ordering::Relaxed), "the menu was left open")
}

#[test]
fn privacy_blackout_neither_stops_the_keys_nor_ends_by_them() -> TestResult {
    let mut desk = Desk::start("wk-privacy", still())?;
    let (a, b, _c) = desk.three()?;
    let toggle = |desk: &Desk| -> Result<Option<bool>, Box<dyn std::error::Error>> {
        let outcome = desk
            .scene
            .server()?
            .simulate_key(KeyModifiers::SUPER_SHIFT, KeySymbol::Letter('p'))?;
        Ok(match outcome {
            Some(ActionOutcome::PrivacyChanged(state)) => Some(state.active),
            _ => None,
        })
    };
    check(toggle(&desk)? == Some(true), "blackout did not start")?;
    desk.down(SUPER)?;
    desk.tap(LEFT)?;
    desk.expect_focus("a", &a, "an arrow during blackout")?;
    desk.tap(TAB)?;
    desk.up(SUPER)?;
    desk.down(SUPER)?;
    desk.tap(TAB)?;
    desk.tap(TAB)?;
    desk.up(SUPER)?;
    desk.expect_focus("b", &b, "Super+Tab during blackout")?;
    // Still on: this press turns it off.
    check(toggle(&desk)? == Some(false), "blackout ended by itself")
}

#[test]
fn a_new_window_opens_as_master_when_the_setting_says_so() -> TestResult {
    let mut config = still();
    config.tiling.new_window = NewWindowPlacement::Master;
    let mut desk = Desk::start("wk-new-master", config)?;
    let a = desk.open("a", RED)?;
    let alone = desk.scene.geometry("a")?;
    let b = desk.open("b", BLUE)?;
    desk.scene.answer(&a, RED)?;
    let (at_a, at_b) = (desk.scene.geometry("a")?, desk.scene.geometry("b")?);
    check(
        at_b.x == alone.x && at_b.x < at_a.x,
        "the new window is not the master",
    )?;
    desk.expect_focus("b", &b, "the new window")?;
    let fb = desk.scene.frame()?;
    expect_fill(&fb, at_b, BLUE, "b in the master's place")?;
    expect_fill(&fb, at_a, RED, "a beside it")?;
    // A dialog of `a` floats above and moves no tile.
    let parent = a.toplevel.clone();
    let dialog = desk
        .scene
        .open_with("dialog", |toplevel| toplevel.set_parent(Some(&parent)))?;
    let wm = desk.scene.server()?.wm_state();
    let floating = wm.windows.iter().find(|w| w.app_id == "dialog");
    check(floating.is_some_and(|w| w.floating), "the dialog is tiled")?;
    drop(wm);
    check(
        (desk.scene.geometry("a")?, desk.scene.geometry("b")?) == (at_a, at_b),
        "the dialog moved the tiles",
    )?;
    let _ = dialog;
    Ok(())
}

#[test]
fn after_the_focused_window_is_where_a_new_one_opens_when_the_setting_says_so() -> TestResult {
    let mut config = still();
    config.tiling.new_window = NewWindowPlacement::AfterFocused;
    let mut desk = Desk::start("wk-new-after", config)?;
    let (a, b, _c) = desk.three()?;
    let (at_b, at_c) = (desk.scene.geometry("b")?, desk.scene.geometry("c")?);
    // Focus the master, then open: the new window is the first of the stack.
    desk.down(SUPER)?;
    desk.tap(LEFT)?;
    desk.up(SUPER)?;
    desk.expect_focus("a", &a, "the master")?;
    let d = desk.scene.open("d")?;
    let (now_b, now_c, now_d) = (
        desk.scene.geometry("b")?,
        desk.scene.geometry("c")?,
        desk.scene.geometry("d")?,
    );
    check(
        now_d.x == at_b.x && now_d.y == at_b.y,
        format!("d is at {now_d:?}, not at the top of the stack"),
    )?;
    check(
        now_d.y < now_b.y && now_b.y < now_c.y,
        "the stack is not d, b, c",
    )?;
    check(
        now_c.y <= at_c.y + i32::try_from(at_c.height)?,
        "c left the screen",
    )?;
    let _ = (b, d);
    Ok(())
}
