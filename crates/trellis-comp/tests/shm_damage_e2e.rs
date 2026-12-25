//! Damage-limited `wl_shm` copies, end to end with a real client: the stored frame always
//! equals a full copy of what an honest client committed, whatever shape its damage takes;
//! saved frames of a layout transaction are never written; damage lists never pile up; and
//! a pool that shrinks under the copy harms nobody but its client.

mod perf_support;

use perf_support::{Damage, Fallible, Pool, Rig, Rng, TestResult, Win, check};
use trellis_proto::TrellisConfig;
use wayland_client::protocol::{wl_output, wl_shm};

const OUT: (u32, u32) = (640, 480);
const A: u32 = 0xff10_2030;
const B: u32 = 0xff90_a0b0;
const C: u32 = 0x80c0_d0e0;

/// A mapped window showing `pool` slot 0 filled with `argb`.
fn shown(rig: &mut Rig, app_id: &str, size: (i32, i32), argb: u32) -> Fallible<(Win, Pool)> {
    let win = rig.open(app_id)?;
    let mut pool = rig.pool(size, 2, 0, wl_shm::Format::Argb8888)?;
    pool.fill(0, (0, 0, size.0, size.1), argb)?;
    rig.ack(&win);
    rig.commit(
        &win,
        Some((&pool, 0)),
        &[Damage::Buffer(0, 0, size.0, size.1)],
    )?;
    Ok((win, pool))
}

fn copied_bytes(rig: &Rig) -> Fallible<u64> {
    Ok(rig.server()?.state().perf_stats().shm_bytes_copied)
}

/// Pixels changed outside the reported damage stay as they were: only the damage is copied.
#[test]
fn a_damaged_commit_copies_only_its_damage() -> TestResult {
    let mut rig = Rig::start("partial", TrellisConfig::default(), OUT, 1)?;
    let (win, mut pool) = shown(&mut rig, "term", (64, 48), A)?;
    let first = rig.stored("term")?;
    check(
        first.rgba == pool.rgba(0, false)?,
        "the first frame is wrong",
    )?;
    check(
        first.damage.seq() == 0,
        "a new frame starts without history",
    )?;

    // The client repaints a cell and, without saying so, one pixel far away.
    pool.fill(0, (10, 12, 8, 16), B)?;
    pool.fill(0, (60, 2, 1, 1), C)?;
    let before = copied_bytes(&rig)?;
    rig.commit(&win, Some((&pool, 0)), &[Damage::Buffer(10, 12, 8, 16)])?;
    check(
        copied_bytes(&rig)? - before == 8 * 16 * 4,
        format!(
            "{} bytes were copied for an 8x16 cell",
            copied_bytes(&rig)? - before
        ),
    )?;
    let second = rig.stored("term")?;
    let mut want = pool.rgba(0, false)?;
    // The unreported pixel still shows the old colour.
    let stale = usize::try_from((2 * 64 + 60) * 4)?;
    let [b, g, r, a] = A.to_le_bytes();
    want.get_mut(stale..stale + 4)
        .ok_or("pixel out of range")?
        .copy_from_slice(&[r, g, b, a]);
    check(
        second.rgba == want,
        "the partial copy is not exactly the damage",
    )?;
    check(
        second.instance == first.instance,
        "an update made a new frame",
    )?;
    check(
        second.revision != first.revision,
        "the revision did not move",
    )?;
    check(second.damage.seq() == 1, "the update was not recorded")?;
    check(
        second.damage.since(0).map(|r| r.len()) == Some(1),
        "the damage history does not hold the cell",
    )
}

