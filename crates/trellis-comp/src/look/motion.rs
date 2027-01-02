//! The timeline of window animations: easing, poses, and which window is moving.
//!
//! [`Motions`] is told, once per compositor tick, which windows are on screen and where the
//! layout puts them ([`Motions::observe`]). It works out what changed since the last tick
//! (a window opened, closed, moved, or the tags switched) and answers how to draw each
//! window *right now* ([`Motions::pose`]). It decides nothing else: layout, focus and input
//! use the final positions from the first moment.
//!
//! Rules it keeps:
//! - The clock is a parameter. All windows in a frame are drawn for the same instant.
//! - Every animation is a single ease-out of fixed length. A change in mid-flight starts a new
//!   one from the pose on screen, so nothing jumps.
//! - Once the last one has ended, [`Motions::observe`] asks for one final frame at the
//!   resting layout and then for none.
//! - The layout is the truth: a window whose rectangle is not the one being animated to is
//!   drawn at rest, never at a stale place.
//! - With a layout transaction pending after a tag switch (`hold`), the windows of the old
//!   tag stay as they are until the new ones are ready, instead of leaving a blank desktop.
//! - While fingers on the touchpad pull the next workspace in ([`Motions::pull`]), nothing is
//!   timed: each window is where they have it. Once they let go, the rest of the way is an
//!   animation like any other, from there.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use trellis_proto::Rect;

/// Size of an opening or closing window at the invisible end of its animation.
const POP_SCALE: f64 = 0.94;
/// How far windows slide during a tag switch, in logical pixels.
const TAG_SLIDE_PX: f64 = 48.0;
/// Most closing windows kept on screen at once; more than that and the oldest vanish.
const MAX_CLOSING: usize = 8;

/// Ease-out cubic over `t` in `0..=1`: quick start, gentle stop. Clamped outside.
#[must_use]
pub fn ease_out(t: f64) -> f64 {
    let left = 1.0 - t.clamp(0.0, 1.0);
    left.mul_add(-left * left, 1.0)
}

/// Where and how strongly a window is drawn. Logical pixels, not rounded.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pose {
    /// Left edge.
    pub x: f64,
    /// Top edge.
    pub y: f64,
    /// Width.
    pub w: f64,
    /// Height.
    pub h: f64,
    /// Opacity (`0..=1`).
    pub alpha: f64,
}

impl Pose {
    /// `rect`, fully visible.
    #[must_use]
    pub fn rest(rect: Rect) -> Self {
        Self {
            x: f64::from(rect.x),
            y: f64::from(rect.y),
            w: f64::from(rect.width),
            h: f64::from(rect.height),
            alpha: 1.0,
        }
    }

    /// Invisible and slightly smaller around the same centre: how windows open from and
    /// close to.
    fn popped(self) -> Self {
        let (w, h) = (self.w * POP_SCALE, self.h * POP_SCALE);
        Self {
            x: (self.w - w).mul_add(0.5, self.x),
            y: (self.h - h).mul_add(0.5, self.y),
            w,
            h,
            alpha: 0.0,
        }
    }

    /// Moved sideways.
    fn beside(self, dx: f64) -> Self {
        Self {
            x: self.x + dx,
            ..self
        }
    }

    /// At the far end of a tag switch from the side `dir`.
    fn slid(self, slide: Slide, dir: f64) -> Self {
        Self {
            alpha: slide.alpha,
            ..self.beside(slide.dir * dir * slide.way)
        }
    }

    fn lerp(self, to: Self, k: f64) -> Self {
        let mix = |a: f64, b: f64| (b - a).mul_add(k, a);
        Self {
            x: mix(self.x, to.x),
            y: mix(self.y, to.y),
            w: mix(self.w, to.w),
            h: mix(self.h, to.h),
            alpha: mix(self.alpha, to.alpha),
        }
    }
}

/// One animation. `start` is `None` while it waits for a layout transaction.
#[derive(Debug, Clone, Copy)]
struct Motion {
    from: Pose,
    to: Pose,
    start: Option<Instant>,
}

