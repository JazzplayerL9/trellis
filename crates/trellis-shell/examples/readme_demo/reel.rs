//! Takes the pictures and works out which of them the GIF shows, and for how long.

use std::fmt::Write as _;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use trellis_comp::HeadlessWaylandServer;
use trellis_comp::headless_render::Framebuffer;
use trellis_draw::Color32;
use trellis_draw::canvas::Canvas;
use trellis_draw::text::TextRenderer;
use trellis_proto::night_light::{NEUTRAL_KELVIN, channel_factors, gamma_ramp};
use trellis_proto::{AiStatusState, PrivacyState};

use crate::AnyError;
use crate::storyboard::SCREEN;

/// How a film is taken.
#[derive(Debug, Clone, Copy)]
pub struct Film {
    /// Time between two pictures. A GIF counts in hundredths of a second.
    pub tick: Duration,
    /// The longest that nothing moves, in ticks.
    pub still: usize,
}

/// How long the GIF shows its last picture before it begins. Some viewers show only the first
/// picture, and that should be the finished desktop.
const PREVIEW_TICKS: usize = 10;

/// How much of the end is shown as long as it lasted.
const ENDING: Duration = Duration::from_millis(1600);

/// A stretch of the recording that the GIF shows faster.
#[derive(Debug, Clone, Copy)]
struct Hurry {
    from: Duration,
    to: Duration,
    shown: Duration,
}

/// The keys that are pressed, as a picture for the lower edge of the screen.
struct Caption {
    width: u32,
    height: u32,
    rgba: Vec<u8>,
}

impl Caption {
    fn new(words: &str) -> Result<Self, AnyError> {
        let text = TextRenderer::system("sans-serif");
        let size = 19.0;
        let (width, height) = (text.measure(words, size) + 40, 42);
        let mut rgba = vec![0; usize::try_from(width * height * 4)?];
        let mut canvas = Canvas::new(&mut rgba, width, height);
        let (edge, back) = (
            Color32::from_rgb(0x7e, 0xa8, 0x7b),
            Color32::from_rgb(0x12, 0x15, 0x13),
        );
        canvas.fill_rounded_rect(0, 0, width, height, 10.0, edge);
        canvas.fill_rounded_rect(2, 2, width - 4, height - 4, 8.0, back);
        let baseline = text.metrics(size).centered_baseline(0, height);
        text.draw(&mut canvas, 20, baseline, words, size, Color32::WHITE);
        for pixel in rgba.as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
        }
        Ok(Self {
            width,
            height,
            rgba,
        })
    }

    fn put_on(&self, picture: &mut Framebuffer) {
        let x = i32::try_from(SCREEN.0.saturating_sub(self.width) / 2).unwrap_or(0);
        let y = i32::try_from(SCREEN.1.saturating_sub(self.height + 22)).unwrap_or(0);
        picture.blit_rgba(x, y, self.width, self.height, &self.rgba);
    }
}

/// The recording.
pub struct Reel {
    out: PathBuf,
    film: Film,
    caption: Arc<Mutex<Option<Caption>>>,
    from: Option<Instant>,
    hurries: Vec<Hurry>,
    server: Arc<Mutex<HeadlessWaylandServer>>,
    stop: Arc<AtomicBool>,
    camera: Option<JoinHandle<Duration>>,
    /// Writes the pictures, and returns when each one was taken.
    writer: Option<JoinHandle<Result<Vec<Duration>, String>>>,
}

/// Colours `picture` as the screen does it for the night light, with the tables it is given.
fn warm(rgba: &mut [u8], kelvin: u16) {
    if kelvin == NEUTRAL_KELVIN {
        return;
    }
    let tables = channel_factors(kelvin).map(|factor| gamma_ramp(256, factor));
    for pixel in rgba.as_chunks_mut::<4>().0 {
        for (value, table) in pixel.iter_mut().zip(&tables) {
            if let Some(shown) = table.get(usize::from(*value)) {
                *value = shown.to_be_bytes()[0];
            }
        }
    }
}

/// The whole screen with the pointer, as the software renderer draws it, and the night
/// light's temperature.
fn picture(server: &HeadlessWaylandServer) -> (Framebuffer, u16) {
    let state = server.state();
    let base = state.base_frame(PrivacyState::default(), AiStatusState::default());
    let mut picture = Framebuffer::clone(&base.render());
    state.composite_shm_overlays(&mut picture);
    (picture, state.night_light_kelvin())
}

/// An ffmpeg that writes each picture it is given as a PNG (much faster than this program can,
/// built without optimization).
fn encoder(out: &Path) -> Result<Child, AnyError> {
    std::fs::create_dir_all(out.join("raw"))?;
    let size = format!("{}x{}", SCREEN.0, SCREEN.1);
    let ffmpeg = Command::new("ffmpeg")
        .args([
            "-loglevel",
            "error",
            "-f",
            "rawvideo",
            "-pix_fmt",
            "rgba",
            "-s",
            &size,
        ])
        .args(["-i", "-", "-fps_mode", "passthrough", "-start_number", "0"])
        .arg(out.join("raw/%05d.png"))
        .stdin(Stdio::piped())
        .spawn()?;
    Ok(ffmpeg)
}

fn file(number: usize) -> String {
    format!("raw/{number:05}.png")
}