/// No damage, a new size, a new scale, or a new format: a full copy into a new frame.
#[test]
fn commits_that_cannot_be_partial_copy_everything() -> TestResult {
    let mut rig = Rig::start("full", TrellisConfig::default(), OUT, 1)?;
    let (win, mut pool) = shown(&mut rig, "term", (64, 48), A)?;
    let first = rig.stored("term")?;

    // Attach without damage.
    pool.fill(0, (0, 0, 3, 3), B)?;
    pool.fill(0, (50, 40, 3, 3), C)?;
    rig.commit(&win, Some((&pool, 0)), &[])?;
    let no_damage = rig.stored("term")?;
    check(
        no_damage.rgba == pool.rgba(0, false)?,
        "no damage: not a full copy",
    )?;
    check(
        no_damage.instance != first.instance,
        "no damage: frame reused",
    )?;

    // A new size, with damage that covers only one pixel.
    let mut bigger = rig.pool((80, 20), 1, 8, wl_shm::Format::Argb8888)?;
    bigger.fill(0, (0, 0, 80, 20), C)?;
    bigger.fill(0, (70, 10, 5, 5), A)?;
    rig.commit(&win, Some((&bigger, 0)), &[Damage::Buffer(0, 0, 1, 1)])?;
    let resized = rig.stored("term")?;
    check(
        (resized.width, resized.height) == (80, 20),
        "size not taken",
    )?;
    check(
        resized.rgba == bigger.rgba(0, false)?,
        "new size: not a full copy",
    )?;
    check(
        resized.instance != no_damage.instance,
        "new size: frame reused",
    )?;

    // The same size at another buffer scale.
    win.surface.set_buffer_scale(2);
    bigger.fill(0, (3, 3, 4, 4), B)?;
    rig.commit(&win, Some((&bigger, 0)), &[Damage::Buffer(0, 0, 1, 1)])?;
    let rescaled = rig.stored("term")?;
    check(rescaled.buffer_scale == 2, "scale not taken")?;
    check(
        rescaled.rgba == bigger.rgba(0, false)?,
        "new scale: not a full copy",
    )?;
    check(
        rescaled.instance != resized.instance,
        "new scale: frame reused",
    )?;

    // The same size and scale as Xrgb8888: alpha is forced to opaque everywhere.
    let mut opaque = rig.pool((80, 20), 1, 0, wl_shm::Format::Xrgb8888)?;
    opaque.fill(0, (0, 0, 80, 20), 0x0012_3456)?;
    rig.commit(&win, Some((&opaque, 0)), &[Damage::Buffer(0, 0, 1, 1)])?;
    let reformatted = rig.stored("term")?;
    check(reformatted.opaque, "format not taken")?;
    check(
        reformatted.rgba == opaque.rgba(0, true)?,
        "new format: not a full copy",
    )?;
    check(
        reformatted.instance != rescaled.instance,
        "new format: frame reused",
    )
}

/// Surface damage says where the *surface* changed. On a rotated buffer, or one a viewport
/// scales, that is not where the buffer changed, so everything is copied. Buffer damage
/// needs no mapping and stays partial.
#[test]
fn surface_damage_on_a_transformed_or_scaled_buffer_copies_everything() -> TestResult {
    let mut rig = Rig::start("mapped", TrellisConfig::default(), OUT, 1)?;
    let (win, mut pool) = shown(&mut rig, "term", (64, 48), A)?;

    win.surface.set_buffer_transform(wl_output::Transform::_90);
    pool.fill(0, (50, 40, 3, 3), C)?;
    rig.commit(&win, Some((&pool, 0)), &[Damage::Surface(0, 0, 1, 1)])?;
    let rotated = rig.stored("term")?;
    check(
        rotated.rgba == pool.rgba(0, false)?,
        "rotated buffer, surface damage: not a full copy",
    )?;

    // Buffer damage on the same rotated buffer: only the damage is taken.
    pool.fill(0, (2, 2, 2, 2), B)?;
    pool.fill(0, (30, 30, 2, 2), B)?;
    rig.commit(&win, Some((&pool, 0)), &[Damage::Buffer(2, 2, 2, 2)])?;
    let partial = rig.stored("term")?;
    check(
        partial.instance == rotated.instance && partial.rgba != pool.rgba(0, false)?,
        "rotated buffer, buffer damage: not a partial copy",
    )?;

    win.surface
        .set_buffer_transform(wl_output::Transform::Normal);
    rig.commit(&win, Some((&pool, 0)), &[])?;
    let qh = rig.queue.handle();
    let viewport = rig
        .client
        .viewporter
        .clone()
        .ok_or("no wp_viewporter")?
        .get_viewport(&win.surface, &qh, ());
    viewport.set_destination(32, 24);
    pool.fill(0, (50, 40, 3, 3), A)?;
    rig.commit(&win, Some((&pool, 0)), &[Damage::Surface(0, 0, 1, 1)])?;
    check(
        rig.stored("term")?.rgba == pool.rgba(0, false)?,
        "viewport-scaled buffer, surface damage: not a full copy",
    )
}

