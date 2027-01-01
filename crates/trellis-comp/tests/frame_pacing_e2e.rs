//! Hidden windows cost nothing: their commits ask for no redraw and their frame callbacks
//! come about once a second, while everything on screen is served after every frame.

mod perf_support;

use std::time::{Duration, Instant};

use perf_support::{Damage, Fallible, Pool, Rig, TestResult, Win, check};
use trellis_comp::{KeyModifiers, KeySymbol};
use trellis_proto::TrellisConfig;
use wayland_client::protocol::wl_shm;

const OUT: (u32, u32) = (640, 480);
/// Frame callbacks of the lock surface are counted under this tag.
const LOCK_TAG: u32 = 9000;

/// No animations: a fading window still counts as presented.
fn still() -> TrellisConfig {
    let mut config = TrellisConfig::default();
    config.theme.animations = false;
    config
}

fn shown(rig: &mut Rig, app_id: &str) -> Fallible<(Win, Pool)> {
    let win = rig.open(app_id)?;
    let mut pool = rig.pool((64, 48), 1, 0, wl_shm::Format::Argb8888)?;
    pool.fill(0, (0, 0, 64, 48), 0xff40_5060)?;
    rig.ack(&win);
    rig.commit(&win, Some((&pool, 0)), &[Damage::Buffer(0, 0, 64, 48)])?;
    Ok((win, pool))
}

/// Forgets every redraw asked for so far.
fn clear_redraws(rig: &Rig) -> TestResult {
    let mut server = rig.server()?;
    let _ = server.state_mut().take_light_redraw();
    let _ = server.state_mut().take_surface_dirty();
    drop(server);
    Ok(())
}

fn redraw_wanted(rig: &Rig) -> Fallible<bool> {
    let mut server = rig.server()?;
    let light = server.state_mut().take_light_redraw();
    let full = server.state_mut().take_surface_dirty();
    drop(server);
    Ok(light || full)
}

/// A client that commits a small repaint in a frame-callback loop, as fast as the compositor
/// lets it: `frames` frames are "drawn" (callbacks sent) and the client answers each callback
/// it gets with the next commit. Returns how many callbacks arrived.
fn spin(rig: &mut Rig, win: &Win, pool: &mut Pool, frames: u32) -> Fallible<u32> {
    let before = rig.frames_done(win);
    let mut answered = before;
    rig.request_frame(win);
    rig.commit(win, Some((pool, 0)), &[Damage::Buffer(0, 0, 4, 4)])?;
    for i in 0..frames {
        rig.server()?.send_frame_callbacks()?;
        rig.server()?.send_overdue_frame_callbacks()?;
        rig.roundtrip()?;
        if rig.frames_done(win) > answered {
            answered = rig.frames_done(win);
            pool.fill(0, (0, 0, 4, 4), 0xff00_0000 | i)?;
            rig.request_frame(win);
            rig.commit(win, Some((pool, 0)), &[Damage::Buffer(0, 0, 4, 4)])?;
        }
    }
    Ok(rig.frames_done(win) - before)
}

#[test]
fn a_visible_window_gets_a_callback_per_frame_and_its_commits_redraw() -> TestResult {
    let mut rig = Rig::start("pace-visible", still(), OUT, 1)?;
    let (win, mut pool) = shown(&mut rig, "spinner")?;
    clear_redraws(&rig)?;
    pool.fill(0, (0, 0, 4, 4), 0xffff_ffff)?;
    rig.commit(&win, Some((&pool, 0)), &[Damage::Buffer(0, 0, 4, 4)])?;
    check(redraw_wanted(&rig)?, "a visible commit asked for no redraw")?;
    let got = spin(&mut rig, &win, &mut pool, 30)?;
    check(got == 30, format!("{got} callbacks for 30 frames"))
}

#[test]
fn a_window_on_a_hidden_tag_is_throttled_and_asks_for_no_redraw() -> TestResult {
    let mut rig = Rig::start("pace-hidden", still(), OUT, 1)?;
    let (win, mut pool) = shown(&mut rig, "spinner")?;
    // Show tag 2: the window stays on tag 1.
    let _ = rig
        .server()?
        .simulate_key(KeyModifiers::SUPER, KeySymbol::Digit(2))?;
    rig.roundtrip()?;
    check(
        !rig.server()?.state().layout_transaction_pending(),
        "a transaction is pending",
    )?;
    clear_redraws(&rig)?;

    let started = Instant::now();
    let got = spin(&mut rig, &win, &mut pool, 60)?;
    let allowed = 1 + u32::try_from(started.elapsed().as_secs())?;
    check(
        (1..=allowed).contains(&got),
        format!(
            "{got} callbacks to a hidden window in {:?}",
            started.elapsed()
        ),
    )?;
    check(!redraw_wanted(&rig)?, "a hidden commit asked for a redraw")?;
    // The frame it committed is stored all the same.
    let stored = rig.stored("spinner")?;
    check(
        stored.rgba == pool.rgba(0, false)?,
        "the hidden window's frame is stale",
    )?;

    // It is not starved: a second later the next callback comes, without any frame drawn.
    let before = rig.frames_done(&win);
    std::thread::sleep(Duration::from_millis(1100));
    rig.server()?.send_overdue_frame_callbacks()?;
    rig.roundtrip()?;
    check(
        rig.frames_done(&win) == before + 1,
        "no overdue callback after a second",
    )?;

    // Back on its tag it is served every frame again, and redraws.
    let _ = rig
        .server()?
        .simulate_key(KeyModifiers::SUPER, KeySymbol::Digit(1))?;
    rig.roundtrip()?;
    clear_redraws(&rig)?;
    let got = spin(&mut rig, &win, &mut pool, 20)?;
    check(
        got == 20,
        format!("{got} callbacks for 20 frames once shown again"),
    )?;
    check(redraw_wanted(&rig)?, "a shown commit asked for no redraw")
}

