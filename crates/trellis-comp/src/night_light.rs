//! Night light on the compositor's side: the controller, its two files and `trellis-night`.
//!
//! The arithmetic is in [`trellis_proto::night_light`] (pure, with the research on colour and
//! timing). [`NightLight`] here is the small state around it: the mode, the temperature shown
//! and the one wanted. The Wayland frontend ticks it
//! (`HeadlessWaylandState::tick_night_light`); a backend with real screens reads
//! [`NightLight::kelvin`] and sets them (`--drm`: the `night_light` submodule of
//! `wayland_drm`).
//!
//! # Hardware colour pipeline or a last shader pass?
//! Compared on what a night light must do:
//!
//! | | Display gamma table (KMS, per CRTC) | A last drawing pass |
//! | :--- | :--- | :--- |
//! | Idle screen | one `ioctl` when the temperature moves, no frame | a full redraw for every step |
//! | Per frame | nothing | one more full-screen pass, or a term in every shader |
//! | Screenshots and screen capture | untouched: applied after the framebuffer | must be kept out of every capture path |
//! | Direct scanout, hardware cursor | still warm: applied after all planes | lost: a client buffer or cursor plane bypasses the pass |
//! | Lock screen | warm | warm, if the pass covers it |
//! | Suspend, VT switch, hotplug | kernel state: must be set again when it may have been lost | nothing to restore |
//! | Exit | must be reset, or the next program inherits it | nothing to reset |
//! | Availability | nearly every driver, but not all | everywhere |
//!
//! Trellis sets the **gamma table** and keeps the drawing pass as the fallback, as `KWin` does.
//! The table costs nothing while the screen is idle and cannot leak into a capture, which are
//! the two things a desktop is judged on every night; its price is the restore list, handled
//! in one place (below). Trellis composites every frame into one plane today, so scanout and
//! cursor planes are not affected yet, but nothing here stands in their way.
//!
//! Of the kernel's three knobs the table is set through the old gamma call
//! (`DRM_IOCTL_MODE_SETGAMMA`): atomic drivers turn it into the `GAMMA_LUT` property
//! themselves, drivers without properties have it anyway, and it takes a table of whatever
//! size the CRTC reports. `CTM` (a 3x3 matrix) is not used: fewer drivers have it and on some
//! it works per plane, before blending.
//!
//! # When the table is set again
//! Every screen is set when it appears (start, hotplug), when the temperature has moved by a
//! step, when the session is activated again (another VT may have changed the table) and
//! after a resume from sleep. A logout sets every screen back to neutral before the display
//! manager returns. A reload does not, so the screen does not flash cold between the two
//! compositors; the next one sets its own table at once, and takes the mode (a pause, say)
//! from the status file. After a crash the table stays until the next compositor starts,
//! which again sets its own first. While the session is paused nothing is set: the display
//! is not ours then.
//!
//! # What a change costs
//! The slow course moves the display once per [`trellis_proto::night_light::STEP_KELVIN`]:
//! every 22 seconds for the default 2000 K in 30 minutes. A sudden change (a setting, a
//! command, a lid opened after sunset) is faded at
//! [`trellis_proto::night_light::FADE_KELVIN_PER_SEC`], during which the loop keeps its fast
//! tick. Otherwise the controller is asked on the ticks the loop has anyway and wants none
//! of its own; with the night light off it does not even look at the clock.
//!
//! # Research (Rule #0 and #5; see `ATTRIBUTION.md`), read 2026-12-30
//! - **`KWin`** (`src/backends/drm/drm_output.cpp`, `DrmOutput::setChannelFactors` and
//!   `tryKmsColorOffloading`, GPL-2.0-or-later, behaviour only): the night light is three
//!   channel factors per output; they go into the CRTC's colour pipeline when a test commit
//!   accepts it, else into a "shadow buffer" drawn through a shader. Hardware first, drawing
//!   as the fallback: the order taken here.
//! - **niri** (`src/backend/tty.rs`, `GammaProps`, GPL-3.0-or-later, behaviour only): prefers
//!   `GAMMA_LUT`, then the old gamma call, then `CTM` as a last resort ("less accurate ...
//!   applies per-plane pre-blending on some drivers"); resets the table when it takes a
//!   CRTC; on session resume applies what was asked for meanwhile, else restores its own.
//!   The restore points above follow it.
//! - **sway / wlroots** (`sway/server.c`, `wlr_gamma_control_manager_v1`, MIT): no night light
//!   of its own; a client (wlsunset, gammastep) owns the table through `wlr-gamma-control`,
//!   and the table is dropped when that client goes away. One table owner per output.
//! - **Hyprland** (`src/protocols/CTMControl.cpp`, BSD-3-Clause, behaviour only): one matrix
//!   per monitor from `hyprsunset`, back to identity when the client leaves, and an internal
//!   animation between two matrices, so the tool itself never fades.
//! - **GNOME** (`mutter`, `src/backends/meta-color-device.c`, GPL-2.0-or-later, behaviour
//!   only): the gamma ramp is computed from the temperature and programmed through KMS; at
//!   the default temperature without a profile the identity table is not programmed at all.
//! - **wlsunset** (`main.c`, MIT): sets the table once per output and again only when the
//!   temperature changes; a new output gets the current table when it reports its size.
//!
//! No code was copied from the GPL projects.

