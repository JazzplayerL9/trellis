//! A by-hand benchmark of the reference case of the performance plan: a terminal on half of
//! a 3000x2000 screen (1500x1944 pixels of `wl_shm`) that repaints one character cell per
//! frame. Ignored in normal runs; it never touches a GPU or the host session.
//!
//! ```sh
//! TRELLIS_PERF_BENCH_OUT=/path/to/result.txt \
//!     cargo test -p trellis-comp --release --test perf_bench -- --ignored
//! ```
//!
//! The result file gets one line: commits, bytes copied out of the client's pool per commit,
//! and wall time per commit (client request, server copy and reply together).

mod perf_support;

use std::time::Instant;

use perf_support::{Damage, Rig, TestResult, check};
use trellis_proto::TrellisConfig;
use wayland_client::protocol::wl_shm;

const WIDTH: i32 = 1500;
const HEIGHT: i32 = 1944;
const CELL: (i32, i32, i32, i32) = (700, 900, 20, 40);
const COMMITS: u32 = 200;

#[test]
#[ignore = "benchmark: run by hand, see the file's documentation"]
fn one_cell_commits_on_a_half_screen_terminal() -> TestResult {
    let mut rig = Rig::start("bench", TrellisConfig::default(), (3000, 2000), 2)?;
    let win = rig.open("bench-terminal")?;
    let mut pool = rig.pool((WIDTH, HEIGHT), 1, 0, wl_shm::Format::Argb8888)?;
    pool.fill(0, (0, 0, WIDTH, HEIGHT), 0xff20_2020)?;
    rig.ack(&win);
    rig.commit(
        &win,
        Some((&pool, 0)),
        &[Damage::Buffer(0, 0, WIDTH, HEIGHT)],
    )?;
    let _ = rig.server()?.state_mut().perf_stats_mut().take_report();

    let started = Instant::now();
    for i in 0..COMMITS {
        pool.fill(0, CELL, 0xff00_0000 | i)?;
        let (x, y, w, h) = CELL;
        rig.commit(&win, Some((&pool, 0)), &[Damage::Buffer(x, y, w, h)])?;
    }
    let took = started.elapsed();
    let stats = *rig.server()?.state().perf_stats();
    check(
        stats.shm_commits == u64::from(COMMITS),
        format!("{} commits were counted, not {COMMITS}", stats.shm_commits),
    )?;
    let stored = rig.stored("bench-terminal")?;
    check(
        stored.rgba == pool.rgba(0, false)?,
        "the stored frame is wrong",
    )?;

    let line = format!(
        "commits={} bytes_copied_per_commit={} us_per_commit={}\n",
        stats.shm_commits,
        stats.shm_bytes_copied / stats.shm_commits.max(1),
        took.as_micros() / u128::from(COMMITS),
    );
    if let Some(path) = std::env::var_os("TRELLIS_PERF_BENCH_OUT") {
        std::fs::write(path, line)?;
    }
    Ok(())
}

/// What the parts of one pass of the loop cost with six windows open, in nanoseconds.
#[test]
#[ignore = "benchmark: run by hand, see the file's documentation"]
#[allow(clippy::print_stderr, reason = "the result of a run by hand")]
fn what_one_pass_of_the_loop_costs() -> TestResult {
    const ROUNDS: u32 = 2000;
    let mut rig = Rig::start("pass", TrellisConfig::default(), (3000, 2000), 2)?;
    for n in 0..6 {
        let win = rig.open(&format!("window-{n}"))?;
        let (w, h) = rig.configured_size(&win)?;
        let mut pool = rig.pool((w, h), 1, 0, wl_shm::Format::Argb8888)?;
        pool.fill(0, (0, 0, w, h), 0xff20_2020)?;
        rig.ack(&win);
        rig.commit(&win, Some((&pool, 0)), &[Damage::Buffer(0, 0, w, h)])?;
    }
    let mut server = rig.server()?;
    let mut time = |what: &str, run: &mut dyn FnMut(&mut trellis_comp::HeadlessWaylandServer)| {
        let started = Instant::now();
        for _ in 0..ROUNDS {
            run(&mut server);
        }
        eprintln!(
            "{what:28} {:8} ns",
            started.elapsed().as_nanos() / u128::from(ROUNDS)
        );
    };
    time("state for the bar", &mut |s| {
        std::hint::black_box(s.wm_state_for_bar());
    });
    time("the same, unchanged", &mut |s| {
        std::hint::black_box(s.bar_state());
    });
    time("frame callbacks, overdue", &mut |s| {
        let _ = s.send_overdue_frame_callbacks();
    });
    time("frame callbacks, all", &mut |s| {
        let _ = s.send_frame_callbacks();
    });
    time("reading the clients", &mut |s| {
        let _ = s.pump_once();
    });
    Ok(())
}