/// Firefox, between two video frames, asks for the next frame callback without attaching a
/// buffer. Nothing changes on screen, so no frame is drawn; the answer must come all the same,
/// or the video stands still until something else redraws. It comes at most once per
/// `CALLBACK_INTERVAL`, and a hidden window gets no such service.
/// Behind a shown desktop (`Super+Ctrl+D`) a window is paced exactly like one on a hidden tag:
/// about one callback a second, no redraw for its commits, and at full rate again when the
/// windows are back.
#[test]
fn a_window_behind_a_shown_desktop_is_throttled_and_asks_for_no_redraw() -> TestResult {
    let mut rig = Rig::start("pace-desktop", still(), OUT, 1)?;
    let (win, mut pool) = shown(&mut rig, "spinner")?;
    let press = |rig: &mut Rig| -> TestResult {
        let mut server = rig.server()?;
        let _ = server.simulate_key(KeyModifiers::SUPER_CTRL, KeySymbol::Letter('d'))?;
        // The keys go up again: the next press is a new one.
        for code in [32, 29, 125] {
            server.inject_evdev_key(code, false)?;
        }
        drop(server);
        rig.roundtrip()
    };
    press(&mut rig)?;
    check(
        rig.server()?.state().shown_desktop().hides_windows(),
        "the windows are still in view",
    )?;
    check(
        !rig.server()?.state().layout_transaction_pending(),
        "a transaction is pending",
    )?;
    clear_redraws(&rig)?;

    let started = Instant::now();
    let got = spin(&mut rig, &win, &mut pool, 60)?;
    let allowed = 1 + u32::try_from(started.elapsed().as_secs())?;
    check(
        (1..=allowed).contains(&got),
        format!(
            "{got} callbacks to a window out of view in {:?}",
            started.elapsed()
        ),
    )?;
    check(!redraw_wanted(&rig)?, "its commit asked for a redraw")?;
    let stored = rig.stored("spinner")?;
    check(
        stored.rgba == pool.rgba(0, false)?,
        "its frame is stale for when it comes back",
    )?;
    // Not starved either: a second later the next callback comes, with no frame drawn.
    let before = rig.frames_done(&win);
    std::thread::sleep(Duration::from_millis(1100));
    rig.server()?.send_overdue_frame_callbacks()?;
    rig.roundtrip()?;
    check(
        rig.frames_done(&win) == before + 1,
        "no overdue callback after a second",
    )?;

    press(&mut rig)?;
    check(
        !rig.server()?.state().shown_desktop().hides_windows(),
        "the windows are not back",
    )?;
    clear_redraws(&rig)?;
    let got = spin(&mut rig, &win, &mut pool, 20)?;
    check(
        got == 20,
        format!("{got} callbacks for 20 frames once shown again"),
    )?;
    check(redraw_wanted(&rig)?, "a shown commit asked for no redraw")
}

/// A commit asked for a redraw and the picture turned out to be the same: no frame is made, and
/// the client still goes on, at the usual pace.
#[test]
fn a_redraw_that_changes_nothing_still_answers_the_client() -> TestResult {
    let mut rig = Rig::start("pace-same", still(), OUT, 1)?;
    let (win, pool) = shown(&mut rig, "same")?;
    rig.server()?.send_frame_callbacks()?;
    let started = Instant::now();
    for asked in 1..=5_u32 {
        rig.request_frame(&win);
        rig.commit(&win, Some((&pool, 0)), &[])?;
        rig.server()?.state_mut().frame_not_needed();
        let deadline = Instant::now() + Duration::from_secs(5);
        while rig.frames_done(&win) < asked {
            check(Instant::now() < deadline, "the client was left waiting")?;
            std::thread::sleep(Duration::from_millis(1));
            rig.server()?.send_overdue_frame_callbacks()?;
            rig.roundtrip()?;
        }
    }
    check(
        started.elapsed() >= Duration::from_millis(16 * 4),
        "answered faster than once per interval",
    )
}