use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use tracing::{info, warn};
use trellis_proto::TrellisConfig;
use trellis_proto::night_light::{
    MAX_STATUS_BYTES, MAX_TRIGGER_BYTES, NEUTRAL_KELVIN, NightCommand, NightMeans, NightMode,
    NightStatus, STEP_KELVIN, approach, status_path, stepped, target_kelvin, trigger_path,
    whole_kelvin,
};
use trellis_proto::runtime_paths::{verify_private_dir, write_private_atomic};

use crate::stay_awake::{read_capped, take_capped};

/// The clock is asked this often while the night light is on.
const ASK_EVERY: Duration = Duration::from_millis(200);
/// The trigger file is looked for this often.
const POLL_EVERY: Duration = Duration::from_millis(100);
/// While fading, the status file is rewritten no more often than this.
const PUBLISH_EVERY: Duration = Duration::from_secs(1);
/// A handed-over status file older than this belongs to a reload that never finished.
const HANDOVER_MAX_AGE: Duration = Duration::from_secs(120);

/// The night light of one compositor: what it is doing and what the screens should show.
#[derive(Debug)]
pub struct NightLight {
    mode: NightMode,
    /// What follows a `mode` that ends in the morning.
    resumes: NightMode,
    /// When `mode` was chosen, to end a pause whose morning was slept through.
    mode_since: Option<DateTime<Utc>>,
    /// `[night_light] enabled` as last seen; a change of it wins over any command.
    enabled: Option<bool>,
    /// Whether the clock said night the last time it was asked.
    night: Option<bool>,
    /// A sunrise has been seen since `mode` was chosen.
    dawned: bool,
    /// The temperature shown, kelvin. `None`: nothing shown yet; the first is not faded to.
    shown: Option<f32>,
    target: f32,
    /// `[night_light] temperature` as last seen.
    night_kelvin: u16,
    ticked: Option<Instant>,
    /// `None`: ask at the next tick.
    asked: Option<Instant>,
    polled: Option<Instant>,
    runtime_dir: Option<PathBuf>,
    means: NightMeans,
    published: Option<(NightStatus, Instant)>,
}

impl Default for NightLight {
    fn default() -> Self {
        Self {
            mode: NightMode::Off,
            resumes: NightMode::Off,
            mode_since: None,
            enabled: None,
            night: None,
            dawned: false,
            shown: None,
            target: f32::from(NEUTRAL_KELVIN),
            night_kelvin: NEUTRAL_KELVIN,
            ticked: None,
            asked: None,
            polled: None,
            runtime_dir: None,
            means: NightMeans::None,
            published: None,
        }
    }
}

impl NightLight {
    /// Serves `trellis-night` from `runtime_dir/trellis/`, and starts in the mode this
    /// session's previous compositor handed over ([`Self::hand_over`]), if it did so just now.
    pub fn enable_files(&mut self, runtime_dir: &Path, config: &TrellisConfig) {
        self.runtime_dir = Some(runtime_dir.to_path_buf());
        self.enabled = Some(config.night_light.enabled);
        self.mode = NightMode::from_config(config.night_light.enabled);
        self.resumes = self.mode;
        if let Some((mode, resumes)) = handed_over(runtime_dir) {
            info!(
                mode = mode.as_str(),
                "night light: taken over from before the reload"
            );
            // An "off" that lasts is the setting's alone.
            let lasting = |mode| match mode {
                NightMode::Off => self.resumes,
                mode => mode,
            };
            let resumes = lasting(resumes.or_what_it_resumes(NightMode::Schedule));
            self.mode = lasting(mode);
            self.resumes = resumes;
        }
        self.asked = None;
    }