impl Motion {
    fn done(&self, now: Instant, duration: Duration) -> bool {
        self.start
            .is_some_and(|start| now.saturating_duration_since(start) >= duration)
    }

    fn pose(&self, now: Instant, duration: Duration) -> Pose {
        let Some(start) = self.start else {
            return self.from;
        };
        if self.done(now, duration) {
            return self.to;
        }
        let elapsed = now.saturating_duration_since(start).as_secs_f64();
        self.from
            .lerp(self.to, ease_out(elapsed / duration.as_secs_f64()))
    }
}

/// How windows go and come in a tag switch.
#[derive(Debug, Clone, Copy)]
struct Slide {
    /// The new ones come from the right (1) or from the left (-1).
    dir: f64,
    /// How far they go, in logical pixels.
    way: f64,
    /// How visible they are at the far end.
    alpha: f64,
}

/// Another workspace that fingers pull in beside this one.
#[derive(Debug)]
struct Pull {
    /// How far to the right everything is now, in logical pixels.
    by: f64,
    /// Where the other workspace is, seen from this one: a screen to the right or left.
    beside: f64,
    /// Its windows, from the back.
    others: Vec<Shown>,
    /// It moved since the last frame.
    moved: bool,
}

impl Pull {
    /// How far window `id` of this workspace is from its place. One that is on both stays.
    fn shift(&self, id: u64) -> f64 {
        if self.others.iter().any(|other| other.id == id) {
            0.0
        } else {
            self.by
        }
    }
}

/// A window that is on screen, as the layout has it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Shown {
    /// Core window id.
    pub id: u64,
    /// Its rectangle, logical pixels.
    pub rect: Rect,
}

#[derive(Debug, Clone, Copy)]
struct Track {
    rect: Rect,
    motion: Option<Motion>,
}

/// A window that is no longer in the visible layout but still fades out from its live buffer.
#[derive(Debug, Clone, Copy)]
struct Leaving {
    id: u64,
    rect: Rect,
    motion: Motion,
}

/// A closed window fading out from a snapshot of its last frame.
#[derive(Debug)]
struct Closing<S> {
    rect: Rect,
    motion: Motion,
    snapshot: S,
}

/// What [`Motions::observe`] wants from its caller.
#[derive(Debug)]
pub struct Step<S> {
    /// Draw a frame: something moves, or has just come to rest.
    pub redraw: bool,
    /// Snapshots no longer drawn, for the caller to free.
    pub freed: Vec<S>,
}

/// All running window animations of one output. `S` is the frontend's snapshot of a closed
/// window. See the module docs.
#[derive(Debug)]
pub struct Motions<S> {
    /// `None`: animations are off.
    duration: Option<Duration>,
    /// Time of the frame being drawn.
    now: Option<Instant>,
    /// Tags at the last observation; `None` until the first one after a [`Self::reset`].
    tags: Option<u16>,
    /// A tag switch waiting for its layout.
    switching: Option<Slide>,
    /// Fingers are moving the workspace.
    pull: Option<Pull>,
    shown: HashMap<u64, Track>,
    leaving: Vec<Leaving>,
    closing: Vec<Closing<S>>,
    /// Windows that wait behind a tab of their group.
    behind_tab: HashSet<u64>,
    /// Windows that are tabs, or were when they were last seen.
    tabs: HashSet<u64>,
}

impl<S> Default for Motions<S> {
    fn default() -> Self {
        Self {
            duration: None,
            now: None,
            tags: None,
            switching: None,
            pull: None,
            shown: HashMap::new(),
            leaving: Vec::new(),
            closing: Vec::new(),
            behind_tab: HashSet::new(),
            tabs: HashSet::new(),
        }
    }
}

impl<S> Motions<S> {
    /// Sets the length of animations; `None` or zero turns them off. Turning them off drops
    /// what is running and returns the snapshots to free.
    pub fn configure(&mut self, duration: Option<Duration>) -> Vec<S> {
        self.duration = duration.filter(|d| !d.is_zero());
        if self.duration.is_none() {
            return self.reset();
        }
        Vec::new()
    }