#[test]
fn a_frame_request_without_a_buffer_is_answered_without_a_redraw() -> TestResult {
    let mut rig = Rig::start("pace-bufferless", still(), OUT, 1)?;
    let (win, _pool) = shown(&mut rig, "video")?;
    rig.server()?.send_frame_callbacks()?;
    clear_redraws(&rig)?;
    let started = Instant::now();
    for asked in 1..=5_u32 {
        rig.request_frame(&win);
        rig.commit(&win, None, &[])?;
        check(rig.server()?.state().frame_callbacks_owed(), "nothing owed")?;
        let deadline = Instant::now() + Duration::from_secs(5);
        while rig.frames_done(&win) < asked {
            check(Instant::now() < deadline, "the request was never answered")?;
            std::thread::sleep(Duration::from_millis(1));
            rig.server()?.send_overdue_frame_callbacks()?;
            rig.roundtrip()?;
        }
        check(!rig.server()?.state().frame_callbacks_owed(), "still owed")?;
    }
    check(
        started.elapsed() >= Duration::from_millis(16 * 4),
        "answered faster than once per interval",
    )?;
    check(
        !redraw_wanted(&rig)?,
        "an unchanged window asked for a redraw",
    )?;

    let _ = rig
        .server()?
        .simulate_key(KeyModifiers::SUPER, KeySymbol::Digit(2))?;
    rig.roundtrip()?;
    rig.server()?.send_frame_callbacks()?;
    rig.request_frame(&win);
    rig.commit(&win, None, &[])?;
    check(
        !rig.server()?.state().frame_callbacks_owed(),
        "a hidden window is served at full pace",
    )
}

/// `send_overdue_frame_callbacks` never serves a presented surface that attached a buffer:
/// those are paced by drawn frames only.
#[test]
fn overdue_callbacks_are_only_for_hidden_surfaces() -> TestResult {
    let mut rig = Rig::start("pace-overdue", still(), OUT, 1)?;
    let (win, pool) = shown(&mut rig, "spinner")?;
    rig.request_frame(&win);
    rig.commit(&win, Some((&pool, 0)), &[Damage::Buffer(0, 0, 4, 4)])?;
    std::thread::sleep(Duration::from_millis(1100));
    rig.server()?.send_overdue_frame_callbacks()?;
    rig.roundtrip()?;
    check(
        rig.frames_done(&win) == 0,
        "a visible window was served without a frame",
    )?;
    rig.server()?.send_frame_callbacks()?;
    rig.roundtrip()?;
    check(
        rig.frames_done(&win) == 1,
        "a visible window got no callback after a frame",
    )
}

#[test]
fn behind_the_lock_only_the_lock_surface_is_served() -> TestResult {
    let mut rig = Rig::start("pace-lock", still(), OUT, 1)?;
    let (win, mut pool) = shown(&mut rig, "secret")?;
    let qh = rig.queue.handle();
    let lock = rig
        .client
        .lock_manager
        .clone()
        .ok_or("no lock manager")?
        .lock(&qh, ());
    let compositor = rig.client.compositor.clone().ok_or("no wl_compositor")?;
    let output = rig.client.output.clone().ok_or("no wl_output")?;
    let lock_wl = compositor.create_surface(&qh, ());
    let lock_surface = lock.get_lock_surface(&lock_wl, &output, &qh, ());
    rig.roundtrip()?;
    check(rig.client.locked, "not locked")?;
    let (serial, w, h) = rig.client.lock_configure.ok_or("no lock configure")?;
    lock_surface.ack_configure(serial);
    let (w, h) = (i32::try_from(w)?, i32::try_from(h)?);
    let mut lock_pool = rig.pool((w, h), 1, 0, wl_shm::Format::Argb8888)?;
    lock_pool.fill(0, (0, 0, w, h), 0xff00_0000)?;
    rig.commit_surface(
        &lock_wl,
        Some((&lock_pool, 0)),
        &[Damage::Buffer(0, 0, w, h)],
    )?;
    clear_redraws(&rig)?;

    // The window behind the lock spins: throttled, and no redraw.
    let started = Instant::now();
    let got = spin(&mut rig, &win, &mut pool, 60)?;
    let allowed = 1 + u32::try_from(started.elapsed().as_secs())?;
    check(
        got <= allowed,
        format!("{got} callbacks behind the lock in {:?}", started.elapsed()),
    )?;
    check(
        !redraw_wanted(&rig)?,
        "a commit behind the lock asked for a redraw",
    )?;

    // The lock surface is on screen: a callback per frame, and its commits redraw.
    for i in 0..10_u32 {
        let _ = lock_wl.frame(&qh, LOCK_TAG);
        lock_pool.fill(0, (0, 0, 8, 8), 0xff00_0000 | i)?;
        rig.commit_surface(
            &lock_wl,
            Some((&lock_pool, 0)),
            &[Damage::Buffer(0, 0, 8, 8)],
        )?;
        check(
            redraw_wanted(&rig)?,
            "a lock surface commit asked for no redraw",
        )?;
        rig.server()?.send_frame_callbacks()?;
        rig.roundtrip()?;
    }
    let served = rig.client.frames_done.get(&LOCK_TAG).copied().unwrap_or(0);
    check(
        served == 10,
        format!("the lock surface got {served} callbacks for 10 frames"),
    )
}