    /// Says how this backend colours its screens, for the status.
    pub const fn set_means(&mut self, means: NightMeans) {
        self.means = means;
    }

    /// The settings or the clock were changed: look at both at the next tick, not when the
    /// next look is due anyway.
    pub const fn look_again(&mut self) {
        self.asked = None;
    }

    /// What the night light is doing.
    #[must_use]
    pub const fn mode(&self) -> NightMode {
        self.mode
    }

    /// The temperature the screens should be set to now, kelvin.
    #[must_use]
    pub fn kelvin(&self) -> u16 {
        self.shown
            .map_or(NEUTRAL_KELVIN, |shown| stepped(shown, self.night_kelvin))
    }

    /// Whether the temperature is on a fast way somewhere, which needs the fast tick.
    #[must_use]
    pub fn fading(&self) -> bool {
        #[allow(clippy::float_cmp)] // `approach` ends on the target itself.
        self.shown.is_some_and(|shown| shown != self.target)
    }

    /// Carries out `cmd` now. The screen follows over the next ticks.
    pub fn apply(&mut self, cmd: NightCommand, wall: DateTime<Utc>) -> NightMode {
        let asked = cmd.apply(self.mode);
        // Nobody remembers the next evening that they once said "off": while the setting is on,
        // that lasts until the morning, and by day not even for the coming night.
        let for_now = asked == NightMode::Off && self.enabled == Some(true);
        let mode = if for_now { NightMode::Paused } else { asked };
        if mode != self.mode {
            info!(from = self.mode.as_str(), to = mode.as_str(), "night light");
        }
        self.resumes = self.mode.or_what_it_resumes(self.resumes);
        self.mode = mode;
        self.mode_since = Some(wall);
        self.dawned = for_now && self.night == Some(false);
        self.asked = None;
        mode
    }

    /// Brings mode, target and shown temperature up to `wall` (the time of day) and `now` (the
    /// steady clock), and serves the files. `unseen`: the screens are dark, so nothing is
    /// faded. Returns whether [`Self::kelvin`] changed.
    pub fn tick(
        &mut self,
        config: &TrellisConfig,
        wall: DateTime<Utc>,
        now: Instant,
        unseen: bool,
    ) -> bool {
        let before = self.kelvin();
        self.poll_trigger(wall, now);
        let wanted = &config.night_light;
        if self.enabled != Some(wanted.enabled) {
            // The setting was changed (or this is the first look at it): it decides, unless a
            // command came before that first look.
            let configured = NightMode::from_config(wanted.enabled);
            if self.enabled.is_some() || self.mode_since.is_none() {
                self.mode = configured;
                self.mode_since = None;
            }
            self.resumes = configured;
            self.enabled = Some(wanted.enabled);
            self.asked = None;
        }
        self.night_kelvin = wanted.temperature;
        let was_settled = !self.fading();
        let due = self
            .asked
            .is_none_or(|at| now.saturating_duration_since(at) >= ASK_EVERY);
        if self.mode == NightMode::Off {
            // Off costs nothing: the clock is not asked.
            self.target = f32::from(NEUTRAL_KELVIN);
            self.night = None;
        } else if due {
            let phase =
                trellis_proto::daylight::phase(&config.theme.daylight, wall, wanted.window());
            let age = self
                .mode_since
                .map_or_else(chrono::TimeDelta::zero, |since| wall - since);
            self.dawned |= self.night == Some(true) && !phase.night;
            if self.mode.is_over(self.dawned, phase, age) {
                let (from, to) = (self.mode.as_str(), self.resumes.as_str());
                info!(from, to, "night light: morning");
                self.mode = self.resumes;
                self.mode_since = None;
                self.dawned = false;
            }
            self.night = Some(phase.night);
            self.target = target_kelvin(self.mode, wanted, phase);
            self.asked = Some(now);
        }
        // A fade starts now, not at the last (possibly long past) tick.
        let elapsed = match self.ticked {
            Some(last) if !was_settled => now.saturating_duration_since(last),
            _ => Duration::ZERO,
        };
        self.shown = Some(match self.shown {
            // Less than a step of the display is not worth a fade: the slow course goes here.
            Some(shown) if !unseen && (self.target - shown).abs() > f32::from(STEP_KELVIN) => {
                approach(shown, self.target, elapsed)
            }
            _ => self.target,
        });
        self.ticked = Some(now);
        self.publish(config, now);
        self.kelvin() != before
    }

