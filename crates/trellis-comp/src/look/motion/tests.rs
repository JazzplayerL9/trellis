//! The animation timeline, with a clock the test moves by hand.

use super::*;

type TestResult = Result<(), String>;

const MS: Duration = Duration::from_millis(1);
const LEN: Duration = Duration::from_millis(100);

const fn rect(x: i32, width: u32) -> Rect {
    Rect {
        x,
        y: 0,
        width,
        height: 100,
    }
}

const FULL: Rect = rect(0, 200);
const LEFT: Rect = rect(0, 100);
const RIGHT: Rect = rect(100, 100);

const fn shown(id: u64, rect: Rect) -> Shown {
    Shown { id, rect }
}

fn check(ok: bool, what: &str) -> TestResult {
    if ok { Ok(()) } else { Err(what.to_owned()) }
}

fn near(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-9
}

/// Animations of 100 ms with window 1 resting at [`FULL`] on tag 1.
fn resting(start: Instant) -> Motions<&'static str> {
    let mut m = Motions::default();
    let _ = m.configure(Some(LEN));
    let _ = m.observe(start, 1, &[shown(1, FULL)], false);
    m
}

#[test]
fn easing_starts_at_zero_ends_at_one_and_never_goes_back() {
    assert!(near(ease_out(0.0), 0.0) && near(ease_out(1.0), 1.0));
    assert!(near(ease_out(-3.0), 0.0) && near(ease_out(7.0), 1.0));
    assert!(near(ease_out(0.5), 0.875));
    let steps: Vec<f64> = (0..=100).map(|i| ease_out(f64::from(i) / 100.0)).collect();
    assert!(steps.iter().zip(steps.iter().skip(1)).all(|(a, b)| a < b));
}

#[test]
fn first_layout_is_adopted_without_motion() -> TestResult {
    let t0 = Instant::now();
    let m = resting(t0);
    check(!m.active() && m.pose(1, FULL).is_none(), "it animated")
}

#[test]
fn a_move_goes_from_old_to_new_then_settles_with_one_last_frame() -> TestResult {
    let t0 = Instant::now();
    let mut m = resting(t0);
    let to = [shown(1, LEFT)];
    check(m.observe(t0, 1, &to, false).redraw, "no frame at the start")?;
    let first = m.pose(1, LEFT).ok_or("no pose at the start")?;
    check(
        near(first.w, 200.0) && near(first.alpha, 1.0),
        "wrong start",
    )?;

    check(
        m.observe(t0 + 50 * MS, 1, &to, false).redraw,
        "no middle frame",
    )?;
    let mid = m.pose(1, LEFT).ok_or("no pose in the middle")?;
    check(near(mid.w, 112.5), "not eased at half time")?;

    let _ = m.observe(t0 + 99 * MS, 1, &to, false);
    check(m.active(), "ended early")?;
    check(m.observe(t0 + LEN, 1, &to, false).redraw, "no final frame")?;
    check(m.pose(1, LEFT).is_none() && !m.active(), "not at rest")?;
    for i in 1..5 {
        let step = m.observe(t0 + LEN + i * 16 * MS, 1, &to, false);
        check(!step.redraw, "frames after settling")?;
    }
    Ok(())
}

#[test]
fn retargeting_starts_from_the_pose_on_screen() -> TestResult {
    let t0 = Instant::now();
    let mut m = resting(t0);
    let _ = m.observe(t0, 1, &[shown(1, LEFT)], false);
    let turn = t0 + 50 * MS;
    let _ = m.observe(turn, 1, &[shown(1, FULL)], false);
    let pose = m.pose(1, FULL).ok_or("no pose")?;
    check(near(pose.w, 112.5), "it jumped when retargeted")?;
    let _ = m.observe(turn + 99 * MS, 1, &[shown(1, FULL)], false);
    check(m.active(), "the new motion must run its full length")
}

#[test]
fn a_rectangle_the_timeline_does_not_know_is_drawn_at_rest() -> TestResult {
    let t0 = Instant::now();
    let mut m = resting(t0);
    let _ = m.observe(t0, 1, &[shown(1, LEFT)], false);
    check(m.pose(1, RIGHT).is_none(), "stale animation used")?;
    check(m.pose(9, LEFT).is_none(), "unknown window animated")
}

#[test]
fn a_new_window_fades_and_grows_in_around_its_centre() -> TestResult {
    let t0 = Instant::now();
    let mut m = resting(t0);
    let _ = m.observe(t0, 1, &[shown(1, LEFT), shown(2, RIGHT)], false);
    let pose = m.pose(2, RIGHT).ok_or("no pose")?;
    check(near(pose.alpha, 0.0), "visible at the start")?;
    check(
        near(pose.w, 94.0) && near(pose.x, 103.0),
        "wrong start size",
    )?;
    check(near(pose.y, 3.0), "not centred")
}

