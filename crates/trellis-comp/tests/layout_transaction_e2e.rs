//! Layout transactions for tiled windows, end to end with a real `wayland-client`.
//!
//! Every window here is a solid-colour `wl_shm` toplevel whose test code decides exactly when
//! it acks a `configure` and commits a buffer at the new size, so each check sees a
//! transaction in a known state. Pixels come from the CPU compositor
//! (`composite_shm_windows_only`), which draws from the same presented layout, saved buffers
//! and closed-window snapshots as the GPU passes. The checks:
//! - (a) A tiled window closes: until its neighbour answers, the neighbour's old tile shows
//!   its old frame and the closed window's tile shows the closed window's last frame (never
//!   backdrop), even after the neighbour commits a new frame at its old size.
//! - (b) A tiled window opens: nothing moves until both windows have answered, and the frame
//!   after the last answer shows the whole new layout at once.
//! - (c) A client that never answers: the timeout shows the new layout anyway.
//! - (a2) A window closes like `foot` does (null buffer, roundtrip, then destroy): the same
//!   as (a), and the layout that the DRM base frame's window cards come from never lists the
//!   unmapped window, so no card shows through. A hidden window that maps again tiles again.
//! - (d) The session locks, or Privacy Blackout starts, while a transaction holds a closed
//!   window's snapshot: the transaction ends at once and the snapshot is never shown again.

mod scene_support;

use std::time::{Duration, Instant};

use scene_support::{
    BLUE, GREEN, RED, Scene, TestResult, YELLOW, check, expect_absent, expect_fill,
};
use trellis_comp::{KeyModifiers, KeySymbol};
use trellis_proto::TrellisConfig;

/// No animations and square corners, so every check sees whole windows at their tiles.
/// `look_motion_e2e.rs` covers the same transactions with both on.
fn still() -> TrellisConfig {
    let mut config = TrellisConfig::default();
    config.theme.animations = false;
    config.theme.corner_radius_px = 0;
    config
}

/// (a) Closing a tiled window never shows backdrop where it or its neighbour were.
#[test]
fn closed_window_keeps_its_tile_until_the_neighbour_answers() -> TestResult {
    let mut scene = Scene::start("close", still())?;
    let (left, right) = scene.two_tiled()?;
    let left_old = scene.geometry("left")?;
    let right_old = scene.geometry("right")?;
    scene.close(&right)?;

    let left_new = scene.geometry("left")?;
    check(
        left_new.width > left_old.width,
        format!("the left window should grow: {left_old:?} -> {left_new:?}"),
    )?;
    check(
        scene.pending()?,
        "closing a tiled window must start a transaction",
    )?;
    let fb = scene.frame()?;
    expect_fill(&fb, left_old, RED, "pending: left keeps its old tile")?;
    expect_fill(
        &fb,
        right_old,
        BLUE,
        "pending: the closed window's last frame",
    )?;

    // A new frame at the old size (the client is still busy): still the saved frame.
    let (_, old_w, old_h) = scene
        .client
        .configures
        .get(&left.tag)
        .and_then(|list| list.iter().rev().nth(1).copied())
        .ok_or("left has no earlier configure")?;
    scene.draw(&left, (old_w, old_h), YELLOW)?;
    check(
        scene.pending()?,
        "an unacked commit must not end the transaction",
    )?;
    let fb = scene.frame()?;
    expect_fill(
        &fb,
        left_old,
        RED,
        "pending: the saved frame, not the new one",
    )?;
    expect_fill(
        &fb,
        right_old,
        BLUE,
        "pending: ghost after neighbour's commit",
    )?;

    // The real answer: the new layout in one frame, the ghost gone.
    scene.answer(&left, GREEN)?;
    check(!scene.pending()?, "the answer must commit the transaction")?;
    let fb = scene.frame()?;
    expect_fill(&fb, left_new, GREEN, "committed: left fills the output")?;
    expect_absent(&fb, BLUE, "committed: the closed window's snapshot")?;
    Ok(())
}

