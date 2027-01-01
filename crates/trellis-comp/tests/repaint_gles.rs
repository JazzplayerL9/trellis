//! Painting only what changed shows exactly what painting everything shows.
//!
//! A screen with three buffers that take turns, as on real hardware, drawn on Mesa's software
//! rasterizer (never a real GPU, no display). After every step the buffer painted in places is
//! compared with the same picture painted whole. Skipped (with a message) where there is no
//! software device.
#![cfg(any(feature = "nested", feature = "drm-libseat"))]

mod egl_support;
mod perf_support;

use egl_support::software_renderer;
use perf_support::{Damage, Fallible, Pool, Rig, Rng, TestResult, Win, check};
use smithay::backend::allocator::Fourcc;
use smithay::backend::renderer::gles::{GlesRenderer, GlesTexture};
use smithay::backend::renderer::{Bind as _, ExportMem as _, Offscreen as _};
use smithay::utils::{Physical, Rectangle, Size, Transform};
use trellis_comp::HeadlessWaylandState;
use trellis_comp::actions::{KeyModifiers, KeySymbol};
use trellis_comp::gles_composite::repaint::{Repaint, Shown, ShownCursor, Surroundings};
use trellis_comp::gles_composite::{ShmTextureCache, composite_scene_gles, upload_base_texture};
use trellis_comp::wayland_headless::{BaseFrame, SceneNode};
use trellis_proto::config::RgbaColor;
use trellis_proto::{AiStatusState, PrivacyState, Rect, TrellisConfig};
use wayland_client::protocol::wl_shm;

const OUT: (u32, u32) = (480, 360);
const OUTPUT: Rect = Rect {
    x: 0,
    y: 0,
    width: OUT.0,
    height: OUT.1,
};
const RED: RgbaColor = RgbaColor {
    r: 200,
    g: 30,
    b: 30,
    a: 255,
};

#[allow(clippy::print_stderr, reason = "a skipped test must say so")]
fn eprintln_skip() {
    eprintln!("skipped: no software EGL device on this machine");
}

fn size() -> Fallible<Size<i32, Physical>> {
    Ok(Size::from((i32::try_from(OUT.0)?, i32::try_from(OUT.1)?)))
}

/// What one step painted.
#[derive(Debug)]
struct Step {
    changes: Vec<Rect>,
    painted: u64,
}

impl Step {
    fn whole(&self) -> bool {
        self.changes == [OUTPUT]
    }
}

/// An output with three buffers in turn.
struct Screen {
    renderer: GlesRenderer,
    cache: ShmTextureCache,
    /// The buffers, and the number of the frame each holds.
    buffers: Vec<(GlesTexture, Option<u64>)>,
    frame: u64,
    base: Option<(BaseFrame, GlesTexture)>,
    base_version: u64,
    repaint: Repaint,
}

impl Screen {
    fn new(mut renderer: GlesRenderer) -> Fallible<Self> {
        let size = size()?;
        let mut buffers = Vec::new();
        for _ in 0..3 {
            let texture: GlesTexture =
                renderer.create_buffer(Fourcc::Abgr8888, Size::from((size.w, size.h)))?;
            buffers.push((texture, None));
        }
        Ok(Self {
            renderer,
            cache: ShmTextureCache::new(),
            buffers,
            frame: 0,
            base: None,
            base_version: 0,
            repaint: Repaint::default(),
        })
    }