#[test]
fn another_tab_is_there_at_once_and_a_tag_switch_still_slides() -> TestResult {
    let start = Instant::now();
    let mut motions = resting(start);
    let tile = rect(0, 100);
    let _ = motions.observe(start, 1, &[shown(1, tile)], false);
    let _ = motions.observe(start + LEN, 1, &[shown(1, tile)], false);
    // Tab 7 is new; then back to 1, then 1 closes and leaves 7 alone in a larger place.
    motions.note_tabs([(1, true), (7, false)].into_iter(), |_| true);
    let _ = motions.observe(start + LEN, 1, &[shown(7, tile)], false);
    check(!motions.active(), "a new tab moves")?;
    motions.note_tabs([(1, false), (7, true)].into_iter(), |_| true);
    let _ = motions.observe(start + LEN, 1, &[shown(1, tile)], false);
    check(!motions.active(), "a tab shown again moves")?;
    motions.note_tabs(std::iter::empty(), |id| id == 7);
    let _ = motions.close(start + LEN, 1, tile, "last frame");
    let wide = rect(0, 200);
    let _ = motions.observe(start + LEN, 1, &[shown(7, wide)], false);
    check(motions.pose(7, wide).is_none(), "the uncovered tab moves")?;
    // To another tag and back, a tab slides like any window.
    motions.note_tabs(std::iter::once((7, false)), |_| true);
    let _ = motions.observe(start + LEN, 2, &[], false);
    let _ = motions.observe(start + LEN, 1, &[shown(7, wide)], false);
    check(motions.pose(7, wide).is_some(), "no slide with its tag")
}

#[test]
fn a_closed_window_fades_out_and_its_snapshot_is_freed_once() -> TestResult {
    let t0 = Instant::now();
    let mut m = resting(t0);
    check(m.close(t0, 1, FULL, "last").is_empty(), "freed at once")?;
    let _ = m.observe(t0, 1, &[], false);
    check(m.leaving().count() == 0, "drawn twice")?;
    let (snap, at, pose) = m.closing().next().ok_or("nothing closing")?;
    check(*snap == "last" && at == FULL, "wrong snapshot")?;
    check(near(pose.alpha, 1.0), "must start fully visible")?;
    check(
        m.observe(t0 + 99 * MS, 1, &[], false).freed.is_empty(),
        "freed early",
    )?;
    let end = m.observe(t0 + LEN, 1, &[], false);
    check(end.freed == ["last"] && end.redraw, "not freed at the end")?;
    let after = m.observe(t0 + LEN + MS, 1, &[], false);
    check(
        after.freed.is_empty() && !after.redraw,
        "work after the end",
    )
}

#[test]
fn closing_windows_are_bounded_and_the_oldest_goes_first() -> TestResult {
    let t0 = Instant::now();
    let mut m = Motions::default();
    let _ = m.configure(Some(LEN));
    let _ = m.observe(t0, 1, &[], false);
    for i in 0..MAX_CLOSING {
        check(m.close(t0, 50, FULL, i).is_empty(), "freed below the limit")?;
    }
    check(m.close(t0, 50, FULL, 99) == [0], "the oldest must be freed")
}

#[test]
fn a_tag_switch_waits_for_the_layout_and_never_shows_nothing() -> TestResult {
    let t0 = Instant::now();
    let mut m = resting(t0);
    // Tag 2 is selected; its window is not ready, so the old one stays, unmoved.
    let _ = m.observe(t0, 2, &[], true);
    let _ = m.observe(t0 + 150 * MS, 2, &[], true);
    let (id, _, pose) = m.leaving().next().ok_or("the old tag vanished")?;
    check(id == 1 && pose == Pose::rest(FULL), "moved while held")?;

    // Ready: the new window slides in from the right while the old one leaves to the left.
    let go = t0 + 150 * MS;
    let _ = m.observe(go, 2, &[shown(2, FULL)], false);
    let start = m.pose(2, FULL).ok_or("no pose")?;
    check(
        near(start.x, TAG_SLIDE_PX) && near(start.alpha, 0.0),
        "start",
    )?;
    let _ = m.observe(go + 50 * MS, 2, &[shown(2, FULL)], false);
    let (_, _, old) = m.leaving().next().ok_or("cut off")?;
    let new = m.pose(2, FULL).ok_or("no pose")?;
    check(old.x < 0.0 && new.x > 0.0, "wrong direction")?;
    check(near(old.alpha + new.alpha, 1.0), "not a crossfade")?;
    let _ = m.observe(go + LEN, 2, &[shown(2, FULL)], false);
    check(!m.active() && m.leaving().count() == 0, "did not settle")
}

#[test]
fn switching_back_midway_continues_from_the_screen_and_mirrors() -> TestResult {
    let t0 = Instant::now();
    let mut m = resting(t0);
    let _ = m.observe(t0, 2, &[shown(2, FULL)], false);
    let turn = t0 + 50 * MS;
    let _ = m.observe(turn, 2, &[shown(2, FULL)], false);
    let (_, _, leaving) = m.leaving().next().ok_or("nothing leaving")?;
    let _ = m.observe(turn, 1, &[shown(1, FULL)], false);
    check(m.pose(1, FULL) == Some(leaving), "window 1 jumped")?;
    let _ = m.observe(turn + 99 * MS, 1, &[shown(1, FULL)], false);
    let (id, _, pose) = m.leaving().next().ok_or("window 2 cut off")?;
    check(
        id == 2 && pose.x > 0.0,
        "going back must leave to the right",
    )
}