/// (a2) `foot` unmaps its window (null buffer + roundtrip) before destroying it. From the
/// unmap on, its tile shows its last frame (never backdrop or a window card) until the
/// neighbour answers.
#[test]
fn window_unmapped_before_close_keeps_its_tile() -> TestResult {
    let mut scene = Scene::start("unmap-close", still())?;
    let (left, right) = scene.two_tiled()?;
    let left_old = scene.geometry("left")?;
    let right_old = scene.geometry("right")?;

    scene.unmap(&right)?;
    check(
        !scene.presented_lists("right")?,
        "unmapped: the window must leave the drawn layout (no window card in the base frame)",
    )?;
    check(
        scene.pending()?,
        "unmapping a tiled window must start a transaction",
    )?;
    let fb = scene.frame()?;
    expect_fill(&fb, left_old, RED, "unmapped: left keeps its old tile")?;
    expect_fill(&fb, right_old, BLUE, "unmapped: the window's last frame")?;

    scene.close(&right)?;
    check(scene.pending()?, "the destroy must not end the transaction")?;
    let fb = scene.frame()?;
    expect_fill(&fb, left_old, RED, "destroyed: left keeps its old tile")?;
    expect_fill(
        &fb,
        right_old,
        BLUE,
        "destroyed: the closed window's last frame",
    )?;

    scene.answer(&left, GREEN)?;
    check(!scene.pending()?, "the answer must commit the transaction")?;
    let fb = scene.frame()?;
    expect_fill(
        &fb,
        scene.geometry("left")?,
        GREEN,
        "committed: left fills the output",
    )?;
    expect_absent(&fb, BLUE, "committed: the closed window's snapshot")?;
    Ok(())
}

/// A window that hides (null buffer) and shows again (a new initial commit, then a buffer)
/// leaves the tiled layout and comes back into it.
#[test]
fn hidden_window_maps_again_on_its_next_initial_commit() -> TestResult {
    let mut scene = Scene::start("unmap-remap", still())?;
    let (left, right) = scene.two_tiled()?;
    scene.unmap(&right)?;
    scene.answer(&left, GREEN)?;
    check(!scene.pending()?, "the hide transaction must commit")?;
    check(
        scene.geometry("right").is_err(),
        "a hidden window must not keep a tile",
    )?;

    // Show again: the initial commit (no buffer) maps it and gets a configure.
    right.surface.commit();
    scene.roundtrip()?;
    let right_new = scene.geometry("right")?;
    scene.answer(&right, YELLOW)?;
    scene.answer(&left, RED)?;
    check(!scene.pending()?, "the show transaction must commit")?;
    let fb = scene.frame()?;
    expect_fill(&fb, right_new, YELLOW, "shown again in its tile")?;
    expect_fill(&fb, scene.geometry("left")?, RED, "left shrank back")?;
    Ok(())
}

/// A null buffer before a window's first buffer unmaps nothing: the window keeps its tile
/// and its configure, and its first real frame shows in it.
#[test]
fn null_buffer_before_the_first_frame_keeps_the_window() -> TestResult {
    let mut scene = Scene::start("unmap-early", still())?;
    let only = scene.open("only")?;
    let tile = scene.geometry("only")?;
    scene.unmap(&only)?;
    check(
        scene.geometry("only")? == tile,
        "the window must keep its tile",
    )?;
    scene.answer(&only, RED)?;
    expect_fill(&scene.frame()?, tile, RED, "the first frame")?;
    Ok(())
}

/// (b) Opening a tiled window: the old layout stays until both answer, then the whole new
/// layout appears in a single frame.
#[test]
fn opened_window_and_neighbour_appear_together() -> TestResult {
    let mut scene = Scene::start("open", still())?;
    let first = scene.open("first")?;
    scene.answer(&first, RED)?;
    let full = scene.geometry("first")?;
    let fb = scene.frame()?;
    expect_fill(&fb, full, RED, "one window")?;

    let second = scene.open("second")?;
    let first_new = scene.geometry("first")?;
    let second_new = scene.geometry("second")?;
    check(
        scene.pending()?,
        "opening a tiled window must start a transaction",
    )?;
    expect_fill(&scene.frame()?, full, RED, "before any answer")?;

    scene.answer(&second, BLUE)?;
    check(scene.pending()?, "one answer of two must not commit")?;
    let fb = scene.frame()?;
    expect_fill(&fb, full, RED, "after the new window answered")?;
    expect_absent(&fb, BLUE, "the new window before the commit")?;

    scene.answer(&first, GREEN)?;
    check(!scene.pending()?, "the last answer must commit")?;
    let fb = scene.frame()?;
    expect_fill(&fb, first_new, GREEN, "committed: first in its new tile")?;
    expect_fill(&fb, second_new, BLUE, "committed: second in its tile")?;
    expect_absent(&fb, RED, "committed: the old frame")?;
    Ok(())
}

