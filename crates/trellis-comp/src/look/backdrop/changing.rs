//! Which backdrop shows, and the slow fade from the day's to the night's.
//!
//! The picture on screen is a finished [`Framebuffer`] behind an [`Arc`]: the GPU path uploads
//! it once and keeps its texture until a different one is returned. [`Backdrop::tick`] runs once
//! per pump and does no work of its own: reading, decoding, scaling and blending happen on a
//! thread that lives for one load or one fade, so neither a large photo nor a stalled network
//! mount can hold up the compositor.
//!
//! **The fade** follows [`Daylight::progress`], so it always ends a fixed time after sunrise or
//! sunset. It advances in [`STEPS`] steps, about two a second: each changes a pixel by a level or
//! two, too little to see, and between two steps nothing is drawn. Until the other picture is
//! decoded, the old one stays. A change that is not caught as it happens (at login, after a
//! resume, after the clock was set) swaps the picture at once, and so does one that nobody can
//! see: `settle` is for a locked or dark screen, or animations turned off.
//!
//! Only what is on screen stays in memory: the picture of the other half of the day is dropped
//! when the fade ends, and read again for the next one.
//!
//! **If a file cannot be used**, what is on screen stays (at login: the gradient) and the file is
//! tried again after a minute, then less and less often up to an hour. A home directory or cloud
//! drive that is mounted late therefore only delays the picture.

use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use tracing::{info, warn};
use trellis_proto::config::ThemeConfig;
use trellis_proto::daylight::Daylight;

use super::{OPAQUE_BLACK, expand_home, gradient, load_wallpaper};
use crate::headless_render::Framebuffer;

/// Steps of a whole fade.
const STEPS: u16 = 256;
/// How many of them are taken at a time.
const STRIDE: u16 = 2;
/// Wait before a file that could not be used is tried again; doubles up to [`MAX_RETRY`].
const RETRY: Duration = Duration::from_secs(60);
const MAX_RETRY: Duration = Duration::from_secs(3600);

/// What one half of the day shows.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Source {
    Picture {
        path: String,
        /// The other half's picture, to line this one up with.
        partner: Option<String>,
    },
    Gradient {
        background: String,
        accent: String,
    },
}

impl Source {
    fn new(theme: &ThemeConfig, other: &ThemeConfig) -> Self {
        theme.wallpaper.as_ref().map_or_else(
            || Self::Gradient {
                background: theme.background.clone(),
                accent: theme.accent.clone(),
            },
            |path| Self::Picture {
                path: path.clone(),
                partner: other.wallpaper.clone().filter(|p| p != path),
            },
        )
    }

    fn make(&self, width: u32, height: u32) -> Result<Framebuffer, String> {
        match self {
            Self::Picture { path, partner } => {
                let path = expand_home(path).ok_or("no home directory")?;
                let partner = partner.as_deref().and_then(expand_home);
                load_wallpaper(&path, partner.as_deref(), width, height)
            }
            Self::Gradient { background, accent } => {
                let theme = ThemeConfig {
                    background: background.clone(),
                    accent: accent.clone(),
                    ..ThemeConfig::default()
                };
                Ok(gradient(width, height, &theme))
            }
        }
    }
}

/// Everything the backdrop depends on, except the time.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Plan {
    width: u32,
    height: u32,
    day: Source,
    night: Source,
}

impl Plan {
    fn new(width: u32, height: u32, theme: &ThemeConfig) -> Self {
        let night = theme.at_night();
        Self {
            width,
            height,
            day: Source::new(theme, &night),
            night: Source::new(&night, theme),
        }
    }

    const fn source(&self, night: bool) -> &Source {
        if night { &self.night } else { &self.day }
    }
}

/// What the picture on screen is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Showing {
    /// The finished picture of the night (`true`) or the day.
    Half(bool),
    /// Something else until that is ready: a gradient, the last config's picture, or the
    /// middle of a fade that was broken off.
    Interim,
}