    /// `true` if animations are on.
    #[must_use]
    pub const fn enabled(&self) -> bool {
        self.duration.is_some()
    }

    /// Drops every animation at once (session lock, blackout, output change). The next
    /// observed layout is adopted as it is, without animating to it.
    pub fn reset(&mut self) -> Vec<S> {
        self.tags = None;
        self.switching = None;
        self.pull = None;
        self.shown.clear();
        self.leaving.clear();
        self.closing.drain(..).map(|c| c.snapshot).collect()
    }

    /// `true` while something moves or waits to move.
    #[must_use]
    pub fn active(&self) -> bool {
        self.shown.values().any(|t| t.motion.is_some())
            || !self.leaving.is_empty()
            || !self.closing.is_empty()
    }

    /// How to draw window `id`, which the layout puts at `rect`. `None`: exactly there.
    #[must_use]
    pub fn pose(&self, id: u64, rect: Rect) -> Option<Pose> {
        let (duration, now) = (self.duration?, self.now?);
        let track = self.shown.get(&id).filter(|t| t.rect == rect)?;
        let moving = track.motion.map(|m| m.pose(now, duration));
        let Some(pull) = &self.pull else {
            return moving;
        };
        let place = moving.unwrap_or_else(|| Pose::rest(rect));
        Some(place.beside(pull.shift(id)))
    }

    /// Moves the windows `by` logical pixels to the right, as fingers do, and with them
    /// `others`: those of the workspace that is `beside` pixels to the right of this one, from the
    /// back. `None`: the same as before. Nothing without animations.
    pub fn pull(&mut self, by: f64, beside: f64, others: Option<Vec<Shown>>) {
        if !self.enabled() {
            return;
        }
        let before = self.pull.take().map(|pull| pull.others);
        self.pull = Some(Pull {
            by,
            beside,
            others: others.or(before).unwrap_or_default(),
            moved: true,
        });
    }

    /// Where the workspace that is being pulled in is, as in [`Self::pull`].
    #[must_use]
    pub fn pulled_from(&self) -> Option<f64> {
        self.pull.as_ref().map(|pull| pull.beside)
    }

    /// The fingers let go: everything goes back to its place from where they had it. Nothing if
    /// the tags have changed meanwhile, which [`Self::observe`] sees first.
    pub fn let_go(&mut self, now: Instant) {
        let (Some(duration), Some(pull)) = (self.duration, self.pull.take()) else {
            return;
        };
        for (id, track) in &mut self.shown {
            let rest = Pose::rest(track.rect);
            let place = track.motion.map_or(rest, |m| m.pose(now, duration));
            track.motion = Some(Motion {
                from: place.beside(pull.shift(*id)),
                to: rest,
                start: Some(now),
            });
        }
        for other in &pull.others {
            if !self.shown.contains_key(&other.id) {
                let away = Pose::rest(other.rect).beside(pull.beside);
                self.leaving.retain(|l| l.id != other.id);
                self.leaving.push(Leaving {
                    id: other.id,
                    rect: other.rect,
                    motion: Motion {
                        from: away.beside(pull.by),
                        to: away,
                        start: Some(now),
                    },
                });
            }
        }
    }

    /// Windows drawn although the layout does not show them, on their way out or pulled in: id, the
    /// rectangle they had, and their pose.
    pub fn leaving(&self) -> impl Iterator<Item = (u64, Rect, Pose)> {
        let clock = self.duration.zip(self.now);
        let leaving = self.leaving.iter().filter_map(move |l| {
            let (duration, now) = clock?;
            Some((l.id, l.rect, l.motion.pose(now, duration)))
        });
        let pulled = self.pull.iter().flat_map(|pull| {
            let by = pull.beside + pull.by;
            let others = pull.others.iter().filter(|o| !self.is_shown(o.id));
            others.map(move |o| (o.id, o.rect, Pose::rest(o.rect).beside(by)))
        });
        leaving.chain(pulled)
    }