impl Reel {
    /// A reel that will be written to `out`.
    pub fn new(out: &Path, film: Film, server: Arc<Mutex<HeadlessWaylandServer>>) -> Self {
        Self {
            out: out.to_owned(),
            film,
            caption: Arc::default(),
            from: None,
            hurries: Vec::new(),
            server,
            stop: Arc::new(AtomicBool::new(false)),
            camera: None,
            writer: None,
        }
    }

    /// Shows `words` at the lower edge from now on; nothing if there are none.
    pub fn caption(&self, words: &str) -> Result<(), AnyError> {
        let caption = (!words.is_empty())
            .then(|| Caption::new(words))
            .transpose()?;
        *self.caption.lock().map_err(|_| "the camera panicked")? = caption;
        Ok(())
    }

    /// Starts recording.
    ///
    /// # Errors
    /// If ffmpeg cannot be started.
    pub fn start(&mut self) -> Result<(), AnyError> {
        let from = Instant::now();
        self.from = Some(from);
        let (send, receive) = mpsc::channel::<(Duration, Framebuffer, u16)>();
        let (server, stop) = (Arc::clone(&self.server), Arc::clone(&self.stop));
        let (caption, tick) = (Arc::clone(&self.caption), self.film.tick);
        self.camera = Some(thread::spawn(move || {
            let (mut next, mut slowest) = (from, Duration::ZERO);
            while !stop.load(Ordering::Acquire) {
                let at = from.elapsed();
                let Ok((mut picture, kelvin)) = server.lock().map(|s| picture(&s)) else {
                    break;
                };
                if let Ok(Some(caption)) = caption.lock().as_deref() {
                    caption.put_on(&mut picture);
                }
                if send.send((at, picture, kelvin)).is_err() {
                    break;
                }
                slowest = slowest.max(next.elapsed());
                next += tick;
                thread::sleep(next.saturating_duration_since(Instant::now()));
            }
            slowest
        }));
        let mut encoder = encoder(&self.out)?;
        self.writer = Some(thread::spawn(move || {
            let mut pipe = encoder.stdin.take().ok_or("ffmpeg takes no pictures")?;
            let (mut last, mut times) = (Vec::new(), Vec::new());
            for (at, picture, kelvin) in receive {
                let mut rgba = picture.as_rgba().to_vec();
                warm(&mut rgba, kelvin);
                if rgba != last {
                    last = rgba;
                    pipe.write_all(&last).map_err(|e| e.to_string())?;
                    times.push(at);
                }
            }
            drop(pipe);
            let status = encoder.wait().map_err(|e| e.to_string())?;
            status
                .success()
                .then_some(times)
                .ok_or_else(|| "ffmpeg failed".into())
        }));
        Ok(())
    }

    /// The time in the recording.
    pub fn now(&self) -> Duration {
        self.from.map_or(Duration::ZERO, |from| from.elapsed())
    }

    /// Shows what happened between `from` and `to` within `shown`, if it took longer.
    pub fn hurry(&mut self, from: Duration, to: Duration, shown: Duration) {
        if to.saturating_sub(from) > shown {
            self.hurries.push(Hurry { from, to, shown });
        }
    }

    /// Ends the recording and writes `frames.txt`, a list for ffmpeg. Returns a summary.
    ///
    /// # Errors
    /// If a picture or the list cannot be written.
    pub fn finish(&mut self) -> Result<String, AnyError> {
        let end = self.now();
        self.stop.store(true, Ordering::Release);
        let camera = self.camera.take().ok_or("nothing was recorded")?;
        let slowest = camera.join().map_err(|_| "the camera panicked")?;
        let writer = self.writer.take().ok_or("nothing was recorded")?;
        let times = writer.join().map_err(|_| "the writer panicked")??;

        let mut list = String::from("ffconcat version 1.0\n");
        let mut shown = Duration::ZERO;
        let tick = self.film.tick;
        for number in frames(&times, &self.hurries, end, self.film) {
            writeln!(list, "file {}", file(number))?;
            writeln!(list, "duration {:.2}", tick.as_secs_f32())?;
            shown += tick;
        }
        std::fs::write(self.out.join("frames.txt"), list)?;
        let mut summary = format!(
            "recorded {:.1} s, shown in {:.1} s; the latest picture was {} ms late\n",
            end.as_secs_f32(),
            shown.as_secs_f32(),
            slowest.as_millis()
        );
        for h in &self.hurries {
            writeln!(
                summary,
                "waiting: {:.1} s shown in {:.1} s",
                h.to.saturating_sub(h.from).as_secs_f32(),
                h.shown.as_secs_f32()
            )?;
        }
        Ok(summary)
    }
}

/// The picture to show at each tick of the GIF. `times` says when each was taken, `end` when
/// the recording ended.
fn frames(times: &[Duration], hurries: &[Hurry], end: Duration, film: Film) -> Vec<usize> {
    let mut frames = vec![times.len().saturating_sub(1); PREVIEW_TICKS];
    let mut at = Duration::ZERO;
    let mut still = 0;
    let mut last = None;
    while at < end {
        let frame = times.partition_point(|t| *t <= at).saturating_sub(1);
        still = if last == Some(frame) { still + 1 } else { 1 };
        last = Some(frame);
        if still <= film.still || at + ENDING >= end {
            frames.push(frame);
        }
        let hurry = hurries.iter().find(|h| h.from <= at && at < h.to);
        at += hurry.map_or(film.tick, |h| {
            film.tick
                .mul_f64(h.to.saturating_sub(h.from).as_secs_f64() / h.shown.as_secs_f64())
        });
    }
    frames
}