type Loaded = Result<Arc<Framebuffer>, String>;

/// A fade to the night (`true`) or the day.
#[derive(Debug)]
struct Fade {
    night: bool,
    /// Asks the thread for the picture at a step.
    steps: Sender<u16>,
    frames: Receiver<Loaded>,
    /// The step asked for last, and whether its picture is still to come.
    step: u16,
    waiting: bool,
}

#[derive(Debug)]
enum Job {
    /// Making the picture of the night (`true`) or the day.
    Load(bool, Receiver<Loaded>),
    Fade(Fade),
}

#[derive(Debug)]
struct Cache {
    plan: Plan,
    shown: Arc<Framebuffer>,
    showing: Showing,
    job: Option<Job>,
    /// After a failure: when to try again, and how long to wait after the next one.
    retry: Option<(Instant, Duration)>,
}

/// The backdrop of one output.
#[derive(Debug, Default)]
pub struct Backdrop {
    cache: Mutex<Option<Cache>>,
}

impl Backdrop {
    /// The backdrop for an output of `width` x `height` physical pixels under `theme`.
    /// The same [`Arc`] is returned until the picture changes. `light` matters only for the
    /// first picture; after that [`Self::tick`] changes it.
    #[must_use]
    pub fn frame(
        &self,
        width: u32,
        height: u32,
        theme: &ThemeConfig,
        light: Daylight,
    ) -> Arc<Framebuffer> {
        let mut cache = self.cache.lock().unwrap_or_else(PoisonError::into_inner);
        let plan = Plan::new(width, height, theme);
        let (cache, _) = adopt(&mut cache, plan, theme, light.is_night());
        Arc::clone(&cache.shown)
    }

    /// Brings the backdrop up to date with `light`; at once instead of fading if `settle`.
    /// Returns `true` if [`Self::frame`] now returns a new picture, so the caller should
    /// redraw.
    #[must_use]
    pub fn tick(
        &self,
        (width, height): (u32, u32),
        theme: &ThemeConfig,
        light: Daylight,
        settle: bool,
        now: Instant,
    ) -> bool {
        let mut cache = self.cache.lock().unwrap_or_else(PoisonError::into_inner);
        let plan = Plan::new(width, height, theme);
        let (cache, adopted) = adopt(&mut cache, plan, theme, light.is_night());
        let arrived = cache.collect(now);
        let progress = if settle { 1.0 } else { light.progress() };
        cache.advance(light.is_night(), progress, now);
        adopted || arrived
    }

    /// `true` while a picture is being loaded or faded, when [`Self::tick`] should run often.
    #[must_use]
    pub fn is_working(&self) -> bool {
        let cache = self.cache.lock().unwrap_or_else(PoisonError::into_inner);
        cache.as_ref().is_some_and(|c| c.job.is_some())
    }
}

/// Switches to `plan` (made from `theme`) if it is a new one, and says whether that changed the picture.
fn adopt<'c>(
    cache: &'c mut Option<Cache>,
    plan: Plan,
    theme: &ThemeConfig,
    night: bool,
) -> (&'c mut Cache, bool) {
    // A gradient in this theme's colors can be shown at once.
    let interim = |plan: &Plan| {
        let night = night.then(|| theme.at_night());
        let theme = night.as_ref().unwrap_or(theme);
        Arc::new(gradient(plan.width, plan.height, theme))
    };
    let known = cache.as_ref().is_some_and(|have| have.plan == plan);
    let fresh = |old: Option<Cache>| {
        let same_size = |c: &Cache| c.plan.width == plan.width && c.plan.height == plan.height;
        let old = old.filter(same_size);
        let source = plan.source(night);
        let (shown, showing) = match (old, source) {
            // Only the other half of the day changed.
            (Some(old), _)
                if old.showing == Showing::Half(night) && old.plan.source(night) == source =>
            {
                (old.shown, old.showing)
            }
            // Keep a picture until the new one is ready.
            (Some(old), Source::Picture { .. }) => (old.shown, Showing::Interim),
            (_, Source::Gradient { .. }) => (interim(&plan), Showing::Half(night)),
            (None, Source::Picture { .. }) => (interim(&plan), Showing::Interim),
        };
        Cache {
            plan,
            shown,
            showing,
            job: None,
            retry: None,
        }
    };
    if known {
        (cache.get_or_insert_with(|| fresh(None)), false)
    } else {
        let before = cache.as_ref().map(|c| Arc::clone(&c.shown));
        let next = fresh(cache.take());
        let changed = before.is_none_or(|b| !Arc::ptr_eq(&b, &next.shown));
        (cache.insert(next), changed)
    }
}