    fn poll_trigger(&mut self, wall: DateTime<Utc>, now: Instant) {
        let Some(dir) = self.runtime_dir.clone() else {
            return;
        };
        if self
            .polled
            .is_some_and(|at| now.saturating_duration_since(at) < POLL_EVERY)
        {
            return;
        }
        self.polled = Some(now);
        if let Some(cmd) = consume_trigger(&dir) {
            let _ = self.apply(cmd, wall);
        }
    }

    /// The status as of the last tick.
    #[must_use]
    pub fn status(&self, config: &TrellisConfig) -> NightStatus {
        NightStatus {
            mode: self.mode,
            resumes: self.mode.or_what_it_resumes(self.resumes),
            night: self.night.unwrap_or(false),
            kelvin: self.kelvin(),
            target_kelvin: whole_kelvin(self.target),
            night_kelvin: config.night_light.temperature,
            means: self.means,
            compositor_pid: Some(std::process::id()),
        }
    }

    fn publish(&mut self, config: &TrellisConfig, now: Instant) {
        let Some(dir) = &self.runtime_dir else {
            return;
        };
        let status = self.status(config);
        if let Some((last, at)) = &self.published {
            let mut moved_on = last.clone();
            moved_on.kelvin = status.kelvin;
            let only_kelvin = moved_on == status;
            let soon = now.saturating_duration_since(*at) < PUBLISH_EVERY;
            if status == *last || (only_kelvin && self.fading() && soon) {
                return;
            }
        }
        if let Err(err) = write_status(dir, &status) {
            warn!(error = %err, "could not write the night light status");
        }
        self.published = Some((status, now));
    }

    /// Leaves the mode to the next compositor, right before a reload exit.
    pub fn hand_over(&mut self, config: &TrellisConfig) {
        let Some(dir) = &self.runtime_dir else {
            return;
        };
        let status = NightStatus {
            compositor_pid: None,
            ..self.status(config)
        };
        if let Err(err) = write_status(dir, &status) {
            warn!(error = %err, "could not hand over the night light");
        }
    }

    /// Ends the night light at logout: removes the status file.
    pub fn end_session(&mut self) {
        if let Some(dir) = &self.runtime_dir {
            let _ = std::fs::remove_file(status_path(dir));
        }
        self.published = None;
    }
}

/// Writes `cmd` to the trigger file (what `trellis-night on|off|pause|warm|toggle` does).
///
/// # Errors
/// Returns an I/O error if the private directory cannot be created or verified, or the write
/// fails.
pub fn write_trigger(runtime_dir: &Path, cmd: NightCommand) -> io::Result<()> {
    write_private_atomic(
        &trigger_path(runtime_dir),
        format!("{}\n", cmd.as_str()).as_bytes(),
    )
}

/// Takes the trigger file if present: removes it and returns its command. A file in a
/// non-private directory, an oversized file, or an unknown word is removed (where allowed)
/// and ignored.
#[must_use]
pub fn consume_trigger(runtime_dir: &Path) -> Option<NightCommand> {
    let path = trigger_path(runtime_dir);
    if !path.exists() {
        return None;
    }
    if let Some(parent) = path.parent()
        && let Err(err) = verify_private_dir(parent)
    {
        warn!(error = %err, "ignoring a night light trigger in a non-private directory");
        return None;
    }
    let text = take_capped(&path, MAX_TRIGGER_BYTES);
    match text {
        Ok(text) => {
            let cmd = NightCommand::parse(&text);
            if cmd.is_none() {
                warn!("ignoring an unknown night light trigger word");
            }
            cmd
        }
        Err(err) => {
            warn!(error = %err, "ignoring an unreadable night light trigger");
            None
        }
    }
}

/// Writes the status file.
///
/// # Errors
/// Returns an I/O error if serializing or writing fails.
pub fn write_status(runtime_dir: &Path, status: &NightStatus) -> io::Result<()> {
    let json = status.to_json().map_err(io::Error::other)?;
    write_private_atomic(&status_path(runtime_dir), json.as_bytes())
}

/// Reads the status file: `Ok(None)` if there is none.
///
/// # Errors
/// Returns an I/O error if the directory is not private, or the file is unreadable, too long
/// or not valid status JSON.
pub fn read_status(runtime_dir: &Path) -> io::Result<Option<NightStatus>> {
    let path = status_path(runtime_dir);
    if !path.exists() {
        return Ok(None);
    }
    if let Some(parent) = path.parent() {
        verify_private_dir(parent)?;
    }
    let text = read_capped(&path, MAX_STATUS_BYTES)?;
    NightStatus::from_json(&text)
        .map(Some)
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))
}

