//! The night light on real screens: each output's gamma table, or a last drawing pass where
//! there is none.
//!
//! Why the gamma table, when it is set again and what is reset at logout is argued in
//! [`crate::night_light`]. This is the part that talks to the kernel:
//!
//! - [`DrmRuntime::apply_night_light`] runs on every tick and does nothing unless an output
//!   shows another temperature than wanted: then one `DRM_IOCTL_MODE_SETGAMMA` per output,
//!   and no frame.
//! - [`DrmRuntime::night_light_lost`] makes every output be set again (the session came back
//!   from another VT, the machine woke, the displays were powered on).
//! - [`DrmRuntime::reset_night_light`] sets every output back to neutral (logout).
//! - An output whose CRTC has no gamma table, or refuses it [`MAX_FAILURES`] times, a second
//!   apart,
//!   is drawn warm instead ([`OutputNight::render`]): the frame goes to a texture first and
//!   from there to the screen ([`TintPass`]). Only frames for the screen take
//!   that way; captures are rendered separately and stay neutral. That costs one more
//!   full-screen pass per frame while the screen is warm, and a redraw per step.
//!   `TRELLIS_NIGHT_LIGHT_SHADER=1` forces it, to try it on a machine that has the table.
//!
//! Not verified on hardware yet. In particular: the gamma call is a blocking commit of its
//! own, between the page flips Smithay queues; it has to be seen that neither disturbs the
//! other while a fade and an animation run together.

use std::time::{Duration, Instant};

use smithay::backend::allocator::dmabuf::Dmabuf;
use smithay::backend::drm::DrmDevice;
use smithay::backend::renderer::gles::{GlesRenderer, GlesTarget};
use smithay::backend::renderer::sync::SyncPoint;
use smithay::reexports::drm::control::{Device as _, crtc};
use smithay::utils::{Physical, Size};
use tracing::{info, warn};
use trellis_proto::night_light::{NEUTRAL_KELVIN, NightMeans, channel_factors, gamma_ramp};

use super::DrmRuntime;
use crate::gles_composite::TintPass;

/// The environment variable that forces the drawing pass.
const FORCE_SHADER_ENV: &str = "TRELLIS_NIGHT_LIGHT_SHADER";
/// Refusals of the gamma table in a row after which an output is drawn warm instead.
const MAX_FAILURES: u8 = 3;
/// Time between two tries after a refusal.
const RETRY_AFTER: Duration = Duration::from_secs(1);

/// What one output remembers about its colour.
#[derive(Debug, Default)]
pub(super) struct OutputNight {
    /// Entries of the CRTC's gamma table (`0`: it has none). `None`: not asked yet.
    gamma_size: Option<usize>,
    /// The temperature the output was last set to. `None`: unknown, set it.
    applied: Option<u16>,
    failures: u8,
    /// After a refusal: when to try the table again.
    retry_at: Option<Instant>,
    /// Draw the frame warm, because the table cannot be used.
    drawn: bool,
    /// The factors to draw with, if not neutral.
    factors: Option<[f32; 3]>,
    /// The drawn way: its program and texture.
    pass: TintPass,
}

impl OutputNight {
    /// Asks once what `crtc` offers.
    fn gamma_size(&mut self, drm: &DrmDevice, crtc: crtc::Handle, name: &str) -> usize {
        if let Some(size) = self.gamma_size {
            return size;
        }
        let size = drm
            .get_crtc(crtc)
            .map(|info| info.gamma_length())
            .map_err(|err| warn!(output = name, error = %err, "could not ask for the gamma table"))
            .ok()
            .and_then(|size| usize::try_from(size).ok())
            .unwrap_or(0);
        let forced = std::env::var_os(FORCE_SHADER_ENV).is_some_and(|value| value == "1");
        if forced || size == 0 {
            info!(
                output = name,
                gamma_size = size,
                forced,
                "night light is drawn on this output"
            );
            self.drawn = true;
            // A table left warm by the compositor before this one would count twice.
            if size > 0
                && let Err(err) = set_table(drm, crtc, size, NEUTRAL_KELVIN)
            {
                warn!(output = name, error = %err, "could not reset the gamma table");
            }
        }
        self.gamma_size = Some(size);
        size
    }

    /// How this output gets its colour.
    const fn means(&self) -> NightMeans {
        if self.drawn {
            NightMeans::Shader
        } else {
            NightMeans::Gamma
        }
    }