impl Cache {
    /// Takes in what the thread finished. Returns `true` if the picture changed.
    fn collect(&mut self, now: Instant) -> bool {
        let received = match &self.job {
            None => return false,
            Some(Job::Load(_, frames)) => frames.try_recv(),
            Some(Job::Fade(fade)) => fade.frames.try_recv(),
        };
        let result = match received {
            Err(TryRecvError::Empty) => return false,
            Err(TryRecvError::Disconnected) => Err("the wallpaper thread stopped".to_owned()),
            Ok(result) => result,
        };
        let frame = match result {
            Ok(frame) => frame,
            Err(reason) => {
                let wait = self.retry.map_or(RETRY, |(_, wait)| wait);
                warn!(%reason, retry_secs = wait.as_secs(), "wallpaper not usable for now");
                self.retry = Some((now + wait, (wait * 2).min(MAX_RETRY)));
                self.job = None;
                return false;
            }
        };
        self.shown = frame;
        self.showing = match &mut self.job {
            Some(Job::Fade(fade)) if fade.step < STEPS => {
                fade.waiting = false;
                Showing::Interim
            }
            Some(Job::Fade(Fade { night, .. }) | Job::Load(night, _)) => Showing::Half(*night),
            None => Showing::Interim,
        };
        if let Showing::Half(night) = self.showing {
            info!(night, source = ?self.plan.source(night), "backdrop ready");
            self.job = None;
            self.retry = None;
        }
        true
    }

    /// Starts or continues whatever leads to the picture for `night` at `progress`.
    fn advance(&mut self, night: bool, progress: f32, now: Instant) {
        let Some(Job::Load(target, _) | Job::Fade(Fade { night: target, .. })) = &self.job else {
            self.start(night, progress, now);
            return;
        };
        if *target != night {
            // The clock was set back, or day and night have changed: start over.
            self.job = None;
            self.start(night, progress, now);
        } else if let Some(Job::Fade(fade)) = &mut self.job {
            fade.go_on(progress);
        }
    }

    fn start(&mut self, night: bool, progress: f32, now: Instant) {
        if self.showing == Showing::Half(night) {
            return;
        }
        if self.showing == Showing::Half(!night) && self.plan.day == self.plan.night {
            self.showing = Showing::Half(night);
            return;
        }
        if self.retry.is_some_and(|(at, _)| now < at) {
            return;
        }
        let fades = progress < 1.0 && self.showing == Showing::Half(!night);
        let started = if fades {
            Fade::start(&self.plan, night, Arc::clone(&self.shown), progress).map(Job::Fade)
        } else {
            load(&self.plan, night).map(|frames| Job::Load(night, frames))
        };
        match started {
            Ok(job) => self.job = Some(job),
            Err(err) => {
                warn!(error = %err, "could not start the wallpaper thread");
                self.retry = Some((now + RETRY, RETRY));
            }
        }
    }
}

fn spawn(work: impl FnOnce() + Send + 'static) -> std::io::Result<()> {
    std::thread::Builder::new()
        .name("wallpaper".to_owned())
        .spawn(work)
        .map(drop)
}