/// The mode a reloading compositor left for its successor, and what follows it, if it did so
/// just now.
fn handed_over(runtime_dir: &Path) -> Option<(NightMode, NightMode)> {
    let status = read_status(runtime_dir).ok().flatten()?;
    if status.compositor_pid.is_some() {
        return None;
    }
    let written = std::fs::metadata(status_path(runtime_dir))
        .and_then(|meta| meta.modified())
        .ok()?;
    // A clock set back in between makes the age negative; that is still recent.
    let age = written.elapsed().unwrap_or(Duration::ZERO);
    (age <= HANDOVER_MAX_AGE).then_some((status.mode, status.resumes))
}

/// `trellis-night --help` text.
pub const CLI_USAGE: &str = "\
Usage: trellis-night [on | off | pause | warm | toggle | status]

A warmer screen from sunset to sunrise. Lasting settings are in trellis.toml:
[night_light] enabled, temperature (kelvin), transition_minutes. Day and night
are those of [theme.daylight].

  on      Follow the clock from now on: warm at night (also if the config has
          it off; that returns at the next login).
  off     Neutral colours until the morning; the next night is warm again. By
          day it only ends `warm`. For good: enabled = false in trellis.toml.
  pause   Neutral colours until the next morning, also if it is day now.
  warm    The night's temperature now, whatever the time, until the next
          sunrise. For choosing a temperature by day.
  toggle  on -> off; off or paused -> on (Super+Shift+N).
  status  What the night light is doing and what the screen is set to. This
          is the default.

Every change is faded, never switched. Screenshots are not affected.
";

/// What `trellis-night` prints and exits with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliOutcome {
    /// Text for stdout (exit code 0) or stderr (otherwise).
    pub text: String,
    /// Process exit code.
    pub exit_code: u8,
}

impl CliOutcome {
    const fn new(text: String, exit_code: u8) -> Self {
        Self { text, exit_code }
    }
}

fn cli_status(runtime_dir: &Path) -> CliOutcome {
    match read_status(runtime_dir) {
        Ok(Some(status)) => CliOutcome::new(status.describe(), 0),
        Ok(None) => CliOutcome::new(
            "error: no night light status (is Trellis running?)\n".to_owned(),
            1,
        ),
        Err(err) => CliOutcome::new(format!("error: could not read the status: {err}\n"), 1),
    }
}

/// Runs `trellis-night` with `args` (without the program name) against `runtime_dir`, waiting
/// up to `wait` for the compositor to pick a command up.
#[must_use]
pub fn run_cli(args: &[String], runtime_dir: &Path, wait: Duration) -> CliOutcome {
    let word = match args {
        [] => "status",
        [word] => word.as_str(),
        _ => {
            return CliOutcome::new(format!("error: too many arguments\n{CLI_USAGE}"), 2);
        }
    };
    match word {
        "-h" | "--help" | "help" => return CliOutcome::new(CLI_USAGE.to_owned(), 0),
        "status" => return cli_status(runtime_dir),
        _ => {}
    }
    let Some(cmd) = NightCommand::parse(word) else {
        return CliOutcome::new(format!("error: unknown command {word:?}\n{CLI_USAGE}"), 2);
    };
    let expected = read_status(runtime_dir)
        .ok()
        .flatten()
        .map(|status| cmd.apply(status.mode));
    let as_expected = |status: &NightStatus| match expected {
        None => true,
        // With the setting on, "off" is a pause, which by day is over at once.
        Some(NightMode::Off) => match status.mode {
            NightMode::Off | NightMode::Paused => true,
            NightMode::Schedule => !status.night,
            NightMode::Warm => false,
        },
        Some(mode) => status.mode == mode,
    };
    if let Err(err) = write_trigger(runtime_dir, cmd) {
        return CliOutcome::new(format!("error: could not write the request: {err}\n"), 1);
    }
    let trigger = trigger_path(runtime_dir);
    let deadline = Instant::now() + wait;
    loop {
        let applied = !trigger.exists()
            && read_status(runtime_dir)
                .ok()
                .flatten()
                .is_some_and(|status| as_expected(&status));
        if applied {
            return cli_status(runtime_dir);
        }
        if Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    if trigger.exists() {
        let _ = std::fs::remove_file(&trigger);
        return CliOutcome::new(
            "error: the compositor did not pick up the request (is Trellis running?)\n".to_owned(),
            1,
        );
    }
    cli_status(runtime_dir)
}

#[cfg(test)]
mod tests;