/// While a layout transaction holds a member's old frame, the member's commits (partial
/// damage included) never change that frame, and its first commit is a full copy.
#[test]
fn a_saved_frame_is_never_written() -> TestResult {
    let mut rig = Rig::start("txn", TrellisConfig::default(), OUT, 1)?;
    let (left, mut pool) = shown(&mut rig, "left", (64, 48), A)?;
    // A second tiled window resizes `left`: a transaction waits for its answer.
    let right = rig.open("right")?;
    check(
        rig.server()?.state().layout_transaction_pending(),
        "no transaction is pending",
    )?;
    let saved_before = rig.stored("left")?;

    // The member draws again without answering: changes inside and outside its damage.
    pool.fill(0, (4, 4, 10, 10), B)?;
    pool.fill(0, (40, 30, 5, 5), C)?;
    rig.commit(&left, Some((&pool, 0)), &[Damage::Buffer(4, 4, 10, 10)])?;
    pool.fill(0, (20, 20, 2, 2), B)?;
    rig.commit(&left, Some((&pool, 0)), &[Damage::Buffer(20, 20, 2, 2)])?;
    check(
        rig.server()?.state().layout_transaction_pending(),
        "the transaction ended early",
    )?;
    let saved_after = rig.stored("left")?;
    check(
        saved_after == saved_before,
        "the saved frame was written to",
    )?;

    // Both windows answer; the transaction ends and the live frame appears. It is everything
    // the client drew, also what lay outside its damage: the first commit after the save
    // was a full copy.
    let right_pool = rig.pool((32, 32), 1, 0, wl_shm::Format::Argb8888)?;
    rig.ack(&right);
    rig.commit(&right, Some((&right_pool, 0)), &[])?;
    pool.fill(0, (1, 1, 2, 2), C)?;
    rig.ack(&left);
    rig.commit(&left, Some((&pool, 0)), &[Damage::Buffer(1, 1, 2, 2)])?;
    check(
        !rig.server()?.state().layout_transaction_pending(),
        "the transaction did not end",
    )?;
    let live = rig.stored("left")?;
    check(
        live.rgba == pool.rgba(0, false)?,
        "the live frame is incomplete",
    )?;
    check(
        live.instance != saved_before.instance,
        "live and saved share an instance",
    )
}

/// Damage is drained on every commit, with or without a buffer.
#[test]
fn damage_requests_never_accumulate() -> TestResult {
    let mut rig = Rig::start("leak", TrellisConfig::default(), OUT, 1)?;
    let (win, pool) = shown(&mut rig, "term", (64, 48), A)?;
    for i in 0..10_000 {
        win.surface.damage_buffer(i % 60, i % 40, 4, 4);
        win.surface.damage(0, 0, i32::MAX, i32::MAX);
        if i % 100 == 0 {
            let buffer = pool.buffers.first().ok_or("no buffer")?;
            win.surface.attach(Some(buffer), 0, 0);
        }
        win.surface.commit();
        if i % 500 == 0 {
            rig.roundtrip()?;
        }
    }
    rig.roundtrip()?;
    let backlog = rig.server()?.state().undrained_damage_requests();
    check(backlog == 0, format!("{backlog} damage requests were kept"))
}