fn load(plan: &Plan, night: bool) -> std::io::Result<Receiver<Loaded>> {
    let (done, frames) = channel();
    let (width, height, source) = (plan.width, plan.height, plan.source(night).clone());
    spawn(move || {
        let _ = done.send(source.make(width, height).map(Arc::new));
    })?;
    Ok(frames)
}

/// The step to show at `progress`, `0..=STEPS`.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn step_at(progress: f32) -> u16 {
    (progress.clamp(0.0, 1.0) * f32::from(STEPS)) as u16
}

impl Fade {
    fn start(
        plan: &Plan,
        night: bool,
        from: Arc<Framebuffer>,
        progress: f32,
    ) -> std::io::Result<Self> {
        let (steps, asked) = channel::<u16>();
        let (done, frames) = channel();
        let (width, height, source) = (plan.width, plan.height, plan.source(night).clone());
        spawn(move || {
            let to = match source.make(width, height) {
                Ok(to) => Arc::new(to),
                Err(reason) => {
                    let _ = done.send(Err(reason));
                    return;
                }
            };
            let mut spare = Vec::new();
            while let Ok(step) = asked.recv() {
                let last = step >= STEPS;
                let frame = if last {
                    Arc::clone(&to)
                } else {
                    mixed(&mut spare, &from, &to, step)
                };
                if done.send(Ok(frame)).is_err() || last {
                    return;
                }
            }
        })?;
        let step = step_at(progress);
        // If the thread is already gone, `collect` finds out.
        let _ = steps.send(step);
        Ok(Self {
            night,
            steps,
            frames,
            step,
            waiting: true,
        })
    }

    /// Asks for the picture at `progress` if the last one has come and it is time for the next.
    fn go_on(&mut self, progress: f32) {
        let step = step_at(progress);
        if !self.waiting && (step >= STEPS || step >= self.step.saturating_add(STRIDE)) {
            self.step = step;
            self.waiting = true;
            let _ = self.steps.send(step);
        }
    }
}

/// `from` blended `step` of [`STEPS`] into `to`. Uses a picture in `spare` that nobody shows any
/// more, so a whole fade needs only two or three.
fn mixed(
    spare: &mut Vec<Arc<Framebuffer>>,
    from: &Framebuffer,
    to: &Framebuffer,
    step: u16,
) -> Arc<Framebuffer> {
    let mut out = spare
        .iter_mut()
        .position(|frame| Arc::get_mut(frame).is_some())
        .map_or_else(
            || Arc::new(Framebuffer::new(to.width(), to.height(), OPAQUE_BLACK)),
            |free| spare.swap_remove(free),
        );
    if let Some(fb) = Arc::get_mut(&mut out) {
        blend(fb, from, to, step);
    }
    spare.push(Arc::clone(&out));
    out
}

fn blend(out: &mut Framebuffer, from: &Framebuffer, to: &Framebuffer, step: u16) {
    let (new, old) = (
        u32::from(step.min(STEPS)),
        u32::from(STEPS - step.min(STEPS)),
    );
    let row_bytes = usize::try_from(out.width()).unwrap_or(0) * 4;
    let rows = from
        .as_rgba()
        .chunks_exact(row_bytes.max(4))
        .zip(to.as_rgba().chunks_exact(row_bytes.max(4)));
    let width = out.width();
    for (y, (from, to)) in (0..out.height()).zip(rows) {
        let mixed = out.row_mut(0, y, width).as_flattened_mut();
        for (out, (a, b)) in mixed.iter_mut().zip(from.iter().zip(to)) {
            // At most 255 * 256 + 128, so the shifted value always fits.
            let sum = u32::from(*a) * old + u32::from(*b) * new + 128;
            *out = u8::try_from(sum >> 8).unwrap_or(u8::MAX);
        }
    }
}

#[cfg(test)]
mod tests;