/// (c) A client that never answers cannot hold the layout: the timeout applies it.
#[test]
fn timeout_applies_the_layout_without_an_answer() -> TestResult {
    let mut scene = Scene::start("timeout", still())?;
    scene
        .server()?
        .set_layout_transaction_timeout(Duration::from_millis(1000));
    let stuck = scene.open("stuck")?;
    scene.answer(&stuck, RED)?;
    let stuck_old = scene.geometry("stuck")?;
    // The transaction starts when "fresh" opens, so its deadline is at least this + 1 s.
    let started = std::time::Instant::now();
    let fresh = scene.open("fresh")?;
    scene.answer(&fresh, BLUE)?;
    let pending = scene.pending()?;
    let frame = scene.frame()?;
    // Only meaningful if both were observed inside the window: a heavily loaded machine
    // can pass the deadline first, and the exact deadline is pinned by the pure unit test
    // `timeout_commits_without_answers_exactly_at_the_deadline`.
    if started.elapsed() < Duration::from_millis(1000) {
        check(pending, "waiting for the stuck window")?;
        expect_absent(&frame, BLUE, "before the timeout")?;
    }

    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while scene.pending()? && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    check(!scene.pending()?, "the timeout must end the transaction")?;
    let fb = scene.frame()?;
    expect_fill(&fb, scene.geometry("fresh")?, BLUE, "after the timeout")?;
    let stuck_new = scene.geometry("stuck")?;
    check(
        stuck_new.width < stuck_old.width,
        "the stuck window shrank in the core",
    )?;
    // Its old (larger) frame, clipped to its new tile.
    expect_fill(&fb, stuck_new, RED, "the stuck window's old frame, clipped")?;
    Ok(())
}

/// (d1) The session locks while a closed window's snapshot is held: nothing of it is ever
/// shown again, not even after unlocking.
#[test]
fn lock_during_a_transaction_drops_the_snapshot() -> TestResult {
    let mut scene = Scene::start("lock", still())?;
    let (_left, right) = scene.two_tiled()?;
    scene.close(&right)?;
    check(scene.pending()?, "transaction pending before the lock")?;

    let qh = scene.queue.handle();
    let lock = scene
        .client
        .lock_manager
        .clone()
        .ok_or("no ext_session_lock_manager_v1")?
        .lock(&qh, ());
    scene.roundtrip()?;
    check(scene.client.locked, "lock not confirmed")?;
    check(
        !scene.pending()?,
        "the lock must end the transaction at once",
    )?;
    let fb = scene.frame()?;
    expect_absent(&fb, BLUE, "locked: the closed window's snapshot")?;
    expect_absent(&fb, RED, "locked: window content")?;

    lock.unlock_and_destroy();
    scene.roundtrip()?;
    check(
        !scene.server()?.state().is_session_locked(),
        "unlock failed",
    )?;
    expect_absent(&scene.frame()?, BLUE, "unlocked: the dropped snapshot")?;
    Ok(())
}

/// (d2) Privacy Blackout starting during a transaction ends it and drops the snapshot.
#[test]
fn blackout_during_a_transaction_drops_the_snapshot() -> TestResult {
    let mut scene = Scene::start("blackout", still())?;
    let (_left, right) = scene.two_tiled()?;
    scene.close(&right)?;
    check(scene.pending()?, "transaction pending before blackout")?;
    let outcome = scene
        .server()?
        .simulate_key(KeyModifiers::SUPER_SHIFT, KeySymbol::Letter('p'))?;
    check(outcome.is_some(), "the blackout chord did nothing")?;
    scene.roundtrip()?;
    check(
        scene.server()?.state().core.privacy_gate().is_active(),
        "blackout not active",
    )?;
    check(
        !scene.pending()?,
        "blackout must end the transaction at once",
    )?;
    expect_absent(
        &scene.frame()?,
        BLUE,
        "blackout: the closed window's snapshot",
    )?;
    Ok(())
}