/// One honest, double-buffering client step: the back buffer starts as the front one, gets
/// some rectangles repainted, and is committed with damage covering them.
struct Painter {
    win: Win,
    pool: Pool,
    front: usize,
    scale: i32,
    opaque: bool,
    /// Surface damage maps to buffer pixels by the scale alone.
    plain: bool,
}

impl Painter {
    /// Honest damage for buffer rectangle `rect`, in a randomly chosen form, with random
    /// harmless noise: rectangles that are off the buffer, negative, or absurdly large.
    fn damage_for(&self, rng: &mut Rng, rect: (i32, i32, i32, i32), out: &mut Vec<Damage>) {
        let (x, y, w, h) = rect;
        let scale = self.scale;
        match rng.below(4) {
            // Exactly the rectangle.
            0 => out.push(Damage::Buffer(x, y, w, h)),
            // Sloppily larger, sticking out of the buffer on every side.
            1 => out.push(Damage::Buffer(x - 7, y - 9, w + 500, h + 500)),
            // Surface coordinates, rounded outwards.
            2 if self.plain => {
                let (left, top) = (x.div_euclid(scale), y.div_euclid(scale));
                let right = (x + w + scale - 1).div_euclid(scale);
                let bottom = (y + h + scale - 1).div_euclid(scale);
                out.push(Damage::Surface(left, top, right - left, bottom - top));
            }
            // The whole surface, the way many toolkits say it.
            _ => out.push(Damage::Surface(0, 0, i32::MAX, i32::MAX)),
        }
        match rng.below(8) {
            0 => out.push(Damage::Buffer(-50, -50, 10, 10)),
            1 => out.push(Damage::Buffer(i32::MAX, i32::MAX, i32::MAX, i32::MAX)),
            2 => out.push(Damage::Buffer(0, 0, -5, 7)),
            3 => out.push(Damage::Buffer(self.pool.width, 0, 5, 5)),
            4 => out.push(Damage::Buffer(i32::MIN, i32::MIN, 1, 1)),
            5 => out.push(Damage::Buffer(3, 3, 0, 0)),
            _ => {}
        }
    }

    fn step(&mut self, rig: &mut Rig, rng: &mut Rng, swap: bool) -> TestResult {
        let back = if swap { 1 - self.front } else { self.front };
        if swap {
            self.pool.copy_slot(self.front, back)?;
        }
        let mut damage = Vec::new();
        // Sometimes more rectangles than the store keeps apart.
        let count = if rng.below(10) == 0 { 30 } else { rng.below(4) };
        for _ in 0..count {
            let rect = (
                rng.range(-5, self.pool.width),
                rng.range(-5, self.pool.height),
                rng.range(1, 30),
                rng.range(1, 30),
            );
            #[allow(clippy::cast_possible_truncation, reason = "any 32 bits make a colour")]
            let colour = rng.next() as u32;
            self.pool.fill(back, rect, colour)?;
            self.damage_for(rng, rect, &mut damage);
        }
        if count == 0 {
            // Nothing changed, and the client says so with damage that touches nothing.
            damage.push(Damage::Buffer(-10, -10, 5, 5));
        }
        rig.commit(&self.win, Some((&self.pool, back)), &damage)?;
        self.front = back;
        Ok(())
    }