    /// The output may have lost its colour: set it again at the next tick.
    pub(super) const fn lost(&mut self) {
        self.applied = None;
        self.retry_at = None;
    }

    /// Sets the output to `kelvin`. Returns whether its picture must be drawn again.
    fn set(&mut self, drm: &DrmDevice, crtc: crtc::Handle, kelvin: u16, name: &str) -> bool {
        let size = self.gamma_size(drm, crtc, name);
        if !self.drawn {
            let now = Instant::now();
            if self.retry_at.is_some_and(|at| now < at) {
                return false;
            }
            match set_table(drm, crtc, size, kelvin) {
                Ok(()) => {
                    self.applied = Some(kelvin);
                    self.failures = 0;
                    self.retry_at = None;
                    return false;
                }
                Err(err) => {
                    self.failures = self.failures.saturating_add(1);
                    warn!(output = name, error = %err, kelvin, "setting the gamma table failed");
                    if self.failures < MAX_FAILURES {
                        // A CRTC that is just being switched on may refuse once.
                        self.retry_at = Some(now + RETRY_AFTER);
                        return false;
                    }
                    info!(
                        output = name,
                        "night light is drawn on this output from now on"
                    );
                    self.drawn = true;
                }
            }
        }
        self.applied = Some(kelvin);
        #[allow(clippy::cast_possible_truncation)] // Factors are within 0..=1.
        let factors = channel_factors(kelvin).map(|factor| factor as f32);
        self.factors = (kelvin != NEUTRAL_KELVIN).then_some(factors);
        if self.factors.is_none() {
            self.pass.rest();
        }
        true
    }

    /// Whether frames go through the tint pass now: that always draws the whole screen.
    pub(super) const fn tints(&self) -> bool {
        self.factors.is_some()
    }

    /// Draws a frame for this output into `screen`: straight there, or through the tint pass
    /// if the output is drawn warm right now. `draw` composites the frame.
    ///
    /// # Errors
    /// Returns a description if a buffer cannot be made or bound, or drawing fails.
    pub(super) fn render(
        &mut self,
        renderer: &mut GlesRenderer,
        screen: &mut Dmabuf,
        size: Size<i32, Physical>,
        draw: impl FnOnce(&mut GlesRenderer, &mut GlesTarget<'_>) -> Result<SyncPoint, String>,
    ) -> Result<SyncPoint, String> {
        self.pass.render(renderer, screen, size, self.factors, draw)
    }
}

/// Fills the gamma table of `crtc` (`size` entries) for `kelvin`.
fn set_table(drm: &DrmDevice, crtc: crtc::Handle, size: usize, kelvin: u16) -> std::io::Result<()> {
    let [red, green, blue] = channel_factors(kelvin).map(|factor| gamma_ramp(size, factor));
    drm.set_gamma(crtc, &red, &green, &blue)
}

impl DrmRuntime {
    /// Sets every output that shows another temperature than the night light wants. Does
    /// nothing while the session is paused or the displays are off; both set again afterwards.
    pub(super) fn apply_night_light(&mut self) {
        if !self.active || self.power.off {
            return;
        }
        let kelvin = self.server.state().night_light_kelvin();
        let mut redraw = false;
        let mut means = NightMeans::None;
        for (crtc, out) in &mut self.outputs {
            if out.night.applied != Some(kelvin)
                && out.night.set(&self.drm, *crtc, kelvin, &out.name)
            {
                // The same picture in other colours.
                out.repaint.forget();
                redraw = true;
            }
            // If any output has to be drawn, say so: that is the one worth knowing about.
            if means != NightMeans::Shader {
                means = out.night.means();
            }
        }
        self.server.set_night_light_means(means);
        if redraw {
            self.dirty = true;
        }
    }

    /// The outputs may have lost their colour (VT switch, sleep, power-on): set them again.
    pub(super) fn night_light_lost(&mut self) {
        for out in self.outputs.values_mut() {
            out.night.lost();
        }
    }

    /// Sets every gamma table back to neutral, so that whatever comes after this session (the
    /// display manager, a text console) is not warm.
    pub(super) fn reset_night_light(&self) {
        if !self.active {
            return;
        }
        for (crtc, out) in &self.outputs {
            let Some(size) = out.night.gamma_size.filter(|size| *size > 0) else {
                continue;
            };
            if let Err(err) = set_table(&self.drm, *crtc, size, NEUTRAL_KELVIN) {
                warn!(output = %out.name, error = %err, "could not reset the gamma table");
            }
        }
    }
}