/// Floating windows never start a transaction: a floating window that opens and resizes
/// leaves the tiled layout and its frames alone.
#[test]
fn floating_note_never_starts_a_transaction() -> TestResult {
    let mut scene = Scene::start("float", still())?;
    let tiled = scene.open("tiled")?;
    scene.answer(&tiled, RED)?;
    let tile = scene.geometry("tiled")?;
    // The default rules float `trellis-note`.
    let note = scene.open("trellis-note")?;
    check(!scene.pending()?, "a floating window started a transaction")?;
    scene.answer(&note, BLUE)?;
    check(
        !scene.pending()?,
        "a floating window's frame started a transaction",
    )?;
    let note_rect = scene.geometry("trellis-note")?;
    let fb = scene.frame()?;
    expect_fill(&fb, note_rect, BLUE, "the note shows at once")?;
    check(scene.geometry("tiled")? == tile, "the tiled window moved")?;
    scene.close(&note)?;
    check(
        !scene.pending()?,
        "closing a floating window started a transaction",
    )?;
    expect_absent(&scene.frame()?, BLUE, "the closed note")?;
    Ok(())
}

/// On a busy computer `wl-paste` needs a while. Its window never draws, so the others are not told
/// another size and do not move, in any layout, and what they draw meanwhile is seen.
#[test]
fn a_slow_window_that_never_draws_moves_nobody() -> TestResult {
    for layout in ["tile", "tree", "monocle"] {
        let mut scene = Scene::start("slow-paste", still())?;
        let id = trellis_proto::LayoutId::parse(layout)?;
        let view = scene.server()?.state().core.output_view(None);
        let (output, tags) = view.ok_or("no screen")?;
        let set = scene
            .server()?
            .state_mut()
            .core
            .set_layout_of(&output, tags, id);
        check(set, layout)?;
        let editor = scene.open("editor")?;
        scene.answer(&editor, RED)?;
        let place = scene.geometry("editor")?;
        let told = |scene: &Scene| scene.client.configures.get(&editor.tag).map(Vec::len);
        let before = told(&scene);

        let paste = scene.open("wl-paste")?;
        let end = Instant::now() + Duration::from_millis(400);
        while Instant::now() < end {
            scene.roundtrip()?;
            expect_fill(&scene.frame()?, place, RED, layout)?;
            std::thread::sleep(Duration::from_millis(5));
        }
        let (_, width, height) = scene.latest_configure(&editor)?;
        scene.draw(&editor, (width, height), GREEN)?;
        expect_fill(&scene.frame()?, place, GREEN, "drawn while it waits")?;
        scene.close(&paste)?;
        scene.roundtrip()?;
        expect_fill(&scene.frame()?, place, GREEN, "after the paste")?;
        check(!scene.pending()?, "nothing is left to wait for")?;
        check(
            told(&scene) == before,
            format!("{layout}: told another size"),
        )?;

        // One that draws late comes in with the others, in one frame.
        let viewer = scene.open("viewer")?;
        std::thread::sleep(Duration::from_millis(300));
        scene.roundtrip()?;
        expect_fill(&scene.frame()?, place, GREEN, "before it draws")?;
        scene.answer(&viewer, BLUE)?;
        if layout != "monocle" {
            check(scene.pending()?, "the editor has its time")?;
            expect_fill(&scene.frame()?, place, GREEN, "before the editor answers")?;
            scene.answer(&editor, YELLOW)?;
            expect_fill(&scene.frame()?, scene.geometry("editor")?, YELLOW, layout)?;
        }
        check(!scene.pending()?, "both answered")?;
        expect_fill(&scene.frame()?, scene.geometry("viewer")?, BLUE, layout)?;
    }
    Ok(())
}

/// `wl-paste` opens a window that never draws; the bar must not show its title.
#[test]
fn the_bar_does_not_name_a_window_before_it_has_drawn() -> TestResult {
    let mut desk = Scene::start("bar-focus", TrellisConfig::default())?;
    let editor = desk.open("editor")?;
    desk.answer(&editor, 0xff20_4060)?;
    let named = |desk: &Scene| -> Result<Option<String>, String> {
        let wm = desk.server()?.wm_state_for_bar();
        let mut windows = wm.windows.into_iter();
        Ok(windows
            .find(|win| Some(win.id) == wm.focused_window_id)
            .map(|win| win.app_id))
    };
    assert_eq!(named(&desk)?.as_deref(), Some("editor"));
    let paste = desk.open("wl-paste")?;
    assert_eq!(named(&desk)?.as_deref(), Some("editor"));
    desk.close(&paste)?;
    assert_eq!(named(&desk)?.as_deref(), Some("editor"));
    let real = desk.open("viewer")?;
    desk.answer(&real, 0xff60_4020)?;
    assert_eq!(named(&desk)?.as_deref(), Some("viewer"));
    Ok(())
}