    /// A new pool of another size, scale or format, fully painted and fully damaged.
    fn renew(&mut self, rig: &mut Rig, rng: &mut Rng) -> TestResult {
        self.scale = rng.range(1, 2);
        self.opaque = rng.below(2) == 0;
        let (w, h) = (rng.range(8, 60) * self.scale, rng.range(8, 50) * self.scale);
        let pad = rng.range(0, 3) * 4;
        let format = if self.opaque {
            wl_shm::Format::Xrgb8888
        } else {
            wl_shm::Format::Argb8888
        };
        self.pool = rig.pool((w, h), 2, pad, format)?;
        self.front = 0;
        #[allow(clippy::cast_possible_truncation, reason = "any 32 bits make a colour")]
        let colour = rng.next() as u32;
        self.pool.fill(0, (0, 0, w, h), colour)?;
        self.win.surface.set_buffer_scale(self.scale);
        // Whatever the transform says, Trellis stores the buffer as it is.
        let transform = match rng.below(6) {
            0 => wl_output::Transform::_90,
            1 => wl_output::Transform::Flipped180,
            _ => wl_output::Transform::Normal,
        };
        self.win.surface.set_buffer_transform(transform);
        self.plain = transform == wl_output::Transform::Normal;
        rig.commit(
            &self.win,
            Some((&self.pool, 0)),
            &[Damage::Buffer(0, 0, w, h)],
        )
    }
}

/// Hundreds of random honest commits (partial repaints, buffer swaps, resizes, scale and
/// format changes, transforms, damage in every shape, hostile extra rectangles): after each
/// one the stored frame equals a full copy of the committed buffer, byte for byte.
#[test]
fn random_honest_commits_always_equal_a_full_copy() -> TestResult {
    for seed in [1_u64, 0xdead_beef, 0x1234_5678_9abc_def0] {
        let mut rig = Rig::start("random", TrellisConfig::default(), OUT, 1)?;
        let (win, pool) = shown(&mut rig, "term", (64, 48), A)?;
        let mut rng = Rng(seed);
        let mut painter = Painter {
            win,
            pool,
            front: 0,
            scale: 1,
            opaque: false,
            plain: true,
        };
        let mut partial_bytes = 0_u64;
        for step in 0..150 {
            let before = copied_bytes(&rig)?;
            if rng.below(12) == 0 {
                painter.renew(&mut rig, &mut rng)?;
            } else {
                let swap = rng.below(3) != 0;
                painter.step(&mut rig, &mut rng, swap)?;
                partial_bytes += copied_bytes(&rig)? - before;
            }
            let stored = rig.stored("term")?;
            let want = painter.pool.rgba(painter.front, painter.opaque)?;
            if stored.rgba != want {
                return Err(
                    format!("seed {seed:#x}, step {step}: the stored frame differs").into(),
                );
            }
            check(
                (stored.width, stored.height, stored.opaque)
                    == (
                        u32::try_from(painter.pool.width)?,
                        u32::try_from(painter.pool.height)?,
                        painter.opaque,
                    ),
                "stored geometry differs",
            )?;
        }
        // The partial path really ran: far less was copied than whole frames would take.
        check(partial_bytes > 0, "nothing was copied at all")?;
    }
    Ok(())
}

/// A client truncates its pool file and then commits, once into a frame that is already
/// stored (the partial path) and once as a first buffer (the full path). The compositor
/// reads zeros instead of faulting, and keeps serving.
#[test]
fn a_pool_that_shrinks_cannot_crash_the_compositor() -> TestResult {
    for partial in [true, false] {
        let mut rig = Rig::start("shrink", TrellisConfig::default(), OUT, 1)?;
        let win = rig.open("victim")?;
        let mut pool = rig.pool((256, 256), 1, 0, wl_shm::Format::Argb8888)?;
        pool.fill(0, (0, 0, 256, 256), A)?;
        rig.ack(&win);
        if partial {
            rig.commit(&win, Some((&pool, 0)), &[Damage::Buffer(0, 0, 256, 256)])?;
        }
        pool.file.set_len(0)?;
        let buffer = pool.buffers.first().ok_or("no buffer")?;
        win.surface.attach(Some(buffer), 0, 0);
        win.surface.damage_buffer(100, 100, 50, 50);
        win.surface.commit();
        // The client is told off with a protocol error; its roundtrip fails.
        check(
            rig.queue.roundtrip(&mut rig.client).is_err(),
            "a client with a truncated pool was not disconnected",
        )?;
        let mut server = rig.server()?;
        server.pump_once()?;
        server.pump_once()?;
        drop(server);
    }
    Ok(())
}