    /// Closed windows fading out: their snapshot, the rectangle they had, and their pose.
    pub fn closing(&self) -> impl Iterator<Item = (&S, Rect, Pose)> {
        let clock = self.duration.zip(self.now);
        self.closing.iter().filter_map(move |c| {
            let (duration, now) = clock?;
            Some((&c.snapshot, c.rect, c.motion.pose(now, duration)))
        })
    }

    /// Window `id` is now at `rect`, without moving there: it follows the pointer.
    pub fn follow(&mut self, id: u64, rect: Rect) {
        if let Some(track) = self.shown.get_mut(&id) {
            *track = Track { rect, motion: None };
        }
    }

    /// The tabs there are, each with whether it waits behind another. Another tab in the same
    /// place is not a window that opens: it is simply there, and the one before it is not.
    /// `exists` tells the windows that are still open. Call it before [`Self::observe`].
    pub fn note_tabs(
        &mut self,
        tabs: impl Iterator<Item = (u64, bool)>,
        exists: impl Fn(u64) -> bool,
    ) {
        // One whose group is gone counts until it is seen: it may be the last tab, uncovered.
        self.tabs.retain(|&id| exists(id));
        self.behind_tab.clear();
        for (id, behind) in tabs {
            self.tabs.insert(id);
            if behind {
                self.behind_tab.insert(id);
            }
        }
    }

    /// `true` if window `id` was on screen at the last observation.
    #[must_use]
    pub fn is_shown(&self, id: u64) -> bool {
        self.shown.contains_key(&id)
    }

    /// Fades out a window that closed, from `snapshot`, at the rectangle it had on screen.
    /// Returns snapshots to free: `snapshot` itself when animations are off, or the oldest
    /// one when too many are closing.
    pub fn close(&mut self, now: Instant, id: u64, rect: Rect, snapshot: S) -> Vec<S> {
        let Some(duration) = self.duration else {
            return vec![snapshot];
        };
        let from = self
            .shown
            .remove(&id)
            .filter(|t| t.rect == rect)
            .and_then(|t| t.motion)
            .map_or_else(|| Pose::rest(rect), |m| m.pose(now, duration));
        self.now = Some(self.now.map_or(now, |n| n.max(now)));
        self.closing.push(Closing {
            rect,
            motion: Motion {
                from,
                to: Pose::rest(rect).popped(),
                start: Some(now),
            },
            snapshot,
        });
        let excess = self.closing.len().saturating_sub(MAX_CLOSING);
        self.closing.drain(..excess).map(|c| c.snapshot).collect()
    }

    /// Takes in the layout on screen at `now` and starts, retargets and ends animations.
    ///
    /// `tags` is the output's tag selection and `visible` every window with content on it.
    /// `hold` says a layout transaction is still pending: a tag switch then waits.
    pub fn observe(&mut self, now: Instant, tags: u16, visible: &[Shown], hold: bool) -> Step<S> {
        self.now = Some(now);
        let Some(duration) = self.duration else {
            return Step {
                redraw: false,
                freed: self.reset(),
            };
        };
        let Some(old_tags) = self.tags.replace(tags) else {
            self.shown = visible
                .iter()
                .map(|v| {
                    (
                        v.id,
                        Track {
                            rect: v.rect,
                            motion: None,
                        },
                    )
                })
                .collect();
            return Step {
                redraw: false,
                freed: Vec::new(),
            };
        };
        let mut freed = Vec::new();
        if old_tags != tags {
            // Tag 1 is the lowest bit: a higher lowest tag comes in from the right.
            let forward = tags.trailing_zeros() >= old_tags.trailing_zeros();
            let (way, alpha) = self
                .pulled_from()
                .map_or((TAG_SLIDE_PX, 0.0), |beside| (beside.abs(), 1.0));
            self.let_go(now);
            self.switching = Some(Slide {
                dir: if forward { 1.0 } else { -1.0 },
                way,
                alpha,
            });
            freed.extend(self.closing.drain(..).map(|c| c.snapshot));
        }
        let was_active = self.active()
            || (self.pull.as_mut()).is_some_and(|pull| std::mem::take(&mut pull.moved));
        self.retire_missing(now, duration, visible);
        self.track_visible(now, duration, visible);
        self.tabs.retain(|id| !self.shown.contains_key(id));
        if self.switching.is_some() && !hold {
            self.release(now);
        }
        freed.extend(self.settle(now, duration));
        Step {
            redraw: was_active || self.active() || !freed.is_empty(),
            freed,
        }
    }