    /// Paints `places` of `target` and returns its pixels.
    fn paint(
        &mut self,
        target: &mut GlesTexture,
        state: &HeadlessWaylandState,
        scene: &[SceneNode<'_>],
        places: &[Rect],
        framed: bool,
    ) -> Fallible<Vec<u8>> {
        let size = size()?;
        let base = self.base.as_ref().map(|(_, texture)| texture);
        let mut bound = self.renderer.bind(target)?;
        composite_scene_gles(
            &mut self.renderer,
            &mut bound,
            size,
            Transform::Normal,
            base,
            &mut self.cache,
            state,
            scene,
            places,
            framed,
            (3, RED),
            true,
        )?
        .wait()
        .map_err(|err| format!("{err:?}"))?;
        let region = Rectangle::from_size(Size::from((size.w, size.h)));
        let mapping = self
            .renderer
            .copy_framebuffer(&bound, region, Fourcc::Abgr8888)?;
        drop(bound);
        Ok(self.renderer.map_texture(&mapping)?.to_vec())
    }

    /// The next frame, as the real output makes it; compared with one painted whole.
    fn step(&mut self, rig: &Rig, framed: bool, what: &str) -> Fallible<Step> {
        let server = rig.server()?;
        let state = server.state();
        let wanted = state.base_frame(PrivacyState::default(), AiStatusState::default());
        if self.base.as_ref().is_none_or(|(shown, _)| *shown != wanted) {
            let texture = upload_base_texture(&mut self.renderer, &wanted.render())?;
            self.base = Some((wanted, texture));
            self.base_version += 1;
        }
        let scene = state.scene();
        let next = Shown::new(
            &scene,
            Surroundings {
                output: OUTPUT,
                locked: state.is_session_locked(),
                base: self.base_version,
                ring: framed.then_some((3, RED)),
                cursor: Some(ShownCursor {
                    shape: state.cursor_shape(),
                    rect: state.cursor_rect(),
                }),
            },
        );
        let changes = self.repaint.changes(&next, &scene);
        let at = usize::try_from(self.frame % 3)?;
        // No frame: what is on screen must be right as it is.
        let skipped = changes.is_empty();
        let at = if skipped { (at + 2) % 3 } else { at };
        let (mut buffer, holds) = self.buffers.get(at).cloned().ok_or("no buffer")?;
        let age = holds.map_or(0, |then| self.frame - then);
        let places = if skipped {
            Vec::new()
        } else {
            self.repaint
                .places(&changes, u8::try_from(age).unwrap_or(0), OUTPUT)
        };
        let got = self.paint(&mut buffer, state, &scene, &places, framed)?;
        let mut fresh: GlesTexture = self
            .renderer
            .create_buffer(Fourcc::Abgr8888, Size::from((size()?.w, size()?.h)))?;
        let want = self.paint(&mut fresh, state, &scene, &[OUTPUT], framed)?;
        same(&got, &want).map_err(|err| format!("{what}: {err}; painted {places:?}"))?;
        if !skipped {
            if let Some(slot) = self.buffers.get_mut(at) {
                slot.1 = Some(self.frame);
            }
            self.frame += 1;
            self.repaint.shown(next, changes.clone());
        }
        drop(server);
        Ok(Step {
            changes,
            painted: places
                .iter()
                .map(|p| u64::from(p.width) * u64::from(p.height))
                .sum(),
        })
    }
}

/// Both pictures are equal; a shader may round a blended edge the other way, by one step.
fn same(got: &[u8], want: &[u8]) -> Result<(), String> {
    let wrong = got
        .iter()
        .zip(want)
        .enumerate()
        .filter(|(_, (a, b))| a.abs_diff(**b) > 1)
        .map(|(at, _)| at / 4)
        .collect::<Vec<_>>();
    let width = usize::try_from(OUT.0).map_err(|err| err.to_string())?;
    wrong.first().map_or(Ok(()), |at| {
        Err(format!(
            "{} samples differ, first at ({}, {})",
            wrong.len(),
            at % width,
            at / width
        ))
    })
}

/// The theme as shipped, without the built-in bar: that is part of the base picture, and
/// another base picture repaints everything.
fn config(animated: bool) -> TrellisConfig {
    let mut config = TrellisConfig::default();
    config.theme.animations = animated;
    config.bar.enabled = false;
    config
}

/// A window with a buffer of its size in one translucent colour.
fn shown(rig: &mut Rig, app_id: &str, argb: u32) -> Fallible<(Win, Pool)> {
    let win = rig.open(app_id)?;
    let (w, h) = rig.configured_size(&win)?;
    let mut pool = rig.pool((w, h), 1, 0, wl_shm::Format::Argb8888)?;
    pool.fill(0, (0, 0, w, h), argb)?;
    rig.ack(&win);
    rig.commit(&win, Some((&pool, 0)), &[Damage::Buffer(0, 0, w, h)])?;
    Ok((win, pool))
}

#[test]
fn one_changed_cell_paints_one_cell_and_nothing_makes_no_frame() -> TestResult {
    let Some(renderer) = software_renderer()? else {
        eprintln_skip();
        return Ok(());
    };
    let mut rig = Rig::start("repaint-cell", config(false), OUT, 1)?;
    let (win, mut pool) = shown(&mut rig, "term", 0xb020_2020)?;
    let mut screen = Screen::new(renderer)?;
    let first = screen.step(&rig, false, "the first frame")?;
    check(first.whole(), format!("{first:?}"))?;
    let nothing = screen.step(&rig, false, "nothing new")?;
    check(nothing.changes.is_empty(), format!("{nothing:?}"))?;
    for n in 0..8 {
        let cell = (20 + n * 9, 30, 8, 12);
        pool.fill(0, cell, 0xff00_ff00)?;
        let (x, y, w, h) = cell;
        rig.commit(&win, Some((&pool, 0)), &[Damage::Buffer(x, y, w, h)])?;
        let step = screen.step(&rig, false, "a cell")?;
        let [place] = step.changes.as_slice() else {
            return Err(format!("{step:?}").into());
        };
        check((place.width, place.height) == (8, 12), format!("{step:?}"))?;
        // At most three cells in a row: this one and what the buffer missed.
        // The other two buffers have never been painted, so they get everything once.
        check(
            n < 2 || step.painted <= 3 * 8 * 12 + 2 * 12,
            format!("{step:?}"),
        )?;
    }
    Ok(())
}

#[test]
fn a_moved_pointer_paints_two_small_places() -> TestResult {
    let Some(renderer) = software_renderer()? else {
        eprintln_skip();
        return Ok(());
    };
    let mut rig = Rig::start("repaint-pointer", config(false), OUT, 2)?;
    let _kept = shown(&mut rig, "term", 0xb020_2020)?;
    let mut screen = Screen::new(renderer)?;
    let _whole = screen.step(&rig, false, "the first frame")?;
    for (n, (x, y)) in [
        (20.0, 30.0),
        (90.0, 80.0),
        (92.0, 81.0),
        (200.0, 10.0),
        (40.0, 120.0),
    ]
    .into_iter()
    .enumerate()
    {
        rig.server()?.state_mut().handle_pointer_absolute(x, y);
        rig.roundtrip()?;
        let step = screen.step(&rig, false, "the pointer")?;
        check(!step.changes.is_empty(), "the pointer did not move")?;
        check(n < 2 || step.painted < 480 * 360 / 8, format!("{step:?}"))?;
    }
    Ok(())
}

/// Every window takes the size it was last asked for, as real programs do.
fn answer(rig: &mut Rig, windows: &mut [(Win, Pool)], argb: u32) -> TestResult {
    rig.roundtrip()?;
    for (win, pool) in windows {
        let Ok((w, h)) = rig.configured_size(win) else {
            continue;
        };
        *pool = rig.pool((w, h), 1, 0, wl_shm::Format::Argb8888)?;
        pool.fill(0, (0, 0, w, h), argb)?;
        rig.ack(win);
        rig.commit(win, Some((pool, 0)), &[Damage::Buffer(0, 0, w, h)])?;
    }
    Ok(())
}

/// Windows that come, go, change places, get focus and repaint at random, with a privacy frame
/// now and then, still and animated, at two scales.
#[test]
fn random_steps_show_the_same_as_whole_frames() -> TestResult {
    for (animated, scale) in [(false, 1), (true, 1), (false, 2)] {
        let Some(renderer) = software_renderer()? else {
            eprintln_skip();
            return Ok(());
        };
        let name = format!("repaint-random-{animated}-{scale}");
        let mut rig = Rig::start(&name, config(animated), OUT, scale)?;
        let mut screen = Screen::new(renderer)?;
        let mut rng = Rng(0x1234_5678 + u64::from(scale));
        let mut windows: Vec<(Win, Pool)> = Vec::new();
        let mut partial = 0;
        for n in 0..600 {
            // How many frames are partial depends on when the windows answer.
            if n >= 120 && partial > 40 {
                break;
            }
            let what = rng.below(10);
            match what {
                _ if windows.len() < 2 => {
                    windows.push(shown(&mut rig, &format!("w{n}"), 0xa040_3020 + n)?);
                }
                0 if windows.len() > 2 => {
                    let (win, _) = windows.swap_remove(0);
                    win.toplevel.destroy();
                    win.xdg.destroy();
                    win.surface.destroy();
                    rig.roundtrip()?;
                }
                1 if windows.len() < 4 => {
                    windows.push(shown(&mut rig, &format!("w{n}"), 0xa040_3020 + n)?);
                }
                2 => {
                    let next = rng.below(2) == 0;
                    let key = if next {
                        KeySymbol::Letter('j')
                    } else {
                        KeySymbol::Return
                    };
                    rig.server()?.simulate_key(KeyModifiers::SUPER, key)?;
                    rig.roundtrip()?;
                }
                3 => {
                    let (x, y) = (
                        rng.range(0, 480 / scale_i(scale)),
                        rng.range(0, 300 / scale_i(scale)),
                    );
                    rig.server()?
                        .state_mut()
                        .handle_pointer_absolute(f64::from(x), f64::from(y));
                }
                _ => {
                    let pick = rng.below(u32::try_from(windows.len())?);
                    if let Some((win, pool)) = windows.get_mut(usize::try_from(pick)?) {
                        let cell = (
                            rng.range(0, 60),
                            rng.range(0, 60),
                            rng.range(1, 40),
                            rng.range(1, 30),
                        );
                        pool.fill(0, cell, 0xc000_0000 | rng.below(0x00ff_ffff))?;
                        let (x, y, w, h) = cell;
                        rig.commit(win, Some((pool, 0)), &[Damage::Buffer(x, y, w, h)])?;
                    }
                }
            }
            if rng.below(3) > 0 {
                answer(&mut rig, &mut windows, 0xa020_4060 + n)?;
            }
            let framed = n % 40 > 35;
            let step = screen.step(&rig, framed, &format!("{name}, step {n} ({what})"))?;
            partial += u32::from(!step.whole() && !step.changes.is_empty());
        }
        check(
            partial > 40,
            format!("{name}: only {partial} partial frames"),
        )?;
    }
    Ok(())
}

fn scale_i(scale: u32) -> i32 {
    i32::try_from(scale).unwrap_or(1)
}