#[test]
fn a_window_on_both_tags_stays_put() -> TestResult {
    let t0 = Instant::now();
    let mut m = resting(t0);
    let step = m.observe(t0, 2, &[shown(1, FULL)], false);
    check(
        m.pose(1, FULL).is_none() && !step.redraw,
        "sticky window moved",
    )
}

#[test]
fn turning_off_or_resetting_drops_everything_at_once() -> TestResult {
    let t0 = Instant::now();
    let mut m = resting(t0);
    let _ = m.close(t0, 1, FULL, "a");
    let _ = m.observe(t0, 1, &[shown(2, LEFT)], false);
    check(m.reset() == ["a"] && !m.active(), "reset kept something")?;
    let step = m.observe(t0 + MS, 1, &[shown(2, LEFT)], false);
    check(!step.redraw && !m.active(), "animated after a reset")?;

    let _ = m.close(t0, 2, LEFT, "b");
    check(m.configure(None) == ["b"], "off must free")?;
    check(m.close(t0, 2, LEFT, "c") == ["c"], "off must refuse")?;
    let step = m.observe(t0, 1, &[shown(3, LEFT)], false);
    check(
        !step.redraw && m.pose(3, LEFT).is_none(),
        "off but animated",
    )?;
    let _ = m.configure(Some(Duration::ZERO));
    check(!m.enabled(), "zero length must mean off")
}

#[test]
fn fingers_pull_the_next_workspace_in_and_letting_go_finishes_it() -> TestResult {
    let t0 = Instant::now();
    let mut m = resting(t0);
    let x = |m: &Motions<_>, id, rect| m.pose(id, rect).map(|p| (p.x, p.alpha));
    let out = |m: &Motions<_>| m.leaving().map(|(id, _, p)| (id, p.x)).collect::<Vec<_>>();
    m.pull(-20.0, 200.0, Some(vec![shown(2, LEFT)]));
    check(m.pulled_from() == Some(200.0), "where it is")?;
    check(x(&m, 1, FULL) == Some((-20.0, 1.0)), "it does not follow")?;
    check(out(&m) == [(2, 180.0)], "the other is not beside it")?;
    check(!m.active(), "nothing is timed")?;
    check(
        m.observe(t0, 1, &[shown(1, FULL)], false).redraw,
        "no frame",
    )?;
    check(
        !m.observe(t0, 1, &[shown(1, FULL)], false).redraw,
        "frames while the fingers lie still",
    )?;
    m.pull(-60.0, 200.0, None);
    check(out(&m) == [(2, 140.0)], "its windows are forgotten")?;

    // They let go, and it is the next workspace: on from there, and nothing fades.
    let _ = m.observe(t0, 2, &[shown(2, LEFT)], false);
    check(x(&m, 2, LEFT) == Some((140.0, 1.0)), "it jumps")?;
    check(out(&m) == [(1, -60.0)], "the old one jumps")?;
    let _ = m.observe(t0 + LEN / 2, 2, &[shown(2, LEFT)], false);
    let half = x(&m, 2, LEFT).unwrap_or_default();
    check(half.0 > 0.0 && half.0 < 140.0 && near(half.1, 1.0), "stuck")?;
    let _ = m.observe(t0 + LEN, 2, &[shown(2, LEFT)], false);
    check(!m.active() && m.leaving().next().is_none(), "not at rest")
}

#[test]
fn a_workspace_pulled_halfway_goes_back() -> TestResult {
    let t0 = Instant::now();
    let mut m = resting(t0);
    let both = vec![shown(2, LEFT), shown(1, FULL)];
    m.pull(30.0, -200.0, Some(both));
    check(
        m.pose(1, FULL).is_some_and(|p| near(p.x, 0.0)),
        "a window on both workspaces moves",
    )?;
    m.pull(30.0, -200.0, Some(vec![shown(2, LEFT)]));
    m.let_go(t0);
    let _ = m.observe(t0, 1, &[shown(1, FULL)], false);
    check(
        m.pose(1, FULL).is_some_and(|p| near(p.x, 30.0)),
        "it jumps back",
    )?;
    let end = m.observe(t0 + LEN, 1, &[shown(1, FULL)], false);
    check(end.redraw && !m.active(), "not at rest")?;
    check(m.leaving().next().is_none(), "the other one stays")?;

    m.pull(30.0, -200.0, Some(vec![shown(2, LEFT)]));
    let _ = m.reset();
    check(m.leaving().next().is_none(), "it outlives the lock")?;
    let _ = m.configure(None);
    m.pull(30.0, -200.0, Some(vec![shown(2, LEFT)]));
    check(m.pulled_from().is_none(), "animations are off")
}