    /// Windows that left the visible layout start fading out (a closed one has no surface
    /// left to draw, so the frontend simply finds nothing for it).
    fn retire_missing(&mut self, now: Instant, duration: Duration, visible: &[Shown]) {
        let gone: Vec<u64> = self
            .shown
            .keys()
            .copied()
            .filter(|id| !visible.iter().any(|v| v.id == *id))
            .collect();
        for id in gone {
            let Some(track) = self.shown.remove(&id) else {
                continue;
            };
            if self.switching.is_none() && self.behind_tab.contains(&id) {
                continue;
            }
            let rest = Pose::rest(track.rect);
            let from = track.motion.map_or(rest, |m| m.pose(now, duration));
            let (to, start) = self.switching.map_or_else(
                || (rest.popped(), Some(now)),
                |slide| (rest.slid(slide, -1.0), None),
            );
            self.leaving.retain(|l| l.id != id);
            self.leaving.push(Leaving {
                id,
                rect: track.rect,
                motion: Motion { from, to, start },
            });
        }
    }

    /// Visible windows: new ones open (or slide in with a tag switch), moved ones move.
    fn track_visible(&mut self, now: Instant, duration: Duration, visible: &[Shown]) {
        for v in visible {
            let rest = Pose::rest(v.rect);
            let motion = if let Some(track) = self.shown.get(&v.id) {
                if track.rect == v.rect {
                    continue;
                }
                let from = track
                    .motion
                    .map_or_else(|| Pose::rest(track.rect), |m| m.pose(now, duration));
                Some(Motion {
                    from,
                    to: rest,
                    start: Some(now),
                })
            } else if self.switching.is_none() && self.tabs.contains(&v.id) {
                self.leaving.retain(|l| l.id != v.id);
                None
            } else {
                let returning = self
                    .leaving
                    .iter()
                    .position(|l| l.id == v.id)
                    .map(|i| self.leaving.remove(i).motion.pose(now, duration));
                let (fresh, start) = self.switching.map_or_else(
                    || (rest.popped(), Some(now)),
                    |slide| (rest.slid(slide, 1.0), None),
                );
                Some(Motion {
                    from: returning.unwrap_or(fresh),
                    to: rest,
                    start,
                })
            };
            self.shown.insert(
                v.id,
                Track {
                    rect: v.rect,
                    motion,
                },
            );
        }
    }

    /// The tag switch's layout is ready: everything that waited for it starts together.
    fn release(&mut self, now: Instant) {
        self.switching = None;
        let waiting = self
            .shown
            .values_mut()
            .filter_map(|t| t.motion.as_mut())
            .chain(self.leaving.iter_mut().map(|l| &mut l.motion));
        for motion in waiting {
            motion.start.get_or_insert(now);
        }
    }

    /// Drops finished animations and returns the snapshots they held.
    fn settle(&mut self, now: Instant, duration: Duration) -> Vec<S> {
        for track in self.shown.values_mut() {
            track.motion = track.motion.filter(|m| !m.done(now, duration));
        }
        self.leaving.retain(|l| !l.motion.done(now, duration));
        self.closing
            .extract_if(.., |c| c.motion.done(now, duration))
            .map(|c| c.snapshot)
            .collect()
    }
}

#[cfg(test)]
mod tests;
